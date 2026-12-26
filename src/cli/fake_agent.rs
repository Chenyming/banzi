//! `banzi fake-agent`:说 banzi 适配器协议的最小 agent 程序(`docs/adapter/protocol.md`)。
//!
//! 两个用途:
//! - **参考实现**:写自研 agent 或边车时对照它看协议的另一半怎么写;
//! - **测试对象**:`engine::external` 的集成测试(`tests/external_adapter.rs`)启动它。
//!   配置成 `[engines.x] adapter = "external"`、`command = "banzi"`、`args = ["fake-agent"]`
//!   也可以当一个不花钱的引擎用。
//!
//! 它不调用模型。每个 prompt 按开头的指令做一件事,其余原样回声:
//!
//! | prompt | 行为 |
//! |---|---|
//! | `/permission <命令>` | 发权限请求(动作为执行该命令),把决定说出来 |
//! | `/tool <工具名> <JSON 参数>` | 调 banzi 工具,把结果说出来 |
//! | `/question <问题>` | 提问,把回答说出来 |
//! | `/usage` | 发送一次带缓存读取和推理明细的本轮统计 |
//! | `/config` | 说出当前的模型、权限模式、思考深度、options |
//! | `/tools` | 说出当前的 banzi 工具表 |
//! | `/slow` | 一直不结束,直到被取消 |
//! | `/fail <原因>` | 这一轮以错误结束 |
//! | `/crash` | 进程以退出码 3 退出 |
//! | 其他 | 回一条 `fake-agent: <原文>` |

use crate::engine::external::ADAPTER_PROTOCOL_VERSION;
use crate::error::Result;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::sync::{mpsc, oneshot};

/// 每一轮固定报的费用,测试用。
const TURN_COST_USD: f64 = 0.01;

struct Agent {
    /// 写队列:所有输出都从这里走,一行一帧。`Null` 表示写完后停止。
    out: mpsc::UnboundedSender<Value>,
    /// 在等 banzi 应答的请求。
    pending: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    next_id: AtomicU64,
    /// 进行中的那一轮的取消端。每轮一个:取消信号不会丢,也不会误伤下一轮。
    cancel: Mutex<Option<oneshot::Sender<()>>>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    started: bool,
    /// `session/start` 里的模型、权限模式、思考深度、options,之后被 `session/set_*` 改写。
    config: serde_json::Map<String, Value>,
    tools: Vec<Value>,
}

pub async fn run() -> Result<()> {
    let (out, mut out_queue) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(frame) = out_queue.recv().await {
            if frame.is_null() {
                break;
            }
            let mut line = frame.to_string();
            line.push('\n');
            if stdout.write_all(line.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
                break;
            }
        }
    });
    let agent = Arc::new(Agent {
        out,
        pending: Mutex::default(),
        next_id: AtomicU64::new(1),
        cancel: Mutex::default(),
        state: Mutex::default(),
    });

    let mut lines = crate::wire::Lines::new(BufReader::new(tokio::io::stdin()));
    // stdin 关闭而没有收到 shutdown:banzi 已经不在了,退出。
    while let Some(line) = lines.next_line().await? {
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = frame.get("id").cloned().unwrap_or(Value::Null);
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        let Some(method) = frame.get("method").and_then(Value::as_str) else {
            // 没有 method 的是 banzi 对我们请求的应答。
            if let Some(waiter) = agent.take_pending(&id) {
                let _ = waiter.send(frame);
            }
            continue;
        };
        match method {
            "initialize" => agent.initialize(id, &params),
            "models/list" => agent.reply(
                id,
                json!({
                    "models": [
                        { "id": "fake-small", "label": "Fake Small", "thinking_levels": ["low", "medium"] },
                        { "id": "fake-large", "label": "Fake Large", "thinking_levels": ["low", "medium", "high"] },
                        { "id": "fake-plain", "thinking_levels": [] },
                        { "id": "fake-unknown", "thinking_levels": null },
                    ]
                }),
            ),
            "session/start" => agent.start(id, params),
            // 一轮要等很久,另起任务;主循环继续读,才能收到 session/cancel。
            "session/prompt" => {
                let (cancel, cancelled) = oneshot::channel();
                *agent
                    .cancel
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cancel);
                tokio::spawn(agent.clone().turn(id, params, cancelled));
            }
            "session/cancel" => {
                // 没有进行中的一轮时什么都不做,同样应答。
                if let Some(cancel) = agent
                    .cancel
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take()
                {
                    let _ = cancel.send(());
                }
                agent.reply(id, json!({}));
            }
            "session/set_model" => agent.set_config(id, "model", &params),
            "session/set_mode" => agent.set_config(id, "mode", &params),
            "session/set_thinking" => agent.set_config(id, "thinking", &params),
            "session/set_tools" => {
                agent.state().tools = tool_list(&params);
                agent.reply(id, json!({}));
            }
            "shutdown" => {
                agent.reply(id, json!({}));
                break;
            }
            other => agent.fail(id, -32601, &format!("未知方法:{other}")),
        }
    }
    let _ = agent.out.send(Value::Null);
    let _ = writer.await;
    Ok(())
}

fn tool_list(params: &Value) -> Vec<Value> {
    params
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// 一轮的结局。
enum Outcome {
    Stop(&'static str),
    Fail(String),
}

impl Agent {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn take_pending(&self, id: &Value) -> Option<oneshot::Sender<Value>> {
        let key = id.as_str()?;
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(key)
    }

    fn send(&self, frame: Value) {
        let _ = self.out.send(frame);
    }

    fn reply(&self, id: Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn fail(&self, id: Value, code: i64, message: &str) {
        self.send(
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }),
        );
    }

    /// 说一句话(会话流里的一条 agent 消息)。
    fn say(&self, text: impl Into<String>) {
        self.send(json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "event": {
                "type": "assistant_delta", "text": text.into(),
            }},
        }));
    }

    /// 向 banzi 发请求并等应答,返回整个应答帧(`result` 或 `error`)。
    async fn request(&self, method: &str, params: Value) -> Value {
        let id = format!("f{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.clone(), sender);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        receiver.await.unwrap_or(Value::Null)
    }

    fn initialize(&self, id: Value, params: &Value) {
        let host_version = params.get("protocol_version").and_then(Value::as_u64);
        if host_version != Some(u64::from(ADAPTER_PROTOCOL_VERSION)) {
            return self.send(json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32001,
                    "message": "不支持这个协议版本",
                    "data": { "agent_protocol_version": ADAPTER_PROTOCOL_VERSION },
                },
            }));
        }
        self.reply(
            id,
            json!({
                "protocol_version": ADAPTER_PROTOCOL_VERSION,
                "agent": { "name": "banzi-fake-agent", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": {
                    "permission_requests": true, "questions": true,
                    "cancel": true, "set_model": true, "set_mode": true, "set_thinking": true,
                    "resume": true, "fork": false,
                    "external_mcp": false, "native_skills": true,
                    "banzi_tools": "in_band", "live_tool_update": true,
                    "reports_cost": true, "list_models": true,
                },
            }),
        );
    }

    fn start(&self, id: Value, params: Value) {
        let mut state = self.state();
        if state.started {
            drop(state);
            return self.fail(id, -32004, "这个进程已经有一个会话了");
        }
        state.started = true;
        state.tools = tool_list(&params);
        for key in ["model", "permission_mode", "thinking", "options"] {
            let name = if key == "permission_mode" {
                "mode"
            } else {
                key
            };
            state.config.insert(
                name.to_owned(),
                params.get(key).cloned().unwrap_or(Value::Null),
            );
        }
        let settings: serde_json::Map<_, _> = ["model", "mode", "thinking"]
            .into_iter()
            .filter_map(|key| {
                let value = state.config.get(key)?.as_str()?;
                Some((key.to_owned(), Value::String(value.to_owned())))
            })
            .collect();
        drop(state);
        // 续接时沿用原来的会话标识。
        let session_id = params
            .pointer("/resume/session_id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("fake-{}", std::process::id()));
        self.reply(
            id,
            json!({"session_id":session_id,"permission_modes":["default","strict","plan"],"settings":settings}),
        );
    }

    fn set_config(&self, id: Value, key: &str, params: &Value) {
        match params.get(key) {
            Some(value) => {
                let value = value.clone();
                let mut state = self.state();
                state.config.insert(key.to_owned(), value.clone());
                if key == "model" && value == "fake-plain" {
                    state.config.remove("thinking");
                }
                let thinking = if key == "model" {
                    state.config.get("thinking").cloned().unwrap_or(Value::Null)
                } else {
                    Value::Null
                };
                drop(state);
                let mut response = serde_json::Map::new();
                response.insert(key.to_owned(), value);
                if key == "model" {
                    response.insert("thinking".into(), thinking);
                }
                self.reply(id, Value::Object(response));
            }
            None => self.fail(id, -32602, &format!("缺少 {key}")),
        }
    }

    /// 一轮:跑脚本,或者被取消。应答 `session/prompt` 就是本轮结束。
    async fn turn(self: Arc<Self>, id: Value, params: Value, cancelled: oneshot::Receiver<()>) {
        let text: String = params
            .get("content")
            .and_then(Value::as_array)
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|block| block.get("text").and_then(Value::as_str))
                    .collect()
            })
            .unwrap_or_default();
        let outcome = tokio::select! {
            outcome = self.script(&text) => outcome,
            Ok(()) = cancelled => Outcome::Stop("cancelled"),
        };
        match outcome {
            Outcome::Stop(stop_reason) => {
                self.reply(
                    id,
                    json!({ "stop_reason": stop_reason, "cost_usd": TURN_COST_USD }),
                );
            }
            Outcome::Fail(message) => self.fail(id, -32603, &message),
        }
    }

    async fn script(&self, text: &str) -> Outcome {
        let (command, rest) = text.split_once(' ').unwrap_or((text, ""));
        match command {
            "/permission" => {
                let response = self
                    .request(
                        "session/permission",
                        json!({
                            "tool_name": "shell",
                            "input": { "command": rest },
                            "action": { "kind": "execute", "command": rest },
                        }),
                    )
                    .await;
                let decision = &response["result"];
                if decision["decision"] == "allow" {
                    // 有修改后的输入就用它。
                    let run = decision
                        .pointer("/updated_input/command")
                        .and_then(Value::as_str);
                    self.say(format!("已允许:{}", run.unwrap_or(rest)));
                } else {
                    self.say(format!(
                        "被拒绝:{}",
                        decision["message"].as_str().unwrap_or("")
                    ));
                }
            }
            "/tool" => {
                let (name, arguments) = rest.split_once(' ').unwrap_or((rest, "{}"));
                let arguments: Value =
                    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}));
                let response = self
                    .request(
                        "session/tool_call",
                        json!({ "name": name, "arguments": arguments }),
                    )
                    .await;
                let result = &response["result"];
                let text = result["text"].as_str().unwrap_or("");
                // 出错的结果同样交给模型(这里就是说出来),不当成协议错误。
                if result["is_error"] == true {
                    self.say(format!("工具出错:{text}"));
                } else {
                    self.say(format!("工具结果:{text}"));
                }
            }
            "/question" => {
                let response = self
                    .request(
                        "session/question",
                        json!({ "question": rest, "options": [] }),
                    )
                    .await;
                match response.pointer("/result/answer").and_then(Value::as_str) {
                    Some(answer) => self.say(format!("回答:{answer}")),
                    None => self.say("提问作废"),
                }
            }
            "/usage" => {
                self.send(json!({"jsonrpc":"2.0","method":"session/update","params":{
                    "event":{"type":"usage_updated","turn":{
                        "input_tokens":1_500_000,"output_tokens":200_000,"cache_read_tokens":500_000,
                        "input_includes_cache_read":true,"reasoning_tokens":80_000
                    }}
                }}));
            }
            "/config" => {
                let config = Value::Object(self.state().config.clone());
                self.say(config.to_string());
            }
            "/tools" => {
                let names: Vec<String> = self
                    .state()
                    .tools
                    .iter()
                    .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
                    .collect();
                self.say(format!("工具:{}", names.join(",")));
            }
            "/slow" => std::future::pending::<()>().await,
            "/fail" => return Outcome::Fail(rest.to_owned()),
            "/crash" => std::process::exit(3),
            _ => self.say(format!("fake-agent: {text}")),
        }
        Outcome::Stop("end_turn")
    }
}
