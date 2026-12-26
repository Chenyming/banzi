//! 任务卡投递、执行绑定与结果回送。

use super::assignment::AssignmentState as AS;
use super::db::{decode, decode_name, id, name};
use super::*;
use crate::error::Error;
use crate::ids::DelegationId;
use crate::router::TurnState;
use crate::router::attention::AttentionKind::Delegation;
use crate::store::events::EventKind as EK;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::json;
use std::path::Path;

use DelegationState as State;

pub(super) const WAITING_FOR_ASSISTANCE: &str = "等待委派请求";

pub(super) fn has_open_assistance_on(conn: &Connection, assignment: &AssignmentId) -> Result<bool> {
    Ok(conn.query_row("SELECT EXISTS(SELECT 1 FROM delegations WHERE requester_id=? AND delivered=0 AND mode='assist')",
        [id(assignment.as_str(), "a_")?], |row| row.get(0))?)
}

/// 用户开启自动派发后，只按精确的成员 ID 处理。校验失败仍保留待派卡。
pub(super) fn suggested_assignment(
    conn: &Connection,
    team: &crate::config::TeamConfig,
    req: &DelegationInfo,
    hint: &str,
) -> Result<AssignParams> {
    let task = id(req.task.as_str(), "t_")?;
    let member = MemberId::from(hint);
    if team.member(hint).is_none() {
        return Err(Error::InvalidParams("建议目标不在可执行成员中".into()));
    }
    super::assign_flow::check_template(conn, task, team, &member)?;
    if let Some(reason) = board::edit_blocked(conn, task)? {
        return Err(Error::InvalidState(reason));
    }
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM breakers WHERE target=?)",
        [format!("member:{}/{}", team.name, hint)],
        |r| r.get::<_, bool>(0),
    )? {
        return Err(Error::InvalidState("建议成员已熔断".into()));
    }
    wait_graph::check(conn, req, &member)?;
    Ok(AssignParams {
        memory_refs: vec![],
        task: Some(req.task.clone()),
        member,
        idempotency_key: None,
        request: Some(req.id.clone()),
        brief: req.envelope.brief.clone(),
        done_criteria: req.envelope.done_criteria.clone(),
        continue_of: None,
        review_of: None,
        max_turns: None,
    })
}

pub(super) fn read_request(row: &Row<'_>) -> rusqlite::Result<DelegationInfo> {
    Ok(DelegationInfo {
        cycle: row.get("cycle")?,
        delivered: row.get("delivered")?,
        envelope: decode(row.get("envelope")?)?,
        id: DelegationId::from_seq(row.get("id")?),
        task: TaskId::from_seq(row.get("task_id")?),
        requester: AssignmentId::from_seq(row.get("requester_id")?),
        assignment: row
            .get::<_, Option<i64>>("assignment_id")?
            .map(AssignmentId::from_seq),
        state: decode_name(row.get("status")?)?,
        report: row
            .get::<_, Option<String>>("report")?
            .map(decode)
            .transpose()?,
        reason: row
            .get::<_, Option<String>>("reason")?
            .or(row.get("wait_reason")?),
        created_at: row.get("created_at")?,
    })
}

pub(super) fn request_on(conn: &Connection, request: &DelegationId) -> Result<DelegationInfo> {
    conn.query_row(
        "SELECT * FROM delegation_status WHERE id=?",
        [id(request.as_str(), "c_")?],
        read_request,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("委派请求 {request}")))
}

/// 与业务变更同事务更新会话卡片，重启、取消任务及执行方终态也经过此处。
pub(super) fn session_cards(
    conn: &Connection,
    event: &crate::store::events::BusinessEvent,
) -> Result<Vec<crate::event::SessionEvent>> {
    use crate::event::{DelegationStatus as C, EventPayload, Source};
    use crate::router::Router;
    let mut out = Vec::new();
    let Some(task) = &event.task else {
        return Ok(out);
    };
    if event.kind == EK::AssignmentReported
        && let Some(a) = &event.assignment
    {
        let session: Option<i64> = conn.query_row(
            "SELECT session_id FROM assignments WHERE id=?",
            [id(a.as_str(), "a_")?],
            |r| r.get(0),
        )?;
        if let Some(session) = session {
            let report: ReportParams = serde_json::from_value(event.data["report"].clone())?;
            let payload = EventPayload::MemberReport {
                assignment_id: a.to_string(),
                generation: event.data["generation"].as_i64().unwrap_or_default(),
                request_id: report.request_id.map(|id| id.to_string()),
                status: report.status,
                summary: report.summary,
                result: (!report.result.is_null()).then_some(report.result),
                artifacts: report.artifacts,
            };
            out.push(Router::append_event(
                conn,
                &SessionId::from_seq(session),
                Source::Agent,
                Some(a),
                payload,
            )?);
        }
    }
    if !matches!(
        event.kind,
        EK::BoardChanged
            | EK::DelegationRequested
            | EK::DelegationStateChanged
            | EK::AssignmentCreated
            | EK::AssignmentStateChanged
            | EK::AssignmentReported
            | EK::TaskStateChanged
            | EK::DaemonRecovered
            | EK::TaskHandedOver
            | EK::SessionCreated
    ) {
        return Ok(out);
    }
    let mut stmt=conn.prepare("SELECT c.*, a.member AS from_member, a.session_id AS requester_session, e.member AS executor, (SELECT max(s.id) FROM sessions s WHERE s.task_id=c.task_id AND s.cycle=t.cycle AND s.role='superagent' AND t.driver<>'me') AS lead FROM delegation_status c JOIN assignments a ON a.id=c.requester_id JOIN tasks t ON t.id=c.task_id LEFT JOIN assignments e ON e.id=c.assignment_id WHERE c.task_id=? AND c.cycle=t.cycle")?;
    let rows = stmt.query_map([id(task.as_str(), "t_")?], |r| {
        Ok((
            read_request(r)?,
            r.get::<_, Option<i64>>("requester_session")?,
            r.get::<_, Option<i64>>("lead")?,
            r.get::<_, Option<String>>("executor")?,
            r.get::<_, String>("from_member")?,
        ))
    })?;
    for row in rows {
        let (request, member, lead, executor, from_member) = row?;
        let status = match request.state {
            State::Pending => C::AwaitingDispatch,
            State::Assigned => C::Dispatched,
            State::Done => C::Completed,
            State::Failed => C::Failed,
            State::Interrupted => C::Interrupted,
            State::Cancelled => C::Cancelled,
        };
        for session in [member, lead].into_iter().flatten() {
            let current:Option<String>=conn.query_row("SELECT json_extract(event,'$.event.status') FROM snapshot_entries WHERE session_id=? AND event_type='delegate_envelope_updated' AND card_id=? ORDER BY seq DESC LIMIT 1",params![session,request.id.as_str()],|r|r.get(0)).optional()?;
            if current.as_deref() == Some(&name(&status)?) {
                continue;
            }
            let session = SessionId::from_seq(session);
            let mode = name(&request.envelope.mode)?;
            let payload = |status| EventPayload::DelegateEnvelopeUpdated {
                request_id: request.id.to_string(),
                kind: Some(mode.clone()),
                from_member: from_member.clone(),
                from_assignment: request.requester.to_string(),
                refs: request.envelope.refs.clone(),
                artifacts: request
                    .report
                    .as_ref()
                    .map(|r| r.artifacts.clone())
                    .unwrap_or_default(),
                status,
                executor_member: executor.clone(),
                executor_assignment: request.assignment.as_ref().map(ToString::to_string),
                summary: request
                    .report
                    .as_ref()
                    .map(|r| r.summary.clone())
                    .or_else(|| request.reason.clone())
                    .or_else(|| Some(request.envelope.summary.clone())),
                log_path: None,
            };
            if current.is_none() && status == C::AwaitingDispatch {
                out.push(Router::append_event(
                    conn,
                    &session,
                    Source::System,
                    Some(&request.requester),
                    payload(C::Accepted),
                )?);
            }
            out.push(Router::append_event(
                conn,
                &session,
                Source::System,
                Some(&request.requester),
                payload(status),
            )?);
        }
    }
    Ok(out)
}

impl Orchestrator {
    pub(super) fn delegations(&self, task: &TaskId) -> Result<Vec<DelegationInfo>> {
        let conn = self.store.conn();
        Ok(conn
            .prepare("SELECT * FROM delegation_status WHERE task_id=? ORDER BY id")?
            .query_map([id(task.as_str(), "t_")?], read_request)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn has_open_assistance(&self, assignment: &AssignmentId) -> Result<bool> {
        has_open_assistance_on(&self.store.conn(), assignment)
    }

    pub async fn request_delegate(
        &self,
        caller: Caller,
        envelope: DelegateParams,
    ) -> Result<DelegationInfo> {
        let Caller::Member { session, .. } = &caller else {
            return Err(Error::Denied("只有成员能发起委派请求".into()));
        };
        let generation = self.router.generation(session)?;
        self.request_delegate_at(caller, generation, envelope).await
    }

    pub(crate) async fn request_delegate_at(
        &self,
        caller: Caller,
        generation: i64,
        envelope: DelegateParams,
    ) -> Result<DelegationInfo> {
        let Caller::Member {
            task,
            assignment,
            session,
        } = &caller
        else {
            return Err(Error::Denied("只有执行成员可以投递任务卡".into()));
        };
        let task = self.task_info(task)?;
        let requester = self.assignment_info(assignment)?;
        if requester.task != task.id
            || requester.session.as_ref() != Some(session)
            || requester.state != AS::Running
            || !task.state.accepts_assignments()
        {
            return Err(Error::InvalidState("当前分派不能发起委派请求".into()));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        if !team
            .member(requester.member.as_str())
            .is_some_and(|m| m.allow_delegate)
        {
            return Err(Error::Denied("当前成员无投卡权限".into()));
        }
        if [&envelope.summary, &envelope.brief]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            return Err(Error::InvalidParams("委派概要和说明不能为空".into()));
        }
        let root = self.dirs.task(&task.team, &task.id);
        for path in &envelope.refs {
            crate::workspace::shared::delivery(&root, Path::new(path))?;
        }
        let task_seq = id(task.id.as_str(), "t_")?;
        let requester_seq = id(assignment.as_str(), "a_")?;
        let request = self.mutate_events(
            self.event(&caller, &task, Some(assignment.clone()), EK::DelegationRequested, json!({
                "envelope":envelope
            })),
            |tx, event, following| {
                let running: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM assignments a JOIN tasks t ON t.id=a.task_id
                    JOIN sessions s ON s.id=a.session_id
                    WHERE a.id=?1 AND s.id=?2 AND s.generation=?3 AND s.closed_at IS NULL AND a.state='running' AND t.state='running')",
                    params![requester_seq,id(session.as_str(),"s_")?,generation], |row| row.get(0),
                )?;
                if !running {
                    return Err(Error::InvalidState("分派已停止接受委派请求".into()));
                }
                limits::check_new_card(tx, task_seq)?;
                let now = chrono::Utc::now();
                tx.execute(
                    "INSERT INTO delegations(task_id,requester_id,created_at,envelope) VALUES(?,?,?,?)",
                    params![task_seq, requester_seq, now.to_rfc3339(),serde_json::to_string(&envelope)?],
                )?;
                let request = DelegationId::from_seq(tx.last_insert_rowid());
                tx.execute("UPDATE task_boards SET revision=revision+1 WHERE task_id=?", [task_seq])?;
                event.data["request"] = json!(request);
                let current=db::task_on(tx,&self.dirs,&task.id)?;
                if current.hint_dispatch && let Some(hint)=envelope.target_hint.as_deref().filter(|s|!s.trim().is_empty()){
                    let req=request_on(tx,&request)?;
                    match suggested_assignment(tx,team,&req,hint) {
                        Ok(p) => {
                            let mut bound=self.event(&caller,&current,None,EK::AssignmentCreated,json!({"params":p}));
                            let aid=super::assign_flow::bind_card(tx,task_seq,&p,&mut bound,"target_hint")?;
                            following.push(bound);
                            if current.driver==super::task::Driver::Collab && let Some(lead)=&current.superagent_session{
                                Self::save_wake(tx,lead,&wake::Wake::Notice{text:format!("{} 建议的卡 {request} 已自动派给 {hint}（{aid}）：{}", requester.member, envelope.summary)})?;
                            }
                        }
                        Err(e @ (Error::InvalidState(_) | Error::Denied(_) | Error::InvalidParams(_)))=>{
                            let reason=format!("建议目标 {hint} 未采用：{e}");
                            tx.execute("UPDATE delegations SET reason=? WHERE id=?",params![reason,id(request.as_str(),"c_")?])?;
                            event.data["reason"]=json!(reason);
                        }
                        Err(e)=>return Err(e)
                    }
                }
                Ok(request)
            },
        )?;
        let info = request_on(&self.store.conn(), &request)?;
        // 受理成功即可应答，分派和唤醒交给调度器。
        if let Some(orchestrator) = self.self_ref.get().and_then(std::sync::Weak::upgrade) {
            tokio::spawn(async move {
                if let Err(error) = orchestrator.schedule().await {
                    tracing::error!(%error, "委派请求调度失败");
                }
            });
        }
        Ok(info)
    }

    pub async fn lookup_result(
        &self,
        caller: Caller,
        reference: ResultRef,
    ) -> Result<LookupResult> {
        match (reference.assignment, reference.request) {
            (Some(assignment), None) => Ok(LookupResult::Assignment(Box::new(
                self.get_result(caller, AssignmentRef { assignment })
                    .await?,
            ))),
            (None, Some(request)) => {
                let info = request_on(&self.store.conn(), &request)?;
                self.authorize_task_lookup(&caller, &self.task_info(&info.task)?)?;
                Ok(LookupResult::Delegation(Box::new(info)))
            }
            _ => Err(Error::InvalidParams("请指定一个分派或委派请求".into())),
        }
    }

    pub async fn cancel_request(
        &self,
        caller: Caller,
        reference: ToolRequestRef,
    ) -> Result<RequestResult> {
        Self::require_me(&caller)?;
        if !reference.request.as_str().starts_with("c_") {
            return Ok(RequestResult::Command(Box::new(
                self.cancel_tool(caller, reference).await?,
            )));
        }
        let request = DelegationId::from(reference.request.to_string());
        let info = request_on(&self.store.conn(), &request)?;
        let task = self.task_info(&info.task)?;
        self.authorize_task(&caller, &task)?;
        if info.state.is_terminal() {
            return Err(Error::InvalidState("委派请求已经结束".into()));
        }
        if let Some(assignment) = &info.assignment {
            self.require_assignment_control(&caller, &self.assignment_info(assignment)?)?;
        }
        self.abort_delegation(&caller, &task, &info, State::Cancelled, "已取消")
            .await?;
        self.schedule().await?;
        Ok(RequestResult::Delegation(Box::new(request_on(
            &self.store.conn(),
            &request,
        )?)))
    }

    pub(super) async fn reconcile_delegations(&self, task: &TaskInfo) -> Result<()> {
        let task_seq = id(task.id.as_str(), "t_")?;
        let requests = {
            let conn = self.store.conn();
            conn.prepare("SELECT * FROM delegation_status WHERE task_id=?1 AND cycle=(SELECT cycle FROM tasks WHERE id=?1) AND (status IN ('pending','assigned') OR delivered=0) ORDER BY id")?
                .query_map([task_seq], |row| Ok((read_request(row)?, row.get::<_, Option<String>>("notified_driver")?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (mut request, notified) in requests {
            let requester = self.assignment_info(&request.requester)?;
            let seq = id(request.id.as_str(), "c_")?;
            if request.envelope.mode == DelegateMode::Assist
                && matches!(requester.state, AS::Queued | AS::Interrupted)
            {
                // 主动重载的来源不再恢复。回送结果只更新原委派，不按成员重新寻找接收者。
                if requester.state == AS::Interrupted
                    && request.state.is_terminal()
                    && self.store.conn().query_row(
                        "SELECT EXISTS(SELECT 1 FROM role_reloads WHERE assignment_id=?)",
                        [id(requester.id.as_str(), "a_")?],
                        |row| row.get::<_, bool>(0),
                    )?
                {
                    self.store
                        .conn()
                        .execute("UPDATE delegations SET delivered=1 WHERE id=?", [seq])?;
                }
                continue;
            }
            if !request.state.is_terminal()
                && requester.state.is_terminal()
                && request.envelope.mode == DelegateMode::Assist
            {
                self.abort_delegation(
                    &Caller::System,
                    task,
                    &request,
                    State::Cancelled,
                    "请求方分派已结束",
                )
                .await?;
                request = request_on(&self.store.conn(), &request.id)?;
            }
            if !task.state.accepts_assignments() {
                continue;
            }
            if request.state != State::Pending && notified.is_some() {
                self.close_delegation_notice(&Caller::System, &request.id, "settled")?;
            }
            if request.state == State::Pending {
                // 待分派请求通知用户，自动驱动时也唤醒带队人。
                if notified.as_deref() != Some("me") {
                    self.notify_request(task, &request)?;
                    if task.driver.auto_wake()
                        && self.board_plan(&task.id)?.hold.is_none()
                        && let Some(session) = &task.superagent_session
                        && self.host.is_running(session)
                    {
                        self.enqueue_wake(session, &wake::Wake::Notice {
                            text: format!("{} 提交了待分派卡 {}：{}。用 status 查看说明，用 assign_card 选择执行成员。",
                                requester.member, request.id, request.envelope.summary),
                        })?;
                        self.flush_wakes(session).await?;
                    }
                }
            } else if request.state.is_terminal() {
                if let Some(session) = requester.session.as_ref().filter(|_| {
                    request.envelope.mode == DelegateMode::Assist && !requester.state.is_terminal()
                }) {
                    // 来源会话空闲时逐条回送。
                    if requester.state != AS::Waiting
                        || requester.wait_reason.as_deref() != Some(WAITING_FOR_ASSISTANCE)
                        || self.router.turn_state(session) != TurnState::Idle
                    {
                        continue;
                    }
                    let owner = id(requester.id.as_str(), "a_")?;
                    if !board::may_start(&self.store.conn(), task_seq, owner)? {
                        continue;
                    }
                    let mut text = format!(
                        "委派 {} 的结果：{}",
                        request.id,
                        json!({"request_id":request.id,"requester":request.requester,"assignment":request.assignment,"state":request.state,"report":request.report,"reason":request.reason})
                    );
                    if self.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM events WHERE kind='assignment_state_changed' AND assignment_id=? AND json_extract(data,'$.recovered')=1)",[owner],|r|r.get::<_,bool>(0))? {
                        text = format!("{}\n恢复任务 {}，原分工：{}，验收条件：{:?}\n{text}",self.task_overview(&task.id)?,requester.id,requester.brief,requester.done_criteria);
                    }
                    let event = self.event(
                        &Caller::System,
                        task,
                        Some(requester.id.clone()),
                        EK::AssignmentStateChanged,
                        json!({"from":"waiting","state":"running",
                        "requests":[request.id] }),
                    );
                    let result = self.mutate(event, |tx| {
                        if !board::may_start(tx, task_seq, owner)? {
                            return Err(Error::InvalidState("任务板已暂停".into()));
                        }
                        let count = tx.execute(
                            "UPDATE delegations SET delivered=1 WHERE requester_id=? AND id=? AND delivered=0",
                            params![owner, seq])?;
                        let resumed = tx.execute(
                            "UPDATE assignments SET state='running',wait_reason=NULL WHERE id=? AND state='waiting' AND wait_reason=?",
                            params![owner, WAITING_FOR_ASSISTANCE])?;
                        if count != 1 || resumed != 1 {
                            return Err(Error::InvalidState("委派请求已变更".into()));
                        }
                        Self::save_wake(tx, session, &wake::Wake::Notice { text })
                    });
                    match result {
                        Ok(()) => {}
                        Err(Error::InvalidState(_)) => continue,
                        Err(error) => return Err(error),
                    }

                    self.flush_wakes(session).await?;
                } else {
                    self.store
                        .conn()
                        .execute("UPDATE delegations SET delivered=1 WHERE id=?", [seq])?;
                }
            }
        }
        Ok(())
    }

    fn notify_request(&self, task: &TaskInfo, request: &DelegationInfo) -> Result<()> {
        let title = format!(
            "委派请求 {} 等待分派：{}",
            request.id, request.envelope.summary
        );
        self.task_attention(task, Delegation, &title,
            json!({"request":request.id,"assignment":request.requester,"envelope":request.envelope}), &[])?;
        let changed = self.store.conn().execute(
            "UPDATE delegations SET notified_driver='me' WHERE id=? AND state='pending'",
            [id(request.id.as_str(), "c_")?],
        )?;
        if changed == 0 {
            self.close_delegation_notice(&Caller::System, &request.id, "settled")?;
        }
        Ok(())
    }

    pub(super) fn close_delegation_notice(
        &self,
        caller: &Caller,
        request: &DelegationId,
        reason: &str,
    ) -> Result<()> {
        let items = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .filter(|item| item.kind == Delegation && item.payload["request"] == request.as_str())
            .collect::<Vec<_>>();
        self.resolve_notices(caller, &items, reason)
    }

    async fn abort_delegation(
        &self,
        caller: &Caller,
        task: &TaskInfo,
        request: &DelegationInfo,
        state: State,
        reason: &str,
    ) -> Result<()> {
        let changed = self.mutate(
            self.event(
                caller,
                task,
                request.assignment.clone(),
                EK::DelegationStateChanged,
                json!({"request":request.id,"state":state,"reason":reason}),
            ),
            |tx| {
                if tx.execute(
                    "UPDATE delegations SET state=?,reason=? WHERE id=? AND id IN
                 (SELECT id FROM delegation_status WHERE status IN ('pending','assigned'))",
                    params![name(&state)?, reason, id(request.id.as_str(), "c_")?],
                )? != 1
                {
                    return Err(Error::InvalidState("委派请求已经结束".into()));
                }
                Ok(())
            },
        );
        match changed {
            Ok(()) => {}
            Err(Error::InvalidState(_)) if matches!(caller, Caller::System) => return Ok(()),
            Err(error) => return Err(error),
        }
        if let Some(id) = &request.assignment {
            let a = self.assignment_info(id)?;
            if !a.state.is_terminal() {
                self.stop_assignment(caller, &a).await?;
            }
        }
        self.close_delegation_notice(caller, &request.id, &name(&state)?)
    }
}
