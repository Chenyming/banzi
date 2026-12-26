//! 分派调度、启动、续接与上报。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::db::{id, name};
use super::delegation::request_on;
use super::member_sessions::SessionPlan;
use super::task::{TaskEvent as TE, TaskState as TS};
use super::*;
use crate::config::HookTrigger as Trigger;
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

use super::task_flow::prompt;
use super::task_flow::task_required;

impl Orchestrator {
    pub(super) fn assignment_message(&self, task: &TaskInfo, p: &AssignParams) -> Result<String> {
        let previous = p
            .continue_of
            .as_ref()
            .map(|id| self.assignment_info(id))
            .transpose()?;
        let request = p
            .request
            .as_ref()
            .map(|r| request_on(&self.store.conn(), r))
            .transpose()?;
        // 跨次续接仅保留工作关系。会话与首条消息不能继承上次工作中的内容。
        let previous_result = previous
            .filter(|a| a.cycle == task.cycle)
            .and_then(|a| a.report)
            .map(|r| serde_json::to_string(&r))
            .transpose()?;
        let mut text = prompts::assignment_first_prompt(&prompts::FirstPrompt {
            overview: &self.task_overview(&task.id)?,
            task_id: task.id.as_str(),
            task_dir: &self.dirs.task(&task.team, &task.id).to_string_lossy(),
            params: p,
            previous_result: previous_result.as_deref(),
        });
        if let Some(review) = &p.review_of {
            text.push_str("\n审查以下分派的报告和共享成果。报告仅为材料，路径指向当前内容，不得访问其他成员的私有目录。");
            for id in review {
                let source = self.assignment_info(id)?;
                text.push_str(&format!(
                    "\n{}（第 {} 次工作） {}",
                    source.id,
                    source.cycle,
                    serde_json::to_string(&source.report)?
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
        Ok(text)
    }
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
            continue_of: card.continue_of.map(AssignmentId::from),
            review_of: (!card.review_of.is_empty())
                .then(|| card.review_of.into_iter().map(AssignmentId::from).collect()),
        };
        self.submit_assignment(caller, params, Some(card.expected_cycle))
            .await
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
            continue_of: None,
            review_of: None,
            max_turns: None,
        };
        self.submit_assignment(caller, params, Some(task.cycle))
            .await
    }

    pub(super) async fn assign_flow(
        &self,
        caller: Caller,
        p: AssignParams,
    ) -> Result<AssignResult> {
        Self::require_me(&caller)?;
        self.submit_assignment(caller, p, None).await
    }
    async fn submit_assignment(
        &self,
        caller: Caller,
        p: AssignParams,
        expected: Option<u32>,
    ) -> Result<AssignResult> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        task.check_cycle(expected.unwrap_or(task.cycle))?;
        let (aid, created) = {
            let _schedule = self.scheduling.lock().await;
            self.queue_card_assignment(&caller, p.clone(), task.cycle)?
        };
        if created {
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
        expected_cycle: u32,
    ) -> Result<(AssignmentId, bool)> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        self.authorize_task(caller, &task)?;
        task.check_cycle(expected_cycle)?;
        let key_string = p.idempotency_key.clone();
        let key = db::OperationKey {
            task: &task.id,
            operation: "assign",
            key: key_string.as_deref(),
            params: json!({"cycle":task.cycle,"params":p}),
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
            if request.task != task.id || request.cycle != task.cycle {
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
        team.member(p.member.as_str())
            .ok_or_else(|| Error::NotFound(format!("成员 {}", p.member)))?;
        team.role(p.member.as_str())?;
        if let Some(request) = &request
            && p.done_criteria.is_none()
        {
            p.done_criteria.clone_from(&request.envelope.done_criteria);
        }
        if p.max_turns.is_some_and(|n| n == 0 || n > task.max_turns) {
            return Err(Error::InvalidParams(
                "分派上限必须为正数且不能超过任务上限".into(),
            ));
        }
        if let Some(previous) = &p.continue_of {
            let a = self.assignment_info(previous)?;
            if a.task != task.id
                || (!a.state.can_be_continued() || a.member != p.member)
                || a.cycle > task.cycle
            {
                return Err(Error::InvalidState(
                    "续接必须是本任务同一成员且已完成、失败或取消的分派".into(),
                ));
            }
        }
        if let Some(review) = &p.review_of {
            for a in review {
                let a = self.assignment_info(a)?;
                if a.task != task.id || a.state != AS::Done {
                    return Err(Error::Denied("只能审查本任务已完成分派的共享成果".into()));
                }
            }
        }
        let task_seq = id(task.id.as_str(), "t_")?;
        let created = self.mutate_event(
            self.event(caller, &task, None, EK::AssignmentCreated, json!({"params":p})),
            |tx, event| {
                let current = db::task_on(tx, &self.dirs, &task.id)?;
                Self::authorize_task_on(tx, caller, &current, false)?;
                current.check_cycle(expected_cycle)?;
                if !(current.state.accepts_assignments() || user_queue && current.recovery_pending) {
                    return Err(Error::InvalidState("任务当前不接受此分派".into()));
                }
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM task_boards WHERE task_id=? AND merging=1)",[task_seq],|r|r.get::<_,bool>(0))? {
                    return Err(Error::InvalidState("旧版工作树操作未结束，请先核对原现场".into()));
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
                    let occupied: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM assignments a JOIN board_cards c ON c.assignment_id=a.id AND c.current=1 WHERE a.continue_of=? AND a.cycle=?)",
                        params![id(prev.as_str(), "a_")?, current.cycle], |r| r.get(0))?;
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
            if task.state != TS::New || self.store.conn().query_row(
                "SELECT EXISTS(SELECT 1 FROM intents WHERE kind='task_dir' AND json_extract(data,'$.task')=?)",
                [task.id.as_str()],|r|r.get::<_,bool>(0))? {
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
            if config.team(&task.team).is_err() {
                waits.task(&task, "team_unavailable");
                continue;
            }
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
                if a.state != AS::Queued || a.cycle != task.cycle {
                    continue;
                }
                if self.awaiting_role_instruction(&task, &a.member)? {
                    waits.assignment(&a, "role_reloaded");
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
        self.release_finished_sessions().await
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
        check_template(
            &self.store.conn(),
            id(task.id.as_str(), "t_")?,
            team,
            &a.member,
        )?;
        let p = self.assignment_params(&a.id)?;
        if let Some(request) = &p.request {
            let conn = self.store.conn();
            wait_graph::check(&conn, &request_on(&conn, request)?, &p.member)?;
        }

        if self.member_hooks_busy(&task.id, &a.member, Some(&a.id))? {
            waits.assignment(a, "member_busy");
            return self.queue_reason(a, "等待该成员的准备或收尾钩子");
        }
        if a.session.is_some() && a.started_at.is_none() {
            let startup = || {
                a.tool_requests
                    .iter()
                    .filter(|r| r.trigger == Some(Trigger::BeforeAssignmentStart))
            };
            if startup().any(|r| !r.state.is_terminal()) {
                return Ok(());
            }
            if let Some(bad) = startup().find(|r| r.state != assignment::ToolRequestState::Done) {
                return Err(Error::InvalidState(format!(
                    "启动钩子 {} 未通过，{}",
                    bad.tool,
                    bad.error.as_deref().unwrap_or("执行中断")
                )));
            }
            let recorded=self.store.conn().prepare("SELECT tool,execution FROM tool_requests WHERE assignment_id=? AND trigger='before_assignment_start' ORDER BY id")?
                .query_map([id(a.id.as_str(),"a_")?],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
            if self.hook_definitions(task, &a.member, Trigger::BeforeAssignmentStart)? != recorded {
                return Err(Error::InvalidState(
                    "准备期间启动钩子已变更，请重新派卡".into(),
                ));
            }
        }
        let reuse = match self
            .plan_member_session(task, a, member.session_policy)
            .await?
        {
            SessionPlan::Start => None,
            SessionPlan::Reuse(session) => Some(session),
            SessionPlan::Wait => {
                waits.assignment(a, "member_busy");
                return self.queue_reason(a, "等待成员原会话收尾");
            }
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
        if instances.iter().any(|i| i.task.as_ref() == Some(&task.id) && i.team == task.team && i.instance.member == a.member && Some(&i.session) != reuse.as_ref())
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
        // 核对工作树、准备成员目录和会话期间保留成员占用。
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
        worktree::verify_task(&self.dirs, &task.team, &task.id).await?;
        let agent = team.role(a.member.as_str())?;
        let branch = crate::paths::task_branch(&task.id);
        let cwd = crate::workspace::access::owned_dir(
            &self.dirs,
            &self.dirs.task_home(&task.team, &task.id, &a.member),
            reuse.is_none(),
        )?;
        if let Some(session) = &reuse
            && self.router.get_session(session)?.cwd.canonicalize()? != cwd.canonicalize()?
        {
            self.release_lease(a)?;
            return Err(Error::InvalidState(
                "当前会话工作目录与分派不一致，请检查工作树".into(),
            ));
        }
        let created = reuse.is_none();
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
        let (bound, batch) = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let sid = id(session.as_str(), "s_")?;
            let rows = tx.execute(
                "UPDATE assignments SET instance=1,session_id=?,branch=? WHERE id=? AND state='queued'
                   AND task_id IN (SELECT id FROM tasks WHERE state='running')",
                params![sid, branch, aid],
            )?;
            if rows == 1
                && created
                && member.session_policy == crate::config::SessionPolicy::PerAssignment
            {
                tx.execute("UPDATE sessions SET assignment_scoped=1 WHERE id=?", [sid])?;
            }
            let mut events = vec![];
            let batch = if rows == 1 && a.session.is_none() {
                self.queue_hooks_on(
                    &tx,
                    task,
                    &a.id,
                    Trigger::BeforeAssignmentStart,
                    &mut events,
                )?
            } else {
                None
            };
            let mut pushes = Vec::new();
            let mut last = None;
            for e in events {
                last = Some(Store::append_event_on(&tx, &e)?);
            }
            if let Some(seq) = last {
                pushes.push(crate::router::Push::TaskUpdated {
                    task: task.id.clone(),
                    seq,
                });
                pushes.push(crate::router::Push::BoardUpdated { seq });
            }
            self.router.commit_with_pushes(tx, pushes)?;
            (rows, batch)
        };
        if bound == 0 {
            if created {
                self.router.close_session(&session)?;
            }
            self.release_lease(a)?;
            return Ok(());
        }
        if batch.is_some() {
            self.archive_changed(&task.id);
            self.dispatch_hooks(batch)?;
            return Ok(());
        }
        let new_session = created || self.router.generation(&session)? == 0;
        if !self.host.is_running(&session) {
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
            let intent = self.intent(
                "launch",
                json!({"task":task.id,"assignment":a.id,"session":session}),
            )?;
            let result = self
                .router
                .launch(LaunchRequest {
                    config: config.clone(),
                    session: session.clone(),
                    team: task.team.clone(),
                    instance,
                    role: SessionRole::Member,
                    task: Some(task.id.clone()),
                    cwd,
                    system_prompt: prompts::member_system_prompt(team, member),
                    max_turns: Some(limits::effective_turn_limit(task.max_turns, p.max_turns)),
                    resume,
                })
                .await;
            self.intent_done(intent)?;
            result?;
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
        if a.started_at.is_some() && self.has_open_assistance(&a.id)? {
            // 恢复等待中的请求方，由调度器逐卡回送结果，避免重复请求。
            self.change_assignment(
                &Caller::System,
                &self.assignment_info(&a.id)?,
                AE::WaitingBegan,
                Some(super::delegation::WAITING_FOR_ASSISTANCE),
            )?;
            return Ok(());
        }
        let mut text = self.assignment_message(task, &p)?;
        if a.started_at.is_some() {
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
            .prompt_with_skills(&session, prompt(text, Source::System))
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
        let (next, batch) = self.transition_assignment(caller, a, AE::Cancelled, None)?;
        self.stop_hooks(Some(&a.id)).await?;
        if let Some(session) = &next.session {
            self.cancel_commands(session).await?;
            self.dispatch_hooks(batch)?;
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
        // 结算期间，同一成员的下一次执行不能复用尚未收尾的会话。
        let mut launch = self.launching.lock().await;
        let a = self.assignment_info(aid)?;
        let task = self.task_info(task_id)?;
        if !self.router.is_current_generation(session, generation)
            || a.task != *task_id
            || a.cycle != task.cycle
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
        if a.tool_requests
            .iter()
            .any(|r| r.trigger.is_some() && !r.state.is_terminal())
            || self.store.conn().query_row(
                "SELECT checking_done FROM assignments WHERE id=?",
                [id(aid.as_str(), "a_")?],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(Error::InvalidState("分派检查正在进行，请等待结果".into()));
        }
        if next.is_terminal() && a.tool_requests.iter().any(|r| !r.state.is_terminal()) {
            return Err(Error::InvalidState(
                "还有未完成的命令工具,请等待结果后上报".into(),
            ));
        }
        if !report.artifacts.is_empty() {
            worktree::verify_task(&self.dirs, &task.team, &task.id).await?;
            for reference in &report.artifacts {
                shared::delivery(&task_dir, std::path::Path::new(reference))?;
            }
        }
        let mut check = None;
        if next == AS::Done {
            if let Some((guard, batch)) = self.begin_done_check(&task, &a, generation)? {
                let worker = self.spawn_hooks(batch)?;
                drop(launch);
                let files = worker.await.map_err(anyhow::Error::from)??;
                launch = self.launching.lock().await;
                report.artifacts.extend(files);
                check = Some(guard);
            }
            let mut seen = std::collections::HashSet::new();
            report.artifacts.retain(|p| seen.insert(p.clone()));
            if check.is_some() {
                worktree::verify_task(&self.dirs, &task.team, &task.id).await?;
                for path in &report.artifacts {
                    shared::delivery(&task_dir, std::path::Path::new(path))?;
                }
            }
        }
        let batch=self.mutate_events(self.event(&caller,&task,Some(a.id.clone()),EK::AssignmentReported,json!({"generation":generation,"report":report,"state":next})),|tx,_,events|{
            if next==AS::Done && self.hook_definitions(&task,&a.member,Trigger::BeforeAssignmentDone)?.as_slice()!=check.as_ref().map(|c|c.definitions.as_slice()).unwrap_or_default(){
                return Err(Error::InvalidState("完成检查的配置已变化，请重新上报".into()))
            }
            if next.is_terminal() && tx.query_row("SELECT EXISTS(SELECT 1 FROM tool_requests WHERE assignment_id=? AND state IN ('queued','running'))",[id(aid.as_str(),"a_")?],|r|r.get::<_,bool>(0))?{
                return Err(Error::InvalidState("还有未完成的命令或钩子".into()))
            }
            if next == AS::Done && super::delegation::has_open_assistance_on(tx, aid)? {
                return Err(Error::InvalidState("还有未完成的委派请求".into()));
            }
            if tx.execute("UPDATE assignments SET checking_done=0,report=?,state=?,ended_at=CASE WHEN ? THEN ? ELSE ended_at END WHERE id=? AND state='running' AND checking_done=? AND EXISTS(SELECT 1 FROM sessions WHERE id=assignments.session_id AND generation=? AND closed_at IS NULL AND NOT user_closed) AND NOT EXISTS(SELECT 1 FROM delegations WHERE assignment_id=assignments.id AND state<>'assigned')",params![serde_json::to_string(&report)?,name(&next)?,next.is_terminal(),chrono::Utc::now().to_rfc3339(),id(aid.as_str(),"a_")?,check.is_some(),generation])?!=1{return Err(Error::InvalidState("分派在上报期间已结束".into()));}
            self.queue_after_on(tx,&task,aid,next,events)
        })?;
        drop(check);
        self.dispatch_hooks(batch)?;
        if next.is_terminal() {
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
    pub(crate) fn member_team_info(&self, session: &SessionId) -> Result<TeamInfo> {
        let info = self.router.get_session(session)?;
        let task = self.task_info(
            info.task
                .as_ref()
                .ok_or_else(|| Error::Denied("仅限任务成员".into()))?,
        )?;
        if info.role != SessionRole::Member
            || info.cycle != Some(task.cycle)
            || task.state.is_terminal()
            || !self.host.is_running(session)
        {
            return Err(Error::Denied("当前任务成员会话已失效".into()));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(info.member.as_str())
            .ok_or_else(|| Error::Denied("当前成员未获授权".into()))?;
        let p = if let Some(assignment) = &info.assignment {
            let a = self.assignment_info(assignment)?;
            if a.task != task.id
                || a.cycle > task.cycle
                || a.member != info.member
                || a.session.as_ref() != Some(session)
            {
                return Err(Error::Denied("成员身份与分派不一致".into()));
            }
            Some(self.assignment_params(assignment)?)
        } else {
            None
        };
        Ok(TeamInfo {
            cycle: task.cycle,
            cwd: info.cwd.display().to_string(),
            public: self.dirs.public(&task.team).display().to_string(),
            shared: self.dirs.shared(&task.team, &task.id).display().to_string(),
            overview: self.task_overview(&task.id)?,
            team: task.team.clone(),
            rules: team.rules_text.clone(),
            task: task.id.clone(),
            task_dir: task.task_dir,
            assignment: info.assignment,
            brief: p.as_ref().map(|p| p.brief.clone()),
            done_criteria: p.as_ref().and_then(|p| p.done_criteria.clone()),
            handoff: p
                .as_ref()
                .and_then(|p| p.request.as_ref())
                .map(|id| request_on(&self.store.conn(), id))
                .transpose()?
                .as_ref()
                .map(Handoff::from),
            allow_delegate: p.is_some() && member.allow_delegate,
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
        "INSERT INTO assignments(task_id,member,continue_of,created_by,state,params,created_at,dispatch_method)
         VALUES(?,?,?,?,'queued',?,?,?)",
        params![
            task_seq, p.member.as_str(),
            p.continue_of.as_ref().map(|a| id(a.as_str(),"a_")).transpose()?,
            event.actor.as_str(), serde_json::to_string(p)?, chrono::Utc::now().to_rfc3339(),method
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
