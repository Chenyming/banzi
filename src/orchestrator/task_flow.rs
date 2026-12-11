//! 任务创建、计划与控制权。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::db::{id, name};
use super::task::{Driver, TaskEvent as TE, TaskState as TS};
use super::*;
use crate::engine::AddDir;
use crate::error::Error;
use crate::event::{Prompt, Source};
use crate::host::{LaunchRequest, SessionRole};
use crate::ids::{InstanceId, MemberId};
use crate::router::attention::{AttentionKind as AK, AttentionOption, NewAttention};
use crate::router::{NewSession, TurnState};
use crate::store::events::{BusinessEvent, EventKind as EK};
use crate::workspace::{git, shared};
use rusqlite::params;
use serde_json::{Value, json};

pub(super) fn task_required(task: Option<TaskId>) -> Result<TaskId> {
    task.ok_or_else(|| Error::InvalidParams("缺少 task".into()))
}
pub(super) fn prompt(text: String, source: Source) -> Prompt {
    Prompt::text(source, text)
}

impl Orchestrator {
    pub(super) fn list_task_rows(
        &self,
        team: Option<TeamId>,
        include_ended: bool,
    ) -> Result<Vec<TaskInfo>> {
        self.task_page(team, include_ended, None, None)
    }
    pub fn task_page(
        &self,
        team: Option<TeamId>,
        include_ended: bool,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Result<Vec<TaskInfo>> {
        let conn = self.store.conn();
        let mut query = conn.prepare(
            "SELECT id FROM tasks WHERE (?1 IS NULL OR team=?1) AND (?2 OR ended_at IS NULL)
             AND id <= ?3 ORDER BY id DESC LIMIT ?4",
        )?;
        let ids = query
            .query_map(
                params![
                    team.as_ref().map(TeamId::as_str),
                    include_ended,
                    before.map_or(i64::MAX, |id| id.saturating_sub(1)),
                    limit.map_or(-1, i64::from),
                ],
                |r| r.get::<_, i64>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|n| db::task_on(&conn, &self.dirs, &TaskId::from_seq(n)))
            .collect()
    }
    pub(super) fn task_tree(&self, caller: Caller, task: TaskId) -> Result<TaskTree> {
        let info = self.task_info(&task)?;
        self.authorize_task_lookup(&caller, &info)?;
        let attention = if matches!(caller, Caller::Superagent { .. }) {
            vec![]
        } else {
            self.router
                .attention
                .open_items()?
                .into_iter()
                .filter(|i| i.task.as_ref() == Some(&task))
                .collect()
        };
        Ok(TaskTree {
            deliveries: self.router.deliveries(&task)?,
            task: info,
            assignments: self.task_assignments(&task)?,
            capability_requests: self.capability_requests(&task)?,
            attention,
            cursor: self.store.last_event_seq()?,
        })
    }
    pub(super) async fn create_task_flow(
        &self,
        caller: Caller,
        params: CreateTaskParams,
    ) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let config = self.config.current();
        let team = config.team(&params.team)?;
        let template = params
            .template
            .as_deref()
            .map(|n| {
                team.template(n)
                    .ok_or_else(|| Error::NotFound(format!("模板 {n}")))
            })
            .transpose()?;
        let replay_template = template
            .map(|template| template::replay_snapshot(template, &params.args))
            .transpose()?;
        let text = match params.prompt {
            Some(s) if !s.trim().is_empty() => s,
            Some(_) => return Err(Error::InvalidParams("任务说明不能为空".into())),
            None => template
                .map(|t| template::render_prompt(t, &params.args))
                .transpose()?
                .ok_or_else(|| Error::InvalidParams("需要 prompt 或 template".into()))?,
        };
        let driver = params
            .driver
            .or(template
                .and_then(|t| t.driver.as_ref())
                .map(|s| serde_json::from_value(json!(s)))
                .transpose()?)
            .unwrap_or_default();
        let approval = params
            .plan_approval
            .unwrap_or(team.superagent.plan_approval);
        let repo = self.dirs.team_repo(&params.team);
        let base = git::run_ok(
            &repo,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}^{{commit}}", team.repo.branch),
            ],
        )
        .await?;
        let bases = json!({(crate::config::MANAGED_REPO): {"branch":team.repo.branch,"commit":base.trim()}});
        let title = params
            .title
            .unwrap_or_else(|| text.chars().take(80).collect());
        let now = chrono::Utc::now().to_rfc3339();
        let task = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            tx.execute("INSERT INTO tasks(team,title,prompt,template,driver,state,wait_reason,plan_approval,base_branches,created_at,updated_at,replay_template) VALUES(?,?,?,?,?,'new','queued',?,?,?,?,?)",params![params.team.as_str(),title,text,params.template,name(&driver)?,approval,serde_json::to_string(&bases)?,now,now,replay_template])?;
            let task = TaskId::from_seq(tx.last_insert_rowid());
            let mut event = BusinessEvent::new(EK::TaskCreated, db::actor(&caller));
            event.task = Some(task.clone());
            event.team = Some(params.team.clone());
            event.data = json!({"title":title,"prompt":text,"driver":driver});
            Store::append_event_on(&tx, &event)?;
            tx.execute(
                "INSERT INTO intents(kind,data,created_at) VALUES('task_dir',?,?)",
                params![json!({"task":task,"team":params.team}).to_string(), now],
            )?;
            tx.commit()?;
            task
        };
        shared::create_task_dir(&self.dirs.task(&params.team, &task))?;
        self.store.conn().execute(
            "DELETE FROM intents WHERE kind='task_dir' AND json_extract(data,'$.task')=?",
            [task.as_str()],
        )?;
        self.schedule().await?;
        self.task_info(&task)
    }
    pub(super) async fn start_superagent(&self, task: &TaskInfo) -> Result<SessionId> {
        if let Some(session) = task
            .superagent_session
            .as_ref()
            .filter(|s| self.host.is_running(s))
        {
            return Ok(session.clone());
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let (_, agent) = config.global.superagent_agent(team)?;
        let instances = self.host.instances();
        let index = (1..)
            .find(|i| {
                !instances.iter().any(|x| {
                    x.team == task.team
                        && x.instance.member == MemberId::superagent()
                        && x.instance.index == *i
                })
            })
            .ok_or_else(|| Error::LimitExceeded("实例编号耗尽".into()))?;
        let instance = InstanceId {
            member: MemberId::superagent(),
            index,
        };
        let cwd = self.dirs.task(&task.team, &task.id);
        let goal: String = self.store.conn().query_row(
            "SELECT prompt FROM tasks WHERE id=?",
            [id(task.id.as_str(), "t_")?],
            |row| row.get(0),
        )?;
        let system_prompt = prompts::superagent_task_system_prompt(
            team,
            task.id.as_str(),
            &goal,
            &self.dirs.task_plan(&task.team, &task.id),
        );
        let session = self.router.create_session(NewSession {
            team: task.team.clone(),
            instance: instance.clone(),
            role: SessionRole::Superagent,
            task: Some(task.id.clone()),
            engine: agent.engine.clone(),
            cwd: cwd.clone(),
            title: Some(task.title.clone()),
        })?;
        let intent = self.intent("launch", json!({"task":task.id,"session":session.id}))?;
        let resume = self
            .host
            .resume_candidate(
                &task.team,
                MemberId::superagent().as_str(),
                task.superagent_session.as_ref(),
                &session.id,
            )
            .await?;
        let result = self
            .router
            .launch(LaunchRequest {
                session: session.id.clone(),
                team: task.team.clone(),
                instance,
                role: SessionRole::Superagent,
                task: Some(task.id.clone()),
                cwd,
                add_dirs: team
                    .roots
                    .values()
                    .map(|root| AddDir {
                        path: crate::paths::expand_tilde(&root.path),
                        writable: false,
                    })
                    .collect(),
                system_prompt,
                extra_deny_tools: vec![],
                mcp_servers: Default::default(),
                skills: crate::skills::session_skills(
                    &self.dirs.member_skills(&task.team, &MemberId::superagent()),
                )?,
                max_turns: None,
                resume,
            })
            .await;
        if result.is_err() {
            self.router.close_session(&session.id)?;
        }
        result?;
        self.intent_done(intent)?;
        Ok(session.id)
    }
    pub(super) async fn prompt_superagent(&self, task: &TaskId) -> Result<()> {
        let task = self.task_info(task)?;
        let session = task
            .superagent_session
            .as_ref()
            .ok_or_else(|| Error::InvalidState("superagent 尚未启动".into()))?;
        let (text, template): (String, Option<String>) = self.store.conn().query_row(
            "SELECT prompt,template FROM tasks WHERE id=?",
            [id(task.id.as_str(), "t_")?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let mut text = prompts::superagent_first_prompt(
            &text,
            &self.dirs.task(&task.team, &task.id).to_string_lossy(),
            template.as_deref().and_then(|n| team.template(n)),
            &self.memory.injection(&task.team).await?,
        );
        let loaded = self
            .load_skills(
                &task.team,
                Some(&task.id),
                None,
                &MemberId::superagent(),
                team.superagent.preload.clone(),
            )
            .await?;
        for skill in loaded {
            text.push_str(&format!(
                "\n# 技能:{} ({})\n{}\n",
                skill.name,
                skill.path.display(),
                skill.content
            ));
        }
        text.push_str(&format!(
            "\n状态:{:?};计划是否需我审批:{};已批准:{}。未批准时不可分派。",
            task.state, task.plan_approval, task.plan_approved
        ));
        let assignments = self.task_assignments(&task.id)?.into_iter().map(|assignment| {
            json!({
                "id":assignment.id, "member":assignment.member, "state":assignment.state,
                "created_by":assignment.created_by, "request":assignment.request,
                "brief":assignment.brief, "summary":assignment.report.map(|report| report.summary),
            })
        }).collect::<Vec<_>>();
        let pending = self
            .capability_requests(&task.id)?
            .into_iter()
            .filter(|request| request.state == CapabilityRequestState::Pending)
            .collect::<Vec<_>>();
        text.push_str(&format!(
            "\n分派轨迹：{}\n待分派请求：{}\n历史代分派：{}\nPLAN.md:\n{}",
            serde_json::to_string(&assignments)?,
            serde_json::to_string(&pending)?,
            task.assignment_replay,
            std::fs::read_to_string(self.dirs.task_plan(&task.team, &task.id))?
        ));
        self.router
            .prompt(session, prompt(text, Source::System))
            .await
    }
    async fn notify_superagent_handover(&self, task: &TaskInfo) -> Result<()> {
        let Some(session) = &task.superagent_session else {
            return Ok(());
        };
        let changes = {
            let conn = self.store.conn();
            let mut query = conn.prepare(
                "SELECT kind,assignment_id FROM events WHERE task_id=?1 AND assignment_id IS NOT NULL
                 AND seq > COALESCE((SELECT MAX(seq) FROM events WHERE task_id=?1 AND kind='task_taken_over'),0)
                 AND kind IN ('assignment_created','assignment_state_changed','assignment_reported','merge_step_done')
                 ORDER BY seq",
            )?;
            query
                .query_map([id(task.id.as_str(), "t_")?], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        AssignmentId::from_seq(row.get(1)?),
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let assignments = self.task_assignments(&task.id)?;
        let summary: Vec<_> = changes
            .iter()
            .filter_map(|(kind, aid)| {
                assignments.iter().find(|a| &a.id == aid).map(|a| json!({
                "event":kind, "assignment":a.id, "member":a.member, "request":a.request,
                "state":a.state, "summary":a.report.as_ref().map(|r| &r.summary), "merged":a.merged,
            }))
            })
            .collect();
        let pending: Vec<_> = self
            .capability_requests(&task.id)?
            .into_iter()
            .filter(|r| r.state == CapabilityRequestState::Pending)
            .collect();
        self.router.prompt(session, prompt(format!(
            "已开启自动编排。请按当前任务状态继续。\n手动期间的分派与合并轨迹：{}\n待分派请求：{}",
            serde_json::to_string(&summary)?,serde_json::to_string(&pending)?,
        ),Source::System)).await
    }

    pub async fn skill_catalog(&self, team_id: &TeamId, member: &MemberId) -> Result<Value> {
        let config = self.config.current();
        let team = config.team(team_id)?;
        let (_, agent) = config.global.agent_for(team, member.as_str())?;
        // 展示磁盘上已保存的清单。运行时仍从 config 快照取值。
        let saved: crate::config::TeamConfig =
            toml::from_str(&std::fs::read_to_string(&team.config_path)?)
                .map_err(|e| Error::Config(e.to_string()))?;
        let selected = if member == &MemberId::superagent() {
            &saved.superagent.skills
        } else {
            &saved
                .member(member.as_str())
                .ok_or_else(|| Error::NotFound(member.to_string()))?
                .skills
        };
        let catalog = crate::skills::catalog(
            &config.global.skills,
            &self.dirs.team_meta(team_id).join("skills"),
        )
        .await?;
        Ok(json!({"items":catalog,"selected":selected,"inherited":agent.skills}))
    }

    pub fn save_skills(
        &self,
        team: &TeamId,
        member: &MemberId,
        previous: &[String],
        selected: &[String],
    ) -> Result<()> {
        let _guard = self
            .reloading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config = self.config.current();
        let team = config.team(team)?;
        let (_, agent) = config.global.agent_for(team, member.as_str())?;
        crate::skills::save_selection(
            &team.config_path,
            member.as_str(),
            previous,
            selected,
            &agent.skills,
        )
    }

    pub async fn sync_skills(
        &self,
        caller: Caller,
        team_id: &TeamId,
        member: Option<MemberId>,
    ) -> Result<Vec<Value>> {
        Self::require_me(&caller)?;
        let config = self.config.current();
        let team = config.team(team_id)?;
        let members = member.map(|m| vec![m]).unwrap_or_else(|| {
            team.members
                .iter()
                .map(|m| MemberId::from(m.id.clone()))
                .chain(std::iter::once(MemberId::superagent()))
                .collect()
        });
        let mut results = Vec::new();
        for member in members {
            let (_, agent) = config.global.agent_for(team, member.as_str())?;
            let _sync = self.member_skill_sync(team_id, &member).lock_owned().await;
            if let Some(skip) = self.busy_skill_member(team_id, &member)? {
                results.push(skip);
                continue;
            }
            let names = match team.member(member.as_str()) {
                Some(m) => crate::skills::member_selection(agent, m),
                None => crate::skills::superagent_selection(&config.global, team),
            };
            let root = self.dirs.member_skills(team_id, &member);
            let prepared = crate::skills::prepare_sync(
                &config.global.skills,
                &self.dirs.team_meta(team_id).join("skills"),
                &names,
                &root,
            )
            .await;
            let _launch = self.launching.lock().await;
            if let Some(skip) = self.busy_skill_member(team_id, &member)? {
                results.push(skip);
                continue;
            }
            let _reload = self
                .reloading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !std::sync::Arc::ptr_eq(&config, &self.config.current()) {
                results.push(json!({"member":member,"status":"failed","error":"准备技能时配置已重载，请再次同步"}));
                continue;
            }
            match prepared.and_then(|p| p.publish()) {
                Ok((manifest, changes)) => {
                    results.push(json!({"member":member,"status":"synced","manifest":manifest,"changes":changes}))
                }
                Err(error) => results
                    .push(json!({"member":member,"status":"failed","error":error.to_string()})),
            }
        }
        Ok(results)
    }

    fn member_skill_sync(&self, team: &TeamId, member: &MemberId) -> Arc<tokio::sync::Mutex<()>> {
        let mut runtime = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 等待者和持锁者都持有 Arc，只有表本身还持有的条目可以清理。
        runtime
            .skill_syncs
            .retain(|_, lock| Arc::strong_count(lock) > 1);
        runtime
            .skill_syncs
            .entry((team.clone(), member.clone()))
            .or_default()
            .clone()
    }

    fn busy_skill_member(&self, team: &TeamId, member: &MemberId) -> Result<Option<Value>> {
        let mut sessions = Vec::new();
        for instance in self
            .host
            .instances()
            .into_iter()
            .filter(|i| &i.team == team && &i.instance.member == member)
        {
            let info = self.router.get_session(&instance.session)?;
            sessions.push(json!({"task":info.task,"session":info.id}));
        }
        Ok((!sessions.is_empty())
            .then(|| json!({"member":member,"status":"skipped","active":sessions})))
    }

    pub(super) async fn load_skills(
        &self,
        team: &TeamId,
        task: Option<&TaskId>,
        assignment: Option<&AssignmentId>,
        member: &MemberId,
        names: Vec<String>,
    ) -> Result<Vec<crate::skills::LoadedSkill>> {
        let root = self.dirs.member_skills(team, member);
        let loaded = crate::skills::private_preload(&root, &names)?;
        if let Some(manifest) = crate::skills::read_manifest(&root)? {
            let mut event =
                BusinessEvent::new(EK::SkillLoaded, crate::store::events::Actor::System);
            event.team = Some(team.clone());
            event.task = task.cloned();
            event.assignment = assignment.cloned();
            event.data = json!({"member":member,"manifest":manifest});
            self.store.append_event(&event)?;
        }
        for skill in &loaded {
            let mut event =
                BusinessEvent::new(EK::SkillLoaded, crate::store::events::Actor::System);
            event.team = Some(team.clone());
            event.task = task.cloned();
            event.assignment = assignment.cloned();
            event.data = json!({"name":skill.name,"path":skill.path,"digest":skill.digest,"commit":skill.commit});
            self.store.append_event(&event)?;
        }
        Ok(loaded)
    }
    pub(super) fn task_attention(
        &self,
        task: &TaskInfo,
        kind: AK,
        title: &str,
        payload: Value,
        options: &[(&str, &str)],
    ) -> Result<AttentionItem> {
        self.add_attention(NewAttention {
            kind,
            team: Some(task.team.clone()),
            task: Some(task.id.clone()),
            assignment: payload
                .get("assignment")
                .and_then(Value::as_str)
                .map(AssignmentId::from),
            session: None,
            title: title.into(),
            payload,
            options: options
                .iter()
                .map(|(id, label)| AttentionOption {
                    id: (*id).into(),
                    label: (*label).into(),
                    desc: None,
                })
                .collect(),
        })
    }
    pub(super) async fn end_task_flow(
        &self,
        caller: Caller,
        task: TaskId,
        action: TE,
        summary: String,
    ) -> Result<TaskInfo> {
        let task = self.task_info(&task)?;
        self.authorize_task(&caller, &task)?;
        if action == TE::Cancelled {
            Self::require_me(&caller)?;
        }
        let assignments = self.task_assignments(&task.id)?;
        if action != TE::Cancelled
            && (assignments.iter().any(|a| !a.state.is_terminal())
                || self
                    .capability_requests(&task.id)?
                    .iter()
                    .any(|request| !request.state.is_terminal()))
        {
            return Err(Error::InvalidState("仍有未结束的分派".into()));
        }
        let next = task::transition(task.state, action)?;
        self.mutate(self.event(&caller,&task,None,EK::TaskStateChanged,json!({"state":next,"summary":summary})),|tx|{
            if tx.execute("UPDATE tasks SET state=?,summary=?,ended_at=?,updated_at=? WHERE id=? AND state=?",params![name(&next)?,summary,chrono::Utc::now().to_rfc3339(),chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?,name(&task.state)?])?!=1 {return Err(Error::InvalidState("任务状态已变化".into()));}
            for a in &assignments { if !a.state.is_terminal() {
                tx.execute("UPDATE assignments SET state='cancelled',ended_at=? WHERE id=?",params![chrono::Utc::now().to_rfc3339(),id(a.id.as_str(),"a_")?])?;
                tx.execute("DELETE FROM leases WHERE assignment_id=?",[id(a.id.as_str(),"a_")?])?;
                Store::append_event_on(tx,&self.event(&caller,&task,Some(a.id.clone()),EK::AssignmentStateChanged,json!({"state":"cancelled"})))?;
            }}
            if action == TE::Cancelled {
                tx.execute("UPDATE capability_requests SET state='cancelled',reason='任务已取消' WHERE task_id=? AND state='pending'",[id(task.id.as_str(),"t_")?])?;
            }
            Ok(())
        })?;
        self.cancel_worktree_setups(Some(&task.id), None).await;
        for request in self.capability_requests(&task.id)? {
            self.close_capability_notice(&caller, &request.id, "task_closed")?;
        }
        for session in self.router.list_sessions(None, Some(&task.id))? {
            self.cancel_commands(&session.id).await?;
            if self.host.is_running(&session.id) {
                self.host.stop(&session.id).await?;
            }
            self.router.close_session(&session.id)?;
        }
        crate::records::trace::write_transcript(
            &self.store,
            &task.id,
            &self.dirs.transcript(&task.team, &task.id),
        )?;
        let intent = self.intent("worktree_remove", json!({"task":task.id,"team":task.team}))?;
        match crate::workspace::cleanup::finish_task(&self.dirs.task(&task.team, &task.id)).await {
            Ok(()) => self.intent_done(intent)?,
            Err(error) => {
                self.task_attention(
                    &task,
                    AK::AssignmentEnded,
                    "工作区保留了待处理文件",
                    json!({"reason":error.to_string()}),
                    &[("ack", "已读")],
                )?;
            }
        }
        self.schedule().await?;
        self.task_info(&task.id)
    }
    pub(super) async fn send_message_flow(
        &self,
        caller: Caller,
        p: SendMessageParams,
    ) -> Result<String> {
        let a = self.assignment_info(&p.assignment)?;
        let task = self.task_info(&a.task)?;
        self.authorize_task(&caller, &task)?;
        let key = db::OperationKey {
            task: &task.id,
            operation: "send_message",
            key: p.idempotency_key.as_deref(),
            params: serde_json::to_value(&p)?,
        };
        if let Some(result) = key.lookup(&self.store.conn())? {
            return Ok(result);
        }
        if a.state.is_terminal() || a.state == AS::Queued {
            return Err(Error::InvalidState("分派当前不接受消息".into()));
        }
        let session = a
            .session
            .as_ref()
            .ok_or_else(|| Error::InvalidState("分派尚未启动".into()))?;
        if matches!(caller, Caller::Superagent { .. })
            && self.router.get_session(session)?.taken_over
        {
            return Err(Error::Denied("会话已由我接管".into()));
        }
        // 引擎内提问必须应答 responder,不能用另一个 prompt 替代。
        let pending = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .find(|i| i.kind == AK::Question && i.session.as_ref() == Some(session));
        let source = if matches!(caller, Caller::Superagent { .. }) {
            Source::Superagent
        } else {
            Source::Me
        };
        let payload = serde_json::to_string(&prompt(p.content.clone(), source))?;
        let seq = id(session.as_str(), "s_")?;
        let delivery = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            if let Some(result) = key.lookup(&tx)? {
                return Ok(result);
            }
            let changed=tx.execute("INSERT INTO session_prompts(session_id,prompt,assignment_id,generation,state,turn_id,answer_to)
                SELECT s.id,?1,a.id,s.generation,?2,CASE WHEN ?3 IS NOT NULL THEN s.turn_id END,?3
                FROM sessions s JOIN assignments a ON a.session_id=s.id
                WHERE s.id=?4 AND s.closed_at IS NULL AND a.id=?5 AND a.state IN ('running','waiting','blocked')
                AND NOT (?6 AND s.taken_over=1)",
                params![payload,if pending.is_some(){"in_flight"}else{"queued"},pending.as_ref().map(|item|item.id.as_str()),seq,id(a.id.as_str(),"a_")?,matches!(caller,Caller::Superagent{..})])?;
            if changed != 1 {
                return Err(Error::InvalidState("分派已停止接受消息".into()));
            }
            let delivery = tx.last_insert_rowid();
            key.record(&tx, &format!("dl_{delivery}"))?;
            self.router.commit_deliveries(tx)?;
            delivery
        };
        if let Some(item) = pending {
            let by = if matches!(caller, Caller::Superagent { .. }) {
                "superagent"
            } else {
                "local"
            };
            let mut runtime = self
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let resolution = self.router.attention.resolve(
                &item.id,
                by,
                Answer {
                    option: None,
                    text: Some(p.content.clone()),
                    updated_input: None,
                },
            );
            if let Err(error) = resolution {
                self.router
                    .record_send_failure(delivery, "fenced", &error.to_string())?;
                return Err(error);
            }
            if let Some((_, responder)) = runtime.pending_questions.remove(&item.id) {
                if responder.send(p.content.clone()).is_err() {
                    self.router
                        .record_send_failure(delivery, "uncertain", "回答通道已关闭")?;
                    return Err(Error::InvalidState("回答通道已关闭".into()));
                }
                self.router.set_turn(session, TurnState::Running)?;
            } else {
                self.router
                    .record_send_failure(delivery, "fenced", "提问应答通道已失效")?;
                return Err(Error::InvalidState("提问应答通道已失效".into()));
            }
        } else {
            self.router.dispatch_queued(session).await?;
        }
        if a.state == AS::Blocked {
            self.change_assignment(&caller, &a, AE::Answered, None)?;
        }
        self.mutate(
            self.event(
                &caller,
                &task,
                Some(a.id),
                EK::MessageSent,
                json!({"content":p.content,"delivery_id":format!("dl_{delivery}")}),
            ),
            |_| Ok(()),
        )?;
        self.collab_notice(
            &caller,
            &task,
            format!("向 {} 发送消息:{}", a.member, p.content),
        )
        .await?;
        Ok(format!("dl_{delivery}"))
    }
    pub(super) async fn write_plan_flow(&self, caller: Caller, p: SharedWriteParams) -> Result<()> {
        let task = self.task_info(&task_required(p.task)?)?;
        self.authorize_task(&caller, &task)?;
        if !matches!(task.state, TS::Running | TS::Planning) {
            return Err(Error::InvalidState("任务当前不能修改计划".into()));
        }
        let intent = self.intent("plan_write", json!({"task":task.id,"content":p.content}))?;
        shared::write_plan(&self.dirs.task(&task.team, &task.id), &p.content)?;
        self.intent_done(intent)?;
        self.mutate(
            self.event(
                &caller,
                &task,
                None,
                EK::PlanSubmitted,
                json!({"content":p.content}),
            ),
            |_| Ok(()),
        )?;
        if task.state == TS::Planning && task.plan_approval {
            self.change_task(&caller, &task, TE::PlanSubmitted, None)?;
            self.task_attention(
                &task,
                AK::PlanApproval,
                "审批任务计划",
                json!({"content":p.content}),
                &[("approve", "批准"), ("reject", "退回")],
            )?;
        }
        self.collab_notice(&caller, &task, "更新了 PLAN.md".into())
            .await
    }
    pub(super) async fn approve_plan_flow(
        &self,
        caller: Caller,
        p: ApprovePlanParams,
    ) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let item = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .find(|i| i.kind == AK::PlanApproval && i.task.as_ref() == Some(&p.task))
            .ok_or_else(|| Error::NotFound("待审批计划".into()))?;
        self.answer_attention(
            caller,
            item.id,
            Answer {
                option: Some(if p.approve { "approve" } else { "reject" }.into()),
                text: p.comment,
                updated_input: None,
            },
        )
        .await?;
        self.task_info(&p.task)
    }
    pub(super) async fn switch_driver(
        &self,
        caller: Caller,
        task: TaskId,
        driver: Driver,
    ) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let launch = self.launching.lock().await;
        let task = self.task_info(&task)?;
        if task.state.is_terminal() {
            return Err(Error::InvalidState("任务已结束".into()));
        }
        if driver == task.driver {
            return Ok(task);
        }
        let resume_auto = driver.auto_wake() && task.state != TS::New;
        let already_running = task
            .superagent_session
            .as_ref()
            .is_some_and(|s| self.host.is_running(s));
        if resume_auto {
            self.start_superagent(&task).await?;
        }
        let task_seq = id(task.id.as_str(), "t_")?;
        self.mutate(
            self.event(
                &caller,
                &task,
                None,
                if driver == Driver::Me {
                    EK::TaskTakenOver
                } else {
                    EK::TaskHandedOver
                },
                json!({"driver":driver}),
            ),
            |tx| {
                if tx.execute(
                    "UPDATE tasks SET driver=?,updated_at=? WHERE id=? AND ended_at IS NULL",
                    params![name(&driver)?, chrono::Utc::now().to_rfc3339(), task_seq],
                )? != 1
                {
                    return Err(Error::InvalidState("任务已结束".into()));
                }
                if driver == Driver::Me {
                    tx.execute(
                        "UPDATE session_prompts SET state='fenced',reason='切换为手动驱动' WHERE state IN ('pending','queued') AND session_id IN
                         (SELECT id FROM sessions WHERE task_id=? AND role='superagent')
                         AND json_extract(prompt,'$.source')='system'",
                        [task_seq],
                    )?;
                }
                Ok(())
            },
        )?;
        if driver != Driver::Me && resume_auto {
            if task.driver == Driver::Me && already_running {
                self.notify_superagent_handover(&task).await?;
            } else if !already_running {
                self.prompt_superagent(&task.id).await?;
            }
        }
        drop(launch);
        self.schedule().await?;
        self.task_info(&task.id)
    }
    pub(super) async fn ask_me_flow(&self, caller: Caller, p: AskMeParams) -> Result<AttentionId> {
        let task = self.task_info(&task_required(p.task)?)?;
        self.authorize_task(&caller, &task)?;
        if !matches!(caller, Caller::Superagent { .. }) {
            return Err(Error::Denied("只有 superagent 可以 ask_me".into()));
        }
        let item = self.task_attention(
            &task,
            AK::Question,
            &p.question,
            json!({"question":p.question,"context":p.context}),
            &[],
        )?;
        if task.state == TS::Running {
            self.change_task(&caller, &task, TE::Suspended, Some("等待回答"))?;
        }
        Ok(item.id)
    }
    pub(super) fn request_access_flow(
        &self,
        caller: Caller,
        p: RequestAccessParams,
    ) -> Result<String> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        self.authorize_task(&caller, &task)?;
        if !matches!(caller, Caller::Superagent { .. }) {
            return Err(Error::Denied("只有 superagent 可请求目录访问".into()));
        }
        self.mutate(
            self.event(&caller, &task, None, EK::AccessRequested, json!(p)),
            |_| Ok(()),
        )?;
        self.task_attention(
            &task,
            AK::AccessRequest,
            "申请登记访问路径",
            json!(p),
            &[("ack", "已读")],
        )?;
        Ok("需要我在配置中登记并热加载".into())
    }
    pub(super) fn board_view(&self) -> Result<Board> {
        let config = self.config.current();
        let tasks = self.list_task_rows(None, true)?;
        let mut board = Board {
            agents_running: self.host.running_count() as u32,
            agents_max: config.global.limits.max_agents_total,
            running: vec![],
            queued: vec![],
            recent: vec![],
            teams: config.teams.keys().cloned().collect(),
            direct_sessions: self
                .router
                .list_sessions(None, None)?
                .iter()
                .filter(|s| s.task.is_none() && self.host.is_running(&s.id))
                .count() as u32,
            cursor: self.store.last_event_seq()?,
        };
        for task in tasks {
            if task.state.is_terminal() {
                if board.recent.len() < 20 {
                    board.recent.push(task);
                }
            } else if task.state == TS::New {
                board.queued.push(task);
            } else {
                board.running.push(self.task_tree(Caller::System, task.id)?);
            }
        }
        Ok(board)
    }
}

impl Orchestrator {
    pub(super) fn add_attention(&self, new: NewAttention) -> Result<AttentionItem> {
        self.router.attention.add_with(new, |tx, item| {
            let mut event =
                BusinessEvent::new(EK::AttentionAdded, crate::store::events::Actor::System);
            event.team = item.team.clone();
            event.task = item.task.clone();
            event.assignment = item.assignment.clone();
            event.session = item.session.clone();
            event.data = json!({"item":item});
            Store::append_event_on(tx, &event)?;
            Ok(())
        })
    }
    pub(super) async fn answer_task_item(
        &self,
        caller: Caller,
        item: AttentionItem,
        answer: Answer,
    ) -> Result<AttentionItem> {
        Self::require_me(&caller)?;
        if item.kind == AK::CapabilityRequest {
            return Err(Error::InvalidParams("请通过分派或取消处理能力请求".into()));
        }
        if item.kind == AK::MemoryProposal {
            let accept = answer.option.as_deref() == Some("accept");
            if !matches!(answer.option.as_deref(), Some("accept" | "reject")) {
                return Err(Error::InvalidParams("无效的记忆审阅选项".into()));
            }
            let proposal = item.payload["id"]
                .as_str()
                .ok_or_else(|| Error::InvalidParams("缺少提议 ID".into()))?;
            self.decide_memory(caller.clone(), proposal, accept).await?;
            return self.router.attention.get(&item.id);
        }
        let task = item.task.as_ref().map(|t| self.task_info(t)).transpose()?;
        let option = answer.option.as_deref().unwrap_or_default();
        let state = match item.kind {
            AK::PlanApproval => Some(task::transition(
                task.as_ref()
                    .ok_or_else(|| Error::InvalidState("待处理项缺少任务".into()))?
                    .state,
                if option == "approve" {
                    TE::PlanApproved
                } else {
                    TE::PlanRejected
                },
            )?),
            AK::MergeConfirm | AK::Question
                if task.as_ref().is_some_and(|t| t.state == TS::WaitingForMe) =>
            {
                Some(TS::Running)
            }
            _ => None,
        };
        if item.kind == AK::MergeConfirm && option == "merge" {
            let ids: Vec<AssignmentId> =
                serde_json::from_value(item.payload["assignments"].clone())?;
            self.validate_merge(
                task.as_ref()
                    .ok_or_else(|| Error::InvalidState("缺少任务".into()))?,
                &ids,
            )?;
        }
        if let Some(t) = &task
            && t.state.is_terminal()
            && !matches!(item.kind, AK::AssignmentEnded | AK::AccessRequest)
        {
            return Err(Error::InvalidState("任务已经结束".into()));
        }
        let by = match &caller {
            Caller::Me { device } => device.as_str(),
            _ => "system",
        };
        let resolved=self.router.attention.resolve_with(&item.id,by,answer.clone(),|tx,item|{
            let mut event=BusinessEvent::new(EK::AttentionResolved,db::actor(&caller));event.team=item.team.clone();event.task=item.task.clone();event.assignment=item.assignment.clone();event.data=json!({"id":item.id,"by":by,"answer":answer});Store::append_event_on(tx,&event)?;
            if let (Some(state),Some(task))=(state,task.as_ref()){
                if tx.execute("UPDATE tasks SET state=?,wait_reason=NULL,plan_approved=CASE WHEN ? THEN 1 ELSE plan_approved END,updated_at=? WHERE id=? AND state=?",params![name(&state)?,item.kind==AK::PlanApproval&&option=="approve",chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?,name(&task.state)?])?!=1{return Err(Error::InvalidState("任务状态已变化".into()));}
                Store::append_event_on(tx,&self.event(&caller,task,None,if item.kind==AK::PlanApproval{EK::PlanDecided}else{EK::TaskStateChanged},json!({"state":state,"answer":answer})))?;
            }Ok(())
        })?;
        if let Some(task) = task {
            match item.kind {
                AK::PlanApproval => {
                    self.wake_driver(
                        &task,
                        wake::Wake::Notice {
                            text: format!(
                                "计划{}。{}",
                                if option == "approve" {
                                    "已批准"
                                } else {
                                    "已退回"
                                },
                                answer.text.unwrap_or_default()
                            ),
                        },
                    )
                    .await?
                }
                AK::MergeConfirm if option == "merge" => {
                    self.run_merge(
                        &task.id,
                        &serde_json::from_value::<Vec<AssignmentId>>(
                            item.payload["assignments"].clone(),
                        )?,
                    )
                    .await?
                }
                AK::MergeConfirm => {
                    self.wake_driver(
                        &task,
                        wake::Wake::Notice {
                            text: "合并提议已拒绝".into(),
                        },
                    )
                    .await?
                }
                AK::Question => {
                    let text = answer.text.or(answer.option).unwrap_or_default();
                    if let Some(a) = item.assignment {
                        self.send_message_flow(
                            caller,
                            SendMessageParams {
                                idempotency_key: None,
                                assignment: a,
                                content: text,
                            },
                        )
                        .await?;
                    } else {
                        self.wake_driver(
                            &task,
                            wake::Wake::Answer {
                                question: item.title,
                                answer: text,
                            },
                        )
                        .await?;
                    }
                }
                AK::BreakerOpened if option == "reset" => {
                    self.reset_breaker(
                        caller,
                        item.payload["target"]
                            .as_str()
                            .ok_or_else(|| Error::InvalidParams("缺少熔断对象".into()))?
                            .to_owned(),
                    )
                    .await?;
                }
                AK::PlanTampered => {
                    let dir = self.dirs.task(&task.team, &task.id);
                    let content = if option == "restore" {
                        match std::fs::read_to_string(dir.join("records/PLAN.md.saved")) {
                            Ok(content) => content,
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                String::new()
                            }
                            Err(error) => return Err(error.into()),
                        }
                    } else {
                        std::fs::read_to_string(dir.join("PLAN.md"))?
                    };
                    shared::write_plan(&dir, &content)?;
                    self.wake_driver(
                        &task,
                        wake::Wake::Notice {
                            text: format!(
                                "PLAN.md 外部改动已{}",
                                if option == "restore" {
                                    "恢复副本"
                                } else {
                                    "保留"
                                }
                            ),
                        },
                    )
                    .await?;
                }
                AK::TaskWaiting if option == "cancel" => {
                    self.end_task_flow(caller, task.id, TE::Cancelled, "已取消".into())
                        .await?;
                }
                AK::TaskWaiting if option == "recover" => {
                    self.recover_task(caller, task.id).await?;
                }
                _ => {}
            }
        }
        Ok(resolved)
    }
}

impl Orchestrator {
    pub async fn propose_memory(
        &self,
        session: &SessionId,
        params: crate::memory::ProposeParams,
    ) -> Result<crate::memory::Proposal> {
        let info = self.router.get_session(session)?;
        if info.role == SessionRole::Superagent
            && let Some(task) = &info.task
        {
            self.authorize_task(
                &Caller::Superagent {
                    task: task.clone(),
                    session: session.clone(),
                },
                &self.task_info(task)?,
            )?;
        }
        let proposal = self
            .memory
            .propose(
                &info.team,
                info.task.as_ref(),
                info.assignment.as_ref(),
                params,
            )
            .await?;
        let mut event = BusinessEvent::new(
            EK::MemoryProposed,
            if info.role == SessionRole::Superagent {
                crate::store::events::Actor::Superagent
            } else {
                crate::store::events::Actor::Member
            },
        );
        event.team = Some(info.team.clone());
        event.task = info.task.clone();
        event.assignment = info.assignment.clone();
        event.session = Some(session.clone());
        event.data = json!(proposal);
        self.store.append_event(&event)?;
        Ok(proposal)
    }
    pub async fn decide_memory(&self, caller: Caller, proposal: &str, accept: bool) -> Result<()> {
        self.review_memory(caller, proposal, accept, None).await
    }
    pub async fn review_memory(
        &self,
        caller: Caller,
        proposal: &str,
        accept: bool,
        edits: Option<&crate::memory::DraftEdits>,
    ) -> Result<()> {
        Self::require_me(&caller)?;
        let _decision = self.memory_decisions.lock().await;
        if let Some(edits) = edits {
            self.memory.edit_draft(proposal, edits).await?;
        }
        let intent = self.intent(
            "memory_decide",
            json!({"proposal":proposal,"accept":accept}),
        )?;
        if let Err(error) = self.memory.decide(proposal, accept).await {
            // 校验失败尚未改动记忆,不要把已拒绝的尝试留作重启后待执行动作。
            if matches!(
                error,
                Error::InvalidParams(_)
                    | Error::InvalidState(_)
                    | Error::Denied(_)
                    | Error::NotFound(_)
            ) {
                self.intent_done(intent)?;
            }
            return Err(error);
        }
        self.finish_memory_decision(&caller, proposal, accept, intent)
    }
    pub(super) fn finish_memory_decision(
        &self,
        caller: &Caller,
        proposal: &str,
        accept: bool,
        intent: i64,
    ) -> Result<()> {
        let pending = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .find(|i| i.kind == AK::MemoryProposal && i.payload["id"] == proposal);
        let recorded: bool = self.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM events WHERE kind='memory_decided' AND json_extract(data,'$.proposal')=?)", [proposal], |r|r.get(0))?;
        if recorded {
            return self.intent_done(intent);
        }
        let mut event = BusinessEvent::new(EK::MemoryDecided, db::actor(caller));
        event.data = json!({"proposal":proposal,"accept":accept});
        if let Some(receipt) = self.memory.decision_receipt(proposal)? {
            event.team = receipt.proposal.team;
            event.task = receipt.proposal.task;
            event.assignment = receipt.proposal.assignment;
        }
        if let Some(item) = pending {
            event.team = item.team.clone();
            event.task = item.task.clone();
            event.assignment = item.assignment.clone();
            let by = match &caller {
                Caller::Me { device } => device.as_str(),
                _ => "system",
            };
            self.router.attention.resolve_with(
                &item.id,
                by,
                Answer {
                    option: Some(if accept { "accept" } else { "reject" }.into()),
                    text: None,
                    updated_input: None,
                },
                |tx, item| {
                    Store::append_event_on(tx, &event)?;
                    let mut resolved = BusinessEvent::new(EK::AttentionResolved, db::actor(caller));
                    resolved.team = item.team.clone();
                    resolved.task = item.task.clone();
                    resolved.data = json!({"item":item});
                    Store::append_event_on(tx, &resolved)?;
                    tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
                    Ok(())
                },
            )?;
        } else {
            self.mutate(event, |tx| {
                tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
                Ok(())
            })?;
        }
        self.intent_done(intent)?;
        Ok(())
    }
    pub async fn get_team(&self, caller: Caller) -> Result<Value> {
        let task = match &caller {
            Caller::Superagent { task, .. } => {
                let info = self.task_info(task)?;
                self.authorize_task_lookup(&caller, &info)?;
                info
            }
            Caller::Member { task, .. } => self.task_info(task)?,
            _ => return Err(Error::Denied("此工具需要任务身份".into())),
        };
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let roots:serde_json::Map<String,Value>=team.roots.iter().map(|(name,root)|(name.clone(),json!({"path":root.path,"max_access":root.max_access,"direct_write":root.direct_write}))).collect();
        let members:Vec<Value>=team.members.iter().map(|m|json!({"member":m.id,"description":config.global.description_of(m),"mode":m.mode,"tools":m.tools,"capabilities":m.capabilities,"max_instances":m.max_instances,"skills":config.global.agents.get(&m.agent).map(|a|crate::skills::member_selection(a,m)),"instances":self.host.instances().into_iter().filter(|i|i.team==task.team&&i.instance.member.as_str()==m.id).collect::<Vec<_>>()})).collect();
        Ok(
            json!({"team":task.team,"task":task.id,"driver":task.driver,"rules":team.rules_text.clone(),"task_dir":self.dirs.task(&task.team,&task.id),"roots":roots,"members":members}),
        )
    }
}
