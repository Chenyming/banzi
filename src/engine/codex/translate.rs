//! Codex 0.156.0 录制帧到统一事件的纯翻译。
use crate::error::Result;
use crate::event::{EngineEvent, SessionUpdate, StopReason, ToolAction};
use serde_json::{Value, json};
use std::collections::HashSet;
#[derive(Default)]
pub(super) struct Translator {
    streamed: HashSet<String>,
}
fn update(value: Value) -> Result<EngineEvent> {
    Ok(EngineEvent::Update(
        serde_json::from_value::<SessionUpdate>(value)?,
    ))
}
impl Translator {
    pub(super) fn notification(&mut self, method: &str, p: &Value) -> Result<Vec<EngineEvent>> {
        let mut events = Vec::new();
        match method {
            "item/agentMessage/delta"
            | "item/reasoning/summaryTextDelta"
            | "item/reasoning/textDelta" => {
                let id = p["itemId"].as_str().unwrap_or_default();
                self.streamed.insert(id.into());
                events.push(update(json!({"sessionUpdate":if method=="item/agentMessage/delta"{"agent_message_chunk"}else{"agent_thought_chunk"},"content":{"type":"text","text":p["delta"].as_str().unwrap_or_default()},"_meta":{"messageId":id}}))?);
            }
            "item/started" | "item/completed" => {
                let item = &p["item"];
                let kind = item["type"].as_str().unwrap_or_default();
                let id = item["id"].as_str().unwrap_or_default();
                let completed = method == "item/completed";
                match kind {
                    "agentMessage" if completed && !self.streamed.contains(id) => {
                        events.push(update(json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":item["text"].as_str().unwrap_or_default()},"_meta":{"messageId":id}}))?);
                    }
                    "commandExecution" | "fileChange" | "dynamicToolCall" | "mcpToolCall"
                    | "webSearch" => {
                        let title = item["command"]
                            .as_str()
                            .or(item["tool"].as_str())
                            .or(item["query"].as_str())
                            .unwrap_or(kind);
                        let status = if !completed {
                            "in_progress"
                        } else if item["status"] == "failed"
                            || item["status"] == "declined"
                            || item["success"] == false
                        {
                            "failed"
                        } else {
                            "completed"
                        };
                        let content = if let Some(output) = item["aggregatedOutput"].as_str() {
                            vec![json!({"type":"content","content":{"type":"text","text":output}})]
                        } else if kind == "fileChange" {
                            item["changes"].as_array().map(|v|v.iter().map(|change|json!({"type":"content","content":{"type":"text","text":format!("{}\n{}",change["path"].as_str().unwrap_or_default(),change["diff"].as_str().unwrap_or_default())}})).collect()).unwrap_or_default()
                        } else {
                            vec![]
                        };
                        events.push(update(json!({"sessionUpdate":if completed{"tool_call_update"}else{"tool_call"},"toolCallId":id,"title":title,"status":status,"kind":match kind{"commandExecution"=>"execute","fileChange"=>"edit","webSearch"=>"search",_=>"other"},"rawInput":item,"content":content}))?);
                    }
                    _ => {}
                }
            }
            "turn/plan/updated" => {
                let entries=p["plan"].as_array().map(|items|items.iter().map(|item|json!({"content":item["step"],"priority":"medium","status":match item["status"].as_str(){Some("inProgress"|"in_progress")=>"in_progress",Some("completed")=>"completed",_=>"pending"}})).collect::<Vec<_>>()).unwrap_or_default();
                events.push(update(json!({"sessionUpdate":"plan","entries":entries}))?);
            }
            "thread/tokenUsage/updated" => {
                let used = p["tokenUsage"]["last"]["totalTokens"].as_u64().unwrap_or(0);
                let size = p["tokenUsage"]["modelContextWindow"].as_u64().unwrap_or(0);
                if size > 0 {
                    events.push(update(
                        json!({"sessionUpdate":"usage_update","used":used,"size":size}),
                    )?);
                }
            }
            "turn/completed" => {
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
                    EngineEvent::Update(_) => updates += 1,
                    _ => {}
                }
            }
        }
        assert!(ends >= 5);
        assert!(updates > 20);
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
