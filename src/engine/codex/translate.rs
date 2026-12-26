//! Codex 0.156.0 录制帧到统一事件的纯翻译。
use crate::error::Result;
use crate::event::{
    EngineEvent, EventPayload, FileDiff, PlanEntry, PlanStatus, StopReason, ToolAction, ToolKind,
    ToolProgress, ToolStatus, UsageStats,
};
use serde_json::Value;
pub(super) fn file_diffs(changes: &Value) -> Vec<FileDiff> {
    changes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|change| {
            let source = change["path"].as_str()?;
            let target = change["kind"]["move_path"].as_str();
            Some(FileDiff {
                path: target.unwrap_or(source).into(),
                old_path: target.map(|_| source.into()),
                patch: change["diff"].as_str().map(str::to_owned),
            })
        })
        .collect()
}

#[cfg(test)]
use serde_json::json;
use std::collections::HashSet;
#[derive(Default)]
pub(super) struct Translator {
    streamed: HashSet<String>,
    active_turn: Option<String>,
    usage_base: Option<UsageStats>,
}
fn usage(v: &Value) -> Option<UsageStats> {
    Some(UsageStats {
        context_window: None,
        context_used: None,
        input_tokens: v["inputTokens"].as_u64()?,
        output_tokens: v["outputTokens"].as_u64()?,
        cache_read_tokens: v["cachedInputTokens"].as_u64(),
        reasoning_tokens: v["reasoningOutputTokens"].as_u64(),
        input_includes_cache_read: true,
        ..Default::default()
    })
}

// Codex 的 last 只包含一次模型请求。以首份 total - last 为轮前基线，
// 后续快照即使重复到达，也不会重复计算工具往返的用量。
fn difference(current: &UsageStats, base: &UsageStats) -> Option<UsageStats> {
    let delta = |now: Option<u64>, before: Option<u64>| now?.checked_sub(before?);
    Some(UsageStats {
        input_tokens: current.input_tokens.checked_sub(base.input_tokens)?,
        output_tokens: current.output_tokens.checked_sub(base.output_tokens)?,
        cache_read_tokens: delta(current.cache_read_tokens, base.cache_read_tokens),
        reasoning_tokens: delta(current.reasoning_tokens, base.reasoning_tokens),
        ..current.clone()
    })
}

impl Translator {
    fn token_usage(&mut self, p: &Value) -> Option<EventPayload> {
        let active = match (p["turnId"].as_str(), &self.active_turn) {
            (Some(id), Some(active)) if id != active => return None,
            // 恢复线程时可能先重放上一轮的统计，只保留累计值。
            (Some(_), None) => false,
            _ => true,
        };
        let info = &p["tokenUsage"];
        let mut total = usage(&info["total"]);
        let mut turn = active.then(|| usage(&info["last"])).flatten();
        if let (Some(total), Some(last)) = (&total, &mut turn) {
            if let Some(delta) = self
                .usage_base
                .as_ref()
                .and_then(|base| difference(total, base))
            {
                *last = delta;
            } else {
                self.usage_base = difference(total, last);
            }
        }
        for stats in turn.iter_mut().chain(&mut total) {
            stats.context_used = info["last"]["totalTokens"].as_u64();
            stats.context_window = info["modelContextWindow"].as_u64();
        }
        (turn.is_some() || total.is_some()).then_some(EventPayload::UsageUpdated { turn, total })
    }

    pub(super) fn notification(&mut self, method: &str, p: &Value) -> Result<Vec<EngineEvent>> {
        let mut events = Vec::new();
        match method {
            "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta" => {
                let id = p["itemId"].as_str().unwrap_or_default();
                self.streamed.insert(id.into());
                let text = p["delta"].as_str().unwrap_or_default().to_owned();
                events.push(EngineEvent::Event(if method == "item/agentMessage/delta" {
                    EventPayload::AssistantDelta { text }
                } else {
                    EventPayload::ThoughtDelta { text }
                }));
            }
            "item/started" | "item/completed" => {
                let item = &p["item"];
                let kind = item["type"].as_str().unwrap_or_default();
                let id = item["id"].as_str().unwrap_or_default();
                let completed = method == "item/completed";
                match kind {
                    "agentMessage" if completed && !self.streamed.contains(id) => {
                        events.push(EngineEvent::Event(EventPayload::AssistantDelta {
                            text: item["text"].as_str().unwrap_or_default().into(),
                        }));
                    }
                    "commandExecution" | "fileChange" | "dynamicToolCall" | "mcpToolCall"
                    | "webSearch" => {
                        let name = item["tool"].as_str().unwrap_or(kind);
                        let title = item["command"]
                            .as_str()
                            .or(item["query"].as_str())
                            .unwrap_or(name)
                            .to_owned();
                        let call_id = id.to_owned();
                        let payload = if completed {
                            let status = match item["status"].as_str() {
                                Some("declined") => ToolStatus::Declined,
                                Some("cancelled" | "interrupted") => ToolStatus::Cancelled,
                                Some("failed") => ToolStatus::Failed,
                                _ if item["success"] == false => ToolStatus::Failed,
                                _ => ToolStatus::Completed,
                            };
                            let diff = file_diffs(&item["changes"]);
                            EventPayload::ToolCallUpdated {
                                call_id,
                                status,
                                progress: ToolProgress {
                                    title: Some(title),
                                    output_delta: item["aggregatedOutput"]
                                        .as_str()
                                        .map(str::to_owned),
                                    diff,
                                    exit_code: item["exitCode"]
                                        .as_i64()
                                        .and_then(|n| n.try_into().ok()),
                                    result_summary: item
                                        .get("result")
                                        .or(item.get("contentItems"))
                                        .filter(|x| !x.is_null())
                                        .map(Value::to_string),
                                    ..Default::default()
                                },
                            }
                        } else {
                            let kind = match kind {
                                "commandExecution" => ToolKind::Command,
                                "fileChange" => ToolKind::Edit,
                                "webSearch" => ToolKind::Search,
                                "dynamicToolCall" => ToolKind::BanziTool,
                                "mcpToolCall" => ToolKind::Mcp,
                                _ => ToolKind::Other,
                            };
                            EventPayload::ToolCallStarted {
                                call_id,
                                name: name.into(),
                                title,
                                kind,
                                input: Some(item.clone()),
                            }
                        };
                        events.push(EngineEvent::Event(payload));
                    }
                    _ => {}
                }
            }
            "turn/plan/updated" => {
                let entries = p["plan"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                    .map(|(i, item)| PlanEntry {
                        id: i.to_string(),
                        title: item["step"].as_str().unwrap_or_default().into(),
                        status: match item["status"].as_str() {
                            Some("inProgress" | "in_progress") => PlanStatus::InProgress,
                            Some("completed") => PlanStatus::Completed,
                            Some("blocked") => PlanStatus::Blocked,
                            _ => PlanStatus::Pending,
                        },
                    })
                    .collect();
                events.push(EngineEvent::Event(EventPayload::PlanUpdated { entries }));
            }
            "turn/started" => {
                self.active_turn = p["turn"]["id"].as_str().map(str::to_owned);
                self.usage_base = None;
            }
            "thread/tokenUsage/updated" => {
                if let Some(update) = self.token_usage(p) {
                    events.push(EngineEvent::Event(update));
                }
            }
            "turn/completed" => {
                self.active_turn = None;
                self.usage_base = None;
                self.streamed.clear();
                let turn = &p["turn"];
                let error = if turn["error"].is_null() {
                    None
                } else {
                    Some(
                        turn["error"]["message"]
                            .as_str()
                            .map(str::to_owned)
                            .unwrap_or_else(|| turn["error"].to_string()),
                    )
                };
                events.push(EngineEvent::TurnEnded {
                    stop_reason: if turn["status"] == "interrupted" {
                        StopReason::Cancelled
                    } else if error.is_some() || turn["status"] == "failed" {
                        StopReason::Error
                    } else {
                        StopReason::EndTurn
                    },
                    cost_usd: None,
                    error,
                });
            }
            _ => {}
        }
        Ok(events)
    }
}
pub(super) fn action(method: &str, params: &Value, item: Option<&Value>) -> ToolAction {
    if method == "item/fileChange/requestApproval" {
        let paths = item
            .and_then(|v| v["changes"].as_array())
            .map(|v| {
                v.iter()
                    .flat_map(|c| [c["path"].as_str(), c["kind"]["move_path"].as_str()])
                    .flatten()
                    .map(Into::into)
                    .collect()
            })
            .unwrap_or_default();
        return ToolAction::Edit { paths };
    }
    if method == "item/commandExecution/requestApproval" {
        if let Some(actions) = params["commandActions"].as_array()
            && !actions.is_empty()
            && actions
                .iter()
                .all(|a| matches!(a["type"].as_str(), Some("read" | "search" | "listFiles")))
        {
            if actions.iter().any(|a| a["type"] == "read") {
                return ToolAction::Read {
                    paths: actions
                        .iter()
                        .filter_map(|a| a["path"].as_str().map(Into::into))
                        .collect(),
                };
            }
            return ToolAction::Search;
        }
        if let Some(actions) = params["commandActions"].as_array()
            && actions.len() == 1
        {
            let a = &actions[0];
            match a["type"].as_str() {
                Some("read") => {
                    return ToolAction::Read {
                        paths: a["path"]
                            .as_str()
                            .map(|s| vec![s.into()])
                            .unwrap_or_default(),
                    };
                }
                Some("search" | "listFiles") => return ToolAction::Search,
                Some("unknown") => {
                    if let Some(command) = a["command"].as_str() {
                        return ToolAction::Execute {
                            command: command.into(),
                        };
                    }
                }
                _ => {}
            }
        }
        return ToolAction::Execute {
            command: params["command"].as_str().unwrap_or_default().into(),
        };
    }
    ToolAction::Other
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recorded_protocol_frames_translate_without_duplicates() {
        let mut translator = Translator::default();
        let mut ends = 0;
        let mut updates = 0;
        for line in include_str!("../../../tests/fixtures/codex/0.156.0/controls.ndjson").lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            if row["direction"] != "recv" {
                continue;
            }
            let frame = &row["message"];
            if frame.get("id").is_some() {
                continue;
            }
            for event in translator
                .notification(
                    frame["method"].as_str().unwrap_or_default(),
                    &frame["params"],
                )
                .unwrap()
            {
                match event {
                    EngineEvent::TurnEnded { .. } => ends += 1,
                    EngineEvent::Event(_) => updates += 1,
                    _ => {}
                }
            }
        }
        assert!(ends >= 5);
        assert!(updates > 20);
    }
    #[test]
    fn translates_renames_and_usage_without_context_window() {
        let mut translator = Translator::default();
        let rename = json!({"item":{"type":"fileChange","id":"edit","changes":[
            {"path":"old.rs","kind":{"type":"update","move_path":"new.rs"},"diff":"@@ -1 +1 @@"}
        ]}});
        let events = translator.notification("item/completed", &rename).unwrap();
        let [EngineEvent::Event(EventPayload::ToolCallUpdated { progress, .. })] =
            events.as_slice()
        else {
            panic!("重命名应产生一次工具更新");
        };
        let [diff] = progress.diff.as_slice() else {
            panic!("应保留一次文件改动");
        };
        assert_eq!(
            (
                diff.old_path.as_deref(),
                diff.path.as_str(),
                diff.patch.as_deref()
            ),
            (Some("old.rs"), "new.rs", Some("@@ -1 +1 @@"))
        );

        let params = json!({"tokenUsage":{"last":{"inputTokens":9,"outputTokens":3,"cachedInputTokens":4,"reasoningOutputTokens":1}}});
        let events = translator
            .notification("thread/tokenUsage/updated", &params)
            .unwrap();
        let [
            EngineEvent::Event(EventPayload::UsageUpdated {
                turn: Some(usage),
                total: None,
            }),
        ] = events.as_slice()
        else {
            panic!("缺少窗口大小时仍应上报本轮用量");
        };
        assert_eq!(
            (
                usage.input_tokens,
                usage.output_tokens,
                usage.cache_read_tokens,
                usage.reasoning_tokens
            ),
            (9, 3, Some(4), Some(1))
        );
        assert!(usage.context_window.is_none() && usage.cost_usd.is_none());
    }
    #[test]
    fn token_usage_counts_tool_round_trips_once_and_keeps_last_context() {
        let mut translator = Translator::default();
        let snapshot = |id: &str, last: u64, total: u64| {
            let counts = |n: u64| {
                json!({
                    "inputTokens":100*n, "outputTokens":10*n, "cachedInputTokens":25*n,
                    "reasoningOutputTokens":3*n, "totalTokens":110*n
                })
            };
            json!({"turnId":id,"tokenUsage":{
                "last": counts(last), "total": counts(total), "modelContextWindow":7782
            }})
        };
        assert!(matches!(
            translator.token_usage(&snapshot("old", 1, 2)),
            Some(EventPayload::UsageUpdated {
                turn: None,
                total: Some(_)
            })
        ));
        translator
            .notification("turn/started", &json!({"turn":{"id":"a"}}))
            .unwrap();
        assert!(translator.token_usage(&snapshot("old", 1, 2)).is_none());
        for (last, total, n) in [(1, 3, 1), (2, 5, 3), (2, 5, 3)] {
            let Some(EventPayload::UsageUpdated {
                turn: Some(turn),
                total: Some(sum),
            }) = translator.token_usage(&snapshot("a", last, total))
            else {
                panic!()
            };
            assert_eq!((turn.input_tokens, turn.output_tokens), (n * 100, n * 10));
            assert_eq!(
                (turn.cache_read_tokens, turn.reasoning_tokens),
                (Some(n * 25), Some(n * 3))
            );
            assert_eq!(sum.input_tokens, total * 100);
            assert_eq!(turn.tokens().uncached_input_tokens, n * 75);
            assert_eq!(
                turn.tokens().reference_cost_usd,
                (n * 1275) as f64 / 10_000_000.0
            );
            assert_eq!(
                (turn.context_used, turn.context_window),
                (Some(last * 110), Some(7782))
            );
            assert_eq!(sum.context_used, turn.context_used);
        }
        translator
            .notification("turn/completed", &json!({"turn":{"id":"a"}}))
            .unwrap();
        translator
            .notification("turn/started", &json!({"turn":{"id":"b"}}))
            .unwrap();
        let Some(EventPayload::UsageUpdated {
            turn: Some(turn), ..
        }) = translator.token_usage(&snapshot("b", 3, 8))
        else {
            panic!()
        };
        assert_eq!((turn.input_tokens, turn.output_tokens), (300, 30));
    }
    #[test]
    fn approval_uses_original_command_and_file_paths() {
        let mixed = json!({"command":"zsh -lc 'cat a && rg --files'", "commandActions":[{"type":"read","path":"/work/a"},{"type":"listFiles"}]});
        assert_eq!(
            action("item/commandExecution/requestApproval", &mixed, None),
            ToolAction::Read {
                paths: vec!["/work/a".into()]
            }
        );
        let unknown = json!({"command":"zsh -lc 'cat a && touch b'", "commandActions":[{"type":"read","path":"/work/a"},{"type":"unknown","command":"touch b"}]});
        assert_eq!(
            action("item/commandExecution/requestApproval", &unknown, None),
            ToolAction::Execute {
                command: "zsh -lc 'cat a && touch b'".into()
            }
        );
        assert_eq!(
            action(
                "item/commandExecution/requestApproval",
                &json!({"command":"unknown","commandActions":[]}),
                None
            ),
            ToolAction::Execute {
                command: "unknown".into()
            }
        );
        assert_eq!(
            action(
                "item/commandExecution/requestApproval",
                &json!({"command":"zsh -lc 'cargo test'","commandActions":[{"type":"unknown","command":"cargo test"}]}),
                None
            ),
            ToolAction::Execute {
                command: "cargo test".into()
            }
        );
        assert_eq!(
            action(
                "item/fileChange/requestApproval",
                &json!({}),
                Some(
                    &json!({"changes":[{"path":"/work/a.rs","kind":{"type":"update","move_path":"/work/nested/AGENTS.md"}}]})
                )
            ),
            ToolAction::Edit {
                paths: vec!["/work/a.rs".into(), "/work/nested/AGENTS.md".into()]
            }
        );
    }
}
