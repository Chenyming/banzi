//! 分派调度、启动、续接与上报。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::capabilities::{request_on, uses_worker};
use super::db::{id, name};
use super::task::{TaskEvent as TE, TaskState as TS};
use super::*;
use crate::config::{Access, WriteMode};
use crate::engine::AddDir;
use crate::error::Error;
use crate::event::Source;
use crate::host::{LaunchRequest, SessionRole};
use crate::ids::InstanceId;
use crate::router::attention::AttentionKind as AK;
use crate::router::{NewSession, TurnState};
use crate::store::events::EventKind as EK;
use crate::workspace::{git, shared, worktree};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::PathBuf;

use super::task_flow::prompt;
use super::task_flow::task_required;

impl Orchestrator {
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
        self.authorize_task(caller, &task)?;
        let _guard = self
            .submitting_assignment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key_string = p.idempotency_key.clone();
        let key = db::OperationKey {
            task: &task.id,
            operation: "assign",
            key: key_string.as_deref(),
            params: serde_json::to_value(&p)?,
        };
        if let Some(a) = key.lookup(&self.store.conn())? {
            return Ok((a.into(), false));
        }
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
                return Err(Error::InvalidState(format!("信封已绑定分派 {assignment}")));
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
        let root = if member.mode == Some(WriteMode::Worktree) {
            if p.workdir
                .as_deref()
                .is_some_and(|name| name != crate::config::MANAGED_REPO)
            {
                return Err(Error::Denied("工作树由系统按实例分配".into()));
            }
            crate::config::MANAGED_REPO.to_owned()
        } else {
            let root = p
                .workdir
                .clone()
                .or_else(|| member.workdir.clone())
                .ok_or_else(|| Error::InvalidParams("通用成员必须指定 workdir".into()))?;
            if !member.candidate_workdirs().any(|n| n == root) {
                return Err(Error::Denied("工作目录不在成员范围内".into()));
            }
            root
        };
        if let Some(request) = &request {
            if !request.capability.is_empty() && !member.capabilities.contains(&request.capability)
            {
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
            if request.envelope.kind.is_some() {
                p.result_format = Some(self.capability_result_schema(&request.id)?);
            } else if p.result_format.is_none() {
                p.result_format = request.envelope.result_format.clone();
            }
        }
        p.workdir = Some(root);
        if p.tools.as_ref().is_some_and(|tools| {
            tools.iter().any(|s| {
                !member.tools.contains(s) && (request.is_some() || s != "request_delegate")
            })
        }) {
            return Err(Error::Denied("工具只能收窄".into()));
        }
        let selected = crate::skills::member_selection(agent, member);
        if p.skills
            .as_ref()
            .is_some_and(|skills| skills.iter().any(|s| !selected.contains(s)))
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
        for dep in &p.after {
            if self.assignment_info(dep)?.task != task.id {
                return Err(Error::InvalidParams(
                    "after 只接受本任务中已有的分派".into(),
                ));
            }
        }
        for input in &p.inputs {
            shared::relative_path(std::path::Path::new(&input.artifact))?;
            let source = self.assignment_info(&input.from_assignment)?;
            if source.task != task.id || source.state != AS::Done && !p.after.contains(&source.id) {
                return Err(Error::InvalidParams(
                    "输入必须来自本任务已完成或列入 after 的分派".into(),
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
                let current = db::task_on(tx, &self.dirs, &task.id)?;
                Self::authorize_task_on(tx, caller, &current, false)?;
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
                        db::actor(caller).as_str(), params_json, p.workdir, member.mode.as_ref().map(name).transpose()?, chrono::Utc::now().to_rfc3339()],
                )?;
                let seq = tx.last_insert_rowid();
                if let Some(request) = &p.request {
                    tx.execute("UPDATE capability_requests SET assignment_id=?,state='assigned',replay_basis=? WHERE id=?",
                        params![seq, replay_basis.as_ref().map(Value::to_string), id(request.as_str(), "c_")?])?;
                }
                let assignment = AssignmentId::from_seq(seq);
                key.record(tx,assignment.as_str())?;
                event.assignment = Some(assignment.clone());
                Ok(assignment)
            },
        );
        created.map(|assignment| (assignment, true))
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
            if task.driver.auto_wake() {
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
                if a.state != AS::Queued || self.worktree_setup_active(&a.id) {
                    continue;
                }
                if let Some(reason) = self.member_breaker(&task.team, a.member.as_str())? {
                    self.queue_reason(&a, &format!("breaker_open：{reason}"))?;
                    continue;
                }
                if let Err(error) = self.start_assignment(&task, &a).await {
                    self.assignment_start_failed(&task, &a, &error)?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn assignment_start_failed(
        &self,
        task: &TaskInfo,
        a: &AssignmentInfo,
        error: &Error,
    ) -> Result<()> {
        let current = self.assignment_info(&a.id)?;
        if current.state.is_terminal() {
            return Ok(());
        }
        let reason = error.to_string();
        let transition = if current.state == AS::Queued {
            AE::StartFailed
        } else {
            AE::Interrupted
        };
        self.change_assignment(&Caller::System, &current, transition, Some(&reason))?;
        self.release_lease(&current)?;
        self.member_failed(task, a.member.as_str(), &reason, true)?;
        self.task_attention(
            task,
            AK::AssignmentEnded,
            "分派启动失败",
            json!({"assignment":a.id,"error":reason}),
            &[("ack", "已读")],
        )?;
        Ok(())
    }

    fn queue_reason(&self, a: &AssignmentInfo, reason: &str) -> Result<()> {
        let reason = if reason.starts_with("waiting_deps") || reason.starts_with("breaker_open") {
            reason.to_owned()
        } else {
            format!("waiting_slot：{reason}")
        };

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
    fn saved_base(&self, task: &TaskInfo, root: &str) -> Result<Option<(String, String)>> {
        let value: String = self.store.conn().query_row(
            "SELECT base_branches FROM tasks WHERE id=?",
            [id(task.id.as_str(), "t_")?],
            |r| r.get(0),
        )?;
        let value: Value = serde_json::from_str(&value)?;
        value
            .get(root)
            .map(|base| {
                let branch = base["branch"]
                    .as_str()
                    .ok_or_else(|| Error::InvalidState("缺少基准分支".into()))?;
                let commit = base["commit"]
                    .as_str()
                    .ok_or_else(|| Error::InvalidState("缺少基准提交".into()))?;
                Ok((branch.to_string(), commit.to_string()))
            })
            .transpose()
    }

    pub(super) fn base(&self, task: &TaskInfo, root: &str) -> Result<(String, String)> {
        self.saved_base(task, root)?
            .ok_or_else(|| Error::InvalidState("任务没有此路径的 Git 基准".into()))
    }

    async fn start_assignment(&self, task: &TaskInfo, a: &AssignmentInfo) -> Result<()> {
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(a.member.as_str())
            .ok_or_else(|| Error::Config("成员已从配置删除".into()))?;
        let p = self.assignment_params(&a.id)?;
        let task_dir = self.dirs.task(&task.team, &task.id);
        for dep in &p.after {
            let source = self.assignment_info(dep)?;
            if source.state != AS::Done {
                let reason = format!("waiting_deps：{} {:?}", dep, source.state);
                if source.state.is_terminal() && a.wait_reason.as_deref() != Some(&reason) {
                    self.task_attention(
                        task,
                        AK::TaskWaiting,
                        &reason,
                        json!({"assignment":a.id,"dependency":dep}),
                        &[("ack", "已读")],
                    )?;
                }
                return self.queue_reason(a, &reason);
            }
        }
        let mut input_paths = Vec::new();
        for input in &p.inputs {
            let upstream = self.assignment_info(&input.from_assignment)?;
            let path = std::path::Path::new(&input.artifact);
            let declared = {
                let conn = self.store.conn();
                let mut stmt=conn.prepare("SELECT DISTINCT j.value FROM events e, json_each(e.data,'$.report.artifacts') j
                    WHERE e.assignment_id=? AND e.kind='assignment_reported'")?;
                let mut entries = stmt.query([id(upstream.id.as_str(), "a_")?])?;
                let mut found = false;
                while let Some(entry) = entries.next()? {
                    if path.starts_with(entry.get::<_, String>(0)?) {
                        found = true;
                        break;
                    }
                }
                found
            };
            match shared::validate_artifact(&task_dir, &upstream.id, path) {
                Ok(file) if declared => input_paths.push(format!(
                    "{}：{} ({})",
                    upstream.id,
                    file.display(),
                    upstream.report.map(|r| r.summary).unwrap_or_default()
                )),
                _ => {
                    let reason = format!(
                        "waiting_deps：{} 缺少已上报的产物 {}",
                        upstream.id, input.artifact
                    );
                    if a.wait_reason.as_deref() != Some(&reason) {
                        self.task_attention(
                            task,
                            AK::TaskWaiting,
                            &reason,
                            json!({"assignment":a.id}),
                            &[("ack", "已读")],
                        )?;
                    }
                    return self.queue_reason(a, &reason);
                }
            }
        }
        let artifact_dir = shared::artifact_dir(&task_dir, &a.id)?;

        let (preparing, reserved) =
            self.worktree_setup_slots(Some(&task.id), &task.team, &a.member);
        let active = self
            .task_assignments(&task.id)?
            .into_iter()
            .filter(uses_worker)
            .count();
        if active + preparing >= team.superagent.max_workers as usize {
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
            if reserved.contains(&n)
                || instances.iter().any(|i| {
                    i.team == task.team
                        && i.instance.member == a.member
                        && i.instance.index == n
                        && Some(&i.session) != reuse.as_ref()
                })
            {
                return self.queue_reason(a, "等待续接的原实例");
            }
            n
        } else {
            match (1..=member.max_instances).find(|n| {
                !reserved.contains(n)
                    && !instances.iter().any(|i| {
                        i.team == task.team
                            && i.instance.member == a.member
                            && i.instance.index == *n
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
        if (root_name == crate::config::MANAGED_REPO) != (member.mode == Some(WriteMode::Worktree))
        {
            return Err(Error::Config("成员工作目录模式已变化，请重新分派".into()));
        }
        let external = team.roots.get(root_name);
        let source = if root_name == crate::config::MANAGED_REPO {
            self.dirs.team_repo(&task.team)
        } else {
            crate::paths::expand_tilde(
                &external
                    .ok_or_else(|| Error::Config("工作目录已删除".into()))?
                    .path,
            )
        };
        let rules = team.rules_text.clone();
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
            self.check_worktree_setup(&path)?;
            if !self.acquire_lease(task, a, &path)? {
                return self.queue_reason(a, "等待已检出工作区的租约");
            }
            path
        } else {
            match member.mode.unwrap_or(WriteMode::Read) {
                WriteMode::Read => source.clone(),
                WriteMode::Worktree => {
                    let (_, base) = self.base(task, crate::config::MANAGED_REPO)?;
                    let dedicated = request.as_ref().filter(|r| r.envelope.kind.is_some());
                    let path = if let Some(request) = dedicated {
                        self.dirs
                            .task(&task.team, &task.id)
                            .join("worktrees")
                            .join(request.id.as_str())
                    } else {
                        self.dirs.worktree(&task.team, &task.id, &instance)
                    };
                    if dedicated.is_none() {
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
                    let exists = self.check_worktree_setup(&path)?;
                    let pending_add: Option<i64> = self.store.conn().query_row(
                        "SELECT id FROM intents WHERE kind='worktree_add'
                         AND json_extract(data,'$.path')=? AND json_extract(data,'$.setup_required')=1",
                        [path.to_string_lossy().as_ref()], |row| row.get(0),
                    ).optional()?;
                    let setup = team
                        .repo
                        .setup_hook
                        .as_deref()
                        .filter(|_| !exists || pending_add.is_some());
                    let intent = match pending_add {
                        Some(intent) => intent,
                        None => self.intent("worktree_add", json!({
                            "task":task.id,"assignment":a.id,"path":path,"branch":branch,"repo":source,"base":base,
                            "setup_required":setup.is_some(),
                        }))?,
                    };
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
                    if let Some(command) = setup {
                        return self.start_worktree_setup(task, a, instance, path, command, intent);
                    }
                    self.intent_done(intent)?;
                    path
                }
                WriteMode::Direct => {
                    let root =
                        external.ok_or_else(|| Error::Config("直接写入需要外部目录".into()))?;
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
        let mut skill_names = member.preload.clone();
        for name in p.skills.iter().flatten() {
            if !skill_names.contains(name) {
                skill_names.push(name.clone());
            }
        }
        let loaded_skills = self
            .load_skills(
                &task.team,
                Some(&task.id),
                Some(&a.id),
                &a.member,
                skill_names,
            )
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
        let new_session = reuse.is_none();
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
        let bound = self.store.conn().execute(
            "UPDATE assignments SET instance=?,session_id=?,branch=? WHERE id=? AND state='queued'
             AND task_id IN (SELECT id FROM tasks WHERE state='running')",
            params![
                index,
                id(session.as_str(), "s_")?,
                branch,
                id(a.id.as_str(), "a_")?
            ],
        )?;
        if bound == 0 {
            if new_session {
                self.router.close_session(&session)?;
            }
            self.release_lease(a)?;
            return Ok(());
        }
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
            self.router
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
                        &self.dirs.member_skills(&task.team, &a.member),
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
        if let Err(error) = self.change_assignment(&Caller::System, a, AE::Started, None) {
            if !self.assignment_info(&a.id)?.state.is_terminal() {
                return Err(error);
            }
            if self.host.is_running(&session) {
                self.host.stop(&session).await?;
            }
            self.router.close_session(&session)?;
            return Ok(());
        }
        self.store.conn().execute(
            "UPDATE assignments SET started_at=? WHERE id=?",
            params![chrono::Utc::now().to_rfc3339(), id(a.id.as_str(), "a_")?],
        )?;
        self.router.publish(
            &session,
            Source::System,
            Some(&a.id),
            crate::event::EventPayload::AssignmentBrief {
                assignment_id: a.id.to_string(),
                brief: p.brief.clone(),
                criteria: p.done_criteria.clone(),
                result_format: p.result_format.clone(),
                workdir: self.router.get_session(&session)?.cwd.display().to_string(),
                plan_path: self
                    .dirs
                    .task_plan(&task.team, &task.id)
                    .display()
                    .to_string(),
                continue_of: p.continue_of.as_ref().map(ToString::to_string),
            },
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
        text.push_str(&format!(
            "\n本分派交付目录：{}。上报 artifacts 使用该目录内的相对路径。",
            artifact_dir.display()
        ));
        if !input_paths.is_empty() {
            text.push_str(&format!(
                "\n# 上游输入（只读参考）\n{}",
                input_paths.join("\n")
            ));
        }
        if let Some(request) = &request {
            text.push_str(&format!(
                "\n委派信封 {}：{}。用 report_task 上报并填写 request_id={}。",
                request.id,
                serde_json::to_string(&request.envelope)?,
                request.id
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
    pub(super) async fn cancel_assignment_flow(
        &self,
        caller: Caller,
        aid: AssignmentId,
    ) -> Result<AssignmentInfo> {
        let a = self.assignment_info(&aid)?;
        let task = self.task_info(&a.task)?;
        self.authorize_task(&caller, &task)?;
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
        self.cancel_worktree_setups(None, Some(&a.id)).await;
        if let Some(session) = &a.session {
            self.cancel_commands(session).await?;
            if self.host.is_running(session) {
                self.router.cancel(session).await?;
            }
        }
        self.release_lease(a)?;
        Ok(next)
    }
    pub(super) async fn report_flow(
        &self,
        caller: Caller,
        generation: i64,
        report: ReportParams,
    ) -> Result<()> {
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
        if !self.router.is_current_generation(session, generation)
            || a.task != *task_id
            || a.session.as_ref() != Some(session)
            || a.state != AS::Running
            || task.state.is_terminal()
        {
            return Err(Error::InvalidState("分派不是此成员当前运行中的工作".into()));
        }
        let task_dir = self.dirs.task(&task.team, &task.id);
        if a.request != report.request_id {
            return Err(Error::Denied("上报的 request_id 与当前分派绑定不符".into()));
        }
        for artifact in &report.artifacts {
            shared::validate_artifact(&task_dir, aid, std::path::Path::new(artifact))?;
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
        if next.is_terminal() && a.mode == Some(WriteMode::Worktree) && a.branch.is_some() {
            let intent=self.intent("auto_commit",json!({"task":task.id,"assignment":aid,"session":session,"generation":generation,"cwd":self.assignment_cwd(&a)?,"message":report.summary,"report":report,"state":next}))?;
            commit_intent = Some(intent);
            commit = worktree::auto_commit(&self.assignment_cwd(&a)?, &report.summary).await?;
        }
        self.mutate(self.event(&caller,&task,Some(a.id.clone()),EK::AssignmentReported,json!({"generation":generation,"report":report,"state":next,"commit":commit})),|tx|{
            if tx.execute("UPDATE assignments SET report=?,state=?,commit_sha=COALESCE(?,commit_sha),ended_at=CASE WHEN ? THEN ? ELSE ended_at END WHERE id=? AND state='running' AND EXISTS(SELECT 1 FROM sessions WHERE id=assignments.session_id AND generation=? AND closed_at IS NULL) AND NOT EXISTS(SELECT 1 FROM capability_requests WHERE assignment_id=assignments.id AND state<>'assigned')",params![serde_json::to_string(&report)?,name(&next)?,commit,next.is_terminal(),chrono::Utc::now().to_rfc3339(),id(aid.as_str(),"a_")?,generation])?!=1{return Err(Error::InvalidState("分派在上报期间已结束".into()));}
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
                        state: name(&next)?,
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
            rules: team.rules_text.clone(),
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
                        .filter(|_| {
                            p.tools
                                .as_ref()
                                .is_none_or(|tools| tools.iter().any(|n| n == "request_delegate"))
                        })
                        .map(|c| c.id.clone())
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
    pub(super) fn assignment_transcript(
        &self,
        caller: Caller,
        p: ReadTranscriptParams,
    ) -> Result<HistoryPage> {
        let a = self.assignment_info(&p.assignment)?;
        self.authorize_task_lookup(&caller, &self.task_info(&a.task)?)?;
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

impl Orchestrator {}
