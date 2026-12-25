//! 会话投递账本及其快照。状态变更和可回放事件在同一事务提交。
use super::*;
use rusqlite::{Connection, Transaction};

pub use crate::event::Delivery;

pub(crate) type RecordDelivery = fn(&Connection, &Delivery, bool) -> Result<Option<(TaskId, i64)>>;

impl Router {
    pub(crate) fn commit_deliveries(&self, tx: Transaction<'_>) -> Result<()> {
        self.commit_with_pushes(tx, Vec::new())
    }
    pub(crate) fn commit_with_pushes(
        &self,
        tx: Transaction<'_>,
        mut pushes: Vec<Push>,
    ) -> Result<()> {
        let mut changes = Vec::new();
        {
            let mut query=tx.prepare("SELECT h.seq,p.id,p.session_id,p.assignment_id,h.generation,h.turn_id,h.state,h.reason,p.retry_of,(p.retry_allowed AND EXISTS(SELECT 1 FROM live_task_deliveries l WHERE l.id=p.id)),substr(json_extract(p.prompt,'$.content[0].text'),1,240),h.reviewed,s.team,s.task_id,s.closed_at IS NULL AND s.cycle=(SELECT cycle FROM tasks WHERE id=s.task_id AND ended_at IS NULL)
                FROM delivery_history h JOIN session_prompts p ON p.id=h.delivery_id JOIN sessions s ON s.id=p.session_id WHERE h.published=0 ORDER BY h.seq")?;
            let rows = query
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        read_delivery(row, 1)?,
                        row.get::<_, bool>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, Option<i64>>(13)?.map(TaskId::from_seq),
                        row.get::<_, Option<bool>>(14)?.unwrap_or(false),
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (seq, delivery, reviewed, team, task, live) in rows {
                if let Some(record) = self.delivery_recorder.get()
                    && let Some((task, cursor)) = record(&tx, &delivery, reviewed)?
                {
                    pushes.push(Push::TaskUpdated { task, seq: cursor });
                    pushes.push(Push::BoardUpdated { seq: cursor });
                    // 历史送达核查只追加业务事件，不再修改已经封存的会话。
                    if !reviewed || live {
                        let card = Self::append_event(
                            &tx,
                            &delivery.session_id,
                            Source::System,
                            delivery.assignment_id.as_ref(),
                            EventPayload::DeliveryStateChanged(delivery.clone()),
                        )?;
                        pushes.push(Push::SessionEvent(Arc::new(card)));
                    }
                }
                if task.is_none()
                    && tx.query_row(
                        "SELECT role='memory_curator' FROM sessions WHERE id=?",
                        [crate::store::seq_of(delivery.session_id.as_str())],
                        |r| r.get::<_, bool>(0),
                    )?
                {
                    let event = Self::append_event(
                        &tx,
                        &delivery.session_id,
                        Source::System,
                        None,
                        EventPayload::DeliveryStateChanged(delivery.clone()),
                    )?;
                    pushes.push(Push::SessionEvent(Arc::new(event)));
                }
                changes.push((delivery, team, task));
                tx.execute("UPDATE delivery_history SET published=1 WHERE seq=?", [seq])?;
            }
        }
        tx.commit()?;
        for (d, team, task) in changes {
            tracing::info!(event="delivery.state",team,task_id=task.as_ref().map(TaskId::as_str),
                assignment_id=d.assignment_id.as_ref().map(AssignmentId::as_str),session_id=%d.session_id,
                turn_id=d.turn_id.as_deref(),delivery_id=d.delivery_id,generation=d.generation,state=d.state);
        }
        for push in pushes {
            self.push(push);
        }
        Ok(())
    }

    pub(crate) fn record_send_failure(
        &self,
        delivery: i64,
        state: &str,
        reason: &str,
    ) -> Result<()> {
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "UPDATE session_prompts SET state=?,reason=? WHERE id=? AND state='in_flight'",
            params![state, reason, delivery],
        )?;
        self.commit_deliveries(tx)
    }

    pub fn deliveries(&self, task: &TaskId) -> Result<Vec<Delivery>> {
        let conn = self.store.conn();
        let mut stmt=conn.prepare("SELECT p.id,p.session_id,p.assignment_id,p.generation,p.turn_id,p.state,p.reason,p.retry_of,(p.retry_allowed AND EXISTS(SELECT 1 FROM live_task_deliveries l WHERE l.id=p.id)),substr(json_extract(p.prompt,'$.content[0].text'),1,240)
            FROM session_prompts p JOIN sessions s ON s.id=p.session_id WHERE s.task_id=? ORDER BY p.id")?;
        Ok(stmt
            .query_map([seq_of(task.as_str())], |row| read_delivery(row, 0))?
            .collect::<rusqlite::Result<_>>()?)
    }
}

fn read_delivery(row: &rusqlite::Row<'_>, i: usize) -> rusqlite::Result<Delivery> {
    Ok(Delivery {
        delivery_id: format!("dl_{}", row.get::<_, i64>(i)?),
        session_id: SessionId::from_seq(row.get(i + 1)?),
        assignment_id: row
            .get::<_, Option<i64>>(i + 2)?
            .map(AssignmentId::from_seq),
        generation: row.get(i + 3)?,
        turn_id: row.get(i + 4)?,
        state: row.get(i + 5)?,
        reason: row.get(i + 6)?,
        retry_of: row.get::<_, Option<i64>>(i + 7)?.map(|n| format!("dl_{n}")),
        retry_allowed: row.get(i + 8)?,
        preview: row.get::<_, Option<String>>(i + 9)?.unwrap_or_default(),
    })
}
