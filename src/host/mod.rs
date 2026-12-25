//! agent 托管(方案第 2 节、6.1;迁移来源:acp-mux `agent.rs`)。
//!
//! 负责:实例进程的生命周期(每个成员实例一个进程)、把 agent 定义 + 成员配置 + 调用方给的
//! 任务级参数组装成 `engine::SessionSpec`、成员运行目录、进程级环境变量、空闲回收、
//! 重启后清理残留进程。
//!
//! 不负责:该不该启动(并发上限、排队、熔断由 `orchestrator` 判断后才调 [`Host::launch`])、
//! 会话流的存储和分发(事件原样交给 [`SessionSink`],由 `daemon` 接到 router / records /
//! orchestrator / tools)、banzi 工具有哪些(向 [`ToolProvider`] 要)。
//!
//! host 不认识具体引擎:只通过 `engine` 的 trait 调用,按 [`Capabilities`] 决定怎么降级。

mod spec;

pub use spec::{instance_env, port_base};

use crate::config::watch::ConfigHandle;
use crate::engine::{
    self, AddDir, Capabilities, EngineHealth, EngineSession, McpServerSpec, Resume, SkillsSpec,
    ToolDelivery, ToolSpec,
};
use crate::error::{Error, Result};
use crate::event::{EngineEvent, Prompt, Settings};
use crate::ids::{InstanceId, SessionId, TaskId, TeamId};
use crate::paths::Dirs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::mpsc;

/// 会话的角色(R-API-6)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum SessionRole {
    Superagent,
    Member,
    /// 不属于任何任务的直接对话(`sessions/create`)。
    Direct,
    #[serde(rename = "memory_curator")]
    MemoryCurator,
}

/// 引擎事件的去向。由 `daemon` 实现并注入:
/// `Update` → router(快照、分发);`Raw` → records;
/// `Permission` / `Question` / `TurnEnded` / `Exited` → orchestrator(再由它驱动 router);
/// `ToolCall` → tools。
pub trait SessionSink: Send + Sync + 'static {
    fn on_event(&self, session: &SessionId, generation: i64, event: EngineEvent);
    fn flush(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
    fn flush_session<'a>(
        &'a self,
        _session: &'a SessionId,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
}

/// banzi 工具的来源。由 `tools::ToolService` 实现、`daemon` 注入;host 自己不知道有哪些工具。
pub trait ToolProvider: Send + Sync + 'static {
    /// 该会话当前可见的工具(按角色、成员配置、当前分派现算)。
    fn tools(&self, session: &SessionId) -> Result<Vec<ToolSpec>>;
    /// 转接程序的启动配置(会签发会话凭据)。只在引擎做不到内带投递时调用。
    fn relay(&self, session: &SessionId) -> Result<McpServerSpec>;
}

/// 启动一个会话所需的、host 自己不知道的部分。agent 定义、运行目录、环境变量由 host 补齐。
#[derive(Debug, Clone)]
pub struct LaunchRequest {
    pub session: SessionId,
    pub team: TeamId,
    pub instance: InstanceId,
    pub role: SessionRole,
    pub task: Option<TaskId>,
    /// 普通成员使用系统分配的 worktree，superagent 和记忆管理员使用各自的专用目录。
    pub cwd: PathBuf,
    pub add_dirs: Vec<AddDir>,
    /// 追加在 agent 定义提示词之后:角色说明、项目组规则、superagent 的 extra_rules。
    pub system_prompt: String,
    /// 位置附加的引擎工具禁用列表(只能在 agent 定义基础上增加)。
    pub extra_deny_tools: Vec<String>,
    /// 除 agent 定义引用的 MCP 之外要注入的外部 MCP。
    /// banzi 自己的工具不用调用方管,host 在启动时向 [`ToolProvider`] 取;技能走 `skills`。
    pub mcp_servers: BTreeMap<String, McpServerSpec>,
    /// 这个位置能用的技能(agent 定义的 + 成员追加的),由 `skills::session_skills` 算出;
    /// 怎么送达由适配器决定。
    pub skills: SkillsSpec,
    pub max_turns: Option<u32>,
    pub resume: Option<Resume>,
}

/// 给总览用的实例状态(“进程 5/8”)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceInfo {
    pub task: Option<TaskId>,
    pub team: TeamId,
    pub instance: InstanceId,
    pub session: SessionId,
    pub pid: Option<u32>,
}

struct Running {
    task: Option<TaskId>,
    launch_dirs: Vec<crate::engine::AddDir>,
    generation: i64,
    team: TeamId,
    instance: InstanceId,
    /// 异步锁:prompt / cancel 要跨 await 持有会话。
    session: Arc<tokio::sync::Mutex<Box<dyn EngineSession>>>,
    pid: Option<u32>,
    capabilities: Capabilities,
    permission_modes: Option<Vec<String>>,
    slot: u32,
    tools: Vec<ToolSpec>,
    definition: String,
    restart: bool,
}

pub struct Host {
    pumps: Mutex<HashMap<SessionId, tokio::task::JoinHandle<()>>>,
    dirs: Dirs,
    config: ConfigHandle,
    sink: OnceLock<Arc<dyn SessionSink>>,
    tools: OnceLock<Arc<dyn ToolProvider>>,
    running: Arc<Mutex<HashMap<SessionId, Running>>>,
    store: OnceLock<crate::store::Store>,
    launches: tokio::sync::Mutex<()>,
}

impl Host {
    pub fn new(dirs: Dirs, config: ConfigHandle) -> Self {
        Self {
            pumps: Mutex::new(HashMap::new()),
            dirs,
            config,
            sink: OnceLock::new(),
            tools: OnceLock::new(),
            running: Arc::new(Mutex::new(HashMap::new())),
            store: OnceLock::new(),
            launches: tokio::sync::Mutex::new(()),
        }
    }

    pub fn set_store(&self, store: crate::store::Store) {
        let _ = self.store.set(store);
    }

    /// `daemon` 在所有模块构造完之后调用一次。
    pub fn set_sink(&self, sink: Arc<dyn SessionSink>) {
        let _ = self.sink.set(sink);
    }

    /// `daemon` 在所有模块构造完之后调用一次。没有注入时会话没有 banzi 工具(单元测试)。
    pub fn set_tools(&self, tools: Arc<dyn ToolProvider>) {
        let _ = self.tools.set(tools);
    }

    /// 各引擎的能力声明(R-ENG-10),键是配置里的引擎名。`teams check` 和总览用。
    /// 取不到能力的引擎(外置适配器的程序起不来)不在结果里,原因看 [`Self::self_check`]。
    pub async fn engine_capabilities(&self) -> BTreeMap<String, Capabilities> {
        let mut result = BTreeMap::new();
        for (name, adapter) in
            engine::build_adapters_in(&self.config.current().global, Some(&self.dirs))
        {
            if let Ok(capabilities) = adapter.capabilities().await {
                result.insert(name.clone(), capabilities);
            }
        }
        result
    }

    /// 运行中会话所用引擎的能力。上游在调用可能不支持的操作前先看它。
    pub fn capabilities(&self, session: &SessionId) -> Result<Capabilities> {
        self.running_capabilities(session)
            .ok_or_else(|| Error::NotFound(format!("会话 {session} 没有运行中的实例")))
    }

    pub fn running_capabilities(&self, session: &SessionId) -> Option<Capabilities> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session)
            .map(|entry| entry.capabilities)
    }

    /// 在同一把锁下取得运行实例的能力和候选，避免重启时混用两代设置。
    pub(crate) fn running_settings(
        &self,
        session: &SessionId,
    ) -> Option<(Capabilities, Option<Vec<String>>)> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session)
            .map(|entry| (entry.capabilities, entry.permission_modes.clone()))
    }

    /// 各引擎的能力自检(R-ENG-5)。daemon 启动和 `teams check` 时调用。
    pub async fn self_check(&self) -> BTreeMap<String, EngineHealth> {
        let mut result = BTreeMap::new();
        for (name, adapter) in
            engine::build_adapters_in(&self.config.current().global, Some(&self.dirs))
        {
            result.insert(name.clone(), adapter.self_check().await);
        }
        result
    }

    /// 当前实例进程数，仅用于展示。
    pub fn running_count(&self) -> usize {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub fn instances(&self) -> Vec<InstanceInfo> {
        let running = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        running
            .iter()
            .map(|(session, entry)| InstanceInfo {
                team: entry.team.clone(),
                task: entry.task.clone(),
                instance: entry.instance.clone(),
                session: session.clone(),
                pid: entry.pid,
            })
            .collect()
    }

    fn port_for_launch(
        &self,
        request: &LaunchRequest,
        in_use: impl Fn(u32) -> bool,
    ) -> Result<u32> {
        use rusqlite::OptionalExtension;
        let unavailable = || Error::LimitExceeded("没有可用的端口段".into());
        let Some(store) = self.store.get() else {
            return (0..455).find(|slot| !in_use(*slot)).ok_or_else(unavailable);
        };
        let conn = store.conn();
        let member = request.instance.member.as_str();
        let team = request.team.as_str();
        let permanent = request.task.is_none();
        if permanent
            && let Some(slot) = conn
                .query_row(
                    "SELECT slot FROM member_port_slots WHERE team=? AND member=?",
                    rusqlite::params![team, member],
                    |row| row.get::<_, u32>(0),
                )
                .optional()?
        {
            return Ok(slot);
        }
        let reserved = conn
            .prepare("SELECT slot FROM member_port_slots")?
            .query_map([], |row| row.get::<_, u32>(0))?
            .collect::<rusqlite::Result<std::collections::HashSet<_>>>()?;
        let slot = (0..455)
            .find(|slot| !reserved.contains(slot) && !in_use(*slot))
            .ok_or_else(unavailable)?;
        if permanent {
            conn.execute(
                "INSERT INTO member_port_slots(team,member,slot) VALUES(?,?,?)",
                rusqlite::params![team, member, slot],
            )?;
        }
        Ok(slot)
    }

    /// 启动实例进程并建立会话。事件泵把引擎事件转给 [`SessionSink`],直到进程退出。
    pub async fn launch(&self, request: LaunchRequest) -> Result<()> {
        let _launch = self.launches.lock().await;
        if self.is_running(&request.session) {
            return Err(Error::InvalidState("会话已有运行实例".into()));
        }
        let config = self.config.current();
        let occupied_slots = {
            let running = self
                .running
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if running.values().any(|i| {
                i.team == request.team
                    && i.task == request.task
                    && i.instance.member == request.instance.member
            }) {
                return Err(Error::InvalidState("成员实例已占用".into()));
            }
            running.values().map(|r| r.slot).collect::<Vec<_>>()
        };
        let slot = self.port_for_launch(&request, |slot| occupied_slots.contains(&slot))?;
        let definition = definition(
            &self.dirs,
            &config,
            &request.team,
            request.instance.member.as_str(),
        )?;
        let (engine_name, mut spec) = spec::build(&self.dirs, &config, &request)?;
        spec.env
            .insert("BANZI_PORT_BASE".into(), port_base(slot).to_string());
        let adapter = engine::build_adapter_in(
            config
                .global
                .engines
                .get(&engine_name)
                .ok_or_else(|| Error::Config(format!("引擎 {engine_name} 未配置")))?,
            Some(&self.dirs),
        );
        if let Some(store) = self.store.get() {
            let saved: String = store.conn().query_row(
                "SELECT setting_overrides FROM sessions WHERE id=?",
                [crate::store::seq_of(request.session.as_str())],
                |row| row.get(0),
            )?;
            let overrides: crate::event::Settings = serde_json::from_str(&saved)?;
            spec.model = overrides.model.or(spec.model);
            if let Some(thinking) = overrides.thinking {
                spec.thinking = thinking;
            }
        }
        let capabilities = adapter.capabilities().await?;

        // banzi 工具:工具表向 ToolProvider 取,送达方式看引擎的能力。
        if let Some(provider) = self.tools.get() {
            spec.banzi_tools.tools = provider.tools(&request.session)?;
            match capabilities.banzi_tools {
                ToolDelivery::InBand => {}
                ToolDelivery::Relay => {
                    spec.banzi_tools.relay = Some(provider.relay(&request.session)?);
                }
                ToolDelivery::None
                    if request.role != SessionRole::Direct || request.task.is_some() =>
                {
                    return Err(Error::Config(format!(
                        "引擎 {engine_name} 接收不了 banzi 工具,只能用于直接对话"
                    )));
                }
                ToolDelivery::None => spec.banzi_tools.tools.clear(),
            }
        }
        // 会话只接收已同步的私有技能目录。
        if !capabilities.native_skills {
            spec.skills.dirs.clear();
        }
        if !capabilities.external_mcp && !spec.mcp_servers.is_empty() {
            return Err(Error::Config("此引擎不支持配置的外部 MCP".into()));
        }
        if spec.resume.is_some() && !capabilities.resume {
            return Err(Error::Config("此引擎不支持恢复会话".into()));
        }
        engine::prepare_runtime_home(adapter.as_ref(), &config.global, &spec)?;
        if request.role != SessionRole::MemoryCurator {
            let cache =
                self.dirs
                    .instance_cache(&request.team, &request.instance, request.task.as_ref());
            std::fs::create_dir_all(&cache)?;
            std::fs::File::open(&cache)?
                .set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::now()))?;
        }
        let tools = spec.banzi_tools.tools.clone();

        let (sender, mut receiver) = mpsc::unbounded_channel();
        let mut settings = crate::event::Settings {
            model: spec.model.clone(),
            mode: spec.permission_mode.clone(),
            thinking: spec.thinking.clone().map(Some),
        };
        // 新上下文的适配器可能不返回原生标识，不能回退到上一代。
        let fresh = spec.resume.is_none();
        let mut session = adapter.start(spec, sender).await?;
        let mode_reason = session.effective_mode().and_then(|(mode, reason)| {
            settings.mode = Some(mode);
            reason
        });
        let pid = session.pid();
        let started = if let Some(pid) = pid {
            process_identity(pid).await?
        } else {
            None
        };
        if let Some(store) = self.store.get() {
            let result = store.conn().execute("INSERT OR REPLACE INTO instances(team,member,idx,pid,started_at,port_base,session_id) VALUES(?,?,?,?,?,?,?)", rusqlite::params![request.team.as_str(),request.instance.member.as_str(),crate::store::seq_of(request.session.as_str()),pid,started,port_base(slot),crate::store::seq_of(request.session.as_str())]);
            if let Err(error) = result {
                let _ = session.shutdown().await;
                return Err(error.into());
            }
        }
        let generation = if let Some(store) = self.store.get() {
            store.conn().query_row(
                "UPDATE sessions SET launch_signature=?,tool_schema=?,settings=?,mode_reason=?,engine_session_id=CASE WHEN ? THEN NULL ELSE engine_session_id END,generation=generation+1,closed_at=NULL WHERE id=? AND user_closed=0 RETURNING generation",
                rusqlite::params![
                    definition,
                    serde_json::to_string(&tools)?,
                    serde_json::to_string(&settings)?,
                    mode_reason,
                    fresh,
                    crate::store::seq_of(request.session.as_str())
                ],
                |row| row.get::<_,i64>(0),
            )?
        } else {
            0
        };
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                request.session.clone(),
                Running {
                    launch_dirs: request.add_dirs.clone(),
                    generation,
                    team: request.team.clone(),
                    task: request.task.clone(),
                    instance: request.instance.clone(),
                    permission_modes: if capabilities.set_mode {
                        session.permission_modes()
                    } else {
                        None
                    },
                    session: Arc::new(tokio::sync::Mutex::new(session)),
                    pid,
                    capabilities,
                    slot,
                    tools,
                    definition,
                    restart: false,
                },
            );

        let sink = self.sink.get().cloned();
        let running = self.running.clone();
        let session_id = request.session;
        let store = self.store.get().cloned();
        let pump_id = session_id.clone();
        let pump = tokio::spawn(async move {
            while let Some(event) = receiver.recv().await {
                let exited = matches!(event, EngineEvent::Exited { .. });
                if let Some(sink) = &sink {
                    sink.on_event(&session_id, generation, event);
                }
                if exited {
                    break;
                }
            }
            if let Some(store) = store
                && let Some(id) = crate::store::seq_of(session_id.as_str())
            {
                let _ = store
                    .conn()
                    .execute("DELETE FROM instances WHERE session_id=?1 AND EXISTS(SELECT 1 FROM sessions WHERE id=?1 AND generation=?2)", [id,generation]);
            }
            let mut running = running
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if running
                .get(&session_id)
                .is_some_and(|entry| entry.generation == generation)
            {
                running.remove(&session_id);
            }
        });
        let mut pumps = self
            .pumps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pumps.retain(|_, pump| !pump.is_finished());
        pumps.insert(pump_id, pump);
        Ok(())
    }

    fn session(&self, id: &SessionId) -> Result<Arc<tokio::sync::Mutex<Box<dyn EngineSession>>>> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|entry| entry.session.clone())
            .ok_or_else(|| Error::NotFound(format!("会话 {id} 没有运行中的实例")))
    }

    pub fn is_running(&self, id: &SessionId) -> bool {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(id)
    }

    /// 只负责把 prompt 交给引擎。排队、合并、记录用户消息在 `router`,
    /// 除 router 之外的模块不要直接调这个方法。
    pub async fn prompt(&self, session: &SessionId, prompt: Prompt) -> Result<()> {
        self.session(session)?.lock().await.prompt(prompt).await
    }

    pub(crate) async fn prompt_at(
        &self,
        session: &SessionId,
        generation: i64,
        prompt: Prompt,
    ) -> Result<()> {
        let handle = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session)
            .filter(|entry| entry.generation == generation)
            .map(|entry| entry.session.clone())
            .ok_or_else(|| Error::InvalidState("投递目标会话代次已失效".into()))?;
        handle.lock().await.prompt(prompt).await
    }

    pub async fn cancel(&self, session: &SessionId) -> Result<()> {
        self.session(session)?.lock().await.cancel().await
    }

    pub async fn effective_mode(&self, id: &SessionId) -> Result<Option<(String, Option<String>)>> {
        Ok(self.session(id)?.lock().await.effective_mode())
    }

    pub async fn set_config(&self, id: &SessionId, changes: &Settings) -> Result<Settings> {
        let caps = self.capabilities(id)?;
        let handle = self.session(id)?;
        let mut session = handle.lock().await;
        let old_pid = session.pid();
        let confirmed = match (&changes.model, &changes.mode, &changes.thinking) {
            (Some(value), None, None) => {
                if !caps.set_model {
                    return Err(Error::InvalidState("这种引擎不能在会话中途换模型".into()));
                }
                session.set_model(value).await?
            }
            (None, Some(value), None) => {
                if !caps.set_mode {
                    return Err(Error::InvalidState(
                        "这种引擎不能在会话中途换权限模式".into(),
                    ));
                }
                session.set_mode(value).await?
            }
            (None, None, Some(Some(value))) => {
                if !caps.set_thinking {
                    return Err(Error::InvalidState(
                        "这种引擎不能在会话中途换思考强度".into(),
                    ));
                }
                session.set_thinking(value).await?
            }
            (None, None, Some(None)) => {
                return Err(Error::InvalidParams("不能直接清除会话思考强度".into()));
            }
            _ => {
                return Err(Error::InvalidParams("每次设置一个会话选项".into()));
            }
        };
        let pid = session.pid();
        if pid != old_pid {
            let started = match pid {
                Some(pid) => process_identity(pid).await?,
                None => None,
            };
            let mut running = self
                .running
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = running
                .get_mut(id)
                .filter(|entry| Arc::ptr_eq(&entry.session, &handle))
                .ok_or_else(|| Error::InvalidState("切换设置期间会话已退出".into()))?;
            entry.pid = pid;
            if let Some(store) = self.store.get() {
                store.conn().execute(
                    "UPDATE instances SET pid=?,started_at=? WHERE session_id=?",
                    rusqlite::params![pid, started, crate::store::seq_of(id.as_str())],
                )?;
            }
        }
        Ok(confirmed)
    }

    /// 重新取该会话的 banzi 工具表并交给引擎。分派开始（如审查类分派）和
    /// 分派结束时由 orchestrator 调用。
    pub async fn refresh_tools(&self, session: &SessionId) -> Result<()> {
        let Some(provider) = self.tools.get() else {
            return Ok(());
        };
        let tools = provider.tools(session)?;
        self.session(session)?
            .lock()
            .await
            .set_tools(tools.clone())
            .await?;
        if let Some(running) = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(session)
        {
            running.tools = tools;
        }
        Ok(())
    }

    /// 结束实例进程(任务结束、空闲回收、取消分派且不再续接时)。
    pub async fn stop(&self, session: &SessionId) -> Result<()> {
        let engine = self.session(session)?;
        engine.lock().await.shutdown().await?;
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session);
        Ok(())
    }

    pub async fn flush_events(&self) {
        let pumps = self
            .pumps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .map(|(_, h)| h)
            .collect::<Vec<_>>();
        for pump in pumps {
            let _ = pump.await;
        }
        if let Some(sink) = self.sink.get() {
            sink.flush().await;
        }
    }
    pub async fn flush_session(&self, session: &SessionId) {
        let pump = self
            .pumps
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session);
        if let Some(pump) = pump {
            let _ = pump.await;
        }
        if let Some(sink) = self.sink.get() {
            sink.flush_session(session).await;
        }
    }

    /// 空闲回收:空闲超过 `idle_timeout_minutes` 的实例结束进程。有进行中分派的成员实例和
    /// 任务未结束的 superagent 实例不回收(等待成员结果不算空闲,方案第 2 节);
    /// “是否空闲”由调用方(orchestrator)提供,host 只管计时和结束。
    pub async fn reap_idle(&self, idle: &[SessionId]) -> Result<()> {
        for session in idle {
            if self.is_running(session) {
                self.stop(session).await?;
            }
        }
        Ok(())
    }

    /// 空闲边界由编排器判断;运行中的轮次不受新配置影响。
    pub async fn restart_when_idle(&self, team: &TeamId, member: &str) -> Result<()> {
        for entry in self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values_mut()
        {
            if entry.team == *team && entry.instance.member.as_str() == member {
                entry.restart = true;
            }
        }
        Ok(())
    }

    pub fn launch_dirs_changed(
        &self,
        session: &SessionId,
        dirs: &[crate::engine::AddDir],
    ) -> Result<bool> {
        let running = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = running
            .get(session)
            .ok_or_else(|| Error::NotFound("实例不存在".into()))?;
        Ok(entry.launch_dirs.len() != dirs.len()
            || entry
                .launch_dirs
                .iter()
                .zip(dirs)
                .any(|(a, b)| a.path != b.path || a.writable != b.writable))
    }

    pub fn needs_restart(&self, session: &SessionId) -> Result<bool> {
        let tools = self.tools.get().map(|p| p.tools(session)).transpose()?;
        let running = self
            .running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = running
            .get(session)
            .ok_or_else(|| Error::NotFound("实例不存在".into()))?;
        Ok(entry.restart
            || definition(
                &self.dirs,
                &self.config.current(),
                &entry.team,
                entry.instance.member.as_str(),
            )
            .map_or(true, |d| d != entry.definition)
            || (!entry.capabilities.live_tool_update && tools.is_some_and(|t| t != entry.tools)))
    }

    /// 仅在引擎、进程配置和工具表都一致时恢复旧线程。
    pub async fn resume_candidate(
        &self,
        team: &TeamId,
        member: &str,
        old: Option<&SessionId>,
        new: &SessionId,
    ) -> Result<Option<Resume>> {
        let (Some(store), Some(old), Some(provider)) = (self.store.get(), old, self.tools.get())
        else {
            return Ok(None);
        };
        use rusqlite::OptionalExtension;
        let row: Option<(Option<String>, Option<String>, Option<String>)> = store
            .conn()
            .query_row(
                "SELECT engine_session_id,launch_signature,tool_schema FROM sessions WHERE id=? AND user_closed=0",
                [crate::store::seq_of(old.as_str())],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((Some(engine_id), Some(signature), Some(schema))) = row else {
            return Ok(None);
        };
        let config = self.config.current();
        if definition(&self.dirs, &config, team, member)? != signature
            || serde_json::to_string(&provider.tools(new)?)? != schema
        {
            return Ok(None);
        }
        let (_, agent) = config.global.agent_for(config.team(team)?, member)?;
        let engine = config
            .global
            .engines
            .get(&agent.engine)
            .ok_or_else(|| Error::Config("引擎已删除".into()))?;
        if engine::build_adapter_in(engine, Some(&self.dirs))
            .capabilities()
            .await?
            .resume
        {
            Ok(Some(Resume {
                engine_session_id: engine_id,
                fork: false,
            }))
        } else {
            Ok(None)
        }
    }

    pub fn port_slot(&self, session: &SessionId) -> Result<u32> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session)
            .map(|e| e.slot)
            .ok_or_else(|| Error::NotFound("实例不存在".into()))
    }

    /// 仅结束 PID 与操作系统启动标识都匹配的残留进程,避免 PID 复用误杀。
    pub async fn cleanup_orphans(&self) -> Result<usize> {
        let Some(store) = self.store.get() else {
            return Ok(0);
        };
        let rows = store
            .conn()
            .prepare("SELECT pid,started_at FROM instances WHERE pid IS NOT NULL")?
            .query_map([], |r| {
                Ok((r.get::<_, u32>(0)?, r.get::<_, Option<String>>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut count = 0;
        for (pid, started) in rows {
            if pid <= 1 || pid > i32::MAX as u32 || pid == std::process::id() {
                continue;
            }
            if let Some(started) = started
                && process_identity(pid).await?.as_deref() == Some(&started)
            {
                // 内置和外置适配器都创建独立进程组。确认组长后才结束整组。
                unsafe {
                    if libc::getpgid(pid as i32) == pid as i32 {
                        crate::engine::process::kill_process_group(pid);
                    } else {
                        libc::kill(pid as i32, libc::SIGKILL);
                    }
                }
                count += 1;
            }
        }
        store.conn().execute("DELETE FROM instances", [])?;
        Ok(count)
    }
}

fn definition(
    dirs: &Dirs,
    config: &crate::config::Config,
    team: &TeamId,
    member: &str,
) -> Result<String> {
    let installed = crate::skills::read_manifest(
        &dirs.member_skills(team, &crate::ids::MemberId::from(member)),
    )?
    .map(|m| m.skills);
    let team = config.team(team)?;
    let (_, agent) = config.global.agent_for(team, member)?;
    use sha2::{Digest, Sha256};
    let member = team.member(member);
    let bindings = member.map(|m| {
        let paths = m
            .external_access(team)
            .into_iter()
            .map(|(name, access)| {
                let root = team.roots.get(&name).map(|r| (&r.path, r.max_access));
                (name, (access, root))
            })
            .collect::<BTreeMap<_, _>>();
        serde_json::json!({"add_dirs":paths,"env":m.cache_env,"allow_delegate":m.allow_delegate})
    });
    let servers = agent
        .mcp
        .iter()
        .map(|n| (n, config.global.mcp.get(n)))
        .collect::<BTreeMap<_, _>>();
    let definition = serde_json::json!({
        "engine":agent.engine,"adapter":config.global.engines.get(&agent.engine),"model":agent.model,"mode":agent.mode,"thinking":agent.thinking,
        "options":agent.options,"allow_tools":agent.allow_tools,"deny_tools":agent.deny_tools,"mcp":servers,"installed_skills":installed,
        "bindings":bindings,"prompt":agent.prompt_text,"rules":team.rules_text,"extra_rules":member.is_none().then_some(&team.superagent.extra_rules),
        "auth":config.global.auth,"isolate_native":config.global.memory.isolate_native
    });
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&definition)?)
    ))
}
#[cfg(target_os = "linux")]
async fn process_identity(pid: u32) -> Result<Option<String>> {
    let stat = match tokio::fs::read_to_string(format!("/proc/{pid}/stat")).await {
        Ok(stat) => stat,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let ticks = stat
        .rsplit_once(')')
        .and_then(|(_, fields)| fields.split_whitespace().nth(19))
        .and_then(|v| v.parse::<u64>().ok())
        .ok_or_else(|| Error::InvalidState("无法解析进程启动时间".into()))?;
    let boot = tokio::fs::read_to_string("/proc/sys/kernel/random/boot_id").await?;
    Ok(Some(format!("{}:{ticks}", boot.trim())))
}
#[cfg(not(target_os = "linux"))]
async fn process_identity(pid: u32) -> Result<Option<String>> {
    let output = tokio::process::Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "lstart="])
        .env("LC_ALL", "C")
        .kill_on_drop(true)
        .output()
        .await?;
    let token = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    Ok((output.status.success() && !token.is_empty()).then_some(token))
}
