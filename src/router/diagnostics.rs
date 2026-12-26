//! 只观察已提交的会话事件，按轮次记录首个增量和终态，不复制消息正文。
use super::*;
use crate::event::{CardStatus, ToolStatus};
use std::time::Instant;

#[derive(Default)]
pub(super) struct Turns(Mutex<HashMap<SessionId, Turn>>);

struct Turn {
    id: String,
    started: Instant,
    first: bool,
    text: bool,
    tools: HashMap<String, (u64, Instant)>,
}

impl Turns {
    pub(super) fn observe(&self, e: &SessionEvent) {
        attention(e);
        let Some(id) = e.turn_id.as_deref() else {
            return;
        };
        let mut turns = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = &e.session;
        let seq = e.seq;
        if matches!(e.event, EventPayload::TurnStarted(_)) {
            turns.insert(
                session.clone(),
                Turn {
                    id: id.to_owned(),
                    started: Instant::now(),
                    first: false,
                    text: false,
                    tools: HashMap::new(),
                },
            );
            tracing::info!(event="turn.started",session_id=%session,turn_id=id,seq,assignment_id=e.assignment.as_ref().map(AssignmentId::as_str));
            return;
        }
        let Some(turn) = turns.get_mut(session).filter(|t| t.id == id) else {
            return;
        };
        let elapsed_ms = turn.started.elapsed().as_millis() as u64;
        if !turn.first && e.source == Source::Agent && e.event.is_engine_update() {
            turn.first = true;
            let stage = match &e.event {
                EventPayload::ThoughtDelta { .. } => "thought",
                EventPayload::AssistantDelta { .. } => "text",
                EventPayload::ToolCallStarted { .. } | EventPayload::ToolCallUpdated { .. } => {
                    "tool"
                }
                EventPayload::PlanUpdated { .. } => "plan",
                EventPayload::UsageUpdated { .. } => "usage",
                _ => "settings",
            };
            tracing::info!(event="turn.first_update",session_id=%session,turn_id=id,seq,stage,elapsed_ms);
        }
        match &e.event {
            EventPayload::AssistantDelta { text }
                if e.source == Source::Agent && !turn.text && !text.is_empty() =>
            {
                turn.text = true;
                tracing::info!(event="turn.first_text",session_id=%session,turn_id=id,seq,elapsed_ms);
            }
            EventPayload::ToolCallStarted { call_id, kind, .. } => {
                turn.tools.insert(call_id.clone(), (seq, Instant::now()));
                tracing::info!(event="tool.started",session_id=%session,turn_id=id,seq,operation=?kind,elapsed_ms);
            }
            EventPayload::ToolCallUpdated {
                call_id, status, ..
            } if *status != ToolStatus::Running => {
                if let Some((start_seq, start)) = turn.tools.remove(call_id) {
                    tracing::info!(event="tool.completed",session_id=%session,turn_id=id,seq,start_seq,status=?status,elapsed_ms=start.elapsed().as_millis() as u64);
                }
            }
            EventPayload::TurnCompleted { reason, .. } => {
                turns.remove(session);
                tracing::info!(event="turn.completed",session_id=%session,turn_id=id,seq,status=?reason,elapsed_ms);
            }
            _ => {}
        }
    }
}

pub(super) fn attention(e: &SessionEvent) {
    if let EventPayload::AttentionRef {
        attention_id,
        kind,
        status,
        ..
    } = &e.event
    {
        let event = if *status == CardStatus::Pending {
            "attention.pending"
        } else {
            "attention.resolved"
        };
        tracing::info!(event,attention_id,session_id=%e.session,turn_id=e.turn_id.as_deref(),seq=e.seq,operation=?kind);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{ToolKind, ToolProgress};

    #[test]
    fn observes_first_agent_output_and_tool_once_without_logging_content() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("turn.log");
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(std::fs::File::create(&path).unwrap()))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let turns = Turns::default();
            let mut seq = 0;
            let mut emit = |source, event| {
                seq += 1;
                turns.observe(&SessionEvent {
                    session: SessionId::from_seq(7),
                    seq,
                    ts: chrono::Utc::now(),
                    source,
                    assignment: None,
                    turn_id: Some("t_9".into()),
                    event,
                });
            };
            emit(
                Source::System,
                EventPayload::TurnStarted(Default::default()),
            );
            emit(
                Source::System,
                EventPayload::SettingsChanged(Default::default()),
            );
            emit(
                Source::Agent,
                EventPayload::ThoughtDelta {
                    text: "PRIVATE".into(),
                },
            );
            emit(
                Source::Agent,
                EventPayload::ToolCallStarted {
                    call_id: "PRIVATE".into(),
                    name: "PRIVATE".into(),
                    title: "PRIVATE".into(),
                    kind: ToolKind::Read,
                    input: None,
                },
            );
            for status in [
                ToolStatus::Running,
                ToolStatus::Completed,
                ToolStatus::Completed,
            ] {
                emit(
                    Source::Agent,
                    EventPayload::ToolCallUpdated {
                        call_id: "PRIVATE".into(),
                        status,
                        progress: ToolProgress::default(),
                    },
                );
            }
            for text in ["", "PRIVATE", "PRIVATE"] {
                emit(
                    Source::Agent,
                    EventPayload::AssistantDelta { text: text.into() },
                );
            }
            emit(
                Source::System,
                EventPayload::TurnCompleted {
                    reason: CompletionReason::Completed,
                    usage: None,
                    session_usage: None,
                    cost_usd: None,
                    session_cost_usd: None,
                    error: None,
                },
            );
            assert!(turns.0.lock().unwrap().is_empty());
        });
        let data = std::fs::read_to_string(path).unwrap();
        assert!(!data.contains("PRIVATE"));
        for event in [
            "turn.started",
            "turn.first_update",
            "tool.started",
            "tool.completed",
            "turn.first_text",
            "turn.completed",
        ] {
            assert_eq!(data.matches(event).count(), 1, "{event}");
        }
        assert!(data.contains("thought") && data.contains("start_seq=4"));
    }
}
