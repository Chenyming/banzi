//! 外置适配器:启动一个说 banzi 适配器协议的程序(R-ENG-8、R-ENG-13)。
//!
//! 协议定义在 `docs/adapter/protocol.md`。它就是本模块上层那几个类型的 JSON 形式:
//! `SessionSpec` → `session/start`,`EngineSession` 的方法 → 同名请求,`EngineEvent` →
//! `session/update` 通知和 `session/permission` / `session/question` / `session/tool_call` 请求。
//! 所以这里没有翻译规则,只有帧的收发和请求 / 应答的对应。
//!
//! 用它接入的:自研 agent(直接实现协议)、各种边车(Claude Agent SDK、pi、opencode)。
//! 参考实现和测试对象是 `banzi fake-agent`(`cli::fake_agent`),集成测试在
//! `tests/external_adapter.rs`。
//!
//! # 结构
//!
//! 每个进程四个任务:
//! - **写任务**:唯一写 stdin 的地方。prompt、控制请求、各个应答都进它的队列,不会互相插队。
//! - **读任务**:逐行读 stdout。应答按 `id` 唤醒在等的请求;其余帧交给分发任务。
//! - **监护任务**:持有子进程,等它退出(或被要求结束它),然后让所有在等的请求失败。
//! - **分发任务**(只有会话有,探测没有):把通知变成 `Update`;把 agent 程序发来的请求变成
//!   `Permission` / `Question` / `ToolCall` 事件,**另起任务**等 `responder`,自己继续读。
//!   权限请求可能挂很久,读循环不能被它堵住。

use super::{
    Capabilities, EngineAdapter, EngineHealth, EngineSession, HomeSpec, MCP_SERVER_NAME, ModelInfo,
    ModelQuery, SessionSpec, ToolDelivery, ToolSpec,
};
use crate::config::{AdapterKind, EngineConfig};
use crate::error::{Error, Result};
use crate::event::{
    EngineEvent, EventPayload, PermissionDecision, PermissionRequest, Prompt, QuestionRequest,
    RawDir, Settings, StopReason, ToolAction, ToolCallRequest,
};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::BufReader;
use tokio::sync::{mpsc, oneshot, watch};

/// 本适配器说的协议版本,对应 `docs/adapter/protocol.md`。
pub const ADAPTER_PROTOCOL_VERSION: u32 = 4;

/// 握手要快:协议要求 `initialize` 里不做昂贵的事。
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// 建立会话可能要加载模型、恢复历史。
const START_TIMEOUT: Duration = Duration::from_secs(120);
/// 取消、换模型等控制请求。
const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
/// `shutdown` 之后等进程自己退出的时间,超过就结束它。
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

const CODE_VERSION_MISMATCH: i64 = -32001;
const CODE_METHOD_NOT_FOUND: i64 = -32601;
const CODE_INVALID_PARAMS: i64 = -32602;
/// 请求因取消或会话结束而作废。
const CODE_CANCELLED: i64 = -32009;

// =====================================================================
// 帧(纯函数)
// =====================================================================

/// agent 程序发来的一帧。
#[derive(Debug, PartialEq)]
enum Incoming {
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Response {
        id: Value,
        result: std::result::Result<Value, RpcFailure>,
    },
}

/// JSON-RPC 的错误对象。
#[derive(Debug, Clone, PartialEq)]
struct RpcFailure {
    code: i64,
    message: String,
    data: Value,
}

/// 解析一行。不是合法的 JSON-RPC 帧时返回 None(调用方记日志后丢弃)。
fn parse_frame(line: &str) -> Option<Incoming> {
    let frame: Value = serde_json::from_str(line).ok()?;
    let object = frame.as_object()?;
    let id = object.get("id").filter(|id| !id.is_null()).cloned();
    let params = || object.get("params").cloned().unwrap_or(Value::Null);
    match (object.get("method").and_then(Value::as_str), id) {
        (Some(method), Some(id)) => Some(Incoming::Request {
            id,
            method: method.to_owned(),
            params: params(),
        }),
        (Some(method), None) => Some(Incoming::Notification {
            method: method.to_owned(),
            params: params(),
        }),
        (None, Some(id)) => {
            let result = match object.get("error") {
                Some(error) => Err(RpcFailure {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(-32603),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("agent 程序返回了错误")
                        .to_owned(),
                    data: error.get("data").cloned().unwrap_or(Value::Null),
                }),
                None => Ok(object.get("result").cloned().unwrap_or(Value::Null)),
            };
            Some(Incoming::Response { id, result })
        }
        (None, None) => None,
    }
}

fn request_frame(id: u64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn result_frame(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error_frame(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// `SessionSpec` → `session/start` 的参数(协议文档 5.2)。`env` 不上线,已经在进程环境里。
fn start_params(spec: &SessionSpec) -> Value {
    let server = |server: &super::McpServerSpec| json!({ "command": server.command, "args": server.args, "env": server.env });
    let mut mcp_servers: serde_json::Map<String, Value> = spec
        .mcp_servers
        .iter()
        .map(|(name, spec)| (name.clone(), server(spec)))
        .collect();
    // 做不到内带的 agent 程序:banzi 工具作为一个普通的 MCP 服务挂上去。
    if let Some(relay) = &spec.banzi_tools.relay {
        mcp_servers.insert(MCP_SERVER_NAME.to_owned(), server(relay));
    }
    json!({
        "cwd": spec.cwd,
        "add_dirs": spec.add_dirs.iter()
            .map(|dir| json!({ "path": dir.path, "writable": dir.writable }))
            .collect::<Vec<_>>(),
        "system_prompt": spec.system_prompt,
        "allow_tools": spec.allow_tools,
        "deny_tools": spec.deny_tools,
        "deny_actions": spec.deny_actions,
        "permission_mode": spec.permission_mode,
        "model": spec.model,
        "thinking": spec.thinking,
        "options": spec.options,
        "max_turns": spec.max_turns,
        "home": spec.home,
        "mcp_servers": mcp_servers,
        "skill_dirs": spec.skills.dirs,
        "tools": spec.banzi_tools.tools,
        "resume": spec.resume.as_ref().map(|resume| json!({
            "session_id": resume.engine_session_id,
            "fork": resume.fork,
        })),
    })
}

/// 配置里固定的版本(如 `0.3.x`)与实际版本比对:按 `.` 分段,`x` 或 `*` 匹配任意一段,
/// 配置写得比实际短时只比前几段。
fn version_matches(pinned: &str, actual: &str) -> bool {
    let mut actual = actual.split('.');
    pinned.split('.').all(|want| match actual.next() {
        Some(have) => want == "x" || want == "*" || want == have,
        None => false,
    })
}

// =====================================================================
// 进程和连接
// =====================================================================

enum Out {
    Frame(Value),
    /// 关闭 stdin:告诉 agent 程序不会再有输入。
    Close,
}

enum Reply {
    Rpc(oneshot::Sender<std::result::Result<Value, RpcFailure>>),
    Turn,
}
type Pending = Arc<Mutex<HashMap<u64, Reply>>>;

/// 与一个 agent 程序的连接:发请求、发应答。
struct Link {
    out: mpsc::UnboundedSender<Out>,
    pending: Pending,
    next_id: AtomicU64,
    /// 进程已经退出。之后的请求立即失败,不进等待表。
    closed: Arc<AtomicBool>,
}

impl Link {
    /// 把请求放进写队列,返回等应答的接收端。请求在返回前已经排好队,顺序有保证。
    fn send_request(
        &self,
        method: &str,
        params: Value,
    ) -> Result<oneshot::Receiver<std::result::Result<Value, RpcFailure>>> {
        let (sender, receiver) = oneshot::channel();
        self.enqueue(method, params, Reply::Rpc(sender))?;
        Ok(receiver)
    }
    fn enqueue(&self, method: &str, params: Value, reply: Reply) -> Result<()> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, reply);
        // 先登记再看是否已退出:监护任务是先置标志再清等待表,两种先后顺序都不会漏。
        if self.closed.load(Ordering::SeqCst)
            || self
                .out
                .send(Out::Frame(request_frame(id, method, params)))
                .is_err()
        {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id);
            return Err(gone());
        }
        Ok(())
    }

    /// 发请求并等应答。
    async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        let receiver = self.send_request(method, params)?;
        match tokio::time::timeout(timeout, receiver).await {
            Err(_) => Err(Error::InvalidState(format!(
                "agent 程序在 {} 秒内没有应答 {method}",
                timeout.as_secs()
            ))),
            Ok(Err(_)) => Err(gone()),
            Ok(Ok(Err(failure))) => Err(failure.into_error(method)),
            Ok(Ok(Ok(result))) => Ok(result),
        }
    }

    fn respond(&self, id: &Value, result: Value) {
        let _ = self.out.send(Out::Frame(result_frame(id, result)));
    }

    fn fail(&self, id: &Value, code: i64, message: &str) {
        let _ = self.out.send(Out::Frame(error_frame(id, code, message)));
    }
}

fn gone() -> Error {
    Error::InvalidState("agent 程序已经退出".into())
}

impl RpcFailure {
    fn into_error(self, method: &str) -> Error {
        match self.code {
            CODE_VERSION_MISMATCH => Error::Config(format!(
                "agent 程序不支持适配器协议版本 {ADAPTER_PROTOCOL_VERSION}(它支持的版本:{}):{}",
                self.data
                    .get("agent_protocol_version")
                    .unwrap_or(&Value::Null),
                self.message
            )),
            -32003 => Error::NotFound(self.message),
            CODE_INVALID_PARAMS => Error::InvalidParams(self.message),
            CODE_METHOD_NOT_FOUND => {
                Error::InvalidState(format!("agent 程序没有实现 {method}:{}", self.message))
            }
            _ => Error::InvalidState(format!("agent 程序拒绝了 {method}:{}", self.message)),
        }
    }
}

/// 一个启动了的 agent 程序。丢掉它(或它的 `kill`)会结束进程。
struct Process {
    link: Arc<Link>,
    /// 读任务转来的请求和通知;输出读完后关闭。
    incoming: mpsc::UnboundedReceiver<Incoming>,
    pid: Option<u32>,
    kill: mpsc::UnboundedSender<()>,
    /// 进程退出后变成 `Some(退出码)`。
    exit: watch::Receiver<Option<Option<i32>>>,
}

struct Launch<'a> {
    command: tokio::process::Command,
    cwd: Option<&'a Path>,
    env: Option<&'a BTreeMap<String, String>>,
    stderr_log: Option<&'a Path>,
    /// 原始消息的去向(R-REC-2);探测时没有。
    raw: Option<mpsc::UnboundedSender<EngineEvent>>,
}

fn spawn(launch: Launch<'_>) -> Result<Process> {
    let mut command = launch.command;
    let program = command
        .as_std()
        .get_program()
        .to_string_lossy()
        .into_owned();
    if let Some(cwd) = launch.cwd.filter(|cwd| !cwd.as_os_str().is_empty()) {
        command.current_dir(cwd);
    }
    if let Some(env) = launch.env {
        command.envs(env);
    }
    let super::process::ManagedProcess {
        child,
        pid,
        mut stdin,
        stdout,
        stderr,
    } = super::process::ManagedProcess::spawn(command, launch.stderr_log)
        .map_err(|e| Error::Config(format!("启动适配器 {program} 失败: {e}")))?;
    let pending: Pending = Arc::default();
    let (out, mut out_queue) = mpsc::unbounded_channel::<Out>();
    let (incoming_sender, incoming) = mpsc::unbounded_channel();
    let (kill, mut kill_requests) = mpsc::unbounded_channel::<()>();
    let (exit_sender, exit) = watch::channel(None);
    let closed = Arc::new(AtomicBool::new(false));

    // 写任务。
    let raw = launch.raw.clone();
    tokio::spawn(async move {
        while let Some(Out::Frame(frame)) = out_queue.recv().await {
            if super::process::write_frame(&mut stdin, frame, raw.as_ref())
                .await
                .is_err()
            {
                break;
            }
        }
        // 队列关闭、收到 Close 或写失败:丢掉 stdin,agent 程序读到 EOF。
    });

    // 读任务。
    let raw = launch.raw;
    let reader_pending = pending.clone();
    let reader = tokio::spawn(async move {
        let mut lines = crate::wire::Lines::new(BufReader::new(stdout));
        loop {
            let line = match lines.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "引擎协议输入失败,结束进程组");
                    super::process::kill_process_group(pid);
                    break;
                }
            };
            if line.trim().is_empty() {
                continue;
            }
            if let Some(raw) = &raw {
                let _ = raw.send(EngineEvent::Raw {
                    dir: RawDir::In,
                    message: line.clone(),
                });
            }
            match parse_frame(&line) {
                Some(Incoming::Response { id, result }) => {
                    let waiter = id.as_u64().and_then(|id| {
                        reader_pending
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .remove(&id)
                    });
                    match waiter {
                        Some(Reply::Turn) => {
                            let _ = incoming_sender.send(Incoming::Response { id, result });
                        }
                        Some(Reply::Rpc(waiter)) => {
                            let _ = waiter.send(result);
                        }
                        None => tracing::debug!(%id, "agent 程序应答了一个没人在等的请求"),
                    }
                }
                Some(frame) => {
                    let _ = incoming_sender.send(frame);
                }
                None => tracing::warn!(
                    bytes = line.len(),
                    "agent 程序输出了不是协议帧的内容(日志应当写 stderr)"
                ),
            }
        }
    });

    // 监护任务。
    let supervisor_pending = pending.clone();
    let supervisor_closed = closed.clone();
    tokio::spawn(async move {
        let status = super::process::supervise(
            child,
            pid,
            async {
                kill_requests.recv().await;
            },
            Duration::ZERO,
        )
        .await;
        // 等读任务把剩下的输出读完,事件顺序才对。
        let _ = reader.await;
        if let Some(stderr) = stderr {
            let _ = stderr.await;
        }
        // 丢掉所有等待端:在等的请求得到“已经退出”。
        supervisor_closed.store(true, Ordering::SeqCst);
        supervisor_pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        let _ = exit_sender.send(Some(status.ok().and_then(|status| status.code())));
    });

    Ok(Process {
        link: Arc::new(Link {
            out,
            pending,
            next_id: AtomicU64::new(1),
            closed,
        }),
        incoming,
        pid: Some(pid),
        kill,
        exit,
    })
}

/// 等进程退出,返回退出码(被信号结束时为 None)。
async fn wait_exit(exit: &mut watch::Receiver<Option<Option<i32>>>) -> Option<i32> {
    loop {
        if let Some(code) = *exit.borrow_and_update() {
            return code;
        }
        if exit.changed().await.is_err() {
            return None;
        }
    }
}

/// 礼貌地结束:`shutdown` → 关 stdin → 等一会儿 → 结束进程。
async fn stop(
    link: &Link,
    kill: &mpsc::UnboundedSender<()>,
    exit: &mut watch::Receiver<Option<Option<i32>>>,
) {
    let _ = link.request("shutdown", json!({}), SHUTDOWN_GRACE).await;
    let _ = link.out.send(Out::Close);
    if tokio::time::timeout(SHUTDOWN_GRACE, wait_exit(exit))
        .await
        .is_err()
    {
        let _ = kill.send(());
        let _ = tokio::time::timeout(SHUTDOWN_GRACE, wait_exit(exit)).await;
    }
}

// =====================================================================
// 适配器
// =====================================================================

/// 握手的结果。
#[derive(Debug, Clone)]
struct Handshake {
    capabilities: Capabilities,
    agent_version: Option<String>,
}

#[derive(Deserialize)]
struct InitializeResult {
    protocol_version: u32,
    #[serde(default)]
    agent: AgentInfo,
    capabilities: Capabilities,
}

#[derive(Deserialize, Default)]
struct AgentInfo {
    version: Option<String>,
}

pub(super) struct External {
    kind: AdapterKind,
    data_dir: Option<std::path::PathBuf>,
    command: Option<String>,
    args: Vec<String>,
    /// 配置里固定的版本,自检时与握手报告的版本比对。
    version: Option<String>,
    /// 最近一次握手的结果。能力以它为准。
    handshake: Mutex<Option<Handshake>>,
}

impl External {
    pub(super) fn new(config: &EngineConfig, dirs: Option<&crate::paths::Dirs>) -> Self {
        Self {
            kind: config.adapter,
            data_dir: dirs.map(|dirs| dirs.data.clone()),
            command: config.command.clone(),
            args: config.args.clone(),
            version: config.version.clone(),
            handshake: Mutex::new(None),
        }
    }

    async fn command(
        &self,
        env: Option<&BTreeMap<String, String>>,
    ) -> Result<tokio::process::Command> {
        if self.kind == AdapterKind::Pi {
            if self.command.is_some() {
                return Err(Error::Config(
                    "内置 Pi 引擎由 banzi 启动，请移除 command".into(),
                ));
            }
            if !self.args.is_empty() && self.args != ["--no-permissions"] {
                return Err(Error::Config(
                    "内置 Pi 引擎的 args 仅支持 --no-permissions".into(),
                ));
            }
            let data = self
                .data_dir
                .clone()
                .or_else(|| env?.get(crate::paths::ENV_DATA_DIR).map(Into::into));
            let dirs = crate::paths::Dirs::resolve(None, data);
            return super::pi_runtime::adapter_command(&dirs, &self.args).await;
        }
        let program = self
            .command
            .as_ref()
            .ok_or_else(|| Error::Config("外置适配器必须配置 command".into()))?;
        let mut command = tokio::process::Command::new(program);
        command.args(&self.args);
        Ok(command)
    }

    fn cached(&self) -> Option<Handshake> {
        self.handshake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    async fn initialize(&self, link: &Link) -> Result<Handshake> {
        let started = std::time::Instant::now();
        let result = link
            .request(
                "initialize",
                json!({
                    "protocol_version": ADAPTER_PROTOCOL_VERSION,
                    "host": { "name": "banzi", "version": env!("CARGO_PKG_VERSION") },
                }),
                HANDSHAKE_TIMEOUT,
            )
            .await?;
        let result: InitializeResult = serde_json::from_value(result).map_err(|error| {
            Error::Config(format!(
                "agent 程序的 initialize 应答不符合适配器协议:{error}"
            ))
        })?;
        if result.protocol_version != ADAPTER_PROTOCOL_VERSION {
            return Err(Error::Config(format!(
                "适配器协议版本不一致:banzi 是 {ADAPTER_PROTOCOL_VERSION},agent 程序是 {}",
                result.protocol_version
            )));
        }
        let handshake = Handshake {
            capabilities: result.capabilities,
            agent_version: result.agent.version,
        };
        *self
            .handshake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(handshake.clone());
        tracing::debug!(adapter = ?self.kind, elapsed = ?started.elapsed(), "适配器握手完成");
        Ok(handshake)
    }

    /// 探测:启动、`initialize`、`shutdown`。不建会话。
    async fn probe(&self) -> Result<Handshake> {
        let mut process = spawn(Launch {
            command: self.command(None).await?,
            cwd: None,
            env: None,
            stderr_log: None,
            raw: None,
        })?;
        let handshake = self.initialize(&process.link).await;
        stop(&process.link, &process.kill, &mut process.exit).await;
        handshake
    }
}

#[async_trait]
impl EngineAdapter for External {
    fn kind(&self) -> AdapterKind {
        self.kind
    }

    async fn capabilities(&self) -> Result<Capabilities> {
        match self.cached() {
            Some(handshake) => Ok(handshake.capabilities),
            None => Ok(self.probe().await?.capabilities),
        }
    }

    async fn self_check(&self) -> EngineHealth {
        match self.probe().await {
            Err(error) => EngineHealth {
                ok: false,
                version: None,
                problems: vec![error.to_string()],
            },
            Ok(handshake) => {
                let mut problems = Vec::new();
                if let Some(pinned) = &self.version {
                    match &handshake.agent_version {
                        Some(actual) if version_matches(pinned, actual) => {}
                        Some(actual) => {
                            problems.push(format!("版本不符:配置固定为 {pinned},实际是 {actual}"))
                        }
                        None => problems.push(format!(
                            "配置固定了版本 {pinned},但 agent 程序没有报告自己的版本"
                        )),
                    }
                }
                EngineHealth {
                    ok: problems.is_empty(),
                    version: handshake.agent_version,
                    problems,
                }
            }
        }
    }

    async fn list_models(&self, query: &ModelQuery) -> Result<Vec<ModelInfo>> {
        let mut process = spawn(Launch {
            command: self.command(None).await?,
            cwd: None,
            env: None,
            stderr_log: None,
            raw: None,
        })?;
        let result = async {
            let handshake = self.initialize(&process.link).await?;
            if !handshake.capabilities.list_models {
                return Ok(Vec::new());
            }
            let mut params = serde_json::Map::new();
            if let Some(auth_home) = &query.auth_home {
                params.insert("auth_home".into(), json!(auth_home));
            }
            if !query.options.is_empty() {
                params.insert("options".into(), json!(query.options));
            }
            let reply = process
                .link
                .request("models/list", Value::Object(params), CONTROL_TIMEOUT)
                .await?;
            let list = reply
                .get("models")
                .cloned()
                .ok_or_else(|| Error::Config("models/list 应答缺少 models 字段".into()))?;
            serde_json::from_value::<Vec<ModelInfo>>(list)
                .map_err(|error| Error::Config(format!("models/list 应答格式无效:{error}")))
        }
        .await;
        stop(&process.link, &process.kill, &mut process.exit).await;
        result
    }

    fn prepare_home(&self, spec: &HomeSpec) -> Result<()> {
        // 运行目录里放什么由 agent 程序自己决定;banzi 只保证目录存在。
        std::fs::create_dir_all(&spec.home)?;
        Ok(())
    }

    async fn start(
        &self,
        spec: SessionSpec,
        events: mpsc::UnboundedSender<EngineEvent>,
    ) -> Result<Box<dyn EngineSession>> {
        let process = spawn(Launch {
            command: self.command(Some(&spec.env)).await?,
            cwd: Some(&spec.cwd),
            env: Some(&spec.env),
            stderr_log: spec.stderr_log.as_deref(),
            raw: Some(events.clone()),
        })?;
        // 出错直接返回:`process` 被丢掉,监护任务会结束进程。
        let handshake = self.initialize(&process.link).await?;
        let started = process
            .link
            .request("session/start", start_params(&spec), START_TIMEOUT)
            .await?;
        let initial_settings = started
            .get("settings")
            .map(|settings| confirmed_settings("session/start", settings.clone()))
            .transpose()?
            .unwrap_or_default();
        if let Some(session_id) = started.get("session_id").and_then(Value::as_str) {
            let _ = events.send(EngineEvent::EngineSessionId(session_id.to_owned()));
        }

        let Process {
            link,
            incoming,
            pid,
            kill,
            exit,
        } = process;
        let (cancel, cancelled) = watch::channel(0u64);
        tokio::spawn(dispatch(
            incoming,
            link.clone(),
            events.clone(),
            cancelled,
            exit.clone(),
        ));
        Ok(Box::new(ExternalSession {
            link,
            pid,
            capabilities: handshake.capabilities,
            permission_modes: start_modes(&started),
            initial_settings,
            cancel,
            kill,
            exit,
        }))
    }
}

// =====================================================================
// 会话
// =====================================================================

/// 分发任务:agent 程序发来的通知和请求 → 统一事件。输出读完、进程退出后发 `Exited`。
async fn dispatch(
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
    link: Arc<Link>,
    events: mpsc::UnboundedSender<EngineEvent>,
    mut cancelled: watch::Receiver<u64>,
    mut exit: watch::Receiver<Option<Option<i32>>>,
) {
    while let Some(frame) = incoming.recv().await {
        match frame {
            Incoming::Notification { method, params } if method == "session/update" => {
                match serde_json::from_value::<EventPayload>(
                    params.get("event").cloned().unwrap_or(Value::Null),
                ) {
                    Ok(event) if event.is_engine_update() => {
                        let _ = events.send(EngineEvent::Event(event));
                    }
                    Ok(_) => tracing::debug!("忽略未知或 daemon 专属的会话事件"),
                    Err(error) => {
                        tracing::warn!(%error, "session/update 的内容不是合法的 EventPayload")
                    }
                }
            }
            Incoming::Notification { method, .. } => {
                tracing::debug!(method, "忽略不认识的通知");
            }
            Incoming::Request { id, method, params } => {
                // 标记“已经看过当前的取消计数”,之后克隆出去的接收端只对新的取消有反应。
                cancelled.borrow_and_update();
                let waiter = Waiter {
                    link: link.clone(),
                    id,
                    cancelled: cancelled.clone(),
                };
                match method.as_str() {
                    "session/permission" => waiter.permission(params, &events),
                    "session/question" => waiter.question(params, &events),
                    "session/tool_call" => waiter.tool_call(params, &events),
                    other => waiter.link.fail(
                        &waiter.id,
                        CODE_METHOD_NOT_FOUND,
                        &format!("未知方法:{other}"),
                    ),
                }
            }
            // 应答在读任务里已经处理了。
            Incoming::Response { result, .. } => {
                let _ = events.send(turn_ended(result));
            }
        }
    }
    let code = wait_exit(&mut exit).await;
    let _ = events.send(EngineEvent::Exited { code });
}

/// agent 程序的一个请求:发事件,另起任务等回答,回答到了就写回。
/// 一轮被取消或会话结束时也给出应答,agent 程序不用自己清理。
struct Waiter {
    link: Arc<Link>,
    id: Value,
    cancelled: watch::Receiver<u64>,
}

fn optional_array<T: serde::de::DeserializeOwned>(
    value: Option<&Value>,
) -> serde_json::Result<Vec<T>> {
    match value {
        Some(value) if !value.is_null() => serde_json::from_value(value.clone()),
        _ => Ok(Vec::new()),
    }
}

impl Waiter {
    fn permission(self, params: Value, events: &mpsc::UnboundedSender<EngineEvent>) {
        let field = |name: &str| params.get(name).cloned().unwrap_or(Value::Null);
        let (responder, answer) = oneshot::channel();
        let request = PermissionRequest {
            // 认不出来的动作归 Other,策略对它默认交给我。
            action: serde_json::from_value(field("action")).unwrap_or(ToolAction::Other),
            tool_name: field("tool_name").as_str().unwrap_or_default().to_owned(),
            input: field("input"),
            tool_call_id: field("tool_call_id").as_str().map(str::to_owned),
            proposed_diff: match optional_array(params.get("proposed_diff")) {
                Ok(diff) => diff,
                Err(error) => {
                    return self
                        .link
                        .fail(&self.id, CODE_INVALID_PARAMS, &error.to_string());
                }
            },
            responder,
        };
        let _ = events.send(EngineEvent::Permission(request));
        let Waiter {
            link,
            id,
            mut cancelled,
        } = self;
        tokio::spawn(async move {
            let decision = tokio::select! {
                answer = answer => answer.unwrap_or(PermissionDecision::Deny {
                    message: "权限请求已失效".into(),
                }),
                _ = cancelled.changed() => PermissionDecision::Deny { message: "本轮已取消".into() },
            };
            link.respond(&id, serde_json::to_value(decision).unwrap_or(Value::Null));
        });
    }

    fn question(self, params: Value, events: &mpsc::UnboundedSender<EngineEvent>) {
        let Some(question) = params.get("question").and_then(Value::as_str) else {
            return self
                .link
                .fail(&self.id, CODE_INVALID_PARAMS, "缺少 question");
        };
        let options = match optional_array(params.get("options")) {
            Ok(options) => options,
            Err(error) => {
                return self
                    .link
                    .fail(&self.id, CODE_INVALID_PARAMS, &error.to_string());
            }
        };
        let (responder, answer) = oneshot::channel();
        let _ = events.send(EngineEvent::Question(QuestionRequest {
            question: question.to_owned(),
            options,
            responder,
        }));
        let Waiter {
            link,
            id,
            mut cancelled,
        } = self;
        tokio::spawn(async move {
            tokio::select! {
                Ok(answer) = answer => link.respond(&id, json!({ "answer": answer })),
                _ = cancelled.changed() => link.fail(&id, CODE_CANCELLED, "本轮已取消"),
                else => link.fail(&id, CODE_CANCELLED, "提问已失效"),
            }
        });
    }

    fn tool_call(self, params: Value, events: &mpsc::UnboundedSender<EngineEvent>) {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return self.link.fail(&self.id, CODE_INVALID_PARAMS, "缺少 name");
        };
        let (responder, result) = oneshot::channel();
        let _ = events.send(EngineEvent::ToolCall(ToolCallRequest {
            name: name.to_owned(),
            arguments: params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({})),
            responder,
        }));
        let Waiter {
            link,
            id,
            mut cancelled,
        } = self;
        tokio::spawn(async move {
            tokio::select! {
                Ok(result) = result => {
                    link.respond(&id, serde_json::to_value(result).unwrap_or(Value::Null));
                }
                _ = cancelled.changed() => link.fail(&id, CODE_CANCELLED, "本轮已取消"),
                else => link.fail(&id, CODE_CANCELLED, "工具调用已失效"),
            }
        });
    }
}

// v4 允许旧适配器省略列表。未知或格式错误时不向客户端提供猜测的选项。
fn start_modes(started: &Value) -> Option<Vec<String>> {
    let mut modes = Vec::new();
    let mut seen = HashSet::new();
    for item in started.get("permission_modes")?.as_array()? {
        let mode = item.as_str()?.trim();
        if mode.is_empty() {
            return None;
        }
        if seen.insert(mode) {
            modes.push(mode.to_owned());
        }
    }
    Some(modes)
}

struct ExternalSession {
    initial_settings: Settings,
    permission_modes: Option<Vec<String>>,
    link: Arc<Link>,
    pid: Option<u32>,
    capabilities: Capabilities,
    /// 取消计数。每取消一次加一,在等回答的请求据此作废。
    cancel: watch::Sender<u64>,
    kill: mpsc::UnboundedSender<()>,
    exit: watch::Receiver<Option<Option<i32>>>,
}

/// 启动和切换设置的应答结构。适配器在切换模型时应同时返回最终的
/// `model` 和 `thinking`，这样上游可以保存引擎实际采用的联动回退值。
#[derive(Debug, Default)]
struct SettingResponse {
    model: Option<String>,
    mode: Option<String>,
    thinking: Option<Option<String>>,
}

impl<'de> serde::Deserialize<'de> for SettingResponse {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let object = value
            .as_object()
            .ok_or_else(|| serde::de::Error::custom("设置应答必须是 JSON 对象"))?;
        let model = object
            .get("model")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(serde::de::Error::custom)?;
        let mode = object
            .get("mode")
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .map_err(serde::de::Error::custom)?;
        let thinking = match object.get("thinking") {
            None => None,
            Some(serde_json::Value::Null) => Some(None),
            Some(value) => Some(Some(
                serde_json::from_value(value.clone()).map_err(serde::de::Error::custom)?,
            )),
        };
        Ok(Self {
            model,
            mode,
            thinking,
        })
    }
}

impl From<SettingResponse> for Settings {
    fn from(response: SettingResponse) -> Self {
        Self {
            model: response.model,
            mode: response.mode,
            thinking: response.thinking,
        }
    }
}

impl ExternalSession {
    /// 发一个控制请求。agent 程序没有声明对应能力时不发,直接报错。
    async fn control(&self, supported: bool, method: &str, params: Value) -> Result<Value> {
        if !supported {
            return Err(Error::InvalidState(format!(
                "agent 程序没有声明 {method} 对应的能力"
            )));
        }
        self.link.request(method, params, CONTROL_TIMEOUT).await
    }
    async fn setting(&self, supported: bool, method: &str, params: Value) -> Result<Settings> {
        let result = self.control(supported, method, params).await?;
        confirmed_settings(method, result)
    }
}

fn confirmed_settings(method: &str, result: Value) -> Result<Settings> {
    serde_json::from_value::<SettingResponse>(result)
        .map(Into::into)
        .map_err(|error| Error::Config(format!("适配器 {method} 应答中的会话设置无效，{error}")))
}

/// `session/prompt` 的应答 → 轮次结束事件。
fn turn_ended(result: std::result::Result<Value, RpcFailure>) -> EngineEvent {
    match result {
        Ok(result) => {
            let stop_reason = result
                .get("stop_reason")
                .cloned()
                .and_then(|reason| serde_json::from_value::<StopReason>(reason).ok());
            EngineEvent::TurnEnded {
                error: stop_reason
                    .is_none()
                    .then(|| "session/prompt 的应答里没有合法的 stop_reason".to_owned()),
                stop_reason: stop_reason.unwrap_or(StopReason::Error),
                cost_usd: result.get("cost_usd").and_then(Value::as_f64),
            }
        }
        // 这一轮因为 agent 自身的故障没法完成;会话仍然可用。
        Err(failure) => EngineEvent::TurnEnded {
            stop_reason: StopReason::Error,
            cost_usd: None,
            error: Some(failure.message),
        },
    }
}

#[async_trait]
impl EngineSession for ExternalSession {
    fn initial_settings(&self) -> Settings {
        self.initial_settings.clone()
    }
    fn permission_modes(&self) -> Option<Vec<String>> {
        self.permission_modes.clone()
    }
    fn pid(&self) -> Option<u32> {
        self.pid
    }

    async fn prompt(&mut self, prompt: Prompt) -> Result<()> {
        self.link.enqueue(
            "session/prompt",
            json!({"source":prompt.source,"content":prompt.content}),
            Reply::Turn,
        )
    }

    async fn cancel(&mut self) -> Result<()> {
        self.control(self.capabilities.cancel, "session/cancel", json!({}))
            .await?;
        self.cancel.send_modify(|count| *count += 1);
        Ok(())
    }

    async fn set_model(&mut self, model: &str) -> Result<Settings> {
        self.setting(
            self.capabilities.set_model,
            "session/set_model",
            json!({ "model": model }),
        )
        .await
    }

    async fn set_mode(&mut self, mode: &str) -> Result<Settings> {
        self.setting(
            self.capabilities.set_mode,
            "session/set_mode",
            json!({ "mode": mode }),
        )
        .await
    }

    async fn set_thinking(&mut self, level: &str) -> Result<Settings> {
        self.setting(
            self.capabilities.set_thinking,
            "session/set_thinking",
            json!({ "thinking": level }),
        )
        .await
    }

    async fn set_tools(&mut self, tools: Vec<ToolSpec>) -> Result<()> {
        // 走转接的 agent 程序:工具表由 daemon 按会话现算,这里没有可更新的东西。
        if self.capabilities.banzi_tools != ToolDelivery::InBand {
            return Ok(());
        }
        self.control(
            self.capabilities.live_tool_update,
            "session/set_tools",
            json!({ "tools": tools }),
        )
        .await?;
        Ok(())
    }

    async fn shutdown(&mut self) -> Result<()> {
        self.cancel.send_modify(|count| *count += 1);
        stop(&self.link, &self.kill, &mut self.exit).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{AddDir, McpServerSpec, Resume};
    use crate::event::ToolCallResult;

    #[test]
    fn session_modes_distinguish_unknown_from_read_only() {
        assert_eq!(start_modes(&json!({})), None);
        assert_eq!(start_modes(&json!({"permission_modes":[]})), Some(vec![]));
        assert_eq!(start_modes(&json!({"permission_modes":["x", 2]})), None);
        assert_eq!(
            start_modes(&json!({"permission_modes":["x", "x"]})),
            Some(vec!["x".into()])
        );
    }

    /// 协议文档里的 JSON 就是这些类型的序列化结果。改类型的字段时这里会失败:
    /// 同步改 `docs/adapter/protocol.md`,不兼容的变化要提升协议版本。
    #[test]
    fn wire_format_matches_the_protocol_document() {
        let capabilities: Capabilities = serde_json::from_value(json!({
            "permission_requests": true, "questions": false,
            "cancel": true, "set_model": true, "set_mode": false, "set_thinking": true,
            "resume": true, "fork": false,
            "external_mcp": false, "native_skills": true,
            "banzi_tools": "in_band", "live_tool_update": true,
            "reports_cost": true, "list_models": true
        }))
        .unwrap();
        assert_eq!(capabilities.banzi_tools, ToolDelivery::InBand);
        assert!(capabilities.native_skills);
        assert!(capabilities.list_models);
        assert_eq!(serde_json::to_value(ToolDelivery::Relay).unwrap(), "relay");

        let action: ToolAction =
            serde_json::from_value(json!({ "kind": "execute", "command": "cargo test" })).unwrap();
        assert_eq!(
            action,
            ToolAction::Execute {
                command: "cargo test".into()
            }
        );
        assert_eq!(
            serde_json::to_value(ToolAction::Edit {
                paths: vec!["/w/a.rs".into()]
            })
            .unwrap(),
            json!({ "kind": "edit", "paths": ["/w/a.rs"] })
        );
        assert_eq!(
            serde_json::to_value(ToolAction::BanziTool).unwrap(),
            json!({ "kind": "banzi_tool" })
        );

        assert_eq!(
            serde_json::to_value(PermissionDecision::Allow {
                updated_input: None
            })
            .unwrap(),
            json!({ "decision": "allow" })
        );
        assert_eq!(
            serde_json::to_value(PermissionDecision::Deny {
                message: "未登记".into()
            })
            .unwrap(),
            json!({ "decision": "deny", "message": "未登记" })
        );

        assert_eq!(
            serde_json::to_value(ToolCallResult::error("计划还没有批准")).unwrap(),
            json!({ "text": "计划还没有批准", "is_error": true })
        );
        let tool: ToolSpec = serde_json::from_value(
            json!({ "name": "report", "description": "上报", "input_schema": { "type": "object" } }),
        )
        .unwrap();
        assert_eq!(tool.name, "report");
    }

    #[test]
    fn setting_response_keeps_model_and_thinking_correction() {
        let settings: Settings = serde_json::from_value::<SettingResponse>(json!({
            "model": "provider/next",
            "thinking": "medium"
        }))
        .unwrap()
        .into();
        assert_eq!(settings.model.as_deref(), Some("provider/next"));
        assert_eq!(settings.thinking.flatten().as_deref(), Some("medium"));

        let settings: Settings = serde_json::from_value::<SettingResponse>(json!({
            "model": "provider/no-reasoning",
            "thinking": null
        }))
        .unwrap()
        .into();
        assert_eq!(settings.model.as_deref(), Some("provider/no-reasoning"));
        assert_eq!(settings.thinking, Some(None));
        assert_eq!(
            serde_json::to_value(&settings).unwrap(),
            json!({ "model": "provider/no-reasoning", "thinking": null })
        );
    }

    #[test]
    fn frames_are_classified_by_id_and_method() {
        assert_eq!(
            parse_frame(
                r#"{"jsonrpc":"2.0","id":"p1","method":"session/permission","params":{"tool_name":"shell"}}"#
            ),
            Some(Incoming::Request {
                id: json!("p1"),
                method: "session/permission".into(),
                params: json!({ "tool_name": "shell" }),
            })
        );
        assert_eq!(
            parse_frame(r#"{"jsonrpc":"2.0","method":"session/update","params":{}}"#),
            Some(Incoming::Notification {
                method: "session/update".into(),
                params: json!({})
            })
        );
        assert_eq!(
            parse_frame(r#"{"jsonrpc":"2.0","id":3,"result":{"stop_reason":"end_turn"}}"#),
            Some(Incoming::Response {
                id: json!(3),
                result: Ok(json!({ "stop_reason": "end_turn" }))
            })
        );
        let Some(Incoming::Response {
            result: Err(failure),
            ..
        }) = parse_frame(r#"{"id":4,"error":{"code":-32004,"message":"上一轮还没结束"}}"#)
        else {
            panic!("应当解析成错误应答")
        };
        assert_eq!(
            (failure.code, failure.message.as_str()),
            (-32004, "上一轮还没结束")
        );
        assert_eq!(parse_frame("这是一行日志"), None);
        assert_eq!(parse_frame(r#"{"jsonrpc":"2.0"}"#), None);
    }

    #[test]
    fn start_params_follow_the_protocol_document() {
        let mut spec = SessionSpec {
            cwd: "/w".into(),
            add_dirs: vec![AddDir {
                path: "/docs".into(),
                writable: false,
            }],
            model: Some("large".into()),
            thinking: Some("high".into()),
            max_turns: Some(50),
            resume: Some(Resume {
                engine_session_id: "7f3c".into(),
                fork: true,
            }),
            ..Default::default()
        };
        spec.options.insert("verbosity".into(), json!("low"));
        spec.deny_actions = vec![
            crate::engine::ActionKind::Edit,
            crate::engine::ActionKind::Execute,
        ];
        spec.skills.dirs.push("/skills/git-commit".into());
        spec.banzi_tools.tools.push(ToolSpec {
            name: "report".into(),
            description: "上报".into(),
            input_schema: json!({ "type": "object" }),
        });
        let params = start_params(&spec);
        assert_eq!(params["cwd"], "/w");
        assert_eq!(
            params["add_dirs"][0],
            json!({ "path": "/docs", "writable": false })
        );
        assert_eq!(params["thinking"], "high");
        assert_eq!(params["deny_actions"], json!(["edit", "execute"]));
        assert_eq!(params["skill_dirs"], json!(["/skills/git-commit"]));
        assert_eq!(params["options"]["verbosity"], "low");
        assert_eq!(params["tools"][0]["name"], "report");
        assert_eq!(
            params["resume"],
            json!({ "session_id": "7f3c", "fork": true })
        );
        assert!(params["system_prompt"].is_null());
        assert!(params["mcp_servers"].as_object().unwrap().is_empty());

        // 走转接时,banzi 工具作为普通的 MCP 服务出现。
        spec.banzi_tools.relay = Some(McpServerSpec {
            command: "banzi".into(),
            args: vec!["mcp".into()],
            env: Default::default(),
        });
        assert_eq!(
            start_params(&spec)["mcp_servers"]["banzi"]["command"],
            "banzi"
        );
    }

    #[test]
    fn prompt_response_becomes_turn_ended() {
        let ended = turn_ended(Ok(json!({ "stop_reason": "cancelled", "cost_usd": 0.42 })));
        assert!(matches!(
            ended,
            EngineEvent::TurnEnded { stop_reason: StopReason::Cancelled, cost_usd: Some(cost), error: None }
                if (cost - 0.42).abs() < 1e-9
        ));
        let failed = turn_ended(Err(RpcFailure {
            code: -32603,
            message: "模型接口限流".into(),
            data: Value::Null,
        }));
        assert!(matches!(
            failed,
            EngineEvent::TurnEnded { error: Some(message), .. } if message == "模型接口限流"
        ));
    }

    #[test]
    fn pinned_versions_allow_wildcards() {
        assert!(version_matches("0.3.x", "0.3.7"));
        assert!(version_matches("0.3", "0.3.7"));
        assert!(version_matches("0.3.7", "0.3.7"));
        assert!(!version_matches("0.3.x", "0.4.0"));
        assert!(!version_matches("0.3.7.1", "0.3.7"));
    }
}
