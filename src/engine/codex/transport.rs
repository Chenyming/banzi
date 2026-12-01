//! app-server 的非阻塞双向 JSON-RPC。控制应答不占用读循环。
use super::*;
use crate::event::{
    PermissionDecision, PermissionRequest, QuestionRequest, RawDir, ToolCallRequest,
};
use std::collections::HashMap;
use std::sync::{
    Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;
use tokio::io::BufReader;
use tokio::sync::{Notify, oneshot};

pub(super) struct Link {
    sender: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value>>>>,
    requests: Mutex<Vec<tokio::task::AbortHandle>>,
    items: Mutex<HashMap<String, Value>>,
    next: AtomicU64,
    pub turn: Mutex<Option<String>>,
    events: mpsc::UnboundedSender<EngineEvent>,
    pub exited: std::sync::atomic::AtomicBool,
    pub exit: Notify,
}
impl Link {
    pub async fn rpc(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, sender);
        if let Err(error) = self.send(json!({"id":id,"method":method,"params":params})) {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            return Err(error);
        }
        let result = tokio::time::timeout(Duration::from_secs(30), receiver).await;
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&id);
        match result {
            Ok(Ok(value)) => value,
            Ok(Err(_)) => Err(Error::InvalidState("Codex 连接已关闭".into())),
            Err(_) => Err(Error::Other(anyhow::anyhow!("Codex RPC 超时:{method}"))),
        }
    }
    pub fn send(&self, value: Value) -> Result<()> {
        self.sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .ok_or_else(|| Error::InvalidState("Codex 已关闭".into()))?
            .send(value)
            .map_err(|_| Error::InvalidState("Codex 写队列已关闭".into()))
    }
    pub fn close(&self) {
        self.sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        self.abort_requests();
    }
    fn abort_requests(&self) {
        for handle in self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain(..)
        {
            handle.abort();
        }
    }
    fn request(self: &Arc<Self>, method: String, id: Value, p: Value) {
        let link = self.clone();
        let handle = tokio::spawn(async move {
            let result = match method.as_str() {
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    let item = link
                        .items
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(p["itemId"].as_str().unwrap_or_default())
                        .cloned();
                    let action = translate::action(&method, &p, item.as_ref());
                    let proposed_diff = if method == "item/fileChange/requestApproval" {
                        item.as_ref()
                            .map(|item| translate::file_diffs(&item["changes"]))
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let (sender, receiver) = oneshot::channel();
                    let _ = link.events.send(EngineEvent::Permission(PermissionRequest {
                        action,
                        tool_name: method.clone(),
                        input: json!({"request":p,"item":item}),
                        tool_call_id: p["itemId"].as_str().map(str::to_owned),
                        proposed_diff,
                        responder: sender,
                    }));
                    match receiver.await {
                        Ok(PermissionDecision::Allow {
                            updated_input: None,
                        }) => json!({"decision":"accept"}),
                        _ => json!({"decision":"decline"}),
                    }
                }
                "mcpServer/elicitation/request" => {
                    if p["_meta"]["codex_approval_kind"] == "mcp_tool_call" {
                        let (sender, receiver) = oneshot::channel();
                        let _ = link.events.send(EngineEvent::Permission(PermissionRequest {
                            action: crate::event::ToolAction::Other,
                            tool_name: p["serverName"].as_str().unwrap_or("MCP").into(),
                            input: p.clone(),
                            tool_call_id: None,
                            proposed_diff: vec![],
                            responder: sender,
                        }));
                        match receiver.await {
                            Ok(PermissionDecision::Allow {
                                updated_input: None,
                            }) => json!({"action":"accept","content":{}}),
                            _ => json!({"action":"decline"}),
                        }
                    } else {
                        let (sender, receiver) = oneshot::channel();
                        let question = format!(
                            "{}\n请按以下 JSON Schema 回答 JSON 对象,或回复 cancel:\n{}",
                            p["message"].as_str().unwrap_or("MCP 请求输入"),
                            p["requestedSchema"]
                        );
                        let _ = link.events.send(EngineEvent::Question(QuestionRequest {
                            question,
                            options: vec![],
                            responder: sender,
                        }));
                        let answer = receiver.await.unwrap_or_default();
                        match serde_json::from_str::<Value>(&answer) {
                            Ok(content)
                                if jsonschema::validator_for(&p["requestedSchema"])
                                    .is_ok_and(|v| v.is_valid(&content)) =>
                            {
                                json!({"action":"accept","content":content})
                            }
                            _ => json!({"action":"cancel"}),
                        }
                    }
                }
                "item/tool/call" => {
                    let (sender, receiver) = oneshot::channel();
                    let _ = link.events.send(EngineEvent::ToolCall(ToolCallRequest {
                        name: p["tool"].as_str().unwrap_or_default().into(),
                        arguments: p["arguments"].clone(),
                        responder: sender,
                    }));
                    match receiver.await {
                        Ok(result) => {
                            json!({"contentItems":[{"type":"inputText","text":result.text}],"success":!result.is_error})
                        }
                        Err(_) => {
                            json!({"contentItems":[{"type":"inputText","text":"调用已取消"}],"success":false})
                        }
                    }
                }
                "item/tool/requestUserInput" => {
                    let mut answers = serde_json::Map::new();
                    if let Some(questions) = p["questions"].as_array() {
                        for question in questions {
                            let (sender, receiver) = oneshot::channel();
                            let _ = link.events.send(EngineEvent::Question(QuestionRequest {
                                question: question["question"].as_str().unwrap_or_default().into(),
                                options: question["options"]
                                    .as_array()
                                    .map(|v| {
                                        v.iter()
                                            .filter_map(|option| {
                                                let label = option["label"].as_str()?;
                                                Some(crate::event::QuestionOption {
                                                    id: label.into(),
                                                    label: label.into(),
                                                    desc: option["description"]
                                                        .as_str()
                                                        .map(str::to_owned),
                                                })
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default(),
                                responder: sender,
                            }));
                            let answer = receiver.await.unwrap_or_default();
                            answers.insert(
                                question["id"].as_str().unwrap_or_default().into(),
                                json!({"answers":[answer]}),
                            );
                        }
                    }
                    json!({"answers":answers})
                }
                // 权限扩展、账户刷新等未知控制请求不能默认放行。
                _ => {
                    let _=link.send(json!({"id":id,"error":{"code":-32601,"message":format!("banzi 不支持控制请求 {method}")}}));
                    return;
                }
            };
            let _ = link.send(json!({"id":id,"result":result}));
        });
        let mut tasks = self
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        tasks.retain(|h| !h.is_finished());
        tasks.push(handle.abort_handle());
    }
}
pub(super) async fn spawn(
    command: &str,
    spec: &SessionSpec,
    events: mpsc::UnboundedSender<EngineEvent>,
) -> Result<(Arc<Link>, u32, oneshot::Sender<()>)> {
    let mut process = tokio::process::Command::new(command);
    process
        .args(["app-server", "--stdio"])
        .current_dir(&spec.cwd)
        .env("CODEX_HOME", &spec.home)
        .envs(&spec.env);
    let crate::engine::process::ManagedProcess {
        child,
        pid,
        mut stdin,
        stdout,
        stderr,
    } = crate::engine::process::ManagedProcess::spawn(process, spec.stderr_log.as_deref())?;
    let (sender, mut receiver) = mpsc::unbounded_channel::<Value>();
    let link = Arc::new(Link {
        sender: Mutex::new(Some(sender)),
        pending: Mutex::new(HashMap::new()),
        requests: Mutex::new(vec![]),
        items: Mutex::new(HashMap::new()),
        next: AtomicU64::new(1),
        turn: Mutex::new(None),
        events: events.clone(),
        exited: std::sync::atomic::AtomicBool::new(false),
        exit: Notify::new(),
    });
    let out_events = events.clone();
    let writer = tokio::spawn(async move {
        while let Some(value) = receiver.recv().await {
            if crate::engine::process::write_frame(&mut stdin, value, Some(&out_events))
                .await
                .is_err()
            {
                break;
            }
        }
    });
    let reader_link = link.clone();
    let reader = tokio::spawn(async move {
        let mut lines = crate::wire::Lines::new(BufReader::new(stdout));
        let mut translator = translate::Translator::default();
        loop {
            let line = match lines.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "引擎协议输入失败,结束进程组");
                    crate::engine::process::kill_process_group(pid);
                    break;
                }
            };
            let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                tracing::warn!("Codex 输出了无效 JSON");
                continue;
            };
            let _ = reader_link.events.send(EngineEvent::Raw {
                dir: RawDir::In,
                message: line,
            });
            if let Some(method) = frame["method"].as_str() {
                let p = &frame["params"];
                if let Some(id) = frame.get("id") {
                    reader_link.request(method.into(), id.clone(), p.clone());
                    continue;
                }
                if method == "turn/started" {
                    *reader_link
                        .turn
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        p["turn"]["id"].as_str().map(str::to_owned);
                }
                if method == "item/started"
                    && let Some(id) = p["item"]["id"].as_str()
                {
                    reader_link
                        .items
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(id.into(), p["item"].clone());
                }
                if method == "turn/completed" {
                    reader_link
                        .turn
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                    reader_link.abort_requests();
                    reader_link
                        .items
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clear();
                }
                match translator.notification(method, p) {
                    Ok(events) => {
                        for event in events {
                            let _ = reader_link.events.send(event);
                        }
                    }
                    Err(error) => tracing::error!(%error,%method,"Codex 事件翻译失败"),
                }
            } else if let Some(id) = frame["id"].as_u64()
                && let Some(sender) = reader_link
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id)
            {
                let result = if let Some(error) = frame.get("error") {
                    Err(Error::Other(anyhow::anyhow!("Codex RPC:{error}")))
                } else {
                    Ok(frame["result"].clone())
                };
                let _ = sender.send(result);
            }
        }
        reader_link
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        reader_link.close();
    });
    let (stop, stopped) = oneshot::channel();
    let supervisor = link.clone();
    tokio::spawn(async move {
        let status = crate::engine::process::supervise(
            child,
            pid,
            async {
                let _ = stopped.await;
                supervisor.close();
            },
            Duration::from_secs(3),
        )
        .await;
        let _ = reader.await;
        if let Some(stderr) = stderr {
            let _ = stderr.await;
        }
        writer.abort();
        supervisor.abort_requests();
        supervisor
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let _ = supervisor.events.send(EngineEvent::Exited {
            code: status.ok().and_then(|s| s.code()),
        });
        supervisor.exited.store(true, Ordering::Release);
        supervisor.exit.notify_waiters();
    });
    Ok((link, pid, stop))
}
