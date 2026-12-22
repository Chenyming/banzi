//! 用户在任务成员的原工作树里继续对话。进程寿命不决定会话寿命。
use super::{db::id, *};
use crate::{
    engine::{self, AddDir, ModelQuery},
    error::Error,
    event::{EventPayload, Prompt, PromptBlock, Source},
    host::{LaunchRequest, SessionRole},
    ids::InstanceId,
    router::{SessionInfo, TurnState},
    store::events::EventKind,
    workspace::shared,
};
use serde_json::json;

impl Orchestrator {
    pub async fn session_models(&self, session: &SessionId) -> Result<serde_json::Value> {
        let info = self.router.get_session(session)?;
        let config = self.config.current();
        let (_, agent) = config
            .global
            .agent_for(config.team(&info.team)?, info.member.as_str())?;
        let engine = config
            .global
            .engines
            .get(&agent.engine)
            .ok_or_else(|| Error::Config("引擎未配置".into()))?;
        let adapter = engine::build_adapter_in(engine, Some(&self.dirs));
        let caps = adapter.capabilities().await?;
        let models = if caps.list_models {
            let auth = engine::auth_home_for_agent(adapter.as_ref(), &config.global, agent);
            adapter
                .list_models(&ModelQuery {
                    auth_home: (!auth.as_os_str().is_empty()).then_some(auth),
                    options: agent.options.clone(),
                })
                .await?
        } else {
            vec![]
        };
        Ok(
            json!({"supported":caps.list_models,"models":models,"set_model":caps.set_model,"set_thinking":caps.set_thinking}),
        )
    }

    pub(super) fn has_pending_input(&self, s: &SessionId) -> Result<bool> {
        Ok(self.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM session_prompts WHERE session_id=?1 AND state IN ('pending','queued','in_flight'))
            OR EXISTS(SELECT 1 FROM attention WHERE session_id=?1 AND resolved_at IS NULL AND kind IN ('permission','question'))",
            [id(s.as_str(),"s_")?],|r|r.get(0))?)
    }

    pub(super) async fn member_chat(
        &self,
        initial: &SessionInfo,
        content: Vec<PromptBlock>,
        allow_fresh: bool,
    ) -> Result<()> {
        let _launch = self.launching.lock().await;
        let info = self.router.get_session(&initial.id)?;
        let task_id = info
            .task
            .as_ref()
            .ok_or_else(|| Error::InvalidState("缺少所属任务".into()))?;
        let task = self.task_info(task_id)?;
        let sid = id(info.id.as_str(), "s_")?;
        let tid = id(task_id.as_str(), "t_")?;
        let eligible:bool=self.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM assignments WHERE session_id=?1 AND started_at IS NOT NULL)
          AND NOT EXISTS(SELECT 1 FROM assignments a JOIN board_cards c ON c.assignment_id=a.id
            WHERE c.current AND a.session_id=?1 AND a.state IN ('queued','running','waiting','blocked','interrupted'))
          AND NOT EXISTS(SELECT 1 FROM task_boards WHERE task_id=?2 AND merging)",[sid,tid],|r|r.get(0))?;
        if task.state.is_terminal()
            || !eligible
            || self.session_was_closed(&info.id)?
            || self.router.is_stopping()
            || self.member_in_setup(task_id, &info.member)
        {
            return Err(Error::InvalidState(
                "成员尚未启动、任务已结束或执行状态已变化，请核对任务看板".into(),
            ));
        }
        if info.assignment.is_some() {
            return Err(Error::InvalidState("上一分派仍在收尾，请稍后发送".into()));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(info.member.as_str())
            .filter(|m| m.role.is_none())
            .ok_or_else(|| Error::Denied("该成员已不可用".into()))?;
        assign_flow::check_template(&self.store.conn(), tid, team, &info.member)?;
        if let Some(reason) = self.member_breaker(&task.team, info.member.as_str())? {
            return Err(Error::InvalidState(reason));
        }
        let instance = InstanceId {
            member: info.member.clone(),
            index: 1,
        };
        let cwd = self.dirs.worktree(&task.team, task_id, &instance);
        if !cwd.is_dir() || cwd.canonicalize()? != info.cwd.canonicalize()? {
            return Err(Error::InvalidState("原成员工作树不可用，请检查目录".into()));
        }
        let scratch = self.dirs.scratch(&task.team, task_id, &instance);
        std::fs::create_dir_all(&scratch)?;
        let mut dirs = vec![
            AddDir {
                path: shared::artifact_dir(&self.dirs.task(&task.team, task_id))?,
                writable: false,
            },
            AddDir {
                path: scratch,
                writable: true,
            },
        ];
        dirs.extend(
            crate::skills::private_preload(
                &self.dirs.member_skills(&task.team, &info.member),
                &member.preload,
            )?
            .into_iter()
            .map(|skill| AddDir {
                path: skill.path,
                writable: false,
            }),
        );
        let live = self.host.is_running(&info.id);
        if !live
            || self.host.needs_restart(&info.id)?
            || self.host.launch_dirs_changed(&info.id, &dirs)?
        {
            if info.turn != TurnState::Idle || self.has_pending_input(&info.id)? {
                return Err(Error::InvalidState("请等待当前轮次或待处理消息结束".into()));
            }
            let resume = if allow_fresh {
                None
            } else {
                Some(
                    self.host
                        .resume_candidate(
                            &info.team,
                            info.member.as_str(),
                            Some(&info.id),
                            &info.id,
                        )
                        .await?
                        .ok_or_else(|| {
                            Error::FreshSessionRequired(
                                "适配器无法恢复原会话，或启动配置与工具表已变化".into(),
                            )
                        })?,
                )
            };
            if live {
                self.host.stop(&info.id).await?;
                self.router.close_session(&info.id)?;
            }
            let req = LaunchRequest {
                session: info.id.clone(),
                team: info.team.clone(),
                instance,
                role: SessionRole::Member,
                task: info.task.clone(),
                cwd,
                add_dirs: dirs,
                system_prompt: prompts::member_system_prompt(
                    team,
                    member,
                    config.global.description_of(member),
                    &team.rules_text,
                ),
                extra_deny_tools: vec![],
                mcp_servers: Default::default(),
                skills: crate::skills::session_skills(
                    &self.dirs.member_skills(&task.team, &info.member),
                )?,
                max_turns: Some(task.max_turns),
                resume,
            };
            let intent = self.intent("launch", json!({"task":task.id,"session":info.id}))?;
            let result = self.router.launch(req).await;
            self.intent_done(intent)?;
            if let Err(err) = result {
                return Err(if allow_fresh {
                    err
                } else {
                    Error::FreshSessionRequired(format!("恢复原会话失败：{err}"))
                });
            }
            let mut event = self.event(
                &Caller::System,
                &task,
                None,
                EventKind::InstanceStarted,
                json!({"engine_resume":!allow_fresh,"member_chat":true}),
            );
            event.session = Some(info.id.clone());
            self.mutate(event, |_| Ok(()))?;
            if allow_fresh {
                self.router.publish(
                    &info.id,
                    Source::System,
                    None,
                    EventPayload::UserMessage {
                        text: "已按用户确认切换到新上下文。此前的对话保留在历史中。".into(),
                        attachments: vec![],
                    },
                )?;
            }
        }
        self.router
            .prompt(
                &info.id,
                Prompt {
                    source: Source::Me,
                    content,
                },
            )
            .await
    }
}
