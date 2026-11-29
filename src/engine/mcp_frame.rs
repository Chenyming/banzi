//! banzi 工具的 MCP 帧处理:只是格式,不含工具逻辑。
//!
//! 两处共用:
//! - 内带投递且引擎用 MCP 帧描述工具的适配器(Claude Code 把 MCP 帧包在控制消息里);
//! - `banzi mcp` 转接这条路(`tools::ToolService::handle_mcp`)。
//!
//! 手写最小的 MCP 服务端(`initialize`、`ping`、`tools/list`、`tools/call`),不引入 SDK:
//! 只用到工具这一项能力。协议版本以引擎固定版本实际协商出的为准(实测时确认)。

use super::{MCP_SERVER_NAME, ToolSpec};
use crate::event::ToolCallResult;
use serde_json::{Value, json};

pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// 一帧 MCP 消息处理后的去向。
#[derive(Debug, PartialEq)]
pub enum Frame {
    /// 直接应答(`initialize`、`ping`、`tools/list`、未知方法的错误)。
    Reply(Value),
    /// 工具调用:交给上游执行,结果用 [`call_reply`] 包成应答帧。
    Call {
        id: Value,
        name: String,
        arguments: Value,
    },
    /// 通知,没有应答。
    Ignore,
}

/// 处理 agent 发来的一帧。`tools` 是该会话当前可见的工具。
pub fn handle(message: &Value, tools: &[ToolSpec]) -> Frame {
    let Some(id) = message.get("id").cloned() else {
        return Frame::Ignore;
    };
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = message.get("params");
    let result = match method {
        "initialize" => json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": MCP_SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
            // TODO(2a): 按角色给出简短的 instructions(入口提示;是否进入上下文是实测项)。
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools.iter().map(tool_json).collect::<Vec<_>>() }),
        "tools/call" => {
            let field = |name: &str| params.and_then(|params| params.get(name)).cloned();
            return Frame::Call {
                id,
                name: field("name")
                    .and_then(|name| name.as_str().map(str::to_owned))
                    .unwrap_or_default(),
                arguments: field("arguments").unwrap_or_else(|| json!({})),
            };
        }
        other => {
            return Frame::Reply(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("未知方法:{other}") },
            }));
        }
    };
    Frame::Reply(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// 工具执行出错不是协议错误:放进结果里(`isError`)让模型看到原因。
pub fn call_reply(id: &Value, result: &ToolCallResult) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": result.text }],
            "isError": result.is_error,
        },
    })
}

/// 工具表变化的通知(`EngineSession::set_tools` 之后发给引擎)。
pub fn list_changed() -> Value {
    json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" })
}

fn tool_json(tool: &ToolSpec) -> Value {
    json!({
        "name": tool.name,
        "description": tool.description,
        "inputSchema": tool.input_schema,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tools() -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: "report".into(),
            description: "上报".into(),
            input_schema: json!({ "type": "object" }),
        }]
    }

    #[test]
    fn lists_tools_and_extracts_calls() {
        let list = handle(
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
            &tools(),
        );
        let Frame::Reply(reply) = list else {
            panic!("应当直接应答")
        };
        assert_eq!(reply["result"]["tools"][0]["name"], "report");
        assert_eq!(reply["result"]["tools"][0]["inputSchema"]["type"], "object");

        let call = handle(
            &json!({ "jsonrpc": "2.0", "id": "c7", "method": "tools/call",
                     "params": { "name": "report", "arguments": { "status": "done" } } }),
            &tools(),
        );
        assert_eq!(
            call,
            Frame::Call {
                id: json!("c7"),
                name: "report".into(),
                arguments: json!({ "status": "done" }),
            }
        );
    }

    #[test]
    fn notifications_are_ignored_and_errors_are_visible_to_the_model() {
        let notification = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        assert_eq!(handle(&notification, &[]), Frame::Ignore);

        let reply = call_reply(&json!(3), &ToolCallResult::error("计划还没有批准"));
        assert_eq!(reply["result"]["isError"], true);
        assert_eq!(reply["result"]["content"][0]["text"], "计划还没有批准");

        let Frame::Reply(unknown) = handle(&json!({ "id": 9, "method": "resources/list" }), &[])
        else {
            panic!("未知方法应当应答错误")
        };
        assert_eq!(unknown["error"]["code"], -32601);
    }
}
