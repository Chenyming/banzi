//! Antigravity CLI (`agy` 1.5.20) headless `stream-json` 录制帧到统一事件的纯函数翻译。
//!
//! 引擎特有的帧结构与工具名全部收敛在本模块内,不外泄到上游。

use crate::error::Result;
use crate::event::{
    EngineEvent, EventPayload, PlanEntry, PlanStatus, StopReason, ToolKind, ToolProgress,
    ToolStatus, UsageStats,
};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Translator {
    conversation_id: Option<String>,
    /// 本轮是否已经通过 `agent_response` 的 `text_delta` 推送过正文,用于避免与 `result.response` 重复。
    streamed_text_in_turn: bool,
    /// 记录已经发送过 `tool_call` 启动事件的 `step_index`。
    started_tools: HashSet<u64>,
}

impl Translator {
    /// 翻译 `agy --output-format stream-json` 的单行 JSON 帧。
    pub(super) fn frame(&mut self, frame: &Value) -> Result<Vec<EngineEvent>> {
        let mut events = Vec::new();
        let kind = frame["event"].as_str().unwrap_or_default();

        match kind {
            "init" => {
                if let Some(cid) = frame["conversation_id"].as_str().filter(|s| !s.is_empty()) {
                    self.record_conversation_id(cid, &mut events);
                }
            }
            "step_update" => {
                let step = &frame["step_update"];
                if let Some(cid) = step["conversation_id"].as_str().filter(|s| !s.is_empty()) {
                    self.record_conversation_id(cid, &mut events);
                }
                self.translate_step_update(step, &mut events)?;
            }
            "result" => {
                let result = &frame["result"];
                if let Some(cid) = result["conversation_id"].as_str().filter(|s| !s.is_empty()) {
                    self.record_conversation_id(cid, &mut events);
                }
                self.translate_result(result, &mut events)?;
            }
            _ => {}
        }

        Ok(events)
    }

    fn record_conversation_id(&mut self, cid: &str, events: &mut Vec<EngineEvent>) {
        if self.conversation_id.as_deref() != Some(cid) {
            self.conversation_id = Some(cid.to_owned());
            events.push(EngineEvent::EngineSessionId(cid.to_owned()));
        }
    }

    fn translate_step_update(&mut self, step: &Value, events: &mut Vec<EngineEvent>) -> Result<()> {
        let step_type = step["step_type"].as_str().unwrap_or_default();
        let state = step["state"].as_str().unwrap_or_default();
        let step_index = step["step_index"].as_u64().unwrap_or(0);

        match step_type {
            "agent_response" => {
                if let Some(delta) = step["text_delta"].as_str()
                    && !delta.is_empty()
                {
                    self.streamed_text_in_turn = true;
                    events.push(EngineEvent::Event(EventPayload::AssistantDelta {
                        text: delta.into(),
                    }));
                }
            }
            "tool" => {
                let tool_name = step["tool_name"]
                    .as_str()
                    .or_else(|| step["tool_info"]["name"].as_str())
                    .unwrap_or("tool");
                let info = &step["tool_info"];

                // 实测 agy 通过 `update_steps` 工具表达计划列表。
                if tool_name == "update_steps" {
                    if let Some(steps) = info["parameters"]["steps"].as_array() {
                        let entries = steps
                            .iter()
                            .enumerate()
                            .map(|(i, item)| PlanEntry {
                                id: item["id"]
                                    .as_str()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| i.to_string()),
                                title: item["title"].as_str().unwrap_or_default().into(),
                                status: match item["status"].as_str() {
                                    Some("in_progress" | "inProgress") => PlanStatus::InProgress,
                                    Some("completed" | "done") => PlanStatus::Completed,
                                    Some("blocked") => PlanStatus::Blocked,
                                    _ => PlanStatus::Pending,
                                },
                            })
                            .collect();
                        events.push(EngineEvent::Event(EventPayload::PlanUpdated { entries }));
                    }
                    return Ok(());
                }

                let call_id = format!("step_{step_index}");
                let title = tool_title(tool_name, info);
                if self.started_tools.insert(step_index) {
                    events.push(EngineEvent::Event(EventPayload::ToolCallStarted {
                        call_id: call_id.clone(),
                        name: tool_name.into(),
                        kind: tool_kind(tool_name),
                        title: title.clone(),
                        input: info.get("parameters").cloned(),
                    }));
                }
                if matches!(state, "DONE" | "ERROR") || !info["error"].is_null() {
                    let status = if state == "ERROR" || !info["error"].is_null() {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Completed
                    };
                    events.push(EngineEvent::Event(EventPayload::ToolCallUpdated {
                        call_id,
                        status,
                        progress: ToolProgress {
                            title: Some(title),
                            output_delta: info["output"].as_str().map(str::to_owned),
                            result_summary: info["error"]["message"].as_str().map(str::to_owned),
                            ..Default::default()
                        },
                    }));
                }
            }
            // user_input / system_message / checkpoint / error_message 不重复渲染为正文。
            _ => {}
        }

        Ok(())
    }

    fn translate_result(&mut self, result: &Value, events: &mut Vec<EngineEvent>) -> Result<()> {
        // 短回复或非流式兜底:若本轮未收到任何 text_delta 且 result.response 非空,补发一次。
        if !self.streamed_text_in_turn
            && let Some(response) = result["response"].as_str()
            && !response.is_empty()
        {
            events.push(EngineEvent::Event(EventPayload::AssistantDelta {
                text: response.into(),
            }));
        }

        let status = result["status"].as_str().unwrap_or_default();
        let finished_reason = result["finished_reason"].as_str().unwrap_or_default();

        let reported_error = result
            .get("error")
            .filter(|v| !v.is_null() && v.as_str() != Some(""));
        let stop_reason = if matches!(status, "INTERRUPTED" | "CANCELED")
            || matches!(finished_reason, "interrupted" | "canceled")
        {
            StopReason::Cancelled
        } else if finished_reason == "print_timeout" {
            StopReason::Timeout
        } else if reported_error.is_some() || status != "SUCCESS" {
            StopReason::Error
        } else {
            StopReason::EndTurn
        };

        // 实测陷阱:print_timeout 触发时 status 可能仍为 SUCCESS,但 finished_reason == "print_timeout"。
        let error = if let Some(value) = reported_error {
            Some(
                value
                    .as_str()
                    .or_else(|| value["message"].as_str())
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string()),
            )
        } else if finished_reason == "print_timeout" {
            Some("agy 本轮触发 print_timeout,输出可能不完整".to_owned())
        } else if status != "SUCCESS" && !matches!(status, "INTERRUPTED" | "CANCELED") {
            Some(format!("agy 轮次异常结束:status={status}"))
        } else {
            None
        };

        let usage = &result["usage"];
        if let (Some(input_tokens), Some(output_tokens)) = (
            usage["input_tokens"].as_u64(),
            usage["output_tokens"].as_u64(),
        ) {
            let total = UsageStats {
                context_window: None,
                context_used: None,
                input_tokens,
                output_tokens,
                cache_read_tokens: usage["cache_read_tokens"].as_u64(),
                reasoning_tokens: usage["thinking_tokens"].as_u64(),
                cost_usd: None,
            };
            if input_tokens > 0
                || output_tokens > 0
                || total.cache_read_tokens.unwrap_or(0) > 0
                || total.reasoning_tokens.unwrap_or(0) > 0
            {
                events.push(EngineEvent::Event(EventPayload::UsageUpdated {
                    turn: None,
                    total: Some(total),
                }));
            }
        }
        self.streamed_text_in_turn = false;
        self.started_tools.clear();

        events.push(EngineEvent::TurnEnded {
            stop_reason,
            cost_usd: None,
            error,
        });
        Ok(())
    }
}

fn tool_title(tool_name: &str, info: &Value) -> String {
    let params = &info["parameters"];
    if tool_name == "call_mcp_tool"
        && let (Some(server), Some(tool)) =
            (params["ServerName"].as_str(), params["ToolName"].as_str())
    {
        return format!("{server}/{tool}");
    }
    if let Some(cmd) = params["CommandLine"].as_str() {
        return cmd.to_owned();
    }
    if let Some(path) = params["Path"].as_str() {
        return format!("{tool_name} {path}");
    }
    tool_name.to_owned()
}

fn tool_kind(tool_name: &str) -> ToolKind {
    match tool_name {
        "run_command" | "send_command_input" | "notebook_execution" => ToolKind::Command,
        "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "sed_file"
        | "notebook_edit" => ToolKind::Edit,
        "read_file" | "view_file" | "list_dir" => ToolKind::Read,
        "grep_search" | "find_by_name" | "search_web" => ToolKind::Search,
        "read_url_content" => ToolKind::NetworkRead,
        "call_mcp_tool" => ToolKind::Mcp,
        _ => ToolKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replay_fixture(ndjson: &str) -> Vec<EngineEvent> {
        let mut translator = Translator::default();
        let mut out = Vec::new();
        for line in ndjson.lines() {
            let row: Value = serde_json::from_str(line).unwrap();
            if row["dir"] != "in" {
                continue;
            }
            out.extend(translator.frame(&row["msg"]).unwrap());
        }
        out
    }

    #[test]
    fn recorded_multiturn_plan_deny_and_timeout_translate() {
        let events = replay_fixture(include_str!(
            "../../../tests/fixtures/agy/1.5.20/multiturn-and-tools.ndjson"
        ));
        let mut session_ids = 0;
        let mut plans = 0;
        let mut tool_calls = 0;
        let mut failed_tool_updates = 0;
        let mut timeout_ends = 0;

        for ev in events {
            match ev {
                EngineEvent::EngineSessionId(id) => {
                    assert_eq!(id, "2f722cbd-0697-487c-9a68-6b734ab2f199");
                    session_ids += 1;
                }
                EngineEvent::Event(EventPayload::PlanUpdated { entries }) => {
                    assert_eq!(entries.len(), 2);
                    plans += 1;
                }
                EngineEvent::Event(EventPayload::ToolCallStarted { .. }) => tool_calls += 1,
                EngineEvent::Event(u @ EventPayload::ToolCallUpdated { .. }) => {
                    let v = serde_json::to_value(u).unwrap();
                    if v["status"] == "failed" {
                        failed_tool_updates += 1;
                    }
                }
                EngineEvent::TurnEnded {
                    error,
                    stop_reason: StopReason::Timeout,
                    ..
                } if error
                    .as_deref()
                    .is_some_and(|e| e.contains("print_timeout")) =>
                {
                    timeout_ends += 1;
                }
                _ => {}
            }
        }
        assert_eq!(session_ids, 1);
        assert!(plans >= 1);
        assert_eq!(tool_calls, 1);
        assert_eq!(failed_tool_updates, 1);
        assert_eq!(timeout_ends, 2);
    }

    #[test]
    fn recorded_resume_streams_deltas_without_duplicating_result_response() {
        let events = replay_fixture(include_str!(
            "../../../tests/fixtures/agy/1.5.20/resume.ndjson"
        ));
        let mut chunks = String::new();
        let mut ended_ok = false;
        let mut usage = None;

        for ev in events {
            match ev {
                EngineEvent::Event(EventPayload::AssistantDelta { text }) => {
                    chunks.push_str(&text);
                }
                EngineEvent::Event(EventPayload::UsageUpdated { total, .. }) => usage = total,
                EngineEvent::TurnEnded {
                    stop_reason, error, ..
                } => {
                    assert_eq!(stop_reason, StopReason::EndTurn);
                    assert!(error.is_none());
                    ended_ok = true;
                }
                _ => {}
            }
        }
        assert!(ended_ok);
        let total = usage.unwrap();
        assert_eq!(
            (
                total.input_tokens,
                total.output_tokens,
                total.cache_read_tokens
            ),
            (11808, 20, Some(7251))
        );
        assert!(total.cost_usd.is_none());
        assert_eq!(chunks, "BANZI_RECALL_9081\nBANZI_RECALL_9081\n");
    }

    #[test]
    fn recorded_mcp_relay_translates_tool_call_and_output() {
        let events = replay_fixture(include_str!(
            "../../../tests/fixtures/agy/1.5.20/mcp-relay.ndjson"
        ));
        let mut saw_mcp_output = false;
        let mut saw_quota_error = false;
        for ev in events {
            match ev {
                EngineEvent::Event(u @ EventPayload::ToolCallUpdated { .. }) => {
                    let v = serde_json::to_value(u).unwrap();
                    if v["title"] == "banzi/banzi_probe_echo"
                        && v.to_string().contains("BANZI_MCP_PASS_5566")
                    {
                        saw_mcp_output = true;
                    }
                }
                EngineEvent::TurnEnded { error, .. }
                    if error.as_deref().is_some_and(|e| e.contains("429")) =>
                {
                    saw_quota_error = true;
                }
                _ => {}
            }
        }
        assert!(saw_mcp_output);
        assert!(saw_quota_error);
    }

    #[test]
    fn recorded_sigint_maps_to_cancelled_stop_reason() {
        let events = replay_fixture(include_str!(
            "../../../tests/fixtures/agy/1.5.20/sigint-cancel.ndjson"
        ));
        let ended = events.into_iter().find_map(|ev| match ev {
            EngineEvent::TurnEnded {
                stop_reason, error, ..
            } => Some((stop_reason, error)),
            _ => None,
        });
        let (stop_reason, error) = ended.expect("应产生 TurnEnded");
        assert_eq!(stop_reason, StopReason::Cancelled);
        assert_eq!(error.as_deref(), Some("interrupted"));
    }
}
