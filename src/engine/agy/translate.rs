//! Antigravity CLI (`agy` 1.5.20) headless `stream-json` 录制帧到统一事件的纯函数翻译。
//!
//! 引擎特有的帧结构与工具名全部收敛在本模块内,不外泄到上游。

use crate::error::Result;
use crate::event::{EngineEvent, SessionUpdate, StopReason};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Translator {
    conversation_id: Option<String>,
    /// 本轮是否已经通过 `agent_response` 的 `text_delta` 推送过正文,用于避免与 `result.response` 重复。
    streamed_text_in_turn: bool,
    /// 记录已经发送过 `tool_call` 启动事件的 `step_index`。
    started_tools: HashSet<u64>,
}

fn update(value: Value) -> Result<EngineEvent> {
    Ok(EngineEvent::Update(
        serde_json::from_value::<SessionUpdate>(value)?,
    ))
}

impl Translator {
    /// 翻译 `agy --output-format stream-json` 的单行 JSON 帧。
    pub(super) fn frame(&mut self, frame: &Value) -> Result<Vec<EngineEvent>> {
        let mut events = Vec::new();
        let kind = frame["event"].as_str().unwrap_or_default();

        match kind {
            "init" => {
                if let Some(cid) = frame["conversation_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
                    self.record_conversation_id(cid, &mut events);
                }
            }
            "step_update" => {
                let step = &frame["step_update"];
                if let Some(cid) = step["conversation_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
                    self.record_conversation_id(cid, &mut events);
                }
                self.translate_step_update(step, &mut events)?;
            }
            "result" => {
                let result = &frame["result"];
                if let Some(cid) = result["conversation_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                {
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

    fn translate_step_update(
        &mut self,
        step: &Value,
        events: &mut Vec<EngineEvent>,
    ) -> Result<()> {
        let step_type = step["step_type"].as_str().unwrap_or_default();
        let state = step["state"].as_str().unwrap_or_default();
        let step_index = step["step_index"].as_u64().unwrap_or(0);

        match step_type {
            "agent_response" => {
                if let Some(delta) = step["text_delta"].as_str()
                    && !delta.is_empty()
                {
                    self.streamed_text_in_turn = true;
                    events.push(update(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": delta },
                        "_meta": { "stepIndex": step_index }
                    }))?);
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
                        let entries: Vec<Value> = steps
                            .iter()
                            .map(|item| {
                                let status = match item["status"].as_str() {
                                    Some("in_progress" | "inProgress") => "in_progress",
                                    Some("completed" | "done") => "completed",
                                    _ => "pending",
                                };
                                json!({
                                    "content": item["title"].as_str().unwrap_or_default(),
                                    "priority": "medium",
                                    "status": status
                                })
                            })
                            .collect();
                        events.push(update(json!({
                            "sessionUpdate": "plan",
                            "entries": entries
                        }))?);
                    }
                    return Ok(());
                }

                let call_id = format!("step_{step_index}");
                let title = tool_title(tool_name, info);
                let tool_kind = tool_kind(tool_name);
                let is_terminal = matches!(state, "DONE" | "ERROR");
                let status = match state {
                    "ACTIVE" => "in_progress",
                    "ERROR" => "failed",
                    "DONE" => {
                        if info.get("error").is_some_and(|v| !v.is_null()) {
                            "failed"
                        } else {
                            "completed"
                        }
                    }
                    _ => "in_progress",
                };

                let mut content = Vec::new();
                if let Some(output) = info["output"].as_str()
                    && !output.is_empty()
                {
                    content.push(json!({
                        "type": "content",
                        "content": { "type": "text", "text": output }
                    }));
                }
                if let Some(err_msg) = info["error"]["message"].as_str()
                    && !err_msg.is_empty()
                {
                    content.push(json!({
                        "type": "content",
                        "content": { "type": "text", "text": err_msg }
                    }));
                }

                let session_update = if is_terminal && self.started_tools.contains(&step_index) {
                    "tool_call_update"
                } else {
                    self.started_tools.insert(step_index);
                    "tool_call"
                };

                events.push(update(json!({
                    "sessionUpdate": session_update,
                    "toolCallId": call_id,
                    "title": title,
                    "status": status,
                    "kind": tool_kind,
                    "rawInput": info["parameters"],
                    "content": content
                }))?);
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
            events.push(update(json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": response }
            }))?);
        }

        let status = result["status"].as_str().unwrap_or_default();
        let finished_reason = result["finished_reason"].as_str().unwrap_or_default();

        let stop_reason = if matches!(status, "INTERRUPTED" | "CANCELED")
            || matches!(finished_reason, "interrupted" | "canceled")
        {
            StopReason::Cancelled
        } else {
            StopReason::EndTurn
        };

        // 实测陷阱:print_timeout 触发时 status 可能仍为 SUCCESS,但 finished_reason == "print_timeout"。
        let error = if let Some(msg) = result["error"].as_str().filter(|s| !s.is_empty()) {
            Some(msg.to_owned())
        } else if finished_reason == "print_timeout" {
            Some("agy 本轮触发 print_timeout,输出可能不完整".to_owned())
        } else if status != "SUCCESS" && !matches!(status, "INTERRUPTED" | "CANCELED") {
            Some(format!("agy 轮次异常结束:status={status}"))
        } else {
            None
        };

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
        && let (Some(server), Some(tool)) = (
            params["ServerName"].as_str(),
            params["ToolName"].as_str(),
        )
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

fn tool_kind(tool_name: &str) -> &'static str {
    match tool_name {
        "run_command" | "send_command_input" | "notebook_execution" => "execute",
        "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "sed_file"
        | "notebook_edit" => "edit",
        "read_file" | "view_file" | "list_dir" => "read",
        "grep_search" | "find_by_name" | "search_web" => "search",
        "read_url_content" => "fetch",
        _ => "other",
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
                EngineEvent::Update(SessionUpdate::Plan(plan)) => {
                    assert_eq!(plan.entries.len(), 2);
                    plans += 1;
                }
                EngineEvent::Update(SessionUpdate::ToolCall(_)) => tool_calls += 1,
                EngineEvent::Update(SessionUpdate::ToolCallUpdate(u)) => {
                    let v = serde_json::to_value(u).unwrap();
                    if v["status"] == "failed" {
                        failed_tool_updates += 1;
                    }
                }
                EngineEvent::TurnEnded { error, .. }
                    if error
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

        for ev in events {
            match ev {
                EngineEvent::Update(SessionUpdate::AgentMessageChunk(chunk)) => {
                    let v = serde_json::to_value(chunk).unwrap();
                    chunks.push_str(v["content"]["text"].as_str().unwrap_or_default());
                }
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
                EngineEvent::Update(SessionUpdate::ToolCallUpdate(u)) => {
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
