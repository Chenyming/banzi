//! 编排状态的读写与同事务事件。调用方负责权限与状态机。
use super::*;
use crate::error::Error;
use crate::store::events::{Actor, BusinessEvent, EventKind};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub(super) use crate::ids::parse_seq as id;
pub(super) fn name(value: &impl Serialize) -> rusqlite::Result<String> {
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
}

fn from_sql_text_error(e: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
}

pub(super) fn decode_name<T: DeserializeOwned>(value: String) -> rusqlite::Result<T> {
    serde_json::from_value(Value::String(value)).map_err(from_sql_text_error)
}

pub(super) fn decode<T: DeserializeOwned>(value: String) -> rusqlite::Result<T> {
    serde_json::from_str(&value).map_err(from_sql_text_error)
}

/// 在创建操作结果的事务内保存幂等键。参数比较使用结构化 JSON。
pub(super) struct OperationKey<'a> {
    pub task: &'a TaskId,
    pub operation: &'static str,
    pub key: Option<&'a str>,
    pub params: Value,
}
impl OperationKey<'_> {
    pub fn lookup(&self, conn: &Connection) -> Result<Option<String>> {
        let Some(key) = self.key else { return Ok(None) };
        if key.trim().is_empty() {
            return Err(Error::InvalidParams("幂等键不能为空".into()));
        }
        let row:Option<(String,String)>=conn.query_row(
            "SELECT params,result_id FROM operation_keys WHERE task_id=? AND operation=? AND key=?",
            params![id(self.task.as_str(),"t_")?,self.operation,key],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        match row {
            Some((params, result)) if serde_json::from_str::<Value>(&params)? == self.params => {
                Ok(Some(result))
            }
            Some(_) => Err(Error::InvalidState("幂等键已用于不同参数".into())),
            None => Ok(None),
        }
    }
    pub fn record(&self, conn: &Connection, result: &str) -> Result<()> {
        if let Some(key) = self.key {
            conn.execute("INSERT INTO operation_keys(task_id,operation,key,params,result_id) VALUES(?,?,?,?,?)",
                params![id(self.task.as_str(),"t_")?,self.operation,key,self.params.to_string(),result])?;
        }
        Ok(())
    }
}
pub(super) fn actor(caller: &Caller) -> Actor {
    match caller {
        Caller::Me { .. } => Actor::Me,
        Caller::Superagent { .. } => Actor::Superagent,
        Caller::Member { .. } => Actor::Member,
        Caller::System => Actor::System,
    }
}
pub(super) fn pending_decision(conn: &Connection, seq: i64) -> Result<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT reason FROM pending_task_decisions WHERE task_id=? ORDER BY id LIMIT 1",
            [seq],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn task_on(
    conn: &Connection,
    dirs: &crate::paths::Dirs,
    task: &TaskId,
) -> Result<TaskInfo> {
    let seq = id(task.as_str(), "t_")?;
    conn.query_row(
        "SELECT t.*, (SELECT used FROM card_counts WHERE id=t.id) AS card_count, (SELECT s.id FROM sessions s WHERE s.task_id=t.id AND s.role='superagent' AND NOT s.user_closed AND s.cycle=t.cycle AND (s.generation>0 OR s.closed_at IS NULL)
         ORDER BY s.id DESC LIMIT 1) AS lead,
         t.ended_at IS NULL AND (t.recovery_pending=1 OR
             (t.state='waiting_for_me' AND COALESCE(t.wait_reason,'') NOT IN ('等待回答','等待合并确认'))
             OR EXISTS(SELECT 1 FROM current_interruptions i WHERE i.task_id=t.id)
             OR EXISTS(SELECT 1 FROM task_boards b WHERE b.task_id=t.id AND b.hold='interrupted')
         ) AS recovery_available, coalesce(ar.saved<>ar.revision OR ar.writing OR ar.pending OR ar.error IS NOT NULL,0) AS archive_pending,
           ar.error AS archive_error,ar.warning AS archive_warning,
           CASE WHEN t.cost_reported THEN t.cost_usd END AS reported_cost
           FROM tasks t LEFT JOIN task_archives ar ON ar.task_id=t.id WHERE t.id=?",
        [seq],
        |row| {
            let team = row.get::<_, String>("team")?.into();
            Ok(TaskInfo {
                cycle: row.get("cycle")?,
                cycle_started_at: row.get::<_,Option<String>>("cycle_started_at")?.unwrap_or(row.get("created_at")?),
                workspace_mode: row.get("workspace_mode")?,
                archive: ArchiveStatus {pending:row.get("archive_pending")?,error:row.get("archive_error")?,warning:row.get("archive_warning")?},
                memory: row.get::<_,Option<String>>("memory")?.map(decode).transpose()?,
                max_turns: row.get("max_turns")?, max_cards: row.get("max_cards")?,
                hint_dispatch: row.get("hint_dispatch")?, card_count: row.get("card_count")?,
                recovery_pending: row.get("recovery_pending")?,
                recovery_available: row.get("recovery_available")?,
                task_dir: dirs.task(&team, task).to_string_lossy().into_owned(),
                id: task.clone(),
                team,
                title: row.get("title")?,
                driver: decode_name(row.get("driver")?)?,
                state: decode_name(row.get("state")?)?,
                wait_reason: row.get("wait_reason")?,
                superagent_session: row.get::<_, Option<i64>>("lead")?.map(SessionId::from_seq),
                cost_usd: row.get("reported_cost")?,
                usage: row.get::<_, Option<String>>("token_usage")?.map(decode).transpose()?,
                wakeups: row.get("wakeups")?,
                created_at: row.get("created_at")?,
                updated_at: row.get("updated_at")?,
                ended_at: row.get("ended_at")?,
                summary: row.get("summary")?,
            })
        },
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("任务 {task}")))
}
pub(super) fn assignment_on(
    conn: &Connection,
    assignment: &AssignmentId,
) -> Result<AssignmentInfo> {
    let seq = id(assignment.as_str(), "a_")?;
    let mut info=conn.query_row("SELECT a.*, s.activity, s.cwd,
            (a.state='running' AND a.turns>0 AND s.turn='idle'
             AND NOT EXISTS(SELECT 1 FROM session_prompts p WHERE p.assignment_id=a.id AND p.state IN ('queued','pending','in_flight'))
             AND NOT EXISTS(SELECT 1 FROM delegations d WHERE d.requester_id=a.id AND d.mode='assist' AND d.delivered=0)
             AND NOT EXISTS(SELECT 1 FROM tool_requests tr WHERE tr.assignment_id=a.id AND tr.state IN ('queued','running'))) AS unreported
            FROM assignments a LEFT JOIN sessions s ON a.session_id=s.id WHERE a.id=?",[seq],|r| {
        let p:AssignParams=decode(r.get("params")?)?;
        let member:String=r.get("member")?;
        Ok(AssignmentInfo {cycle:r.get("cycle")?,dispatch_method:r.get("dispatch_method")?,id:assignment.clone(),task:TaskId::from_seq(r.get("task_id")?),member:member.into(),cwd:r.get("cwd")?,session:r.get::<_,Option<i64>>("session_id")?.map(SessionId::from_seq),continue_of:r.get::<_,Option<i64>>("continue_of")?.map(AssignmentId::from_seq),created_by:r.get("created_by")?,created_at:r.get("created_at")?,request:p.request,done_criteria:p.done_criteria,state:decode_name(r.get("state")?)?,wait_reason:r.get("wait_reason")?,brief:p.brief,branch:r.get("branch")?,turns:r.get("turns")?,unreported:r.get("unreported")?,report:r.get::<_,Option<String>>("report")?.map(decode).transpose()?,activity:r.get("activity")?,started_at:r.get("started_at")?,ended_at:r.get("ended_at")?,tool_requests:vec![]})
    }).optional()?.ok_or_else(||Error::NotFound(format!("分派 {assignment}")))?;
    info.tool_requests = conn
        .prepare("SELECT * FROM tool_requests WHERE assignment_id=? ORDER BY id")?
        .query_map([seq], |r| {
            Ok(ToolRequestInfo {
                trigger: r
                    .get::<_, Option<String>>("trigger")?
                    .map(decode_name)
                    .transpose()?,
                program: r.get("program")?,
                program_sha256: r.get("program_sha256")?,
                error: r.get("error")?,
                result: r
                    .get::<_, Option<String>>("result")?
                    .map(decode)
                    .transpose()?,
                id: crate::ids::ToolRequestId::from_seq(r.get("id")?),
                tool: r.get("tool")?,
                args: decode(r.get("args")?)?,
                state: decode_name(r.get("state")?)?,
                exit_code: r.get("exit_code")?,
                log_path: r.get("log_path")?,
                started_at: r.get("started_at")?,
                ended_at: r.get("ended_at")?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(info)
}
impl Orchestrator {
    pub(super) fn record_delivery(
        conn: &Connection,
        delivery: &crate::event::Delivery,
        reviewed: bool,
    ) -> Result<Option<(TaskId, i64)>> {
        let (task, team): (Option<i64>, String) = conn.query_row(
            "SELECT task_id,team FROM sessions WHERE id=?",
            [id(delivery.session_id.as_str(), "s_")?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let Some(task) = task.map(TaskId::from_seq) else {
            return Ok(None);
        };
        let mut event = BusinessEvent::new(
            EventKind::DeliveryStateChanged,
            if reviewed { Actor::Me } else { Actor::System },
        );
        event.task = Some(task.clone());
        event.team = Some(team.into());
        event.session = Some(delivery.session_id.clone());
        event.assignment = delivery.assignment_id.clone();
        event.data = serde_json::to_value(delivery)?;
        let seq = Store::append_event_on(conn, &event)?;
        Ok(Some((task, seq)))
    }
    pub(super) fn task_info(&self, task: &TaskId) -> Result<TaskInfo> {
        task_on(&self.store.conn(), &self.dirs, task)
    }
    pub(super) fn assignment_info(&self, assignment: &AssignmentId) -> Result<AssignmentInfo> {
        assignment_on(&self.store.conn(), assignment)
    }
    pub(super) fn assignment_params(&self, assignment: &AssignmentId) -> Result<AssignParams> {
        let text: String = self.store.conn().query_row(
            "SELECT params FROM assignments WHERE id=?",
            [id(assignment.as_str(), "a_")?],
            |r| r.get(0),
        )?;
        Ok(serde_json::from_str(&text)?)
    }
    pub(super) fn task_assignments(&self, task: &TaskId) -> Result<Vec<AssignmentInfo>> {
        let conn = self.store.conn();
        let ids = conn
            .prepare("SELECT id FROM assignments WHERE task_id=? ORDER BY id")?
            .query_map([id(task.as_str(), "t_")?], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|n| assignment_on(&conn, &AssignmentId::from_seq(n)))
            .collect()
    }
    pub(super) fn authorize_task(&self, caller: &Caller, task: &TaskInfo) -> Result<()> {
        Self::authorize_task_on(&self.store.conn(), caller, task, false)
    }

    pub(super) fn authorize_task_lookup(&self, caller: &Caller, task: &TaskInfo) -> Result<()> {
        Self::authorize_task_on(&self.store.conn(), caller, task, true)
    }

    pub(super) fn authorize_task_on(
        conn: &Connection,
        caller: &Caller,
        task: &TaskInfo,
        lookup: bool,
    ) -> Result<()> {
        match caller {
            Caller::Me { .. } | Caller::System => Ok(()),
            Caller::Superagent { task: own, session }
                if own == &task.id && task.superagent_session.as_ref() == Some(session) =>
            {
                if lookup {
                    return Ok(());
                }
                if conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM task_boards WHERE task_id=? AND hold IS NOT NULL)",
                    [id(task.id.as_str(), "t_")?],
                    |r| r.get::<_, bool>(0),
                )? {
                    return Err(Error::Denied("任务板已暂停，等待用户介入".into()));
                }
                let can_orchestrate: bool = conn.query_row(
                    "SELECT EXISTS(
                         SELECT 1 FROM sessions s JOIN tasks t ON t.id=s.task_id
                         WHERE s.id=? AND s.closed_at IS NULL AND t.ended_at IS NULL
                         AND (t.driver!='me' OR (s.turn!='idle' AND s.turn_source='me'))
                     )",
                    [id(session.as_str(), "s_")?],
                    |row| row.get(0),
                )?;
                if can_orchestrate {
                    Ok(())
                } else {
                    Err(Error::Denied(
                        "任务现在由我驱动，仅可在我直接发起的轮次执行编排".into(),
                    ))
                }
            }
            _ => Err(Error::Denied("无权编排此任务".into())),
        }
    }
    pub(super) fn event(
        &self,
        caller: &Caller,
        task: &TaskInfo,
        assignment: Option<AssignmentId>,
        kind: EventKind,
        data: Value,
    ) -> BusinessEvent {
        BusinessEvent {
            kind,
            actor: actor(caller),
            team: Some(task.team.clone()),
            task: Some(task.id.clone()),
            assignment,
            session: match caller {
                Caller::Superagent { session, .. } | Caller::Member { session, .. } => {
                    Some(session.clone())
                }
                _ => None,
            },
            data,
        }
    }
    pub(super) fn mutate<T>(
        &self,
        event: BusinessEvent,
        write: impl FnOnce(&Connection) -> Result<T>,
    ) -> Result<T> {
        self.mutate_event(event, |tx, _| write(tx))
    }

    pub(super) fn mutate_event<T>(
        &self,
        event: BusinessEvent,
        write: impl FnOnce(&Connection, &mut BusinessEvent) -> Result<T>,
    ) -> Result<T> {
        self.mutate_events(event, |tx, event, _| write(tx, event))
    }

    /// 受理和当场派发使用一个事务，事件按发生顺序发布。
    pub(super) fn mutate_events<T>(
        &self,
        mut event: BusinessEvent,
        write: impl FnOnce(&Connection, &mut BusinessEvent, &mut Vec<BusinessEvent>) -> Result<T>,
    ) -> Result<T> {
        let archived = event.task.clone();
        let mut following = Vec::new();
        let value = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let value = write(&tx, &mut event, &mut following)?;
            if let Some(a) = &event.assignment
                && matches!(
                    event.kind,
                    EventKind::AssignmentReported | EventKind::AssignmentStateChanged
                )
            {
                tx.execute("UPDATE session_prompts SET state='fenced',reason='分派已结束' WHERE assignment_id=?1 AND state IN ('pending','queued')
                    AND EXISTS (SELECT 1 FROM assignments WHERE id=?1 AND state IN ('done','failed','cancelled','interrupted'))",[id(a.as_str(),"a_")?])?;
            }
            if matches!(
                event.kind,
                EventKind::AssignmentStateChanged
                    | EventKind::AssignmentReported
                    | EventKind::DelegationStateChanged
            ) && let Some(task) = &event.task
                && let Some(state) = event.data["state"].as_str()
                && state == "interrupted"
            {
                let a = event.data["request"]
                    .as_str()
                    .or_else(|| event.assignment.as_ref().map(|v| v.as_str()))
                    .unwrap_or("未知");
                let reason = format!(
                    "执行 {a}（{state}），等待用户介入：{}",
                    event.data["report"]["summary"]
                        .as_str()
                        .or_else(|| event.data["reason"].as_str())
                        .unwrap_or("执行未完成")
                );
                let seq = id(task.as_str(), "t_")?;
                tx.execute("UPDATE task_boards SET revision=revision+1,hold='interrupted',reason=? WHERE task_id=?", params![reason,seq])?;
                let mut board_event = event.clone();
                board_event.kind = EventKind::BoardChanged;
                board_event.data = json!({"hold":"interrupted","reason":reason});
                Store::append_event_on(&tx, &board_event)?;
            }
            let assignment_ended = event.kind == EventKind::AssignmentStateChanged
                && (matches!(event.data["state"].as_str(), Some("cancelled" | "failed"))
                    || event.data["from"] == "blocked" && event.data["state"] == "running");
            let closed = if (assignment_ended
                || matches!(
                    event.kind,
                    EventKind::BoardChanged
                        | EventKind::TaskStateChanged
                        | EventKind::DaemonRecovered
                ))
                && let Some(task) = &event.task
            {
                Self::close_inactive_notices(&tx, task)?
            } else {
                Vec::new()
            };
            if let Some(task) = &event.task {
                super::board::record_phases(&tx, id(task.as_str(), "t_")?)?;
            }
            let mut seq = Store::append_event_on(&tx, &event)?;
            if event.kind == EventKind::TaskStateChanged
                && event.data["state"] == "done"
                && let Some(task) = &event.task
            {
                reopen::record_completion(&tx, task, seq)?;
            }
            for extra in following {
                seq = Store::append_event_on(&tx, &extra)?;
            }
            let cards = super::delegation::session_cards(&tx, &event)?;
            let mut pushes: Vec<_> = cards
                .into_iter()
                .map(|card| crate::router::Push::SessionEvent(std::sync::Arc::new(card)))
                .collect();
            pushes.extend(closed);
            if let Some(task) = event.task {
                pushes.push(crate::router::Push::TaskUpdated { task, seq });
            }
            pushes.push(crate::router::Push::BoardUpdated { seq });
            self.router.commit_with_pushes(tx, pushes)?;
            value
        };
        if let Some(task) = archived {
            self.archive_changed(&task);
        }
        Ok(value)
    }
    /// 终态状态变更必须与待办失效同事务。保留记忆审核和项目组熔断。
    pub(super) fn close_inactive_notices(
        tx: &Connection,
        task: &TaskId,
    ) -> Result<Vec<crate::router::Push>> {
        use crate::router::{
            Push,
            attention::{Attention, CloseReason},
        };
        let seq = id(task.as_str(), "t_")?;
        let ended = tx.query_row(
            "SELECT ended_at IS NOT NULL FROM tasks WHERE id=?",
            [seq],
            |r| r.get::<_, bool>(0),
        )?;
        let ids=tx.prepare("SELECT n.id FROM attention n WHERE n.task_id=?1 AND n.resolved_at IS NULL
            AND n.kind <>'breaker_opened' AND (
                ?2 OR (n.assignment_id IS NOT NULL AND json_extract(n.payload,'$.outcome') IS NULL AND NOT EXISTS(SELECT 1 FROM board_cards c WHERE c.current=1 AND c.assignment_id=n.assignment_id))
                OR (n.kind IN ('question','permission') AND EXISTS(
                    SELECT 1 FROM assignments a WHERE a.id=n.assignment_id AND
                    (a.state IN ('done','failed','cancelled') OR
                     (n.kind='question' AND n.session_id IS NULL AND a.state='running'))))
                OR (n.kind='merge_confirm' AND EXISTS(SELECT 1 FROM json_each(COALESCE(json_extract(n.payload,'$.current_assignments'),json_extract(n.payload,'$.assignments'))) a WHERE NOT EXISTS(
                    SELECT 1 FROM board_cards c WHERE c.current=1 AND 'a_'||c.assignment_id=a.value)))
                OR (n.kind='delegation' AND EXISTS(SELECT 1 FROM delegations r WHERE 'c_'||r.id=json_extract(n.payload,'$.request') AND r.state='cancelled'))
                OR (json_extract(n.payload,'$.commit_intent') IS NOT NULL AND NOT EXISTS(SELECT 1 FROM current_interruptions i WHERE i.assignment_id=n.assignment_id))
            )")?.query_map(params![seq,ended],|r|r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut pushes = Vec::new();
        for n in ids {
            let mut item = Attention::read(tx, &AttentionId::from_seq(n))?;
            let (reason, text) = if ended {
                (CloseReason::TaskEnded, "任务已结束")
            } else {
                (CloseReason::Superseded, "原操作已失效")
            };
            if let Some(card) = Attention::close_on(
                tx,
                &mut item,
                "system",
                Answer {
                    option: None,
                    text: Some(text.into()),
                    updated_input: None,
                },
                reason,
            )? {
                pushes.push(Push::SessionEvent(Arc::new(card)));
            }
            let mut event = BusinessEvent::new(EventKind::AttentionResolved, Actor::System);
            event.task = item.task.clone();
            event.team = item.team.clone();
            event.assignment = item.assignment.clone();
            event.data = json!({"item":item});
            Store::append_event_on(tx, &event)?;
            pushes.push(Push::AttentionResolved(Arc::new(item)));
        }
        tx.execute("DELETE FROM intents WHERE kind='auto_commit' AND json_extract(data,'$.task')=? AND
            (? OR NOT EXISTS(SELECT 1 FROM board_cards c JOIN assignments a ON a.id=c.assignment_id
                WHERE c.current=1 AND 'a_'||c.assignment_id=json_extract(intents.data,'$.assignment') AND a.state IN ('running','interrupted','waiting','blocked')))",params![task.as_str(),ended])?;
        if !ended && !pushes.is_empty() {
            let next = pending_decision(tx, seq)?;
            if tx.execute("UPDATE tasks SET state=CASE WHEN ?1 IS NULL THEN 'running' ELSE 'waiting_for_me' END,wait_reason=?1
                WHERE id=?2 AND state='waiting_for_me' AND recovery_pending=0 AND wait_reason IN ('等待合并确认','等待回答') AND wait_reason IS NOT ?1",params![next,seq])?!=0 {
                let mut event=BusinessEvent::new(EventKind::TaskStateChanged,Actor::System);
                event.task=Some(task.clone());
                event.data=json!({"state":if next.is_none(){"running"}else{"waiting_for_me"},"reason":next});
                Store::append_event_on(tx,&event)?;
            }
        }
        Ok(pushes)
    }
    pub(super) fn change_task(
        &self,
        caller: &Caller,
        task: &TaskInfo,
        change: task::TaskEvent,
        reason: Option<&str>,
    ) -> Result<TaskInfo> {
        let state = task::transition(task.state, change)?;
        self.mutate(self.event(caller,task,None,EventKind::TaskStateChanged,json!({"from":task.state,"state":state,"reason":reason})),|tx|{
            let changed=tx.execute("UPDATE tasks SET state=?,wait_reason=?,updated_at=?,ended_at=CASE WHEN ? THEN ? ELSE ended_at END WHERE id=? AND state=?",params![name(&state)?,reason,chrono::Utc::now().to_rfc3339(),state.is_terminal(),chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?,name(&task.state)?])?;
            if changed!=1{return Err(Error::InvalidState("任务状态已变化,请重新读取".into()));} Ok(())
        })?;
        tracing::info!(event="task.state",team=%task.team,task_id=%task.id,state=?state,operation=?change);
        self.task_info(&task.id)
    }
    pub(super) fn change_assignment(
        &self,
        caller: &Caller,
        assignment: &AssignmentInfo,
        change: assignment::AssignmentEvent,
        reason: Option<&str>,
    ) -> Result<AssignmentInfo> {
        let (info, batch) = self.transition_assignment(caller, assignment, change, reason)?;
        self.dispatch_hooks(batch)?;
        Ok(info)
    }

    /// 取消或超限时由调用方先收回原进程，再启动已登记的收尾程序。
    pub(super) fn transition_assignment(
        &self,
        caller: &Caller,
        assignment: &AssignmentInfo,
        change: assignment::AssignmentEvent,
        reason: Option<&str>,
    ) -> Result<(AssignmentInfo, Option<hooks::Batch>)> {
        let state = assignment::transition(assignment.state, change)?;
        let task = self.task_info(&assignment.task)?;
        let batch=self.mutate_events(self.event(caller,&task,Some(assignment.id.clone()),EventKind::AssignmentStateChanged,json!({"from":assignment.state,"state":state,"reason":reason})),|tx,_,events|{
            if change==assignment::AssignmentEvent::Started && !board::may_start(tx,id(task.id.as_str(),"t_")?,id(assignment.id.as_str(),"a_")?)?{return Err(Error::InvalidState("任务板已暂停".into()));}
            let changed=tx.execute("UPDATE assignments SET state=?,wait_reason=?,ended_at=CASE WHEN ? THEN ? ELSE ended_at END WHERE id=? AND state=?",params![name(&state)?,reason,state.is_terminal(),chrono::Utc::now().to_rfc3339(),id(assignment.id.as_str(),"a_")?,name(&assignment.state)?])?;
            if changed!=1{return Err(Error::InvalidState("分派状态已变化,请重新读取".into()));}
            self.queue_after_on(tx,&task,&assignment.id,state,events)
        })?;
        tracing::info!(event="assignment.state",team=%task.team,task_id=%task.id,assignment_id=%assignment.id,member=%assignment.member,state=?state,operation=?change);
        Ok((self.assignment_info(&assignment.id)?, batch))
    }
    pub(super) fn intent(&self, kind: &str, data: Value) -> Result<i64> {
        let conn = self.store.conn();
        conn.execute(
            "INSERT INTO intents(kind,data,created_at) VALUES(?,?,?)",
            params![kind, data.to_string(), chrono::Utc::now().to_rfc3339()],
        )?;
        Ok(conn.last_insert_rowid())
    }
    pub(super) fn intent_done(&self, intent: i64) -> Result<()> {
        self.store
            .conn()
            .execute("DELETE FROM intents WHERE id=?", [intent])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_enum_names_return_conversion_errors() {
        assert!(matches!(
            name(&json!({"unexpected": true})),
            Err(rusqlite::Error::ToSqlConversionFailure(_))
        ));
        assert!(matches!(
            decode_name::<task::TaskState>("unknown".into()),
            Err(rusqlite::Error::FromSqlConversionFailure(..))
        ));
    }
}
