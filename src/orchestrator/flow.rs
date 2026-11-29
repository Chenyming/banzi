//! 任务与分派的确定性执行链路。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::capabilities::{WAITING_FOR_CAPABILITY, request_on, uses_worker};
use super::db::{id, name};
use super::task::{Driver, TaskEvent as TE, TaskState as TS};
use super::*;
use crate::config::{Access, WriteMode};
use crate::engine::AddDir;
use crate::error::Error;
use crate::event::{Prompt, Source};
use crate::host::{LaunchRequest, SessionRole};
use crate::ids::{InstanceId, MemberId};
use crate::router::attention::{AttentionKind as AK, AttentionOption, NewAttention};
use crate::router::{NewSession, TurnState};
use crate::store::events::{BusinessEvent, EventKind as EK};
use crate::workspace::{git, merge, shared, worktree};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

fn task_required(task: Option<TaskId>) -> Result<TaskId> {
    task.ok_or_else(|| Error::InvalidParams("缺少 task".into()))
}
fn prompt(text: String, source: Source) -> Prompt {
    Prompt {
        source,
        content: vec![crate::event::acp::ContentBlock::from(text)],
    }
}

impl Orchestrator {
    pub(super) fn list_task_rows(
        &self,
        team: Option<TeamId>,
        include_ended: bool,
    ) -> Result<Vec<TaskInfo>> {
        let conn = self.store.conn();
        let ids=conn.prepare("SELECT id FROM tasks WHERE (?1 IS NULL OR team=?1) AND (?2 OR ended_at IS NULL) ORDER BY id DESC")?.query_map(params![team.as_ref().map(|t|t.as_str()),include_ended],|r|r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|n| db::task_on(&conn, &TaskId::from_seq(n)))
            .collect()
    }
    pub(super) fn task_tree(&self, caller: Caller, task: TaskId) -> Result<TaskTree> {
        let info = self.task_info(&task)?;
        Self::authorize_task(&caller, &info)?;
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
        let mut bases = BTreeMap::new();
        for (name, root) in &team.roots {
            let path = crate::paths::expand_tilde(&root.path);
            if git::run(&path, &["rev-parse", "--is-inside-work-tree"])
                .await?
                .success
            {
                bases.insert(name.clone(),json!({"branch":git::current_branch(&path).await?,"commit":git::run_ok(&path,&["rev-parse","HEAD"]).await?.trim()}));
            }
        }
        let title = params
            .title
            .unwrap_or_else(|| text.chars().take(80).collect());
        let now = chrono::Utc::now().to_rfc3339();
        let task = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            tx.execute("INSERT INTO tasks(team,title,prompt,template,driver,state,wait_reason,plan_approval,base_branches,created_at,updated_at,replay_template) VALUES(?,?,?,?,?,'new','queued',?,?,?,?,?)",params![params.team.as_str(),title,text,params.template,name(&driver),approval,serde_json::to_string(&bases)?,now,now,replay_template])?;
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
    pub(super) async fn assign_flow(
        &self,
        caller: Caller,
        p: AssignParams,
    ) -> Result<AssignResult> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        let (aid, created) = self.queue_assignment(&caller, p.clone(), None)?;
        if created {
            if let Some(request) = &p.request {
                self.close_capability_notice(&caller, request, "assigned")?;
            }
            self.schedule().await?;
            self.collab_notice(
                &caller,
                &task,
                format!(
                    "分派 {} 承接 {aid}，请求：{}。{}",
                    p.member,
                    p.request.as_ref().map_or("无", |id| id.as_str()),
                    p.brief
                ),
            )
            .await?;
        }
        Ok(AssignResult {
            state: self.assignment_info(&aid)?.state,
            assignment: aid,
        })
    }

    pub(super) fn queue_assignment(
        &self,
        caller: &Caller,
        mut p: AssignParams,
        replay_basis: Option<Value>,
    ) -> Result<(AssignmentId, bool)> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        Self::authorize_task(caller, &task)?;
        let request = p
            .request
            .as_ref()
            .map(|request| request_on(&self.store.conn(), request))
            .transpose()?;
        if let Some(request) = &request {
            if request.task != task.id {
                return Err(Error::Denied("能力请求不属于此任务".into()));
            }
            if let Some(assignment) = &request.assignment {
                return Ok((assignment.clone(), false));
            }
            if request.state != CapabilityRequestState::Pending || p.continue_of.is_some() {
                return Err(Error::InvalidState(
                    "需要待分派的能力请求和新的执行分派".into(),
                ));
            }
        }
        if !task.state.accepts_assignments() {
            return Err(Error::InvalidState("任务当前不接受分派".into()));
        }
        if p.brief.trim().is_empty() {
            return Err(Error::InvalidParams("分派说明不能为空".into()));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(p.member.as_str())
            .ok_or_else(|| Error::NotFound(format!("成员 {}", p.member)))?;
        let (_, agent) = config.global.agent_for(team, p.member.as_str())?;
        if member.role.is_some() {
            return Err(Error::Denied("记忆管理员由任务结束流程启动".into()));
        }
        let root = p
            .workdir
            .clone()
            .or_else(|| member.workdir.clone())
            .ok_or_else(|| Error::InvalidParams("通用成员必须指定 workdir".into()))?;
        if !member.candidate_workdirs().any(|n| n == root) {
            return Err(Error::Denied("工作目录不在成员范围内".into()));
        }
        if let Some(request) = &request {
            if !member.capabilities.contains(&request.capability) {
                return Err(Error::Denied(format!(
                    "成员 {} 未声明能力 {}",
                    p.member, request.capability
                )));
            }
            if let Some((source, _)) =
                self.checkout_source(&task.id, &request.requester, &request.args)?
                && (source.workdir.as_deref() != Some(root.as_str()) || source.mode != member.mode)
            {
                return Err(Error::Denied("分派工作区与检出结果不一致".into()));
            }
            p.result_format = Some(self.capability_result_schema(&request.id)?);
        }
        p.workdir = Some(root);
        if p.tools.as_ref().is_some_and(|tools| {
            tools.iter().any(|s| {
                !member.tools.contains(s)
                    && (request.is_some()
                        || !team
                            .capabilities
                            .iter()
                            .any(|c| c.allows(member) && c.tool_name() == *s))
            })
        }) {
            return Err(Error::Denied("工具只能收窄".into()));
        }
        let scope = crate::skills::member_scope(agent, member);
        if p.skills
            .as_ref()
            .is_some_and(|skills| skills.iter().any(|s| !scope.names.contains(s)))
        {
            return Err(Error::Denied("预加载技能不在成员范围内".into()));
        }
        if p.max_turns
            .is_some_and(|n| n == 0 || n > config.global.limits.default_assignment_max_turns)
            || p.max_minutes
                .is_some_and(|n| n == 0 || n > config.global.limits.default_assignment_max_minutes)
        {
            return Err(Error::InvalidParams(
                "分派上限必须为正数且不能超过全局上限".into(),
            ));
        }
        if let Some(previous) = &p.continue_of {
            let a = self.assignment_info(previous)?;
            if a.task != task.id
                || a.member != p.member
                || !a.state.can_be_continued()
                || a.merged
                || a.workdir != p.workdir
            {
                return Err(Error::InvalidState(
                    "续接必须是本任务同成员同目录、未合并且已完成或失败的分派".into(),
                ));
            }
        }
        if let Some(review) = &p.review_of {
            if member.mode != Some(WriteMode::Read) {
                return Err(Error::Denied("审查分派必须使用只读成员".into()));
            }
            for a in review {
                let a = self.assignment_info(a)?;
                if a.task != task.id || a.mode != Some(WriteMode::Worktree) {
                    return Err(Error::Denied("只能审查本任务的 worktree 分派".into()));
                }
            }
        }
        let task_seq = id(task.id.as_str(), "t_")?;
        let params_json = serde_json::to_string(&p)?;
        let created = self.mutate_event(
            self.event(caller, &task, None, EK::AssignmentCreated, json!({"params":p,"replay_basis":replay_basis})),
            |tx, event| {
                let current = db::task_on(tx, &task.id)?;
                Self::authorize_task(caller, &current)?;
                if !current.state.accepts_assignments() || replay_basis.is_some() && !current.assignment_replay {
                    return Err(Error::InvalidState("任务当前不接受此分派".into()));
                }
                if let Some(request) = &p.request {
                    let pending: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM capability_requests WHERE id=? AND state='pending' AND (deadline IS NULL OR deadline > ?))",
                        params![id(request.as_str(),"c_")?, chrono::Utc::now().timestamp()], |r| r.get(0),
                    )?;
                    if !pending {
                        return Err(Error::InvalidState("能力请求已分派或超时".into()));
                    }
                }
                let count = tx.query_row("SELECT count(*) FROM assignments WHERE task_id=?", [task_seq], |r| r.get(0))?;
                limits::check_new_assignment(&config.global.limits, &limits::TaskCounters { assignments_total: count, ..Default::default() })?;
                let template: Option<String> = tx.query_row("SELECT template FROM tasks WHERE id=?", [task_seq], |r| r.get(0))?;
                if template.and_then(|name| team.template(&name))
                    .is_some_and(|template| !template.members.is_empty() && !template.members.contains(&p.member.0))
                {
                    return Err(Error::Denied("成员不在任务模板范围内".into()));
                }
                if let Some(prev) = &p.continue_of {
                    let occupied: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM assignments WHERE continue_of=?)",
                        [id(prev.as_str(), "a_")?], |r| r.get(0))?;
                    if occupied {
                        return Err(Error::InvalidState("此分派已经被续接，请续接最新分派".into()));
                    }
                }
                tx.execute(
                    "INSERT INTO assignments(task_id,member,continue_of,created_by,state,params,workdir,mode,created_at) VALUES(?,?,?,?,'queued',?,?,?,?)",
                    params![task_seq, p.member.as_str(), p.continue_of.as_ref().map(|a| id(a.as_str(),"a_")).transpose()?,
                        db::actor(caller).as_str(), params_json, p.workdir, member.mode.map(|mode| name(&mode)), chrono::Utc::now().to_rfc3339()],
                )?;
                let seq = tx.last_insert_rowid();
                if let Some(request) = &p.request {
                    tx.execute("UPDATE capability_requests SET assignment_id=?,state='assigned',replay_basis=? WHERE id=?",
                        params![seq, replay_basis.as_ref().map(Value::to_string), id(request.as_str(), "c_")?])?;
                }
                let assignment = AssignmentId::from_seq(seq);
                event.assignment = Some(assignment.clone());
                Ok(assignment)
            },
        );
        match (created, &p.request) {
            (Err(Error::InvalidState(message)), Some(request)) => {
                let info = request_on(&self.store.conn(), request)?;
                match info.assignment {
                    Some(assignment) => Ok((assignment, false)),
                    None => Err(Error::InvalidState(message)),
                }
            }
            (result, _) => result.map(|assignment| (assignment, true)),
        }
    }
    pub(super) async fn schedule_flow(&self) -> Result<()> {
        if self.router.is_stopping() {
            return Ok(());
        }
        let _schedule = self.scheduling.lock().await;
        let _launch = self.launching.lock().await;
        if self.router.is_stopping() {
            return Ok(());
        }
        let config = self.config.current();
        let mut tasks = self.list_task_rows(None, false)?;
        tasks.reverse();
        for task in &tasks {
            if task.state != TS::New {
                continue;
            }
            let Ok(team) = config.team(&task.team) else {
                continue;
            };
            let active = self
                .list_task_rows(Some(task.team.clone()), false)?
                .into_iter()
                .filter(|t| t.state != TS::New)
                .count();
            if active >= team.superagent.max_concurrent_tasks as usize {
                continue;
            }
            if task.driver.has_superagent() {
                if self.host.running_count() >= config.global.limits.max_agents_total as usize {
                    continue;
                }
                if self.member_breaker(&task.team, "superagent")?.is_some() {
                    continue;
                }
                if let Err(error) = self.start_superagent(task).await {
                    self.member_failed(task, "superagent", &error.to_string(), true)?;
                    self.change_task(
                        &Caller::System,
                        task,
                        TE::StartupFailed,
                        Some(&error.to_string()),
                    )?;
                    self.task_attention(
                        task,
                        AK::TaskWaiting,
                        "启动失败",
                        json!({"error":error.to_string()}),
                        &[("recover", "恢复"), ("cancel", "取消")],
                    )?;
                    continue;
                }
                let next = self.change_task(&Caller::System, task, TE::SuperagentReady, None)?;
                if !task.plan_approval {
                    self.change_task(&Caller::System, &next, TE::PlanNotRequired, None)?;
                }
                self.prompt_superagent(&task.id).await?;
            } else {
                self.change_task(&Caller::System, task, TE::StartedByMe, None)?;
            }
        }
        for old in tasks {
            let task = self.task_info(&old.id)?;
            self.reconcile_capabilities(&task).await?;
            if !task.state.accepts_assignments() {
                continue;
            }
            for a in self.task_assignments(&task.id)? {
                if a.state != AS::Queued {
                    continue;
                }
                if let Some(reason) = self.member_breaker(&task.team, a.member.as_str())? {
                    self.queue_reason(&a, &format!("成员熔断:{reason}"))?;
                    continue;
                }
                if let Err(error) = self.start_assignment(&task, &a).await {
                    self.member_failed(&task, a.member.as_str(), &error.to_string(), true)?;
                    let current = self.assignment_info(&a.id)?;
                    if current.state == AS::Queued {
                        self.change_assignment(
                            &Caller::System,
                            &current,
                            AE::StartFailed,
                            Some(&error.to_string()),
                        )?;
                    } else if !current.state.is_terminal() {
                        self.change_assignment(
                            &Caller::System,
                            &current,
                            AE::Interrupted,
                            Some(&error.to_string()),
                        )?;
                    }
                    self.release_lease(&current)?;
                    self.task_attention(
                        &task,
                        AK::AssignmentEnded,
                        "分派启动失败",
                        json!({"assignment":a.id,"error":error.to_string()}),
                        &[("ack", "已读")],
                    )?;
                }
            }
        }
        Ok(())
    }
    async fn start_superagent(&self, task: &TaskInfo) -> Result<SessionId> {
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
        let rules = self.team_rules(team)?;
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
            .host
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
                system_prompt: prompts::superagent_system_prompt(team, &rules),
                extra_deny_tools: vec![],
                mcp_servers: Default::default(),
                skills: crate::skills::session_skills(
                    &config.global.skills,
                    &crate::skills::superagent_scope(&config.global, team),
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
    async fn prompt_superagent(&self, task: &TaskId) -> Result<()> {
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
                crate::skills::superagent_preload(&config.global, team),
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
    pub(super) async fn load_skills(
        &self,
        team: &TeamId,
        task: Option<&TaskId>,
        assignment: Option<&AssignmentId>,
        names: Vec<String>,
    ) -> Result<Vec<crate::skills::LoadedSkill>> {
        let loaded = crate::skills::preload(&self.config.current().global.skills, &names).await?;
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
    pub(super) fn team_rules(&self, team: &crate::config::TeamConfig) -> Result<String> {
        team.rules_file
            .as_ref()
            .map(|path| {
                std::fs::read_to_string(self.dirs.config.join(crate::paths::expand_tilde(path)))
                    .map_err(Error::from)
            })
            .transpose()
            .map(Option::unwrap_or_default)
    }
    fn queue_reason(&self, a: &AssignmentInfo, reason: &str) -> Result<()> {
        self.store.conn().execute(
            "UPDATE assignments SET wait_reason=? WHERE id=? AND state='queued'",
            params![reason, id(a.id.as_str(), "a_")?],
        )?;
        Ok(())
    }
    pub(super) fn assignment_cwd(&self, a: &AssignmentInfo) -> Result<PathBuf> {
        let session = a
            .session
            .as_ref()
            .ok_or_else(|| Error::InvalidState("分派还没有会话".into()))?;
        let path: String = self.store.conn().query_row(
            "SELECT cwd FROM sessions WHERE id=?",
            [id(session.as_str(), "s_")?],
            |r| r.get(0),
        )?;
        Ok(path.into())
    }
    fn base(&self, task: &TaskInfo, root: &str) -> Result<(String, String)> {
        let value: String = self.store.conn().query_row(
            "SELECT base_branches FROM tasks WHERE id=?",
            [id(task.id.as_str(), "t_")?],
            |r| r.get(0),
        )?;
        let value: Value = serde_json::from_str(&value)?;
        let branch = value[root]["branch"]
            .as_str()
            .ok_or_else(|| Error::InvalidState("任务没有此路径的 Git 基准".into()))?;
        let commit = value[root]["commit"]
            .as_str()
            .ok_or_else(|| Error::InvalidState("缺少基准提交".into()))?;
        Ok((branch.into(), commit.into()))
    }
    async fn start_assignment(&self, task: &TaskInfo, a: &AssignmentInfo) -> Result<()> {
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(a.member.as_str())
            .ok_or_else(|| Error::Config("成员已从配置删除".into()))?;
        let p = self.assignment_params(&a.id)?;
        let active = self
            .task_assignments(&task.id)?
            .into_iter()
            .filter(uses_worker)
            .count();
        if active >= team.superagent.max_workers as usize {
            return self.queue_reason(a, "等待任务内的并发名额");
        }
        let previous = p
            .continue_of
            .as_ref()
            .map(|id| self.assignment_info(id))
            .transpose()?;
        let mut reuse = previous
            .as_ref()
            .and_then(|a| a.session.as_ref())
            .filter(|s| self.host.is_running(s))
            .cloned();
        if let Some(session) = reuse.clone() {
            let previous_params = previous
                .as_ref()
                .map(|a| self.assignment_params(&a.id))
                .transpose()?;
            let changed = previous_params
                .is_some_and(|old| old.tools != p.tools || old.review_of != p.review_of);
            if self.host.needs_restart(&session)?
                || changed && !self.host.capabilities(&session)?.live_tool_update
            {
                if self.router.turn_state(&session) != TurnState::Idle {
                    return self.queue_reason(a, "等待原会话结束以应用新配置");
                }
                self.host.stop(&session).await?;
                reuse = None;
            }
        }
        let mut instances = self.host.instances();
        if reuse.is_none() {
            // 终态实例没有活动轮次时才能释放,避免 report 应答尚未返回就结束进程。
            for i in instances.clone() {
                if i.team == task.team
                    && i.instance.member == a.member
                    && self.router.turn_state(&i.session) == TurnState::Idle
                {
                    let busy:bool=self.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM assignments WHERE session_id=? AND state IN ('queued','running','waiting','blocked'))",[id(i.session.as_str(),"s_")?],|r|r.get(0))?;
                    if !busy {
                        self.host.stop(&i.session).await?;
                        self.router.close_session(&i.session)?;
                    }
                }
            }
            instances = self.host.instances();
            if instances.len() >= config.global.limits.max_agents_total as usize {
                return self.queue_reason(a, "等待进程名额");
            }
        }
        let index = if let Some(previous) = previous.as_ref().or(a.session.as_ref().map(|_| a)) {
            let n: u32 = self.store.conn().query_row(
                "SELECT instance FROM assignments WHERE id=?",
                [id(previous.id.as_str(), "a_")?],
                |r| r.get(0),
            )?;
            if instances.iter().any(|i| {
                i.team == task.team
                    && i.instance.member == a.member
                    && i.instance.index == n
                    && Some(&i.session) != reuse.as_ref()
            }) {
                return self.queue_reason(a, "等待续接的原实例");
            }
            n
        } else {
            match (1..=member.max_instances).find(|n| {
                !instances.iter().any(|i| {
                    i.team == task.team && i.instance.member == a.member && i.instance.index == *n
                })
            }) {
                Some(n) => n,
                None => return self.queue_reason(a, "等待该成员的空闲实例"),
            }
        };
        if let Some(session) = &reuse
            && self.router.turn_state(session) != TurnState::Idle
        {
            return self.queue_reason(a, "等待原会话本轮结束");
        }
        let instance = InstanceId {
            member: a.member.clone(),
            index,
        };
        let root_name = p
            .workdir
            .as_deref()
            .ok_or_else(|| Error::InvalidParams("缺少工作目录".into()))?;
        let root = team
            .roots
            .get(root_name)
            .ok_or_else(|| Error::Config("工作目录已删除".into()))?;
        let source = crate::paths::expand_tilde(&root.path);
        let rules = self.team_rules(team)?;
        let (_, agent) = config.global.agent_for(team, a.member.as_str())?;
        let request = p
            .request
            .as_ref()
            .map(|request| request_on(&self.store.conn(), request))
            .transpose()?;
        let prepared = request
            .as_ref()
            .map(|request| self.checkout_source(&request.task, &request.requester, &request.args))
            .transpose()?
            .flatten();
        let mut branch = None;
        let cwd = if member.mode == Some(WriteMode::Worktree)
            && let Some((prepared, _)) = &prepared
        {
            let path = self.assignment_cwd(prepared)?;
            if !self.acquire_lease(task, a, &path)? {
                return self.queue_reason(a, "等待已检出工作区的租约");
            }
            path
        } else {
            match member.mode.unwrap_or(WriteMode::Read) {
                WriteMode::Read => source.clone(),
                WriteMode::Worktree => {
                    if root.max_access != Access::Write {
                        return Err(Error::Denied("工作目录不可写".into()));
                    }
                    let (_, base) = self.base(task, root_name)?;
                    let path = if let Some(request) = &request {
                        self.dirs
                            .task(&task.team, &task.id)
                            .join("worktrees")
                            .join(request.id.as_str())
                    } else {
                        self.dirs.worktree(&task.team, &task.id, &instance)
                    };
                    if request.is_none() {
                        branch = Some(
                            previous
                                .as_ref()
                                .and_then(|a| a.branch.clone())
                                .or_else(|| a.branch.clone())
                                .unwrap_or_else(|| {
                                    crate::paths::branch_name(&task.team, &task.id, &instance)
                                }),
                        );
                    }
                    let intent = self.intent("worktree_add", json!({"task":task.id,"assignment":a.id,"path":path,"branch":branch,"repo":source,"base":base}))?;
                    if let Some(branch) = &branch {
                        worktree::ensure(
                            &worktree::Worktree {
                                repo: source.clone(),
                                path: path.clone(),
                                branch: branch.clone(),
                                base,
                            },
                            Some(&rules),
                        )
                        .await?;
                    } else {
                        worktree::ensure_detached(&source, &path, &base, Some(&rules)).await?;
                    }
                    self.intent_done(intent)?;
                    path
                }
                WriteMode::Direct => {
                    if root.direct_write != crate::config::DirectWrite::Exclusive
                        || root.max_access != Access::Write
                    {
                        return Err(Error::Denied("路径未开启直接写入".into()));
                    }
                    let path = std::fs::canonicalize(&source)?;
                    if root.require_clean && !git::is_clean(&path).await? {
                        return self.queue_reason(a, "等待源码工作区干净");
                    }
                    if !self.acquire_lease(task, a, &path)? {
                        return self.queue_reason(a, "等待写入权,目录已被其他分派占用");
                    }
                    let checkpoint = crate::workspace::direct::checkpoint(
                        &path,
                        &self.dirs.data.join("tmp/checkpoints"),
                    )
                    .await?;
                    self.store.conn().execute(
                        "UPDATE assignments SET checkpoint_start=? WHERE id=?",
                        params![checkpoint, id(a.id.as_str(), "a_")?],
                    )?;
                    path
                }
            }
        };
        if let Some(request) = &request {
            self.verify_checkout_dependency(request, &cwd).await?;
        }
        let mut skill_names = crate::skills::member_preload(agent, member);
        for name in p.skills.iter().flatten() {
            if !skill_names.contains(name) {
                skill_names.push(name.clone());
            }
        }
        let loaded_skills = self
            .load_skills(&task.team, Some(&task.id), Some(&a.id), skill_names)
            .await?;
        let memory = self.memory.injection(&task.team).await?;
        let mut dirs = vec![AddDir {
            path: self.dirs.task(&task.team, &task.id),
            writable: true,
        }];
        for skill in &loaded_skills {
            dirs.push(AddDir {
                path: skill.path.clone(),
                writable: false,
            });
        }
        for r in &member.read {
            let root = team
                .roots
                .get(r)
                .ok_or_else(|| Error::Config(format!("未登记目录 {r}")))?;
            dirs.push(AddDir {
                path: crate::paths::expand_tilde(&root.path),
                writable: false,
            });
        }
        if let Some(review) = &p.review_of {
            for other in review {
                dirs.push(AddDir {
                    path: self.assignment_cwd(&self.assignment_info(other)?)?,
                    writable: false,
                });
            }
        }
        let session = match reuse {
            Some(s) => s,
            None => {
                self.router
                    .create_session(NewSession {
                        team: task.team.clone(),
                        instance: instance.clone(),
                        role: SessionRole::Member,
                        task: Some(task.id.clone()),
                        engine: agent.engine.clone(),
                        cwd: cwd.clone(),
                        title: Some(p.brief.chars().take(80).collect()),
                    })?
                    .id
            }
        };
        // 先绑定,host 在启动时据此收窄工具表;状态在进程准备完成后再迁移。
        self.store.conn().execute(
            "UPDATE assignments SET instance=?,session_id=?,branch=? WHERE id=? AND state='queued'",
            params![
                index,
                id(session.as_str(), "s_")?,
                branch,
                id(a.id.as_str(), "a_")?
            ],
        )?;
        if !self.host.is_running(&session) {
            let old_session = previous
                .as_ref()
                .and_then(|a| a.session.as_ref())
                .or(a.session.as_ref());
            let resume = self
                .host
                .resume_candidate(&task.team, a.member.as_str(), old_session, &session)
                .await?;
            let intent = self.intent(
                "launch",
                json!({"task":task.id,"assignment":a.id,"session":session}),
            )?;
            self.host
                .launch(LaunchRequest {
                    session: session.clone(),
                    team: task.team.clone(),
                    instance,
                    role: SessionRole::Member,
                    task: Some(task.id.clone()),
                    cwd,
                    add_dirs: dirs,
                    system_prompt: prompts::member_system_prompt(
                        team,
                        member,
                        member
                            .description
                            .as_deref()
                            .or(agent.description.as_deref())
                            .unwrap_or_default(),
                        &rules,
                    ),
                    extra_deny_tools: vec![],
                    mcp_servers: Default::default(),
                    skills: crate::skills::session_skills(
                        &config.global.skills,
                        &crate::skills::member_scope(agent, member),
                    )?,
                    max_turns: Some(
                        limits::effective_assignment_limits(
                            &config.global.limits,
                            p.max_turns,
                            p.max_minutes,
                        )
                        .0,
                    ),
                    resume,
                })
                .await?;
            self.intent_done(intent)?;
        } else {
            self.host.refresh_tools(&session).await?;
        }
        self.change_assignment(&Caller::System, a, AE::Started, None)?;
        self.store.conn().execute(
            "UPDATE assignments SET started_at=? WHERE id=?",
            params![chrono::Utc::now().to_rfc3339(), id(a.id.as_str(), "a_")?],
        )?;
        let previous_result = previous
            .and_then(|a| a.report)
            .map(|r| serde_json::to_string(&r))
            .transpose()?;
        let mut text = prompts::assignment_first_prompt(&prompts::FirstPrompt {
            task_id: task.id.as_str(),
            task_dir: &self.dirs.task(&task.team, &task.id).to_string_lossy(),
            plan_path: &self.dirs.task_plan(&task.team, &task.id).to_string_lossy(),
            params: &p,
            skills: &loaded_skills,
            memory: &memory,
            previous_result: previous_result.as_deref(),
        });
        if let Some(request) = &request {
            text.push_str(&format!(
                "\n能力请求 {}（{}）的参数：{}。执行后用 report 回报结构化结果。",
                request.id, request.capability, request.args
            ));
        }
        if a.session.is_some() {
            text.push_str(&format!(
                "\n{}",
                prompts::recovery_notice(
                    &chrono::Utc::now().to_rfc3339(),
                    a.ended_at.as_deref().unwrap_or("上次运行")
                )
            ));
        }
        let intent = self.intent(
            "prompt",
            json!({"task":task.id,"assignment":a.id,"session":session}),
        )?;
        self.router
            .prompt(&session, prompt(text, Source::System))
            .await?;
        self.intent_done(intent)?;
        Ok(())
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
                })
                .collect(),
        })
    }
    pub(super) async fn collab_notice(
        &self,
        caller: &Caller,
        task: &TaskInfo,
        description: String,
    ) -> Result<()> {
        if task.driver == Driver::Collab && matches!(caller, Caller::Me { .. }) {
            self.wake_driver(task, wake::Wake::MyAction { description })
                .await?;
        }
        Ok(())
    }
    pub(super) async fn wake_driver(&self, task: &TaskInfo, wake: wake::Wake) -> Result<()> {
        let task = self.task_info(&task.id)?;
        if task.state.is_terminal() {
            return Ok(());
        }
        if task.driver.has_superagent()
            && let Some(session) = &task.superagent_session
            && self.host.is_running(session)
        {
            self.runtime
                .lock()
                .expect("编排锁损坏")
                .wake_queues
                .entry(session.clone())
                .or_default()
                .push(wake);
            self.flush_wakes(session).await?;
        } else {
            let (kind, data) = match &wake {
                wake::Wake::AssignmentBlocked { assignment, .. } => {
                    (AK::Question, json!({"assignment":assignment}))
                }
                wake::Wake::AssignmentEnded { assignment, .. } => {
                    (AK::AssignmentEnded, json!({"assignment":assignment}))
                }
                _ => (AK::TaskWaiting, json!({})),
            };
            self.task_attention(
                &task,
                kind,
                &wake.render(),
                data,
                if kind == AK::Question {
                    &[]
                } else {
                    &[("ack", "已读")]
                },
            )?;
        }
        Ok(())
    }
    pub(super) async fn flush_wakes(&self, session: &SessionId) -> Result<()> {
        if self.router.turn_state(session) != TurnState::Idle {
            return Ok(());
        }
        let wakes = self
            .runtime
            .lock()
            .expect("编排锁损坏")
            .wake_queues
            .remove(session)
            .unwrap_or_default();
        if wakes.is_empty() {
            return Ok(());
        }
        let info = self.router.get_session(session)?;
        if let Some(task_id) = &info.task {
            let task = self.task_info(task_id)?;
            self.check_plan_integrity(&task)?;
            if task.state.is_terminal()
                || info.role == SessionRole::Superagent && !task.driver.has_superagent()
            {
                return Ok(());
            }
            if info.role == SessionRole::Superagent {
                let limit = self.config.current().global.limits.default_task_max_wakeups;
                if task.wakeups >= limit {
                    if task.state == TS::Running {
                        self.change_task(
                            &Caller::System,
                            &task,
                            TE::Suspended,
                            Some("唤醒次数已达上限"),
                        )?;
                    }
                    self.task_attention(
                        &task,
                        AK::TaskWaiting,
                        "唤醒次数已达上限",
                        json!({"undelivered":wake::merge(&wakes)}),
                        &[("recover", "恢复"), ("cancel", "取消")],
                    )?;
                    return Ok(());
                }
                self.mutate(
                    self.event(
                        &Caller::System,
                        &task,
                        None,
                        EK::WakeDelivered,
                        json!({"text":wake::merge(&wakes)}),
                    ),
                    |tx| {
                        tx.execute(
                            "UPDATE tasks SET wakeups=wakeups+1 WHERE id=?",
                            [id(task.id.as_str(), "t_")?],
                        )?;
                        Ok(())
                    },
                )?;
            }
        }
        self.router
            .prompt(session, prompt(wake::merge(&wakes), Source::System))
            .await
    }
    pub(super) async fn cancel_assignment_flow(
        &self,
        caller: Caller,
        aid: AssignmentId,
    ) -> Result<AssignmentInfo> {
        let a = self.assignment_info(&aid)?;
        let task = self.task_info(&a.task)?;
        Self::authorize_task(&caller, &task)?;
        self.require_assignment_control(&caller, &a)?;
        let next = self.stop_assignment(&caller, &a).await?;
        self.collab_notice(&caller, &task, format!("取消了分派 {aid}"))
            .await?;
        self.schedule().await?;
        Ok(next)
    }

    pub(super) fn require_assignment_control(
        &self,
        caller: &Caller,
        a: &AssignmentInfo,
    ) -> Result<()> {
        if matches!(caller, Caller::Superagent { .. })
            && let Some(session) = &a.session
            && self.router.get_session(session)?.taken_over
        {
            return Err(Error::Denied("会话已由我接管".into()));
        }
        Ok(())
    }

    pub(super) async fn stop_assignment(
        &self,
        caller: &Caller,
        a: &AssignmentInfo,
    ) -> Result<AssignmentInfo> {
        let next = self.change_assignment(caller, a, AE::Cancelled, None)?;
        if let Some(session) = &a.session {
            self.cancel_commands(session).await?;
            if self.host.is_running(session) {
                self.router.cancel(session).await?;
            }
        }
        self.release_lease(a)?;
        Ok(next)
    }
    pub(super) async fn end_task_flow(
        &self,
        caller: Caller,
        task: TaskId,
        action: TE,
        summary: String,
    ) -> Result<TaskInfo> {
        let task = self.task_info(&task)?;
        Self::authorize_task(&caller, &task)?;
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
        let config = self.config.current();
        let curators = config
            .team(&task.team)?
            .members
            .iter()
            .filter(|m| m.role == Some(crate::config::MemberRole::MemoryCurator))
            .map(|m| m.id.clone())
            .collect::<Vec<_>>();
        self.mutate(self.event(&caller,&task,None,EK::TaskStateChanged,json!({"state":next,"summary":summary})),|tx|{
            if tx.execute("UPDATE tasks SET state=?,summary=?,ended_at=?,updated_at=? WHERE id=? AND state=?",params![name(&next),summary,chrono::Utc::now().to_rfc3339(),chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?,name(&task.state)])?!=1 {return Err(Error::InvalidState("任务状态已变化".into()));}
            for a in &assignments { if !a.state.is_terminal() {
                tx.execute("UPDATE assignments SET state='cancelled',ended_at=? WHERE id=?",params![chrono::Utc::now().to_rfc3339(),id(a.id.as_str(),"a_")?])?;
                tx.execute("DELETE FROM leases WHERE assignment_id=?",[id(a.id.as_str(),"a_")?])?;
                Store::append_event_on(tx,&self.event(&caller,&task,Some(a.id.clone()),EK::AssignmentStateChanged,json!({"state":"cancelled"})))?;
            }}
            if action == TE::Cancelled {
                tx.execute("UPDATE capability_requests SET state='cancelled',reason='任务已取消' WHERE task_id=? AND state='pending'",[id(task.id.as_str(),"t_")?])?;
            }
            for member in &curators {tx.execute("INSERT OR IGNORE INTO curator_runs(task_id,member) VALUES(?,?)",params![id(task.id.as_str(),"t_")?,member])?;}
            Ok(())
        })?;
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
    ) -> Result<()> {
        let a = self.assignment_info(&p.assignment)?;
        let task = self.task_info(&a.task)?;
        Self::authorize_task(&caller, &task)?;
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
        if let Some(item) = pending {
            let by = if matches!(caller, Caller::Superagent { .. }) {
                "superagent"
            } else {
                "local"
            };
            let mut runtime = self.runtime.lock().expect("编排锁损坏");
            self.router.attention.resolve(
                &item.id,
                by,
                Answer {
                    option: None,
                    text: Some(p.content.clone()),
                    updated_input: None,
                },
            )?;
            if let Some((_, responder)) = runtime.pending_questions.remove(&item.id) {
                let _ = responder.send(p.content.clone());
                self.router.set_turn(session, TurnState::Running)?;
            }
        } else {
            let source = if matches!(caller, Caller::Superagent { .. }) {
                Source::Superagent
            } else {
                Source::Me
            };
            self.router
                .prompt(session, prompt(p.content.clone(), source))
                .await?;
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
                json!({"content":p.content}),
            ),
            |_| Ok(()),
        )?;
        self.collab_notice(
            &caller,
            &task,
            format!("向 {} 发送消息:{}", a.member, p.content),
        )
        .await
    }
    pub(super) async fn report_flow(&self, caller: Caller, report: ReportParams) -> Result<()> {
        let (session, task_id, aid) = match &caller {
            Caller::Member {
                session,
                task,
                assignment,
            } => (session, task, assignment),
            _ => return Err(Error::Denied("只有成员可以 report".into())),
        };
        let a = self.assignment_info(aid)?;
        let task = self.task_info(task_id)?;
        if a.task != *task_id
            || a.session.as_ref() != Some(session)
            || a.state != AS::Running
            || task.state.is_terminal()
        {
            return Err(Error::InvalidState("分派不是此成员当前运行中的工作".into()));
        }
        let task_dir = self.dirs.task(&task.team, &task.id);
        for artifact in &report.artifacts {
            let path = PathBuf::from(artifact);
            let path = if path.is_absolute() {
                path
            } else {
                task_dir.join(path)
            };
            shared::validate_artifact(&task_dir, a.member.as_str(), &path)?;
            let canonical = std::fs::canonicalize(&path)?;
            if canonical.parent() != Some(std::fs::canonicalize(&task_dir)?.as_path())
                || !canonical.is_file()
            {
                return Err(Error::Denied("产出文件必须是任务目录中的普通文件".into()));
            }
        }
        let next = match report.status {
            ReportStatus::Progress => a.state,
            ReportStatus::Blocked => assignment::transition(a.state, AE::BlockedOn)?,
            ReportStatus::Done => assignment::transition(a.state, AE::ReportedDone)?,
            ReportStatus::Failed => assignment::transition(a.state, AE::ReportedFailed)?,
        };
        if next.is_terminal() && a.tool_requests.iter().any(|r| !r.state.is_terminal()) {
            return Err(Error::InvalidState(
                "还有未完成的命令工具,请等待结果后上报".into(),
            ));
        }
        if next.is_terminal() && self.has_open_capability(&a.id)? {
            return Err(Error::InvalidState("还有未完成的能力请求".into()));
        }
        if report.status == ReportStatus::Done
            && let Some(request) = &a.request
        {
            let request = request_on(&self.store.conn(), request)?;
            self.verify_capability_result(&a, &request, &report.result)
                .await?;
        }
        let checkpoint = if next.is_terminal() && a.mode == Some(WriteMode::Direct) {
            crate::workspace::direct::checkpoint(
                &self.assignment_cwd(&a)?,
                &self.dirs.data.join("tmp/checkpoints"),
            )
            .await?
        } else {
            None
        };
        let mut commit = None;
        let mut commit_intent = None;
        if next.is_terminal() && a.mode == Some(WriteMode::Worktree) && a.request.is_none() {
            let intent=self.intent("auto_commit",json!({"task":task.id,"assignment":aid,"cwd":self.assignment_cwd(&a)?,"message":report.summary,"report":report,"state":next}))?;
            commit_intent = Some(intent);
            commit = worktree::auto_commit(&self.assignment_cwd(&a)?, &report.summary).await?;
        }
        self.mutate(self.event(&caller,&task,Some(a.id.clone()),EK::AssignmentReported,json!({"report":report,"state":next,"commit":commit})),|tx|{
            if tx.execute("UPDATE assignments SET report=?,state=?,commit_sha=COALESCE(?,commit_sha),ended_at=CASE WHEN ? THEN ? ELSE ended_at END WHERE id=? AND state='running' AND NOT EXISTS(SELECT 1 FROM capability_requests WHERE assignment_id=assignments.id AND state<>'assigned')",params![serde_json::to_string(&report)?,name(&next),commit,next.is_terminal(),chrono::Utc::now().to_rfc3339(),id(aid.as_str(),"a_")?])?!=1{return Err(Error::InvalidState("分派在上报期间已结束".into()));}
            if let Some(intent) = commit_intent { tx.execute("DELETE FROM intents WHERE id=?", [intent])?; }
            Ok(())
        })?;
        if next.is_terminal() {
            self.store.conn().execute(
                "UPDATE assignments SET checkpoint_end=? WHERE id=?",
                params![checkpoint, id(aid.as_str(), "a_")?],
            )?;
            self.release_lease(&a)?;
        }
        match report.status {
            ReportStatus::Progress => {}
            ReportStatus::Blocked => {
                self.wake_driver(
                    &task,
                    wake::Wake::AssignmentBlocked {
                        assignment: a.id,
                        member: a.member.0,
                        question: report
                            .result
                            .get("question")
                            .and_then(Value::as_str)
                            .unwrap_or(&report.summary)
                            .into(),
                    },
                )
                .await?
            }
            _ if a.request.is_none() => {
                self.wake_driver(
                    &task,
                    wake::Wake::AssignmentEnded {
                        assignment: a.id,
                        member: a.member.0,
                        state: name(&next),
                        summary: report.summary,
                    },
                )
                .await?
            }
            _ => {}
        }
        // 当前轮次结束后调度,保留工具应答的传输机会。
        Ok(())
    }
    pub(super) fn member_team_info(&self, caller: Caller) -> Result<TeamInfo> {
        let Caller::Member {
            task,
            assignment,
            session,
        } = caller
        else {
            return Err(Error::Denied("只有成员可用 team_info".into()));
        };
        let task = self.task_info(&task)?;
        let a = self.assignment_info(&assignment)?;
        if a.task != task.id || a.session.as_ref() != Some(&session) {
            return Err(Error::Denied("成员身份与分派不一致".into()));
        }
        let p = self.assignment_params(&assignment)?;
        let config = self.config.current();
        let team = config.team(&task.team)?;
        Ok(TeamInfo {
            team: task.team.clone(),
            rules: self.team_rules(team)?,
            task: task.id.clone(),
            task_dir: self
                .dirs
                .task(&task.team, &task.id)
                .to_string_lossy()
                .into_owned(),
            plan_path: self
                .dirs
                .task_plan(&task.team, &task.id)
                .to_string_lossy()
                .into_owned(),
            assignment,
            brief: p.brief,
            done_criteria: p.done_criteria,
            result_format: p.result_format,
            capability_requests: team
                .member(a.member.as_str())
                .filter(|_| p.request.is_none())
                .map(|member| {
                    team.capabilities
                        .iter()
                        .filter(|c| c.allows(member))
                        .map(|c| c.tool_name())
                        .filter(|name| p.tools.as_ref().is_none_or(|tools| tools.contains(name)))
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
    pub(super) async fn write_plan_flow(&self, caller: Caller, p: SharedWriteParams) -> Result<()> {
        let task = self.task_info(&task_required(p.task)?)?;
        Self::authorize_task(&caller, &task)?;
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
        let task = self.task_info(&task)?;
        if task.state.is_terminal() {
            return Err(Error::InvalidState("任务已结束".into()));
        }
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
                tx.execute(
                    "UPDATE tasks SET driver=?,updated_at=? WHERE id=?",
                    params![
                        name(&driver),
                        chrono::Utc::now().to_rfc3339(),
                        id(task.id.as_str(), "t_")?
                    ],
                )?;
                Ok(())
            },
        )?;
        if driver.has_superagent() && task.state != TS::New {
            let _launch = self.launching.lock().await;
            if task
                .superagent_session
                .as_ref()
                .is_none_or(|s| !self.host.is_running(s))
                && self.host.running_count()
                    >= self.config.current().global.limits.max_agents_total as usize
            {
                return Err(Error::LimitExceeded("没有 superagent 进程名额".into()));
            }
            self.start_superagent(&task).await?;
            self.prompt_superagent(&task.id).await?;
        }
        self.schedule().await?;
        self.task_info(&task.id)
    }
    pub(super) async fn ask_me_flow(&self, caller: Caller, p: AskMeParams) -> Result<AttentionId> {
        let task = self.task_info(&task_required(p.task)?)?;
        Self::authorize_task(&caller, &task)?;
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
        Self::authorize_task(&caller, &task)?;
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
    pub(super) fn assignment_transcript(
        &self,
        caller: Caller,
        p: ReadTranscriptParams,
    ) -> Result<HistoryPage> {
        let a = self.assignment_info(&p.assignment)?;
        Self::authorize_task(&caller, &self.task_info(&a.task)?)?;
        let session = a
            .session
            .ok_or_else(|| Error::InvalidState("分派还没有会话".into()))?;
        let limit = p.limit.unwrap_or(p.tail.unwrap_or(20)).clamp(1, 100);
        if let Some(after) = p.after {
            let mut entries = self.router.events_after(&session, after)?;
            entries.truncate(limit as usize);
            return Ok(HistoryPage {
                entries,
                before: None,
            });
        }
        self.router.history(&session, None, limit as usize)
    }
    pub(super) async fn assignment_diff(
        &self,
        caller: Caller,
        aid: AssignmentId,
    ) -> Result<String> {
        let a = self.assignment_info(&aid)?;
        let task = self.task_info(&a.task)?;
        if let Caller::Member {
            task: own,
            assignment,
            ..
        } = &caller
        {
            let p = self.assignment_params(assignment)?;
            if own != &a.task || !p.review_of.as_ref().is_some_and(|ids| ids.contains(&a.id)) {
                return Err(Error::Denied("成员只能读取 review_of 的 diff".into()));
            }
        } else {
            Self::authorize_task(&caller, &task)?;
        }
        if a.mode == Some(WriteMode::Direct) {
            let (start, end): (Option<String>, Option<String>) = self.store.conn().query_row(
                "SELECT checkpoint_start,checkpoint_end FROM assignments WHERE id=?",
                [id(a.id.as_str(), "a_")?],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let cwd = self.assignment_cwd(&a)?;
            let end = match end {
                Some(end) => Some(end),
                None => {
                    crate::workspace::direct::checkpoint(
                        &cwd,
                        &self.dirs.data.join("tmp/checkpoints"),
                    )
                    .await?
                }
            };
            return match (start, end) {
                (Some(start), Some(end)) => {
                    crate::workspace::direct::diff(&cwd, &start, &end).await
                }
                _ => Err(Error::InvalidState("非 Git 目录没有检查点 diff".into())),
            };
        }
        if a.mode != Some(WriteMode::Worktree) {
            return Err(Error::InvalidState("只读分派没有写入 diff".into()));
        }
        let (_, base) = self.base(
            &task,
            a.workdir
                .as_deref()
                .ok_or_else(|| Error::InvalidState("缺少目录".into()))?,
        )?;
        let cwd = self.assignment_cwd(&a)?;
        worktree::diff(&worktree::Worktree {
            repo: cwd.clone(),
            path: cwd,
            base,
            branch: a
                .branch
                .ok_or_else(|| Error::InvalidState("缺少分支".into()))?,
        })
        .await
    }
    pub(super) async fn merge_flow(&self, caller: Caller, p: MergeParams) -> Result<()> {
        let task = self.task_info(&task_required(p.task)?)?;
        Self::authorize_task(&caller, &task)?;
        if task.state != TS::Running || p.assignments.is_empty() {
            return Err(Error::InvalidState(
                "仅运行中的任务可以合并非空分派列表".into(),
            ));
        }
        self.validate_merge(&task, &p.assignments)?;
        if matches!(caller, Caller::Superagent { .. }) {
            self.task_attention(
                &task,
                AK::MergeConfirm,
                "确认合并分派",
                json!({"assignments":p.assignments}),
                &[("merge", "合并"), ("reject", "拒绝")],
            )?;
            self.change_task(&caller, &task, TE::Suspended, Some("等待合并确认"))?;
            Ok(())
        } else {
            self.run_merge(&task.id, &p.assignments).await
        }
    }
    fn validate_merge(&self, task: &TaskInfo, assignments: &[AssignmentId]) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for aid in assignments {
            let a = self.assignment_info(aid)?;
            if !seen.insert(aid)
                || a.request.is_some()
                || a.task != task.id
                || a.mode != Some(WriteMode::Worktree)
                || a.state != AS::Done
                || a.merged
            {
                return Err(Error::InvalidState(format!("分派 {aid} 不可合并")));
            }
        }
        Ok(())
    }
    pub(super) async fn merge_assignments(
        &self,
        task_id: &TaskId,
        assignments: &[AssignmentId],
    ) -> Result<()> {
        let _merge = self.merging.lock().await;
        let task = self.task_info(task_id)?;
        self.validate_merge(&task, assignments)?;
        for aid in assignments {
            let a = self.assignment_info(aid)?;
            let config = self.config.current();
            let team = config.team(&task.team)?;
            let root_name = a
                .workdir
                .as_deref()
                .ok_or_else(|| Error::InvalidState("分派缺少目录".into()))?;
            let root = team
                .roots
                .get(root_name)
                .ok_or_else(|| Error::Config("目录已被删除".into()))?;
            let (base, _) = self.base(&task, root_name)?;
            let step = merge::MergeStep {
                assignment: aid.clone(),
                repo: crate::paths::expand_tilde(&root.path),
                branch: a
                    .branch
                    .clone()
                    .ok_or_else(|| Error::InvalidState("缺少分支".into()))?,
                base,
                message: format!("merge: {} {}", task.id, aid),
                check: root.commands.get("check").cloned(),
            };
            let branch_commit = crate::workspace::git::run_ok(
                &step.repo,
                &[
                    "rev-parse",
                    "--verify",
                    &format!("{}^{{commit}}", step.branch),
                ],
            )
            .await?
            .trim()
            .to_owned();
            let intent=self.intent("merge",json!({"task":task.id,"assignment":aid,"repo":step.repo,"branch":step.branch,"branch_commit":branch_commit,"base":step.base,"check":step.check}))?;
            let outcome = merge::merge_one(&step).await?;
            let success = matches!(
                outcome,
                merge::MergeOutcome::Merged { .. } | merge::MergeOutcome::AlreadyMerged
            );
            self.mutate(
                self.event(
                    &Caller::System,
                    &task,
                    Some(aid.clone()),
                    if success {
                        EK::MergeStepDone
                    } else {
                        EK::MergeStopped
                    },
                    json!(outcome),
                ),
                |tx| {
                    if success {
                        tx.execute(
                            "UPDATE assignments SET merged_at=? WHERE id=?",
                            params![chrono::Utc::now().to_rfc3339(), id(aid.as_str(), "a_")?],
                        )?;
                    }
                    tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
                    Ok(())
                },
            )?;
            if !success {
                let current = self.task_info(task_id)?;
                if current.state == TS::Running {
                    self.change_task(&Caller::System, &current, TE::Suspended, Some("合并停止"))?;
                }
                self.task_attention(
                    &task,
                    AK::TaskWaiting,
                    "合并停止",
                    json!({"assignment":aid,"outcome":outcome}),
                    &[("recover", "恢复"), ("cancel", "取消")],
                )?;
                return Ok(());
            }
        }
        self.wake_driver(
            &task,
            wake::Wake::Notice {
                text: "所有请求的分派已合并".into(),
            },
        )
        .await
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
                if tx.execute("UPDATE tasks SET state=?,wait_reason=NULL,plan_approved=CASE WHEN ? THEN 1 ELSE plan_approved END,updated_at=? WHERE id=? AND state=?",params![name(&state),item.kind==AK::PlanApproval&&option=="approve",chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?,name(&task.state)])?!=1{return Err(Error::InvalidState("任务状态已变化".into()));}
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
    pub(super) async fn account_turn(
        &self,
        session: &SessionId,
        cost: Option<f64>,
        error: Option<String>,
    ) -> Result<()> {
        let info = self.router.get_session(session)?;
        let Some(task_id) = info.task else {
            return Ok(());
        };
        let task = self.task_info(&task_id)?;
        if let Some(cost) = cost.filter(|n| n.is_finite() && *n >= 0.0) {
            self.mutate(
                self.event(
                    &Caller::System,
                    &task,
                    info.assignment.clone(),
                    EK::TaskStateChanged,
                    json!({"turn_cost_usd":cost}),
                ),
                |tx| {
                    tx.execute(
                        "UPDATE tasks SET cost_usd=cost_usd+? WHERE id=?",
                        params![cost, id(task.id.as_str(), "t_")?],
                    )?;
                    Ok(())
                },
            )?;
        }
        if let Some(aid) = info.assignment {
            self.store.conn().execute(
                "UPDATE assignments SET turns=turns+1 WHERE id=?",
                [id(aid.as_str(), "a_")?],
            )?;
            let a = self.assignment_info(&aid)?;
            if !a.state.is_terminal() {
                if a.state == AS::Running && a.tool_requests.iter().any(|r| !r.state.is_terminal())
                {
                    self.change_assignment(&Caller::System, &a, AE::WaitingBegan, None)?;
                    return Ok(());
                }
                if a.state == AS::Running && error.is_none() && self.has_open_capability(&aid)? {
                    self.change_assignment(
                        &Caller::System,
                        &a,
                        AE::WaitingBegan,
                        Some(WAITING_FOR_CAPABILITY),
                    )?;
                    return Ok(());
                }
                let p = self.assignment_params(&aid)?;
                let max = limits::effective_assignment_limits(
                    &self.config.current().global.limits,
                    p.max_turns,
                    p.max_minutes,
                )
                .0;
                if a.turns >= max || error.is_some() {
                    let reason = error.unwrap_or_else(|| format!("轮次达到上限 {max}"));
                    self.change_assignment(&Caller::System, &a, AE::LimitExceeded, Some(&reason))?;
                    self.wake_driver(
                        &task,
                        wake::Wake::AssignmentEnded {
                            assignment: aid,
                            member: a.member.0,
                            state: "failed".into(),
                            summary: reason,
                        },
                    )
                    .await?;
                } else if a.state == AS::Running && a.turns == 1 {
                    self.wake_driver(&task,wake::Wake::Notice{text:format!("分派 {aid} 本轮结束但未 report done;仍为运行中,需要时用 send_message 补充说明。")}).await?;
                }
            }
        }
        Ok(())
    }
    pub(super) async fn interrupt_session_assignment(
        &self,
        session: &SessionId,
        code: Option<i32>,
    ) -> Result<()> {
        let info = self.router.get_session(session)?;
        let Some(task_id) = info.task else {
            return Ok(());
        };
        let task = self.task_info(&task_id)?;
        if let Some(aid) = info.assignment {
            let a = self.assignment_info(&aid)?;
            if !a.state.is_terminal() {
                let reason = format!("实例退出,退出码 {code:?}");
                self.member_failed(&task, a.member.as_str(), &reason, false)?;
                self.change_assignment(&Caller::System, &a, AE::Interrupted, Some(&reason))?;
                self.wake_driver(
                    &task,
                    wake::Wake::AssignmentEnded {
                        assignment: aid,
                        member: a.member.0,
                        state: "interrupted".into(),
                        summary: reason,
                    },
                )
                .await?;
            }
        } else if !task.state.is_terminal() && task.state == TS::Running {
            self.member_failed(&task, "superagent", "superagent 意外退出", false)?;
            self.change_task(
                &Caller::System,
                &task,
                TE::Suspended,
                Some("superagent 退出"),
            )?;
            self.task_attention(
                &task,
                AK::TaskWaiting,
                "superagent 已退出",
                json!({"code":code}),
                &[("recover", "恢复"), ("cancel", "取消")],
            )?;
        }
        Ok(())
    }
}

impl Orchestrator {
    fn acquire_lease(
        &self,
        task: &TaskInfo,
        a: &AssignmentInfo,
        path: &std::path::Path,
    ) -> Result<bool> {
        let path = std::fs::canonicalize(path)?;
        let owner = id(a.id.as_str(), "a_")?;
        self.mutate(self.event(&Caller::System, task, Some(a.id.clone()), EK::LeaseAcquired, json!({"path":path})), |tx| {
            let mut stmt = tx.prepare("SELECT root_path FROM leases WHERE assignment_id <> ?")?;
            let paths = stmt.query_map([owner], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if paths.iter().any(|held| path.starts_with(held) || std::path::Path::new(held).starts_with(&path)) {
                return Ok(false);
            }
            tx.execute("INSERT OR IGNORE INTO leases(root_path,assignment_id,acquired_at) VALUES(?,?,?)",
                params![path.to_string_lossy(), owner, chrono::Utc::now().to_rfc3339()])?;
            Ok(true)
        })
    }

    pub(super) fn release_lease(&self, a: &AssignmentInfo) -> Result<()> {
        let owner = id(a.id.as_str(), "a_")?;
        let holds: bool = self.store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM leases WHERE assignment_id=?)",
            [owner],
            |r| r.get(0),
        )?;
        if holds {
            let task = self.task_info(&a.task)?;
            self.mutate(
                self.event(
                    &Caller::System,
                    &task,
                    Some(a.id.clone()),
                    EK::LeaseReleased,
                    json!({}),
                ),
                |tx| {
                    tx.execute(
                        "DELETE FROM leases WHERE assignment_id=?",
                        [id(a.id.as_str(), "a_")?],
                    )?;
                    Ok(())
                },
            )?;
        }
        Ok(())
    }
}

impl Orchestrator {
    pub async fn propose_memory(
        &self,
        session: &SessionId,
        params: crate::memory::ProposeParams,
    ) -> Result<crate::memory::Proposal> {
        let info = self.router.get_session(session)?;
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
        self.add_attention(NewAttention {
            kind: AK::MemoryProposal,
            team: Some(info.team),
            task: info.task,
            assignment: info.assignment,
            session: Some(session.clone()),
            title: format!("审阅记忆提议 {}", proposal.id),
            payload: json!(proposal),
            options: vec![
                AttentionOption {
                    id: "accept".into(),
                    label: "接受".into(),
                },
                AttentionOption {
                    id: "reject".into(),
                    label: "拒绝".into(),
                },
            ],
        })?;
        Ok(proposal)
    }
    pub async fn decide_memory(&self, caller: Caller, proposal: &str, accept: bool) -> Result<()> {
        Self::require_me(&caller)?;
        let _decision = self.memory_decisions.lock().await;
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
            Caller::Superagent { task, .. } | Caller::Member { task, .. } => {
                self.task_info(task)?
            }
            _ => return Err(Error::Denied("此工具需要任务身份".into())),
        };
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let roots:serde_json::Map<String,Value>=team.roots.iter().map(|(name,root)|(name.clone(),json!({"path":root.path,"max_access":root.max_access,"direct_write":root.direct_write}))).collect();
        let members:Vec<Value>=team.members.iter().map(|m|json!({"member":m.id,"description":config.global.description_of(m),"mode":m.mode,"tools":m.tools,"capabilities":m.capabilities,"max_instances":m.max_instances,"skills":config.global.agents.get(&m.agent).map(|a|crate::skills::member_scope(a,m)),"instances":self.host.instances().into_iter().filter(|i|i.team==task.team&&i.instance.member.as_str()==m.id).collect::<Vec<_>>()})).collect();
        Ok(
            json!({"team":task.team,"task":task.id,"driver":task.driver,"rules":self.team_rules(team)?,"task_dir":self.dirs.task(&task.team,&task.id),"roots":roots,"members":members}),
        )
    }
}
