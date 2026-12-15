//! 项目组能力请求：指定成员和结构化回送。

use super::assignment::AssignmentState as AS;
use super::db::{decode, decode_name, id, name};
use super::*;
use crate::error::Error;
use crate::ids::CapabilityRequestId;
use crate::router::TurnState;
use crate::router::attention::AttentionKind::CapabilityRequest;
use crate::store::events::EventKind as EK;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

use CapabilityRequestState as State;

pub(super) const WAITING_FOR_CAPABILITY: &str = "等待能力请求";

fn read_request(row: &Row<'_>) -> rusqlite::Result<CapabilityRequestInfo> {
    Ok(CapabilityRequestInfo {
        envelope: decode(row.get("envelope")?)?,
        id: CapabilityRequestId::from_seq(row.get("id")?),
        task: TaskId::from_seq(row.get("task_id")?),
        requester: AssignmentId::from_seq(row.get("requester_id")?),
        assignment: row
            .get::<_, Option<i64>>("assignment_id")?
            .map(AssignmentId::from_seq),
        capability: row.get("capability")?,
        args: decode(row.get("args")?)?,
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

pub(super) fn request_on(
    conn: &Connection,
    request: &CapabilityRequestId,
) -> Result<CapabilityRequestInfo> {
    conn.query_row(
        "SELECT * FROM capability_status WHERE id=?",
        [id(request.as_str(), "c_")?],
        read_request,
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("能力请求 {request}")))
}

/// 与业务变更同事务更新会话卡片，重启、取消任务及执行方终态也经过此处。
pub(super) fn session_cards(
    conn: &Connection,
    event: &crate::store::events::BusinessEvent,
) -> Result<Vec<crate::event::SessionEvent>> {
    use crate::event::{CapabilityStatus as C, EventPayload, Source};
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
            | EK::CapabilityRequested
            | EK::CapabilityStateChanged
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
    let mut stmt=conn.prepare("SELECT c.*, a.member AS from_member, a.session_id AS requester_session, e.member AS executor, (SELECT max(s.id) FROM sessions s WHERE s.task_id=c.task_id AND s.role='superagent' AND t.driver<>'me') AS lead FROM capability_status c JOIN assignments a ON a.id=c.requester_id JOIN tasks t ON t.id=c.task_id LEFT JOIN assignments e ON e.id=c.assignment_id WHERE c.task_id=?")?;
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
            State::TimedOut => C::Timeout,
            State::Interrupted => C::Interrupted,
            State::Cancelled => C::Cancelled,
        };
        for session in [member, lead].into_iter().flatten() {
            let current:Option<String>=conn.query_row("SELECT json_extract(event,'$.event.status') FROM snapshot_entries WHERE session_id=? AND event_type='delegate_envelope_updated' AND card_id=? ORDER BY seq DESC LIMIT 1",params![session,request.id.as_str()],|r|r.get(0)).optional()?;
            if current.as_deref() == Some(&name(&status)?) {
                continue;
            }
            let session = SessionId::from_seq(session);
            let payload = |status| EventPayload::DelegateEnvelopeUpdated {
                request_id: request.id.to_string(),
                kind: request.envelope.kind.clone(),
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
fn validate(schema: &Value, value: &Value) -> Result<()> {
    jsonschema::validator_for(schema)
        .map_err(|error| Error::Config(error.to_string()))?
        .validate(value)
        .map_err(|error| Error::InvalidParams(format!("能力请求的 schema 校验失败：{error}")))
}

pub(super) fn uses_worker(a: &AssignmentInfo) -> bool {
    !a.state.is_terminal()
        && a.state != AS::Queued
        && !(a.state == AS::Waiting && a.wait_reason.as_deref() == Some(WAITING_FOR_CAPABILITY))
}

impl Orchestrator {
    pub(super) fn capability_requests(&self, task: &TaskId) -> Result<Vec<CapabilityRequestInfo>> {
        let conn = self.store.conn();
        Ok(conn
            .prepare("SELECT * FROM capability_status WHERE task_id=? ORDER BY id")?
            .query_map([id(task.as_str(), "t_")?], read_request)?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn has_open_capability(&self, assignment: &AssignmentId) -> Result<bool> {
        Ok(self.store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM capability_status WHERE requester_id=? AND delivered=0)",
            [id(assignment.as_str(), "a_")?],
            |row| row.get(0),
        )?)
    }

    pub async fn request_delegate(
        &self,
        caller: Caller,
        envelope: DelegateParams,
    ) -> Result<CapabilityRequestInfo> {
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
    ) -> Result<CapabilityRequestInfo> {
        let Caller::Member {
            task,
            assignment,
            session,
        } = &caller
        else {
            return Err(Error::Denied("只有成员能请求项目组能力".into()));
        };
        let task = self.task_info(task)?;
        let requester = self.assignment_info(assignment)?;
        if requester.task != task.id
            || requester.session.as_ref() != Some(session)
            || requester.state != AS::Running
            || !task.state.accepts_assignments()
        {
            return Err(Error::InvalidState("当前分派不能发起能力请求".into()));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        if [&envelope.summary, &envelope.brief, &envelope.done_criteria]
            .iter()
            .any(|s| s.trim().is_empty())
        {
            return Err(Error::InvalidParams(
                "委派摘要、说明和验收标准不能为空".into(),
            ));
        }
        let capability = envelope
            .kind
            .as_ref()
            .map(|kind| {
                team.capability(kind)
                    .filter(|c| c.requesters.contains(&requester.member.0))
                    .ok_or_else(|| Error::Denied("该能力不在成员的请求范围内".into()))
            })
            .transpose()?;
        let args = envelope.args.clone().unwrap_or_else(|| json!({}));
        if let Some(c) = capability {
            validate(&c.input_schema, &args)?;
        } else if envelope.args.is_some() {
            return Err(Error::InvalidParams("args 需要指定能力 kind".into()));
        }
        if capability.is_none() {
            board::result_validator(envelope.result_format.as_deref())?;
        }
        let root = self.dirs.task(&task.team, &task.id);
        for path in &envelope.refs {
            let file = crate::workspace::shared::checked_path(&root, Path::new(path))?;
            let task_root = root.canonicalize()?;
            if !file.is_file()
                || !(file.starts_with(task_root.join("artifacts"))
                    || file.starts_with(task_root.join("records")))
            {
                return Err(Error::Denied("refs 必须引用交付文件或任务记录".into()));
            }
        }
        if let Some(snapshot) = &envelope.source_snapshot {
            let snapshot = self.snapshot_on(&self.store.conn(), &task.id, snapshot)?;
            if snapshot.source != *assignment || capability.is_some() {
                return Err(Error::InvalidParams(
                    "快照委派须引用当前分派的源码快照，并省略能力类型".into(),
                ));
            }
        }
        let kind = envelope.kind.as_deref().unwrap_or("");
        self.checkout_source(&task.id, assignment, &args)?;
        if kind == "checkout"
            && let Some(revision) = args["revision"].as_str()
            && (!(revision.len() == 40 || revision.len() == 64)
                || !revision.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err(Error::InvalidParams(
                "检出请求需要完整的 Git 提交 SHA".into(),
            ));
        }
        let task_seq = id(task.id.as_str(), "t_")?;
        let requester_seq = id(assignment.as_str(), "a_")?;
        let request = self.mutate_event(
            self.event(&caller, &task, Some(assignment.clone()), EK::CapabilityRequested, json!({
                "capability": kind, "args": args, "envelope":envelope
            })),
            |tx, event| {
                let running: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM assignments a JOIN tasks t ON t.id=a.task_id
                    JOIN sessions s ON s.id=a.session_id
                    WHERE a.id=?1 AND s.id=?2 AND s.generation=?3 AND s.closed_at IS NULL AND a.state='running' AND t.state='running')",
                    params![requester_seq,id(session.as_str(),"s_")?,generation], |row| row.get(0),
                )?;
                if !running {
                    return Err(Error::InvalidState("分派已停止接受能力请求".into()));
                }
                let count: u32 = tx.query_row(
                    "SELECT count(*) FROM capability_requests WHERE task_id=? AND capability=?",
                    params![task_seq, kind], |row| row.get(0),
                )?;
                if capability.is_some_and(|c|count >= c.max_calls_per_task) {
                    return Err(Error::LimitExceeded("能力已达到任务请求上限".into()));
                }
                let now = chrono::Utc::now();
                let deadline = capability.and_then(|c| c.timeout_minutes).map(|minutes| now.timestamp() + i64::from(minutes) * 60);
                tx.execute(
                    "INSERT INTO capability_requests(task_id,requester_id,capability,args,result_schema,deadline,created_at,envelope) VALUES(?,?,?,?,?,?,?,?)",
                    params![task_seq, requester_seq, kind, args.to_string(), capability.map_or_else(||"{}".to_owned(),|c|c.result_schema.to_string()), deadline, now.to_rfc3339(),serde_json::to_string(&envelope)?],
                )?;
                let request = CapabilityRequestId::from_seq(tx.last_insert_rowid());
                tx.execute("UPDATE task_boards SET revision=revision+1 WHERE task_id=?", [task_seq])?;
                event.data["request"] = json!(request);
                Ok(request)
            },
        )?;
        let info = request_on(&self.store.conn(), &request)?;
        // 受理成功即可应答，分派和唤醒交给调度器。
        if let Some(orchestrator) = self.self_ref.get().and_then(std::sync::Weak::upgrade) {
            tokio::spawn(async move {
                if let Err(error) = orchestrator.schedule().await {
                    tracing::error!(%error, "能力请求调度失败");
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
                Ok(LookupResult::Capability(Box::new(info)))
            }
            _ => Err(Error::InvalidParams("请指定一个分派或能力请求".into())),
        }
    }

    pub async fn cancel_request(
        &self,
        caller: Caller,
        reference: ToolRequestRef,
    ) -> Result<RequestResult> {
        Self::require_me(&caller)?;
        if !reference.request.as_str().starts_with("c_") {
            return Ok(RequestResult::Command(
                self.cancel_tool(caller, reference).await?,
            ));
        }
        let request = CapabilityRequestId::from(reference.request.to_string());
        let info = request_on(&self.store.conn(), &request)?;
        let task = self.task_info(&info.task)?;
        self.authorize_task(&caller, &task)?;
        if info.state.is_terminal() {
            return Err(Error::InvalidState("能力请求已经结束".into()));
        }
        if let Some(assignment) = &info.assignment {
            self.require_assignment_control(&caller, &self.assignment_info(assignment)?)?;
        }
        self.abort_capability(&caller, &task, &info, State::Cancelled, "已取消")
            .await?;
        self.schedule().await?;
        Ok(RequestResult::Capability(Box::new(request_on(
            &self.store.conn(),
            &request,
        )?)))
    }

    pub(super) async fn reconcile_capabilities(&self, task: &TaskInfo) -> Result<()> {
        let task_seq = id(task.id.as_str(), "t_")?;
        let requests = {
            let conn = self.store.conn();
            conn.prepare("SELECT * FROM capability_status WHERE task_id=? AND (status IN ('pending','assigned') OR delivered=0) ORDER BY id")?
                .query_map([task_seq], |row| Ok((read_request(row)?, row.get::<_, Option<i64>>("deadline")?, row.get::<_, Option<String>>("notified_driver")?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut active = if requests.is_empty() {
            0
        } else {
            self.task_assignments(&task.id)?
                .iter()
                .filter(|a| uses_worker(a))
                .count()
        };
        let config = self.config.current();
        let now = chrono::Utc::now().timestamp();
        for (mut request, deadline, notified) in requests {
            let requester = self.assignment_info(&request.requester)?;
            let seq = id(request.id.as_str(), "c_")?;
            if matches!(requester.state, AS::Queued | AS::Interrupted) {
                // 中断后保留在途协助，等来源分派恢复再处理。
                continue;
            }
            if !request.state.is_terminal() {
                let abort = if requester.state.is_terminal() {
                    Some((State::Cancelled, "请求方分派已结束"))
                } else if deadline.is_some_and(|deadline| deadline <= now) {
                    Some((State::TimedOut, "能力请求超时"))
                } else {
                    None
                };
                if let Some((state, reason)) = abort {
                    self.abort_capability(&Caller::System, task, &request, state, reason)
                        .await?;
                    request = request_on(&self.store.conn(), &request.id)?;
                }
            }
            if !task.state.accepts_assignments() {
                continue;
            }
            if request.state != State::Pending && notified.is_some() {
                self.close_capability_notice(&Caller::System, &request.id, "settled")?;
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
                if let Some(session) = requester
                    .session
                    .as_ref()
                    .filter(|_| !requester.state.is_terminal())
                {
                    // 来源会话空闲时逐条回送。
                    if requester.state != AS::Waiting
                        || requester.wait_reason.as_deref() != Some(WAITING_FOR_CAPABILITY)
                        || self.router.turn_state(session) != TurnState::Idle
                        || active >= config.team(&task.team)?.superagent.max_workers as usize
                    {
                        continue;
                    }
                    let owner = id(requester.id.as_str(), "a_")?;
                    if !board::may_start(&self.store.conn(), task_seq, owner)? {
                        continue;
                    }
                    let mut text = format!(
                        "能力请求 {} 的结果：{}",
                        request.id,
                        serde_json::to_string(&request)?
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
                            "UPDATE capability_requests SET delivered=1 WHERE requester_id=? AND id=? AND delivered=0",
                            params![owner, seq])?;
                        let resumed = tx.execute(
                            "UPDATE assignments SET state='running',wait_reason=NULL WHERE id=? AND state='waiting' AND wait_reason=?",
                            params![owner, WAITING_FOR_CAPABILITY])?;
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
                    active += 1;
                    self.flush_wakes(session).await?;
                } else {
                    self.store.conn().execute(
                        "UPDATE capability_requests SET delivered=1 WHERE id=?",
                        [seq],
                    )?;
                }
            }
        }
        Ok(())
    }

    fn notify_request(&self, task: &TaskInfo, request: &CapabilityRequestInfo) -> Result<()> {
        let title = format!(
            "委派请求 {} 等待分派：{}",
            request.id, request.envelope.summary
        );
        self.task_attention(task, CapabilityRequest, &title,
            json!({"request":request.id,"assignment":request.requester,"capability":request.capability,"args":request.args,"envelope":request.envelope}), &[])?;
        let changed = self.store.conn().execute(
            "UPDATE capability_requests SET notified_driver='me' WHERE id=? AND state='pending'",
            [id(request.id.as_str(), "c_")?],
        )?;
        if changed == 0 {
            self.close_capability_notice(&Caller::System, &request.id, "settled")?;
        }
        Ok(())
    }

    pub(super) fn close_capability_notice(
        &self,
        caller: &Caller,
        request: &CapabilityRequestId,
        reason: &str,
    ) -> Result<()> {
        let items = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .filter(|item| {
                item.kind == CapabilityRequest && item.payload["request"] == request.as_str()
            })
            .collect::<Vec<_>>();
        self.resolve_notices(caller, &items, reason)
    }

    async fn abort_capability(
        &self,
        caller: &Caller,
        task: &TaskInfo,
        request: &CapabilityRequestInfo,
        state: State,
        reason: &str,
    ) -> Result<()> {
        let changed = self.mutate(
            self.event(
                caller,
                task,
                request.assignment.clone(),
                EK::CapabilityStateChanged,
                json!({"request":request.id,"state":state,"reason":reason}),
            ),
            |tx| {
                if tx.execute(
                    "UPDATE capability_requests SET state=?,reason=? WHERE id=? AND id IN
                 (SELECT id FROM capability_status WHERE status IN ('pending','assigned'))",
                    params![name(&state)?, reason, id(request.id.as_str(), "c_")?],
                )? != 1
                {
                    return Err(Error::InvalidState("能力请求已经结束".into()));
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
        self.close_capability_notice(caller, &request.id, &name(&state)?)
    }

    pub(super) fn capability_result_schema(&self, request: &CapabilityRequestId) -> Result<String> {
        Ok(self.store.conn().query_row(
            "SELECT result_schema FROM capability_requests WHERE id=?",
            [id(request.as_str(), "c_")?],
            |row| row.get(0),
        )?)
    }

    pub(super) async fn verify_capability_result(
        &self,
        assignment: &AssignmentInfo,
        request: &CapabilityRequestInfo,
        result: &Value,
    ) -> Result<()> {
        let schema = self.capability_result_schema(&request.id)?;
        validate(&serde_json::from_str(&schema)?, result)?;
        if let Some(command) = result["command_request"].as_str()
            && !assignment
                .tool_requests
                .iter()
                .any(|record| record.id.as_str() == command && record.state.is_terminal())
        {
            return Err(Error::InvalidParams(
                "结果引用的命令不属于本次执行分派".into(),
            ));
        }
        if request.capability == "checkout"
            && let Some(revision) = request.args["revision"].as_str()
        {
            if result["revision"] != revision
                || result["workdir"].as_str() != assignment.workdir.as_deref()
            {
                return Err(Error::InvalidParams(
                    "检出结果与请求的提交或登记目录不一致".into(),
                ));
            }
            verify_revision(&self.assignment_cwd(assignment)?, revision).await?;
        }
        Ok(())
    }

    pub(super) fn checkout_source(
        &self,
        task: &TaskId,
        requester: &AssignmentId,
        args: &Value,
    ) -> Result<Option<(AssignmentInfo, String)>> {
        let Some(checkout) = args.get("checkout_request").and_then(Value::as_str) else {
            return Ok(None);
        };
        let checkout = request_on(&self.store.conn(), &CapabilityRequestId::from(checkout))?;
        if checkout.task != *task
            || checkout.requester != *requester
            || checkout.capability != "checkout"
            || checkout.state != State::Done
        {
            return Err(Error::Denied("需要本次分派已完成的检出请求".into()));
        }
        let source = checkout
            .assignment
            .ok_or_else(|| Error::InvalidState("检出缺少执行分派".into()))?;
        let source = self.assignment_info(&source)?;
        let revision = checkout
            .report
            .as_ref()
            .and_then(|r| r.result["revision"].as_str())
            .ok_or_else(|| Error::InvalidState("检出结果缺少实际版本".into()))?;
        Ok(Some((source, revision.into())))
    }

    pub(super) async fn verify_checkout_dependency(
        &self,
        request: &CapabilityRequestInfo,
        cwd: &Path,
    ) -> Result<()> {
        if let Some((source, revision)) =
            self.checkout_source(&request.task, &request.requester, &request.args)?
        {
            let prepared: PathBuf = self.assignment_cwd(&source)?;
            if std::fs::canonicalize(prepared)? != std::fs::canonicalize(cwd)? {
                return Err(Error::InvalidState("构建目录与已检出目录不一致".into()));
            }
            verify_revision(cwd, &revision).await?;
        }
        Ok(())
    }
}

pub(super) async fn verify_revision(cwd: &Path, revision: &str) -> Result<()> {
    use crate::workspace::git;
    let actual = git::run_ok(cwd, &["rev-parse", "HEAD"]).await?;
    if actual.trim() != revision || !git::is_clean(cwd).await? {
        return Err(Error::InvalidState(
            "源码提交或工作区状态已变化，请重新请求检出".into(),
        ));
    }
    Ok(())
}
