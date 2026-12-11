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
pub(super) fn task_on(
    conn: &Connection,
    dirs: &crate::paths::Dirs,
    task: &TaskId,
) -> Result<TaskInfo> {
    let seq = id(task.as_str(), "t_")?;
    conn.query_row(
        "SELECT t.*, (SELECT s.id FROM sessions s WHERE s.task_id=t.id AND s.role='superagent'
         ORDER BY s.id DESC LIMIT 1) AS lead FROM tasks t WHERE t.id=?",
        [seq],
        |row| {
            let team = row.get::<_, String>("team")?.into();
            Ok(TaskInfo {
                task_dir: dirs.task(&team, task).to_string_lossy().into_owned(),
                plan_path: dirs.task_plan(&team, task).to_string_lossy().into_owned(),
                id: task.clone(),
                team,
                title: row.get("title")?,
                driver: decode_name(row.get("driver")?)?,
                state: decode_name(row.get("state")?)?,
                wait_reason: row.get("wait_reason")?,
                plan_approval: row.get("plan_approval")?,
                plan_approved: row.get("plan_approved")?,
                assignment_replay: row.get("assignment_replay")?,
                superagent_session: row.get::<_, Option<i64>>("lead")?.map(SessionId::from_seq),
                cost_usd: row.get("cost_usd")?,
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
    let mut info=conn.query_row("SELECT a.*, s.activity, c.id AS capability_request, c.replay_basis FROM assignments a LEFT JOIN sessions s ON a.session_id=s.id LEFT JOIN capability_requests c ON c.assignment_id=a.id WHERE a.id=?",[seq],|r| {
        let p:AssignParams=decode(r.get("params")?)?;
        let member:String=r.get("member")?;
        Ok(AssignmentInfo {inputs:p.inputs,after:p.after,id:assignment.clone(),task:TaskId::from_seq(r.get("task_id")?),member:member.clone().into(),instance:r.get::<_,Option<u32>>("instance")?.map(|i|format!("{member}-{i}")),session:r.get::<_,Option<i64>>("session_id")?.map(SessionId::from_seq),continue_of:r.get::<_,Option<i64>>("continue_of")?.map(AssignmentId::from_seq),created_by:r.get("created_by")?,created_at:r.get("created_at")?,request:p.request,replay_basis:r.get::<_,Option<String>>("replay_basis")?.map(decode).transpose()?,done_criteria:p.done_criteria,state:decode_name(r.get("state")?)?,wait_reason:r.get("wait_reason")?,brief:p.brief,workdir:r.get("workdir")?,mode:r.get::<_,Option<String>>("mode")?.map(decode_name).transpose()?,branch:r.get("branch")?,turns:r.get("turns")?,report:r.get::<_,Option<String>>("report")?.map(decode).transpose()?,merged:r.get::<_,Option<String>>("merged_at")?.is_some(),activity:r.get("activity")?,started_at:r.get("started_at")?,ended_at:r.get("ended_at")?,tool_requests:vec![]})
    }).optional()?.ok_or_else(||Error::NotFound(format!("分派 {assignment}")))?;
    info.tool_requests = conn
        .prepare("SELECT * FROM tool_requests WHERE assignment_id=? ORDER BY id")?
        .query_map([seq], |r| {
            Ok(ToolRequestInfo {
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
        mut event: BusinessEvent,
        write: impl FnOnce(&Connection, &mut BusinessEvent) -> Result<T>,
    ) -> Result<T> {
        let value = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let value = write(&tx, &mut event)?;
            if let Some(a) = &event.assignment
                && matches!(
                    event.kind,
                    EventKind::AssignmentReported | EventKind::AssignmentStateChanged
                )
            {
                tx.execute("UPDATE session_prompts SET state='fenced',reason='分派已结束' WHERE assignment_id=?1 AND state IN ('pending','queued')
                    AND EXISTS (SELECT 1 FROM assignments WHERE id=?1 AND state IN ('done','failed','cancelled','interrupted'))",[id(a.as_str(),"a_")?])?;
            }
            let seq = Store::append_event_on(&tx, &event)?;
            let cards = super::capabilities::session_cards(&tx, &event)?;
            let mut pushes: Vec<_> = cards
                .into_iter()
                .map(|card| crate::router::Push::SessionEvent(std::sync::Arc::new(card)))
                .collect();
            if let Some(task) = event.task {
                pushes.push(crate::router::Push::TaskUpdated { task, seq });
            }
            pushes.push(crate::router::Push::BoardUpdated { seq });
            self.router.commit_with_pushes(tx, pushes)?;
            value
        };
        Ok(value)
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
        self.task_info(&task.id)
    }
    pub(super) fn change_assignment(
        &self,
        caller: &Caller,
        assignment: &AssignmentInfo,
        change: assignment::AssignmentEvent,
        reason: Option<&str>,
    ) -> Result<AssignmentInfo> {
        let state = assignment::transition(assignment.state, change)?;
        let task = self.task_info(&assignment.task)?;
        self.mutate(self.event(caller,&task,Some(assignment.id.clone()),EventKind::AssignmentStateChanged,json!({"from":assignment.state,"state":state,"reason":reason})),|tx|{
            let changed=tx.execute("UPDATE assignments SET state=?,wait_reason=?,ended_at=CASE WHEN ? THEN ? ELSE ended_at END WHERE id=? AND state=?",params![name(&state)?,reason,state.is_terminal(),chrono::Utc::now().to_rfc3339(),id(assignment.id.as_str(),"a_")?,name(&assignment.state)?])?;
            if changed!=1{return Err(Error::InvalidState("分派状态已变化,请重新读取".into()));} Ok(())
        })?;
        self.assignment_info(&assignment.id)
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
