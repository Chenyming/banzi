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
use tokio::io::{AsyncWriteExt, BufReader};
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
        self.pending.lock().expect("RPC 锁损坏").insert(id, sender);
        if let Err(error) = self.send(json!({"id":id,"method":method,"params":params})) {
            self.pending.lock().expect("RPC 锁损坏").remove(&id);
            return Err(error);
        }
        let result = tokio::time::timeout(Duration::from_secs(30), receiver).await;
        self.pending.lock().expect("RPC 锁损坏").remove(&id);
        match result {
            Ok(Ok(value)) => value,
            Ok(Err(_)) => Err(Error::InvalidState("Codex 连接已关闭".into())),
            Err(_) => Err(Error::Other(anyhow::anyhow!("Codex RPC 超时:{method}"))),
        }
    }
    pub fn send(&self, value: Value) -> Result<()> {
        self.sender
            .lock()
            .expect("写队列锁损坏")
            .as_ref()
            .ok_or_else(|| Error::InvalidState("Codex 已关闭".into()))?
            .send(value)
            .map_err(|_| Error::InvalidState("Codex 写队列已关闭".into()))
    }
    pub fn close(&self) {
        self.sender.lock().expect("写队列锁损坏").take();
        self.abort_requests();
    }
    fn abort_requests(&self) {
        for handle in self.requests.lock().expect("控制请求锁损坏").drain(..) {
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
                        .expect("工具状态锁损坏")
                        .get(p["itemId"].as_str().unwrap_or_default())
                        .cloned();
                    let action = translate::action(&method, &p, item.as_ref());
                    let (sender, receiver) = oneshot::channel();
                    let _ = link.events.send(EngineEvent::Permission(PermissionRequest {
                        action,
                        tool_name: method.clone(),
                        input: json!({"request":p,"item":item}),
                        tool_call_id: p["itemId"].as_str().map(str::to_owned),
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
                                            .filter_map(|o| o["label"].as_str().map(str::to_owned))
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
        let mut tasks = self.requests.lock().expect("控制请求锁损坏");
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
        .envs(&spec.env)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);
    let stderr_log = spec
        .stderr_log
        .as_deref()
        .map(super::super::log::RotatingLog::open)
        .transpose()?;
    process.stderr(if stderr_log.is_some() {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    });
    #[cfg(target_os = "linux")]
    unsafe {
        process.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = process.spawn()?;
    let stderr = stderr_log
        .zip(child.stderr.take())
        .map(|(log, reader)| log.collect(reader));
    let pid = child
        .id()
        .ok_or_else(|| Error::InvalidState("Codex 未提供 PID".into()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::InvalidState("缺少 Codex stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::InvalidState("缺少 Codex stdout".into()))?;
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
            let mut text = value.to_string();
            let _ = out_events.send(EngineEvent::Raw {
                dir: RawDir::Out,
                message: text.clone(),
            });
            text.push('\n');
            if stdin.write_all(text.as_bytes()).await.is_err() {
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
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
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
                    *reader_link.turn.lock().expect("轮次锁损坏") =
                        p["turn"]["id"].as_str().map(str::to_owned);
                }
                if method == "item/started"
                    && let Some(id) = p["item"]["id"].as_str()
                {
                    reader_link
                        .items
                        .lock()
                        .expect("工具状态锁损坏")
                        .insert(id.into(), p["item"].clone());
                }
                if method == "turn/completed" {
                    reader_link.turn.lock().expect("轮次锁损坏").take();
                    reader_link.abort_requests();
                    reader_link.items.lock().expect("工具状态锁损坏").clear();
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
                && let Some(sender) = reader_link.pending.lock().expect("RPC 锁损坏").remove(&id)
            {
                let result = if let Some(error) = frame.get("error") {
                    Err(Error::Other(anyhow::anyhow!("Codex RPC:{error}")))
                } else {
                    Ok(frame["result"].clone())
                };
                let _ = sender.send(result);
            }
        }
        reader_link.pending.lock().expect("RPC 锁损坏").clear();
        reader_link.close();
    });
    let (stop, stopped) = oneshot::channel();
    let supervisor = link.clone();
    tokio::spawn(async move {
        let status = tokio::select! {status=child.wait()=>status,_=stopped=>{
            supervisor.close();writer.abort();
            match tokio::time::timeout(Duration::from_secs(3),child.wait()).await{Ok(status)=>status,Err(_)=>{unsafe{libc::kill(-(pid as i32),libc::SIGKILL);};child.wait().await}}
        }};
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        let _ = reader.await;
        if let Some(stderr) = stderr {
            let _ = stderr.await;
        }
        writer.abort();
        supervisor.abort_requests();
        supervisor.pending.lock().expect("RPC 锁损坏").clear();
        let _ = supervisor.events.send(EngineEvent::Exited {
            code: status.ok().and_then(|s| s.code()),
        });
        supervisor.exited.store(true, Ordering::Release);
        supervisor.exit.notify_waiters();
    });
    Ok((link, pid, stop))
}
