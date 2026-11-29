//! 合并快照用于历史浏览,原始事件表用于精确游标续传。写入由 router 的发布事务提交。
use crate::error::Result;
use crate::event::SessionEvent;
use crate::ids::SessionId;
use crate::store::{Store, seq_of};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Default)]
pub struct OpenEntry {
    pub event: Option<SessionEvent>,
}

/// 纯函数:只合并同来源、同分派、同消息 ID 的相邻文本块。
pub fn merge(old: &SessionEvent, new: &SessionEvent) -> Option<SessionEvent> {
    if old.source != new.source || old.assignment != new.assignment {
        return None;
    }
    let mut a = serde_json::to_value(&old.update).ok()?;
    let b = serde_json::to_value(&new.update).ok()?;
    let kind = b["sessionUpdate"].as_str()?;
    if a["sessionUpdate"] != b["sessionUpdate"]
        || !matches!(
            kind,
            "user_message_chunk" | "agent_message_chunk" | "agent_thought_chunk"
        )
        || a["messageId"] != b["messageId"]
        || a["_meta"] != b["_meta"]
    {
        return None;
    }
    if a["content"]["type"] != "text" || b["content"]["type"] != "text" {
        return None;
    }
    a["content"]["text"] = format!(
        "{}{}",
        a["content"]["text"].as_str()?,
        b["content"]["text"].as_str()?
    )
    .into();
    let mut result = new.clone();
    result.update = serde_json::from_value(a).ok()?;
    Some(result)
}

pub fn apply(open: &mut OpenEntry, event: SessionEvent) -> Vec<SessionEvent> {
    if let Some(old) = open.event.take() {
        if let Some(merged) = merge(&old, &event) {
            open.event = Some(merged);
            Vec::new()
        } else {
            open.event = Some(event);
            vec![old]
        }
    } else {
        open.event = Some(event);
        Vec::new()
    }
}

pub(crate) fn persist(conn: &Connection, event: &SessionEvent, boundary: bool) -> Result<()> {
    let id = seq_of(event.session.as_str());
    let update = serde_json::to_value(&event.update)?;
    let kind = update["sessionUpdate"].as_str().unwrap_or("");
    let previous: Option<String> = if kind == "tool_call_update" {
        conn.query_row("SELECT event FROM snapshot_entries WHERE session_id=?1 AND json_extract(event,'$.update.toolCallId')=?2 ORDER BY seq DESC LIMIT 1",params![id,update["toolCallId"].as_str()],|r|r.get(0)).optional()?
    } else if matches!(
        kind,
        "plan"
            | "usage_update"
            | "current_mode_update"
            | "config_option_update"
            | "available_commands_update"
    ) {
        conn.query_row("SELECT event FROM snapshot_entries WHERE session_id=?1 AND json_extract(event,'$.update.sessionUpdate')=?2 ORDER BY seq DESC LIMIT 1",params![id,kind],|r|r.get(0)).optional()?
    } else if !boundary {
        conn.query_row(
            "SELECT event FROM snapshot_entries WHERE session_id=?1 ORDER BY seq DESC LIMIT 1",
            [id],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    };
    let mut next = event.clone();
    if let Some(previous) = previous {
        let old: SessionEvent = serde_json::from_str(&previous)?;
        let merged = if kind == "tool_call_update" {
            let mut a = serde_json::to_value(&old.update)?;
            if let Some(fields) = update.as_object() {
                for (key, value) in fields {
                    if key != "sessionUpdate" && !value.is_null() {
                        a[key] = value.clone();
                    }
                }
            }
            let mut merged = event.clone();
            merged.update = serde_json::from_value(a)?;
            Some(merged)
        } else if matches!(
            kind,
            "plan"
                | "usage_update"
                | "current_mode_update"
                | "config_option_update"
                | "available_commands_update"
        ) {
            Some(event.clone())
        } else {
            merge(&old, event)
        };
        if let Some(merged) = merged {
            conn.execute(
                "DELETE FROM snapshot_entries WHERE session_id=?1 AND seq=?2",
                params![id, old.seq as i64],
            )?;
            next = merged;
        }
    }
    conn.execute(
        "INSERT OR REPLACE INTO snapshot_entries(session_id,seq,event) VALUES(?1,?2,?3)",
        params![id, next.seq as i64, serde_json::to_string(&next)?],
    )?;
    Ok(())
}
pub fn write_entries(store: &Store, session: &SessionId, entries: &[SessionEvent]) -> Result<()> {
    let conn = store.conn();
    let tx = conn.unchecked_transaction()?;
    for event in entries {
        if &event.session != session {
            return Err(crate::Error::InvalidParams("快照会话不一致".into()));
        }
        persist(&tx, event, true)?;
    }
    tx.commit()?;
    Ok(())
}
pub fn read_entries(
    store: &Store,
    session: &SessionId,
    before: Option<u64>,
    limit: usize,
) -> Result<Vec<SessionEvent>> {
    let conn = store.conn();
    let mut stmt=conn.prepare("SELECT event FROM snapshot_entries WHERE session_id=?1 AND (?2 IS NULL OR seq<?2) ORDER BY seq DESC LIMIT ?3")?;
    let rows = stmt.query_map(
        params![
            seq_of(session.as_str()),
            before.map(|n| n.min(i64::MAX as u64) as i64),
            limit.min(501) as i64
        ],
        |r| r.get::<_, String>(0),
    )?;
    let mut events = Vec::new();
    for row in rows {
        events.push(serde_json::from_str(&row?)?);
    }
    events.reverse();
    Ok(events)
}
