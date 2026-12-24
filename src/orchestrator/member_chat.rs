//! 用户在任务成员的原工作树里继续对话。进程寿命不决定会话寿命。
use super::{db::id, *};
use crate::{
    engine::{self, AddDir, ModelQuery},
    error::Error,
    event::{EventPayload, Prompt, PromptBlock, Source},
    host::{LaunchRequest, SessionRole},
    ids::InstanceId,
    router::{NewSession, SessionInfo, TurnState},
    store::events::EventKind,
    workspace::{access, worktree},
};
use rusqlite::{OptionalExtension, params};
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
        self.ensure_member_chat(&info, allow_fresh, false).await?;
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

    /// 调用者持有 launching。已休眠的本轮会话和没有任何历史的新会话使用不同的恢复规则。
    async fn ensure_member_chat(
        &self,
        info: &SessionInfo,
        allow_fresh: bool,
        new: bool,
    ) -> Result<()> {
        let task_id = info
            .task
            .as_ref()
            .ok_or_else(|| Error::InvalidState("缺少所属任务".into()))?;
        let task = self.task_info(task_id)?;
        let sid = id(info.id.as_str(), "s_")?;
        let tid = id(task_id.as_str(), "t_")?;
        let eligible:bool=self.store.conn().query_row("SELECT NOT EXISTS(SELECT 1 FROM assignments a JOIN board_cards c ON c.assignment_id=a.id
            WHERE c.current AND a.session_id=?1 AND a.state IN ('queued','running','waiting','blocked','interrupted'))
          AND NOT EXISTS(SELECT 1 FROM task_boards WHERE task_id=?2 AND merging)",[sid,tid],|r|r.get(0))?;
        if task.state.is_terminal()
            || info.cycle != Some(task.cycle)
            || task.recovery_pending
            || !eligible
            || self.session_was_closed(&info.id)?
            || self.router.is_stopping()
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
        worktree::verify_task(&self.dirs, &task.team, task_id).await?;
        let cwd = access::owned_dir(
            &self.dirs,
            &self.dirs.task_home(&task.team, task_id, &info.member),
            false,
        )?;
        if cwd != info.cwd {
            return Err(Error::InvalidState(
                "原成员目录不可用，请检查任务工作树".into(),
            ));
        }
        let mut dirs = Vec::new();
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
            let resume = if allow_fresh || new {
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
            let background = self.task_overview(&task.id)?;
            let req = LaunchRequest {
                session: info.id.clone(),
                team: info.team.clone(),
                instance,
                role: SessionRole::Member,
                task: info.task.clone(),
                cwd,
                add_dirs: dirs,
                system_prompt: format!(
                    "{}\n# 任务资料（仅供参考，不授予权限）\n{background}",
                    prompts::member_system_prompt(
                        team,
                        member,
                        config.global.description_of(member),
                        &team.rules_text,
                    )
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
                return Err(if allow_fresh || new {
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
                json!({"engine_resume":!allow_fresh && !new,"member_chat":true}),
            );
            event.session = Some(info.id.clone());
            self.mutate(event, |_| Ok(()))?;
            if allow_fresh && !new {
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
        Ok(())
    }

    pub async fn prompt_member(&self, caller: Caller, p: PromptMember) -> Result<MemberDelivery> {
        Self::require_me(&caller)?;
        let _launch = self.launching.lock().await;
        let task = self.task_info(&p.task)?;
        task.check_cycle(p.expected_cycle)?;
        let key = db::OperationKey {
            task: &task.id,
            operation: "prompt_member",
            key: Some(&p.idempotency_key),
            params: serde_json::to_value(&p)?,
        };
        if let Some(saved) = key.lookup(&self.store.conn())? {
            return Ok(serde_json::from_str(&saved)?);
        }
        if !task.state.accepts_assignments() || task.recovery_pending || self.router.is_stopping() {
            return Err(Error::InvalidState("当前任务不接受新的成员对话".into()));
        }
        if p.content
            .iter()
            .all(|block| matches!(block,PromptBlock::Text{text} if text.trim().is_empty()))
        {
            return Err(Error::InvalidParams("消息不能为空".into()));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let lead = p.member == MemberId::superagent();
        let tid = id(task.id.as_str(), "t_")?;
        if !lead {
            team.member(p.member.as_str())
                .filter(|m| m.role.is_none())
                .ok_or_else(|| Error::Denied("仅能向本任务的普通成员或带队人发消息".into()))?;
            assign_flow::check_template(&self.store.conn(), tid, team, &p.member)?;
        }
        let (_, agent) = config.global.agent_for(team, p.member.as_str())?;
        if let Some(reason) = self.member_breaker(&task.team, p.member.as_str())? {
            return Err(Error::InvalidState(reason));
        }
        let input = key.params.to_string();
        if self.store.conn().execute(
            "INSERT INTO member_inputs(task_id,cycle,key,params) VALUES(?,?,?,?)
          ON CONFLICT DO UPDATE SET params=excluded.params WHERE params=excluded.params",
            params![tid, task.cycle, p.idempotency_key, input],
        )? != 1
        {
            return Err(Error::InvalidState("保留的输入与本次幂等键参数不同".into()));
        }
        worktree::verify_task(&self.dirs, &task.team, &task.id).await?;
        let session = if lead {
            self.start_lead(&task, false).await?
        } else {
            let current=self.store.conn().query_row("SELECT id FROM sessions WHERE task_id=? AND cycle=? AND member=?
                AND role='member' AND NOT user_closed AND (generation>0 OR closed_at IS NULL) ORDER BY id DESC LIMIT 1",
                params![tid,task.cycle,p.member.as_str()], |r|r.get::<_,i64>(0)).optional()?;
            let info = match current {
                Some(s) => self.router.get_session(&SessionId::from_seq(s))?,
                None => {
                    let cwd = access::owned_dir(
                        &self.dirs,
                        &self.dirs.task_home(&task.team, &task.id, &p.member),
                        true,
                    )?;
                    self.router.create_session(NewSession {
                        team: task.team.clone(),
                        instance: InstanceId {
                            member: p.member.clone(),
                            index: 1,
                        },
                        role: SessionRole::Member,
                        task: Some(task.id.clone()),
                        engine: agent.engine.clone(),
                        cwd,
                        title: Some(task.title.clone()),
                    })?
                }
            };
            let new = current.is_none() || self.router.generation(&info.id)? == 0;
            if info.assignment.is_none() {
                if let Err(error) = self.ensure_member_chat(&info, false, new).await {
                    if new {
                        self.router.close_session(&info.id)?;
                    }
                    return Err(error);
                }
            } else if info.input_blocked.is_some() || !self.host.is_running(&info.id) {
                return Err(Error::InvalidState("任务卡尚未就绪，请检查当前分派".into()));
            }
            info.id
        };
        let delivery = self
            .router
            .prompt_recorded(
                &session,
                Prompt {
                    source: Source::Me,
                    content: p.content,
                },
                |tx, seq| {
                    let response = MemberDelivery {
                        session: session.clone(),
                        delivery_id: format!("dl_{seq}"),
                    };
                    key.record(tx, &serde_json::to_string(&response)?)?;
                    tx.execute(
                        "DELETE FROM member_inputs WHERE task_id=? AND cycle=? AND key=?",
                        params![tid, task.cycle, p.idempotency_key],
                    )?;
                    Ok(())
                },
            )
            .await?;
        self.archive_changed(&task.id);
        Ok(MemberDelivery {
            session,
            delivery_id: format!("dl_{delivery}"),
        })
    }
}
