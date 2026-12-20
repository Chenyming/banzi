//! 分派调度、启动、续接与上报。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::db::{id, name};
use super::delegation::request_on;
use super::task::{TaskEvent as TE, TaskState as TS};
use super::*;
use crate::config::WriteMode;
use crate::engine::AddDir;
use crate::error::Error;
use crate::event::Source;
use crate::host::{LaunchRequest, SessionRole};
use crate::ids::InstanceId;
use crate::router::attention::AttentionKind as AK;
use crate::router::{NewSession, TurnState};
use crate::store::events::EventKind as EK;
use crate::workspace::{shared, worktree};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::PathBuf;

use super::task_flow::prompt;
use super::task_flow::task_required;

impl Orchestrator {
    pub async fn assign_card(&self, caller: Caller, card: DirectCard) -> Result<AssignResult> {
        Self::require_me(&caller)?;
        let params = AssignParams {
            memory_refs: card.memory_refs,
            task: Some(card.task),
            member: card.member,
            brief: card.brief,
            done_criteria: card.done_criteria,
            max_turns: card.max_turns,
            idempotency_key: card.idempotency_key,
            request: card.request_id,
            workdir: None,
            continue_of: card.continue_of.map(AssignmentId::from),
            review_of: (!card.review_of.is_empty())
                .then(|| card.review_of.into_iter().map(AssignmentId::from).collect()),
        };
        self.submit_assignment(caller, params).await
    }

    pub async fn dispatch_card(
        &self,
        caller: Caller,
        p: DispatchCardParams,
    ) -> Result<AssignResult> {
        let task = self.task_info(&p.task)?;
        self.authorize_task(&caller, &task)?;
        let request = p
            .request_id
            .as_ref()
            .map(|id| request_on(&self.store.conn(), id))
            .transpose()?;
        let params = AssignParams {
            memory_refs: p.memory_refs,
            task: Some(p.task),
            member: p.member,
            brief: p
                .brief
                .or_else(|| request.as_ref().map(|r| r.envelope.brief.clone()))
                .unwrap_or_default(),
            done_criteria: p.done_criteria.or_else(|| {
                request
                    .as_ref()
                    .and_then(|r| r.envelope.done_criteria.clone())
            }),
            request: p.request_id,
            idempotency_key: None,
            workdir: None,
            continue_of: None,
            review_of: None,
            max_turns: None,
        };
        self.submit_assignment(caller, params).await
    }

    pub(super) async fn assign_flow(
        &self,
        caller: Caller,
        p: AssignParams,
    ) -> Result<AssignResult> {
        Self::require_me(&caller)?;
        self.submit_assignment(caller, p).await
    }
    async fn submit_assignment(&self, caller: Caller, p: AssignParams) -> Result<AssignResult> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        let (aid, created) = {
            let _schedule = self.scheduling.lock().await;
            self.queue_card_assignment(&caller, p.clone())?
        };
        if created {
            if p.request.is_none() {
                self.notify_card_limit(&task.id);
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
    fn queue_card_assignment(
        &self,
        caller: &Caller,
        mut p: AssignParams,
    ) -> Result<(AssignmentId, bool)> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        self.authorize_task(caller, &task)?;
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
        if !p.memory_refs.is_empty() {
            self.memory
                .scoped(&task.team, Some(&p.member), Some(&task.id))?
                .with_refs(&task.team, &p.memory_refs)?;
        }
        let request = p
            .request
            .as_ref()
            .map(|request| request_on(&self.store.conn(), request))
            .transpose()?;
        if let Some(request) = &request {
            if request.task != task.id {
                return Err(Error::Denied("委派请求不属于此任务".into()));
            }
            if let Some(assignment) = &request.assignment {
                return Err(Error::InvalidState(format!("信封已绑定分派 {assignment}")));
            }
            if request.state != DelegationState::Pending || p.continue_of.is_some() {
                return Err(Error::InvalidState(
                    "需要待分派的委派请求和新的执行分派".into(),
                ));
            }
        }
        if let Some(req) = &request
            && (!matches!(caller, Caller::Me { .. }) || p.brief == req.envelope.brief)
        {
            let override_input=self.store.conn().query_row("SELECT brief,criteria FROM card_controls WHERE task_id=? AND card=? AND brief IS NOT NULL",params![id(task.id.as_str(),"t_")?,req.id.as_str()],|r|Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?))).optional()?;
            if let Some((brief, criteria)) = override_input {
                p.brief = brief;
                p.done_criteria = Some(criteria.unwrap_or_default());
            }
        }
        let user_queue = matches!(caller, Caller::Me { .. });
        if !(task.state.accepts_assignments() || user_queue && task.recovery_pending) {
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
        config.global.agent_for(team, p.member.as_str())?;
        if member.role.is_some() {
            return Err(Error::Denied("记忆管理员由任务结束流程启动".into()));
        }
        if p.workdir
            .as_deref()
            .is_some_and(|name| name != crate::config::MANAGED_REPO)
        {
            return Err(Error::InvalidParams(
                "成员工作树由系统分配，外部目录只能附加".into(),
            ));
        }
        let root = crate::config::MANAGED_REPO.to_owned();
        if let Some(request) = &request
            && p.done_criteria.is_none()
        {
            p.done_criteria.clone_from(&request.envelope.done_criteria);
        }
        p.workdir = Some(root);
        if p.max_turns.is_some_and(|n| n == 0 || n > task.max_turns) {
            return Err(Error::InvalidParams(
                "分派上限必须为正数且不能超过任务上限".into(),
            ));
        }
        if let Some(previous) = &p.continue_of {
            let a = self.assignment_info(previous)?;
            if a.task != task.id
                || (!a.state.can_be_continued() || a.member != p.member)
                || a.workdir != p.workdir
            {
                return Err(Error::InvalidState(
                    "续接必须是本任务同成员同目录且已完成、失败或取消的分派".into(),
                ));
            }
        }
        if let Some(review) = &p.review_of {
            for a in review {
                let a = self.assignment_info(a)?;
                if a.task != task.id || a.mode != Some(WriteMode::Worktree) || a.state != AS::Done {
                    return Err(Error::Denied("只能审查本任务已完成的工作树分派".into()));
                }
            }
        }
        let task_seq = id(task.id.as_str(), "t_")?;
        let created = self.mutate_event(
            self.event(caller, &task, None, EK::AssignmentCreated, json!({"params":p})),
            |tx, event| {
                let current = db::task_on(tx, &self.dirs, &task.id)?;
                Self::authorize_task_on(tx, caller, &current, false)?;
                if !(current.state.accepts_assignments() || user_queue && current.recovery_pending) {
                    return Err(Error::InvalidState("任务当前不接受此分派".into()));
                }
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM task_boards WHERE task_id=? AND merging=1)",[task_seq],|r|r.get::<_,bool>(0))? {
                    return Err(Error::InvalidState("任务正在合并，稍后再分派".into()));
                }
                if let Some(request) = &p.request {
                    let pending: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM delegations WHERE id=? AND state='pending')",
                        [id(request.as_str(),"c_")?], |r| r.get(0),
                    )?;
                    if !pending {
                        return Err(Error::InvalidState("委派已分派或已结束".into()));
                    }
                }
                if let Some(reason) = board::edit_blocked(tx,task_seq)? {
                    return Err(Error::InvalidState(reason));
                }
                if let Some(req) = &request {
                    wait_graph::check(tx, req, &p.member)?;
                }
                if p.request.is_none() { limits::check_new_card(tx,task_seq)?; }
                check_template(tx,task_seq,team,&p.member)?;
                if let Some(prev) = &p.continue_of {
                    let occupied: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM assignments a JOIN board_cards c ON c.assignment_id=a.id AND c.current=1 WHERE a.continue_of=?)",
                        [id(prev.as_str(), "a_")?], |r| r.get(0))?;
                    if occupied {
                        return Err(Error::InvalidState("此分派已经被续接，请续接最新分派".into()));
                    }
                }
                let assignment=bind_card(tx,task_seq,&p,event,"explicit")?;
                key.record(tx,assignment.as_str())?;
                Ok(assignment)
            },
        );
        let assignment = created?;
        if let Some(request) = &p.request {
            self.close_delegation_notice(caller, request, "assigned")?;
        }
        Ok((assignment, true))
    }
    pub(super) async fn schedule_flow(&self) -> Result<()> {
        if self.router.is_stopping() {
            return Ok(());
        }
        let mut waits = self.scheduling.lock().await;
        waits.begin();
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
            let Ok(_) = config.team(&task.team) else {
                waits.task(task, "team_unavailable");
                continue;
            };
            if self.member_breaker(&task.team, "superagent")?.is_some() {
                waits.task(task, "breaker_open");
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
                self.change_task(&Caller::System, task, TE::SuperagentReady, None)?;
                self.prompt_superagent(&task.id).await?;
            } else {
                self.change_task(&Caller::System, task, TE::StartedByMe, None)?;
            }
        }
        for old in tasks {
            let task = self.task_info(&old.id)?;
            if task.recovery_pending {
                waits.task(&task, "recovery_pending");
                continue;
            }
            if !task.state.accepts_assignments() {
                if task.state == TS::WaitingForMe {
                    waits.task(&task, "waiting_for_user");
                }
                continue;
            }
            if self.store.conn().query_row(
                "SELECT merging FROM task_boards WHERE task_id=?",
                [id(task.id.as_str(), "t_")?],
                |r| r.get::<_, bool>(0),
            )? {
                waits.task(&task, "merging");
                continue;
            }
            self.reconcile_delegations(&task).await?;
            // 按来源建议派发时，摘要随分派一起入库。带队人空闲时立即送达。
            if task.driver == super::task::Driver::Collab
                && let Some(lead) = task.superagent_session.as_ref()
                && self.host.is_running(lead)
            {
                self.flush_wakes(lead).await?;
            }
            if !task.state.accepts_assignments() {
                continue;
            }
            if self.has_current_interruption(&task.id)? {
                waits.task(&task, "interrupted");
                continue;
            }
            for a in self.task_assignments(&task.id)? {
                if a.state != AS::Queued {
                    continue;
                }
                if self.worktree_setup_active(&a.id) {
                    waits.assignment(&a, "worktree_setup");
                    continue;
                }
                if !board::may_start(
                    &self.store.conn(),
                    id(task.id.as_str(), "t_")?,
                    id(a.id.as_str(), "a_")?,
                )? {
                    self.queue_reason(&a, "任务板已暂停")?;
                    waits.assignment(&a, "board_paused");
                    continue;
                }
                if let Some(reason) = self.member_breaker(&task.team, a.member.as_str())? {
                    self.queue_reason(&a, &format!("breaker_open：{reason}"))?;
                    waits.assignment(&a, "breaker_open");
                    continue;
                }
                if let Err(error) = self.start_assignment(&task, &a, &mut waits).await {
                    self.assignment_start_failed(&task, &a, &error)?;
                }
            }
            self.deliver_deferred_answers(&task).await?;
        }
        waits.finish();
        self.run_curators().await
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
        if let Some(session) = &current.session
            && !self.host.is_running(session)
        {
            self.router.close_session(session)?;
        }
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
        let reason = if reason.starts_with("breaker_open") {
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

    async fn start_assignment(
        &self,
        task: &TaskInfo,
        a: &AssignmentInfo,
        waits: &mut schedule_log::ScheduleLog,
    ) -> Result<()> {
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(a.member.as_str())
            .ok_or_else(|| Error::Config("成员已从配置删除".into()))?;
        if member.role.is_some() {
            return Err(Error::Denied("整理岗位不能执行普通任务卡".into()));
        }
        check_template(
            &self.store.conn(),
            id(task.id.as_str(), "t_")?,
            team,
            &a.member,
        )?;
        let p = self.assignment_params(&a.id)?;
        let task_dir = self.dirs.task(&task.team, &task.id);
        if let Some(request) = &p.request {
            let conn = self.store.conn();
            wait_graph::check(&conn, &request_on(&conn, request)?, &p.member)?;
        }
        let artifact_dir = shared::artifact_dir(&task_dir)?;

        let previous = p
            .continue_of
            .as_ref()
            .map(|id| self.assignment_info(id))
            .transpose()?;
        let prior_worktree = {
            self.store.conn().query_row(
                "SELECT a.branch, s.cwd FROM assignments a JOIN sessions s ON s.id=a.session_id
                 WHERE a.task_id=? AND a.member=? AND a.branch IS NOT NULL ORDER BY a.id DESC LIMIT 1",
                params![id(task.id.as_str(),"t_")?, a.member.as_str()],
                |r| Ok((r.get::<_, String>(0)?, PathBuf::from(r.get::<_, String>(1)?))),
            ).optional()?
        };
        let request = p
            .request
            .as_ref()
            .map(|r| request_on(&self.store.conn(), r))
            .transpose()?;
        let reuse = if let Some(session) = &a.session {
            Some(session.clone())
        } else {
            self.store
                .conn()
                .query_row(
                    "SELECT id FROM sessions WHERE task_id=? AND member=? AND role='member'
                 AND user_closed=0 AND EXISTS(SELECT 1 FROM assignments a WHERE a.session_id=sessions.id AND a.branch IS NOT NULL) ORDER BY id DESC LIMIT 1",
                    params![id(task.id.as_str(), "t_")?, a.member.as_str()],
                    |r| r.get::<_, i64>(0),
                )
                .optional()?
                .map(SessionId::from_seq)
        };
        let mut instances = self.host.instances();
        {
            // 终态实例没有活动轮次时才能释放,避免 report 应答尚未返回就结束进程。
            for i in instances.clone() {
                if i.task.as_ref() == Some(&task.id)
                    && i.team == task.team
                    && i.instance.member == a.member
                    && Some(&i.session) != reuse.as_ref()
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
        }
        if self.member_in_setup(&task.id,&a.member)
            || instances.iter().any(|i| i.task.as_ref() == Some(&task.id) && i.team == task.team && i.instance.member == a.member && Some(&i.session) != reuse.as_ref())
            || self.store.conn().query_row(
                "SELECT EXISTS(SELECT 1 FROM assignments a
                   WHERE a.task_id=? AND a.member=? AND a.id<>? AND a.state IN ('running','waiting','blocked'))",
                params![id(task.id.as_str(),"t_")?, a.member.as_str(), id(a.id.as_str(),"a_")?],
                |row| row.get::<_, bool>(0),
            )?
        {
            waits.assignment(a, "member_busy");
            return self.queue_reason(a, "等待该成员结束当前分派");
        }
        if let Some(session) = &reuse
            && (self.router.turn_state(session) != TurnState::Idle
                || self.has_pending_input(session)?)
        {
            waits.assignment(a, "turn_active");
            return self.queue_reason(a, "等待原会话本轮结束");
        }
        // 工作树准备也占用成员。异步准备返回后再次调度时沿用同一阶段。
        let aid = id(a.id.as_str(), "a_")?;
        let tid = id(task.id.as_str(), "t_")?;
        let preparing: bool = self.store.conn().query_row(
            "SELECT preparing FROM assignments WHERE id=?",
            [aid],
            |r| r.get(0),
        )?;
        if !preparing {
            let event = self.event(
                &Caller::System,
                task,
                Some(a.id.clone()),
                EK::BoardChanged,
                json!({"action":"preparing"}),
            );
            self.mutate(event, |tx| {
                if !board::may_start(tx, tid, aid)? || tx.execute(
                    "UPDATE assignments SET preparing=1 WHERE id=? AND state='queued' AND NOT preparing",
                    [aid],
                )? != 1 {
                    return Err(Error::InvalidState("任务卡启动条件已变化".into()));
                }
                Ok(())
            })?;
        }
        let instance = InstanceId {
            member: a.member.clone(),
            index: 1,
        };
        let scratch = self.dirs.scratch(&task.team, &task.id, &instance);
        std::fs::create_dir_all(&scratch)?;
        let outbox = shared::outbox(&task_dir, a.member.as_str(), a.id.as_str())?;
        let source = self.dirs.team_repo(&task.team);
        let rules = team.rules_text.clone();
        let (_, agent) = config.global.agent_for(team, a.member.as_str())?;
        let branch;
        let cwd = {
            let (_, base) = self.base(task, crate::config::MANAGED_REPO)?;
            let path = prior_worktree
                .as_ref()
                .map(|(_, path)| path.clone())
                .unwrap_or_else(|| self.dirs.worktree(&task.team, &task.id, &instance));
            branch = previous
                .as_ref()
                .and_then(|a| a.branch.clone())
                .or_else(|| a.branch.clone())
                .or_else(|| prior_worktree.as_ref().map(|(branch, _)| branch.clone()))
                .unwrap_or_else(|| crate::paths::branch_name(&task.team, &task.id, &instance));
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
            if let Some(command) = setup {
                waits.assignment(a, "worktree_setup");
                return self.start_worktree_setup(task, a, path, command, intent);
            }
            self.intent_done(intent)?;
            path
        };
        if let Some(session) = &reuse
            && self.router.get_session(session)?.cwd.canonicalize()? != cwd.canonicalize()?
        {
            self.release_lease(a)?;
            return Err(Error::InvalidState(
                "当前会话工作目录与分派不一致，请检查工作树".into(),
            ));
        }
        let skill_names = member.preload.clone();
        let loaded_skills = self
            .load_skills(
                &task.team,
                Some(&task.id),
                Some(&a.id),
                &a.member,
                skill_names,
            )
            .await?;
        let memory = self
            .memory
            .scoped(&task.team, Some(&a.member), Some(&task.id))?
            .with_refs(&task.team, &p.memory_refs)?
            .injection(&task.team)
            .await?;
        let mut dirs = vec![
            AddDir {
                path: artifact_dir,
                writable: false,
            },
            AddDir {
                path: scratch.clone(),
                writable: true,
            },
        ];
        for skill in &loaded_skills {
            dirs.push(AddDir {
                path: skill.path.clone(),
                writable: false,
            });
        }
        if let Some(review) = &p.review_of {
            for other in review {
                let path = self
                    .assignment_cwd(&self.assignment_info(other)?)?
                    .canonicalize()?;
                if path != cwd.canonicalize()? && !dirs.iter().any(|dir| dir.path == path) {
                    dirs.push(AddDir {
                        path,
                        writable: false,
                    });
                }
            }
        }
        let new_session = reuse.is_none();
        let restart = if let Some(session) = &reuse
            && self.host.is_running(session)
        {
            self.host.launch_dirs_changed(session, &dirs)? || self.host.needs_restart(session)?
        } else {
            false
        };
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
        // 先绑定分派身份，进程准备完成后再迁移状态。
        let bound = self.store.conn().execute(
            "UPDATE assignments SET instance=1,session_id=?,branch=?,mode='worktree',workdir='@repo' WHERE id=? AND state='queued'
             AND task_id IN (SELECT id FROM tasks WHERE state='running')",
            params![
                id(session.as_str(), "s_")?,
                Some(branch),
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
        if restart || !self.host.is_running(&session) {
            let resume = self
                .host
                .resume_candidate(
                    &task.team,
                    a.member.as_str(),
                    (!new_session).then_some(&session),
                    &session,
                )
                .await?;
            if !new_session
                && resume.is_none()
                && !self.store.conn().query_row(
                    "SELECT allow_fresh FROM assignments WHERE id=?",
                    [id(a.id.as_str(), "a_")?],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Err(Error::InvalidState(
                    "原会话不可恢复，请核对后恢复并允许新会话".into(),
                ));
            }
            if restart {
                self.host.stop(&session).await?;
            }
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
                        config.global.description_of(member),
                        &rules,
                    ),
                    extra_deny_tools: vec![],
                    mcp_servers: Default::default(),
                    skills: crate::skills::session_skills(
                        &self.dirs.member_skills(&task.team, &a.member),
                    )?,
                    max_turns: Some(limits::effective_turn_limit(task.max_turns, p.max_turns)),
                    resume,
                })
                .await?;
            self.intent_done(intent)?;
        } else {
            self.host.refresh_tools(&session).await?;
        }
        if let Err(error) = self.change_assignment(&Caller::System, a, AE::Started, None) {
            if !self.assignment_info(&a.id)?.state.is_terminal()
                && board::may_start(
                    &self.store.conn(),
                    id(task.id.as_str(), "t_")?,
                    id(a.id.as_str(), "a_")?,
                )?
            {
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
                workdir: self.router.get_session(&session)?.cwd.display().to_string(),
                continue_of: p.continue_of.as_ref().map(ToString::to_string),
            },
        )?;
        if a.session.is_some() && self.has_open_assistance(&a.id)? {
            // 恢复等待中的请求方，由调度器逐卡回送结果，避免重复请求。
            self.change_assignment(
                &Caller::System,
                &self.assignment_info(&a.id)?,
                AE::WaitingBegan,
                Some(super::delegation::WAITING_FOR_ASSISTANCE),
            )?;
            return Ok(());
        }
        let previous_result = previous
            .and_then(|a| a.report)
            .map(|r| serde_json::to_string(&r))
            .transpose()?;
        let mut text = prompts::assignment_first_prompt(&prompts::FirstPrompt {
            overview: &self.task_overview(&task.id)?,
            task_id: task.id.as_str(),
            task_dir: &self.dirs.task(&task.team, &task.id).to_string_lossy(),
            params: &p,
            skills: &loaded_skills,
            memory: &memory,
            previous_result: previous_result.as_deref(),
        });
        text.push_str(&format!(
            "\n本次分派交付目录：{}。上报 artifacts 使用该目录内的相对路径，系统按分派归档报告附件。",
            outbox.display()
        ));
        text.push_str(&format!("\n本成员草稿目录：{}。", scratch.display()));
        if let Some(review) = &p.review_of {
            for target in review {
                text.push_str(&format!(
                    "\n审查目标 {target}，用 diff 查看当前分支，工作树只读：{}",
                    self.assignment_cwd(&self.assignment_info(target)?)?
                        .display()
                ));
            }
        }
        if let Some(request) = &request {
            let mut effective = request.clone();
            effective.envelope.brief = p.brief.clone();
            effective.envelope.done_criteria = p.done_criteria.clone();
            let request = &effective;
            text.push_str(&format!(
                "\n委派交接 {}：{}。用 report_task 上报并填写 request_id={}。",
                request.id,
                serde_json::to_string(&Handoff::from(request))?,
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
        mut report: ReportParams,
    ) -> Result<ReportReceipt> {
        let (session, task_id, aid) = match &caller {
            Caller::Member {
                session,
                task,
                assignment,
            } => (session, task, assignment),
            _ => return Err(Error::Denied("只有成员可以 report".into())),
        };
        // 结算期间不能让下一次执行在同一工作树启动，或让合并读取半成品。
        let launch = if matches!(report.status, ReportStatus::Done | ReportStatus::Failed) {
            Some(self.launching.lock().await)
        } else {
            None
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
        // 先保存独立副本，事务失败时由 TempDir 清理未发布的附件。
        let archive = if report.artifacts.is_empty() {
            None
        } else {
            let member = a.member.to_string();
            let key = aid.to_string();
            let paths = std::mem::take(&mut report.artifacts);
            let (archive, refs) = tokio::task::spawn_blocking(move || {
                shared::archive_artifacts(&task_dir, &member, &key, &paths)
            })
            .await
            .map_err(|e| Error::Other(e.into()))??;
            report.artifacts = refs;
            Some(archive)
        };
        let checkpoint = if next.is_terminal() && a.mode == Some(WriteMode::Direct) {
            crate::workspace::direct::checkpoint(
                &self.assignment_cwd(&a)?,
                &self.dirs.data.join("tmp/checkpoints"),
            )
            .await?
        } else {
            None
        };
        self.mutate(self.event(&caller,&task,Some(a.id.clone()),EK::AssignmentReported,json!({"generation":generation,"report":report,"state":next})),|tx|{
            if next == AS::Done && super::delegation::has_open_assistance_on(tx, aid)? {
                return Err(Error::InvalidState("还有未完成的委派请求".into()));
            }
            if tx.execute("UPDATE assignments SET report=?,state=?,ended_at=CASE WHEN ? THEN ? ELSE ended_at END WHERE id=? AND state='running' AND EXISTS(SELECT 1 FROM sessions WHERE id=assignments.session_id AND generation=? AND closed_at IS NULL) AND NOT EXISTS(SELECT 1 FROM delegations WHERE assignment_id=assignments.id AND state<>'assigned')",params![serde_json::to_string(&report)?,name(&next)?,next.is_terminal(),chrono::Utc::now().to_rfc3339(),id(aid.as_str(),"a_")?,generation])?!=1{return Err(Error::InvalidState("分派在上报期间已结束".into()));}
            Ok(())
        })?;
        if let Some(archive) = archive {
            let _ = archive.keep();
        }
        if next.is_terminal() {
            self.store.conn().execute(
                "UPDATE assignments SET checkpoint_end=? WHERE id=?",
                params![checkpoint, id(aid.as_str(), "a_")?],
            )?;
            self.release_lease(&a)?;
        }
        drop(launch);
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
        Ok(ReportReceipt {
            artifacts: report.artifacts,
        })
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
            outbox: shared::outbox(
                &self.dirs.task(&task.team, &task.id),
                a.member.as_str(),
                assignment.as_str(),
            )?
            .to_string_lossy()
            .into_owned(),
            overview: self.task_overview(&task.id)?,
            team: task.team.clone(),
            rules: team.rules_text.clone(),
            task: task.id.clone(),
            task_dir: self
                .dirs
                .task(&task.team, &task.id)
                .to_string_lossy()
                .into_owned(),
            assignment,
            brief: p.brief,
            done_criteria: p.done_criteria,
            handoff: p
                .request
                .as_ref()
                .map(|id| request_on(&self.store.conn(), id))
                .transpose()?
                .as_ref()
                .map(Handoff::from),
            allow_delegate: team
                .member(a.member.as_str())
                .is_some_and(|m| m.allow_delegate),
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

pub(super) fn check_template(
    tx: &rusqlite::Connection,
    task_seq: i64,
    team: &crate::config::TeamConfig,
    member: &MemberId,
) -> Result<()> {
    let template: Option<String> =
        tx.query_row("SELECT template FROM tasks WHERE id=?", [task_seq], |r| {
            r.get(0)
        })?;
    if template
        .and_then(|name| team.template(&name))
        .is_some_and(|template| {
            !template.members.is_empty() && !template.members.contains(&member.0)
        })
    {
        return Err(Error::Denied("成员不在任务模板范围内".into()));
    }
    Ok(())
}

pub(super) fn bind_card(
    tx: &rusqlite::Connection,
    task_seq: i64,
    p: &AssignParams,
    event: &mut crate::store::events::BusinessEvent,
    method: &str,
) -> Result<AssignmentId> {
    tx.execute(
        "INSERT INTO assignments(task_id,member,continue_of,created_by,state,params,workdir,mode,created_at,dispatch_method)
         VALUES(?,?,?,?,'queued',?,?,?,?,?)",
        params![
            task_seq, p.member.as_str(),
            p.continue_of.as_ref().map(|a| id(a.as_str(),"a_")).transpose()?,
            event.actor.as_str(), serde_json::to_string(p)?, p.workdir,
            name(&WriteMode::Worktree)?, chrono::Utc::now().to_rfc3339(),method
        ],
    )?;
    let seq = tx.last_insert_rowid();
    if let Some(request) = &p.request
        && tx.execute(
            "UPDATE delegations SET assignment_id=?,state='assigned',reason=NULL
             WHERE id=? AND task_id=? AND state='pending' AND assignment_id IS NULL",
            params![seq, id(request.as_str(), "c_")?, task_seq],
        )? != 1
    {
        return Err(Error::InvalidState("该卡已派发或结束".into()));
    }
    let basis = if method == "target_hint" {
        "来源建议自动派发"
    } else if event.actor == crate::store::events::Actor::Superagent {
        "superagent 指定"
    } else {
        "用户指定"
    };
    let (card, version) = board::record_assignment_card(tx, task_seq, seq, p, basis)?;
    event.data["card"] = json!(card);
    event.data["version"] = json!(version);
    event.data["basis"] = json!(basis);
    let assignment = AssignmentId::from_seq(seq);
    event.data["dispatch_method"] = json!(method);
    event.assignment = Some(assignment.clone());
    Ok(assignment)
}
