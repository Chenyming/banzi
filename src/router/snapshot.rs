//! 合并快照用于历史浏览,原始事件表用于精确游标续传。写入由 router 的发布事务提交。
use crate::error::Result;
use crate::event::{
    CompletionReason, EventPayload, SessionEvent, TokenUsage, ToolOrigin, UsageStats,
};
use crate::ids::SessionId;
use crate::store::{Store, seq_of};
use rusqlite::{Connection, OptionalExtension, params};

#[derive(Default)]
pub struct OpenEntry {
    pub event: Option<SessionEvent>,
}

/// 纯函数:只合并同来源、同分派、同轮次且类型一致的文本块。
pub fn merge(old: &SessionEvent, new: &SessionEvent) -> Option<SessionEvent> {
    if old.session != new.session
        || old.source != new.source
        || old.assignment != new.assignment
        || old.turn_id != new.turn_id
    {
        return None;
    }
    let mut result = new.clone();
    match (&old.event, &mut result.event) {
        (EventPayload::AssistantDelta { text: a }, EventPayload::AssistantDelta { text: b })
        | (EventPayload::ThoughtDelta { text: a }, EventPayload::ThoughtDelta { text: b }) => {
            b.insert_str(0, a)
        }
        _ => return None,
    }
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
    use EventPayload::*;
    let mut next = event.clone();
    let key = match &event.event {
        DeliveryStateChanged(d) => Some(("delivery_state_changed", Some(&d.delivery_id))),
        AttentionRef { attention_id, .. } => Some(("attention_ref", Some(attention_id))),
        DelegateEnvelopeUpdated { request_id, .. } => {
            Some(("delegate_envelope_updated", Some(request_id)))
        }
        PlanUpdated { .. } => Some(("plan_updated", None)),
        UsageUpdated { .. } => Some(("usage_updated", None)),
        SettingsChanged(_) => Some(("settings_changed", None)),
        _ => None,
    };
    let previous: Option<String> = if let ToolCallUpdated { call_id, .. } = &event.event {
        conn.query_row("SELECT event FROM snapshot_entries WHERE session_id=? AND turn_id IS ? AND call_id=? ORDER BY seq DESC LIMIT 1",params![id,event.turn_id,call_id],|r|r.get(0)).optional()?
    } else if let Some((kind, card)) = key {
        conn.query_row("SELECT event FROM snapshot_entries WHERE session_id=? AND event_type=? AND card_id IS ? ORDER BY seq DESC LIMIT 1",params![id,kind,card],|r|r.get(0)).optional()?
    } else if !boundary && matches!(event.event, AssistantDelta { .. } | ThoughtDelta { .. }) {
        // 以原始流识别文本边界。快照会压缩工具卡和元数据，不能根据快照缺号推断中间的事件。
        conn.query_row(
            "SELECT event FROM snapshot_entries WHERE session_id=?1 AND seq=(
                SELECT seq FROM session_events WHERE session_id=?1 AND seq<?2
                AND json_extract(event, '$.event.type') NOT IN ('usage_updated', 'settings_changed','delivery_state_changed')
                ORDER BY seq DESC LIMIT 1
            )",
            params![id, event.seq as i64],
            |r| r.get(0),
        )
        .optional()?
    } else {
        None
    };
    if let Some(previous) = previous {
        let old: SessionEvent = serde_json::from_str(&previous)?;
        let replace = match (&old.event, &mut next.event) {
            (
                ToolCallStarted {
                    name,
                    title,
                    kind,
                    input,
                    ..
                },
                ToolCallUpdated { progress, .. },
            ) => {
                progress.origin = Some(ToolOrigin {
                    name: name.clone(),
                    kind: *kind,
                    input: input.clone(),
                });
                progress.title.get_or_insert_with(|| title.clone());
                true
            }
            (
                ToolCallUpdated {
                    progress: prior, ..
                },
                ToolCallUpdated { progress, .. },
            ) => {
                progress.origin = prior.origin.clone();
                if let Some(text) = &prior.output_delta {
                    progress
                        .output_delta
                        .get_or_insert_with(String::new)
                        .insert_str(0, text);
                }
                progress.diff.splice(0..0, prior.diff.clone());
                if progress.title.is_none() {
                    progress.title = prior.title.clone();
                }
                if progress.result_summary.is_none() {
                    progress.result_summary = prior.result_summary.clone();
                }
                if progress.log_path.is_none() {
                    progress.log_path = prior.log_path.clone();
                }
                progress.exit_code = progress.exit_code.or(prior.exit_code);
                true
            }
            (SettingsChanged(a), SettingsChanged(b)) => {
                if b.mode.is_none() {
                    b.mode = a.mode.clone();
                }
                if b.model.is_none() {
                    b.model = a.model.clone();
                }
                if b.thinking.is_none() {
                    b.thinking = a.thinking.clone();
                }
                true
            }
            (
                UsageUpdated {
                    turn: prior,
                    total: a,
                },
                UsageUpdated { turn, total: b },
            ) => {
                if b.is_none() {
                    *b = a.clone();
                }
                if turn.is_none() && old.turn_id == event.turn_id {
                    *turn = prior.clone();
                }
                true
            }
            _ if key.is_some() => true,
            _ => {
                if let Some(merged) = merge(&old, event) {
                    next = merged;
                    true
                } else {
                    false
                }
            }
        };
        if replace {
            conn.execute(
                "DELETE FROM snapshot_entries WHERE session_id=? AND seq=?",
                params![id, old.seq as i64],
            )?;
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
pub(super) fn turn_usage(
    conn: &Connection,
    session: &SessionId,
    turn: &str,
) -> Result<Option<UsageStats>> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT json_extract(event,'$.event.turn') FROM snapshot_entries
         WHERE session_id=? AND event_type='usage_updated' AND card_id IS NULL AND turn_id=?
         ORDER BY seq DESC LIMIT 1",
            params![seq_of(session.as_str()), turn],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
}

/// 以本会话上一次结束快照为基准，只累加单轮计数。原生累计可能包含恢复前的记录。
pub(super) fn completion(
    conn: &Connection,
    session: &SessionId,
    reason: CompletionReason,
    error: Option<String>,
    turn: super::TurnUsage,
) -> Result<EventPayload> {
    let (prior_cost, raw): (Option<f64>, Option<String>) = conn.query_row(
        "SELECT json_extract(event,'$.event.session_cost_usd'), json_extract(event,'$.event.session_usage')
         FROM snapshot_entries WHERE session_id=? AND event_type='turn_completed' AND card_id IS NULL
         ORDER BY seq DESC LIMIT 1",
        [seq_of(session.as_str())], |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?.unwrap_or_default();
    let prior: Option<TokenUsage> = raw.map(|s| serde_json::from_str(&s)).transpose()?;
    Ok(EventPayload::TurnCompleted {
        reason,
        error,
        usage: turn.tokens,
        session_usage: turn
            .tokens
            .map(|u| prior.unwrap_or_default().combined(u))
            .or(prior),
        cost_usd: turn.cost_usd,
        session_cost_usd: turn
            .cost_usd
            .map(|c| prior_cost.unwrap_or_default() + c)
            .or(prior_cost),
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Source;
    use serde_json::{Value, json};

    #[test]
    fn text_snapshots_merge_across_metadata_and_keep_tool_boundaries() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();
        conn.execute_batch("INSERT INTO sessions(team,member,role,engine,cwd,created_at,updated_at) VALUES('dev','member','direct','fake','.','now','now')").unwrap();
        let session = SessionId::from_seq(1);
        let append = |event: Value| {
            super::super::Router::append_event(
                &conn,
                &session,
                Source::Agent,
                None,
                serde_json::from_value(event).unwrap(),
            )
            .unwrap();
        };
        append(json!({"type":"assistant_delta","text":"甲"}));
        append(json!({"type":"usage_updated"}));
        append(json!({"type":"settings_changed","model":"test"}));
        append(json!({"type":"assistant_delta","text":"乙"}));
        append(
            json!({"type":"tool_call_started","call_id":"read","name":"read","kind":"read","title":"读取"}),
        );
        append(json!({"type":"usage_updated"}));
        append(json!({"type":"assistant_delta","text":"丙"}));
        append(json!({"type":"tool_call_updated","call_id":"read","status":"completed"}));
        append(json!({"type":"assistant_delta","text":"丁"}));
        drop(conn);
        let entries = read_entries(&store, &session, None, 10).unwrap();
        let text_entries: Vec<_> = entries
            .iter()
            .filter_map(|frame| match &frame.event {
                EventPayload::AssistantDelta { text } => Some((frame.seq, text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(text_entries, [(4, "甲乙"), (7, "丙"), (9, "丁")]);
    }

    #[test]
    fn same_call_id_in_two_turns_and_partial_updates_keep_distinct_snapshots() {
        let store = Store::open_in_memory().unwrap();
        let conn = store.conn();
        conn.execute_batch("INSERT INTO sessions(team,member,role,engine,cwd,created_at,updated_at) VALUES('dev','member','direct','fake','.','now','now')").unwrap();
        let persist_frame = |seq, turn: &str, event: Value| {
            let envelope:SessionEvent=serde_json::from_value(json!({"session":"s_1","seq":seq,"ts":"2026-11-30T00:00:00Z","source":"agent","turn_id":turn,"event":event})).unwrap();
            persist(&conn, &envelope, false).unwrap();
        };
        let start = json!({"type":"tool_call_started","call_id":"x","name":"read","title":"读文件","kind":"read","input":{"path":"a"}});
        persist_frame(1, "t_1", start.clone());
        persist_frame(
            2,
            "t_1",
            json!({"type":"tool_call_updated","call_id":"x","status":"running","output_delta":"甲"}),
        );
        persist_frame(
            3,
            "t_1",
            json!({"type":"tool_call_updated","call_id":"x","status":"completed","output_delta":"乙","exit_code":0}),
        );
        persist_frame(4, "t_2", start);
        persist_frame(
            5,
            "t_2",
            json!({"type":"tool_call_updated","call_id":"x","status":"failed","result_summary":"读失败"}),
        );
        drop(conn);
        let entries = read_entries(&store, &SessionId::from_seq(1), None, 10).unwrap();
        assert_eq!(entries.len(), 2);
        let first = serde_json::to_value(&entries[0].event).unwrap();
        assert_eq!(first["origin"]["input"]["path"], "a");
        assert_eq!(first["output_delta"], "甲乙");
        assert_eq!(first["exit_code"], 0);
        let second = serde_json::to_value(&entries[1].event).unwrap();
        assert_eq!(second["status"], "failed");
        assert!(second.get("output_delta").is_none());
    }
}
