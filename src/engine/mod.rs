//! 引擎适配器:banzi 与 agent 之间唯一的边界(方案 2.1;R-ENG-1…10)。
//!
//! 上游(host、orchestrator、router、records)只用本文件里的 trait 和 `event` 里的类型;
//! 各引擎的子模块是私有的,它们的类型不外泄。
//!
//! # 对 agent 的控制全部直连(R-ENG-9)
//!
//! banzi 对 agent 做的每一件事 —— 发 prompt、取消、换模型、换模式、回答权限请求、回答提问 ——
//! 都走适配器与引擎之间的那一条官方通道(stdin/stdout、app-server 的 JSON-RPC、HTTP…),
//! **不经 MCP 转发**。agent 发来的权限请求和提问也从同一条通道上来,变成
//! [`EngineEvent::Permission`] / [`EngineEvent::Question`],回答写回 `responder`。
//!
//! agent 调 banzi 的工具(编排、上报、命令工具)同样由适配器负责送达([`ToolDelivery`]):
//! 能内带就内带([`EngineEvent::ToolCall`]),做不到的引擎才用 `banzi mcp` 转接程序。
//! 两条路在 `tools::ToolService` 汇合,上游只有一份工具实现。
//!
//! # 进程模型
//!
//! 一个 [`EngineSession`] 对应一个 agent 进程里的一个会话。Claude Code headless 本来就是
//! 一个进程一个会话;Codex app-server、opencode server 一个进程能开多个会话,但 banzi 只用一个
//! (每个成员实例一个进程,方向第 6 节第 6 条)。
//!
//! # 新增引擎
//!
//! 计划接入的引擎和各自的官方接口(都要先实测,结论回填方案第 13 节):
//!
//! | 引擎 | 接口 | 权限请求 | banzi 工具 | 阶段 |
//! |---|---|---|---|---|
//! | Claude Code | headless stream-json + 控制消息 | `can_use_tool` 控制请求 | 待实测 | 顺延 |
//! | Codex | app-server(JSON-RPC over stdio) | 审批请求 | 内带 dynamicTools(已实测) | 1 |
//! | pi | RPC 模式(stdin/stdout JSON 行) | 引擎本身没有,不做 | 待实测(扩展注册工具) | 后 |
//! | opencode | `opencode serve`(HTTP + SSE) | 服务端事件 + HTTP 回应 | 待实测(MCP 配置,转接) | 后 |
//! | 自研 agent | 直接实现适配器协议(`external`) | 协议自带 | 内带 | 后 |
//!
//! 每种引擎按实际情况定:引擎没有的能力就在 [`Capabilities`] 里填否,**不为它补做**
//! (例如没有权限控制的引擎,不开发任何权限相关的功能),差异都由适配器盖住。
//!
//! 两种写法:内置(本目录下的 Rust 模块)和外置([`external`]:一个说 banzi 适配器协议的
//! 独立程序,协议见 `docs/adapter/protocol.md`)。自研 agent 和各种边车走外置。
//!
//! 内置适配器的步骤:
//! 1. 新增一个私有子模块,实现 [`EngineAdapter`] / [`EngineSession`];引擎的类型不出模块。
//! 2. 如实填写 [`Capabilities`]。上游只按能力降级,**不按引擎名分支**。
//! 3. `config::AdapterKind` 加一个取值,在 [`build_adapter`] 里登记。
//! 4. 翻译规则写成纯函数,用录制的真实输出做契约测试(`tests/fixtures/<引擎>/<版本>/`)。
//! 5. 方案第 13 节加一列实测项。
//!
//! 除此之外不需要改任何上游模块;如果发现要改,说明统一模型缺东西,先补模型。

mod agy;
mod claude;
mod codex;
pub mod external;
pub use external::ADAPTER_PROTOCOL_VERSION;
pub mod fake;
mod log;
pub mod mcp_frame;
pub(crate) mod pi_runtime;
pub(crate) mod process;

use crate::config::{AdapterKind, EngineConfig, GlobalConfig};
use crate::error::Result;
use crate::event::{EngineEvent, Prompt, Settings};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::mpsc;

/// banzi 工具在 agent 那边的服务名(Claude Code 里工具全名是 `mcp__banzi__<工具>`)。
pub const MCP_SERVER_NAME: &str = "banzi";

/// 启动一个会话所需的全部参数(方案 2.1 的“启动会话”一行)。
/// 由 `host` 按角色配置、位置和分派组装;适配器负责翻译成各引擎的官方参数。
#[derive(Debug, Clone, Default)]
pub struct SessionSpec {
    pub cwd: PathBuf,
    /// 附加目录包括任务共享目录、公共资料和角色获准的外部目录。原生技能单独使用 `skills`。
    pub add_dirs: Vec<AddDir>,
    /// 追加的系统提示词:角色说明、项目组规则(长期规则双保险,方案 6.1)。
    pub system_prompt: Option<String>,
    pub allow_tools: Vec<String>,
    pub deny_tools: Vec<String>,
    /// 按动作禁用引擎自带的工具。由位置决定，superagent 位置上的会话
    /// 禁改文件、禁执行命令、禁起子 agent,只能通过编排工具做事。适配器把它映射成引擎
    /// 自己的工具名;禁不掉的引擎靠权限请求那一层拒绝(`orchestrator::authorize`)。
    pub deny_actions: Vec<ActionKind>,
    /// 引擎的权限模式,原样来自角色配置的 `mode`。
    pub permission_mode: Option<String>,
    /// 外部的 stdio MCP 服务:角色配置引用的服务。
    /// banzi 自己的工具不在这里,见 `banzi_tools`。
    pub mcp_servers: BTreeMap<String, McpServerSpec>,
    /// banzi 提供给这个会话的工具,由适配器按 [`Capabilities::banzi_tools`] 的方式送达。
    pub banzi_tools: BanziTools,
    /// 这个会话能用的技能,由适配器按引擎的方式送达(R-SKILL-6)。
    pub skills: SkillsSpec,
    pub model: Option<String>,
    /// 思考深度,原样来自角色配置的 `thinking`。
    pub thinking: Option<String>,
    /// 其余引擎特有的配置,原样来自角色配置的 `options`。
    pub options: BTreeMap<String, serde_json::Value>,
    /// 分派的轮次上限(R-LIM-3)。引擎自己的 `--max-turns` 只是第二道保险,
    /// 权威计数在 `orchestrator::limits`。
    pub max_turns: Option<u32>,
    /// 成员运行目录,作为 `CLAUDE_CONFIG_DIR` / `CODEX_HOME`。
    pub home: PathBuf,
    /// 进程级环境变量:`BANZI_*`、`cache_env`(方案第 2 节)。
    pub env: BTreeMap<String, String>,
    pub resume: Option<Resume>,
    /// agent 进程的标准错误输出写到这里(R-REC-5)。
    pub stderr_log: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct AddDir {
    pub path: PathBuf,
    pub writable: bool,
}

#[derive(Debug, Clone)]
pub struct McpServerSpec {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// 可以按位置禁用的动作种类,和 `event::ToolAction` 是同一套词汇(适配器两个方向都要映射:
/// 权限请求里“工具名 → 动作”,这里“动作 → 要禁用的工具名”)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    /// 读取、搜索文件或检索网络资料。
    Read,
    /// 新建、修改、删除文件。
    Edit,
    /// 执行命令。
    Execute,
    /// 起子 agent(Claude Code 的 Task)。分派只能经 banzi 的编排工具。
    Delegate,
}

/// 引擎原生加载的私有技能目录，每项都含 SKILL.md。
#[derive(Debug, Clone, Default)]
pub struct SkillsSpec {
    pub dirs: Vec<PathBuf>,
}

/// 一个 banzi 工具的定义:名字、给模型看的说明、参数的 JSON Schema。
/// 内容由 `tools::catalog` 按会话角色生成;适配器只负责把它登记给引擎。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub input_schema: serde_json::Value,
}

/// banzi 给一个会话的工具。
#[derive(Debug, Clone, Default)]
pub struct BanziTools {
    /// 会话启动时可见的工具;之后的变化经 [`EngineSession::set_tools`]。
    pub tools: Vec<ToolSpec>,
    /// 只有 [`ToolDelivery::Relay`] 的引擎才有:`banzi mcp --session … --token …`,
    /// 适配器把它写进引擎的 MCP 配置。内带投递的引擎为 None,不启动转接进程。
    pub relay: Option<McpServerSpec>,
}

/// banzi 工具怎么送到 agent 手里。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolDelivery {
    /// 走适配器自己的通道:工具表登记给引擎,调用以 [`EngineEvent::ToolCall`] 上来。
    /// 调用方身份由通道本身确定,不需要会话凭据。
    InBand,
    /// 引擎只接受外部 MCP 服务:由引擎启动 `banzi mcp` 转接程序,调用经本机 socket 到 daemon。
    Relay,
    /// 引擎没有办法接收外部工具。这种引擎只能做直接对话,不能当 superagent 或成员。
    None,
}

/// 适配器的能力声明(R-ENG-10)。上游按它降级:不支持的操作在调用前就拒绝并说明原因,
/// `teams check` 按它报告角色配置用不了的功能。不要在上游写 `if 引擎 == …`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// 执行工具前会发权限请求([`EngineEvent::Permission`])。为假时授权策略(方案 4.7)
    /// 对这种引擎不起作用,约束只能靠工具白名单、工作目录和沙箱;banzi 不为它另做权限功能。
    pub permission_requests: bool,
    /// 会发提问([`EngineEvent::Question`])。
    pub questions: bool,
    /// 能取消进行中的一轮而不结束进程。为假时取消 = 结束进程后 resume。
    pub cancel: bool,
    /// 会话中途能换模型;为假时只在启动时生效。
    pub set_model: bool,
    /// 会话中途能换权限模式。
    pub set_mode: bool,
    /// 会话中途能换思考深度;为假时只在启动时生效。
    pub set_thinking: bool,
    /// 进程结束后能按引擎会话 ID 接着工作(R-TASK-5 的续接、重启后恢复依赖它)。
    pub resume: bool,
    pub fork: bool,
    /// 能挂角色配置引用的外部 MCP 服务。
    pub external_mcp: bool,
    /// 能从目录原生加载技能([`SkillsSpec::dirs`])。
    #[serde(default)]
    pub native_skills: bool,
    pub banzi_tools: ToolDelivery,
    /// [`EngineSession::set_tools`] 在会话中途生效;为假时工具表变化要重启实例(resume)。
    pub live_tool_update: bool,
    /// 轮次结束时报告费用(R-LIM-5);为假时不统计该引擎的费用。
    pub reports_cost: bool,
    /// 能枚举当前可用模型([`EngineAdapter::list_models`] / 外置协议 `models/list`)。
    #[serde(default)]
    pub list_models: bool,
}

/// 适配器返回的可用模型元数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// None 表示目录未知，Some([]) 表示明确不支持推理级别。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking_levels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
}

/// 枚举可用模型时的上下文参数。
#[derive(Debug, Clone, Default)]
pub struct ModelQuery {
    /// 可选凭据目录(如 Codex 的 `auth.codex_home`、Pi 的 `options.auth_home`)。
    pub auth_home: Option<PathBuf>,
    /// 适配器特有的模型发现选项。外置适配器只接收已保存配置中的值。
    pub options: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone)]
pub struct Resume {
    /// 引擎自己的会话 ID(来自 [`EngineEvent::EngineSessionId`])。
    pub engine_session_id: String,
    pub fork: bool,
}

/// 生成成员运行目录所需的信息(方案 6.1“进程级”一行)。每种引擎一个生成器。
#[derive(Debug, Clone, Default)]
pub struct HomeSpec {
    pub home: PathBuf,
    /// 登录目录(`[auth] claude_home` / `codex_home`),其中的凭据文件以符号链接放入运行目录。
    pub auth_home: PathBuf,
    /// 隔离 agent 自带记忆(R-MEM-5)。
    pub isolate_native_memory: bool,
    /// native 模式下要链接进原生技能目录的技能(方案 6.3)。
    pub skill_dirs: Vec<PathBuf>,
}

/// 能力自检的结果(R-ENG-5)。不满足时该引擎标红,不影响其他引擎。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EngineHealth {
    pub ok: bool,
    /// 实际安装的版本。
    pub version: Option<String>,
    /// 不满足的原因,逐条。
    pub problems: Vec<String>,
}

#[async_trait]
pub trait EngineAdapter: Send + Sync {
    fn kind(&self) -> AdapterKind;

    /// 这种引擎(在配置固定的版本上)能做什么。内置适配器直接返回常量;外置适配器的能力
    /// 来自握手,第一次调用时探测(启动程序、`initialize`、`shutdown`)并缓存。
    async fn capabilities(&self) -> Result<Capabilities> {
        self.declared_capabilities()
            .ok_or_else(|| crate::Error::Config("引擎尚未确认能力".into()))
    }

    /// 只返回适配器的静态声明，预览绝不触发外置进程或引擎自检。
    fn declared_capabilities(&self) -> Option<Capabilities> {
        None
    }

    /// 检查版本和关键参数是否被接受。daemon 启动和 `teams check` 时调用。
    async fn self_check(&self) -> EngineHealth;

    /// 枚举当前可用的模型列表。不支持的适配器返回空列表。
    async fn list_models(&self, _query: &ModelQuery) -> Result<Vec<ModelInfo>> {
        Ok(Vec::new())
    }

    /// 生成 / 更新成员运行目录:设置、hooks、凭据链接、原生记忆隔离、原生技能链接。
    /// 幂等;成员空闲重启前调用。
    fn prepare_home(&self, spec: &HomeSpec) -> Result<()>;

    /// 启动进程并建立会话。事件通过 `events` 送出,直到 [`EngineEvent::Exited`]。
    /// 适配器在这里起读循环:翻译输出、接住权限请求 / 提问 / 工具调用并等各自的 `responder`。
    /// Linux 上要给子进程设 `PR_SET_PDEATHSIG`(方案第 9 节)。
    async fn start(
        &self,
        spec: SessionSpec,
        events: mpsc::UnboundedSender<EngineEvent>,
    ) -> Result<Box<dyn EngineSession>>;
}

/// 一个活着的会话。轮次进展走事件通道，设置校正值随对应请求返回。
///
/// 这里的每个方法都直接写引擎的官方通道(R-ENG-9)。权限请求和提问的回答不在这里:
/// 它们经事件里的 `responder` 回到适配器的读循环,由适配器写回引擎。
#[async_trait]
pub trait EngineSession: Send {
    /// 进程号,用于重启后清理残留。
    fn pid(&self) -> Option<u32>;
    /// 当前实例会话期可选的权限模式。未声明时客户端只读展示，空列表表示不可切换。
    fn permission_modes(&self) -> Option<Vec<String>> {
        None
    }
    /// 启动应答中引擎校正的设置。与会话代次一起登记，不改变用户保存的覆盖值。
    fn initial_settings(&self) -> Settings {
        Settings::default()
    }
    /// 引擎实际启用的权限模式及收紧原因。
    fn effective_mode(&self) -> Option<(String, Option<String>)> {
        None
    }
    /// 开始一轮。调用方(router)保证上一轮已经结束。
    async fn prompt(&mut self, prompt: Prompt) -> Result<()>;
    /// 取消当前这一轮;之后仍会收到 `TurnEnded { stop_reason: Cancelled }`。
    async fn cancel(&mut self) -> Result<()>;
    /// 设置成功时返回引擎的校正值，包括连带变化的字段；空设置表示按请求生效。
    async fn set_model(&mut self, model: &str) -> Result<Settings>;
    async fn set_mode(&mut self, mode: &str) -> Result<Settings>;
    async fn set_thinking(&mut self, level: &str) -> Result<Settings>;
    /// 更新 banzi 工具表(审查类分派多一个 `diff`)。
    /// 内带投递的适配器换掉自己手里的表并通知引擎重新列出;转接投递的工具表由 daemon
    /// 按会话现算,适配器只需通知引擎(做不到就什么都不做)。
    async fn set_tools(&mut self, tools: Vec<ToolSpec>) -> Result<()>;
    /// 结束进程(先礼后兵:关 stdin,超时后 kill)。
    async fn shutdown(&mut self) -> Result<()>;
}

pub type Adapters = BTreeMap<String, Arc<dyn EngineAdapter>>;

/// 按 `[engines.*]` 构造适配器。键是配置里的引擎名(角色配置的 `engine` 引用它)。
pub fn build_adapters(global: &GlobalConfig) -> Adapters {
    build_adapters_in(global, None)
}

pub(crate) fn build_adapters_in(
    global: &GlobalConfig,
    dirs: Option<&crate::paths::Dirs>,
) -> Adapters {
    global
        .engines
        .iter()
        .map(|(name, config)| (name.clone(), build_adapter_in(config, dirs)))
        .collect()
}

pub fn build_adapter(config: &EngineConfig) -> Arc<dyn EngineAdapter> {
    build_adapter_in(config, None)
}

pub(crate) fn build_adapter_in(
    config: &EngineConfig,
    dirs: Option<&crate::paths::Dirs>,
) -> Arc<dyn EngineAdapter> {
    match config.adapter {
        AdapterKind::AgyHeadless => Arc::new(agy::AgyHeadless::new(config)),
        AdapterKind::ClaudeHeadless => Arc::new(claude::ClaudeHeadless::new(config)),
        AdapterKind::CodexAppServer => Arc::new(codex::CodexAppServer::new(config)),
        AdapterKind::External | AdapterKind::Pi => Arc::new(external::External::new(config, dirs)),
        AdapterKind::Fake => Arc::new(fake::FakeAdapter::new(config)),
    }
}

/// 将实例的原生搜索路径指向本次启动固定的技能副本，清理上一版本的链接。
fn link_private_skills(root: &std::path::Path, dirs: &[PathBuf]) -> Result<()> {
    std::fs::create_dir_all(root)?;
    let expected = dirs
        .iter()
        .map(|path| {
            let name = path
                .file_name()
                .ok_or_else(|| crate::Error::Config("技能目录缺少名称".into()))?;
            Ok((name, path))
        })
        .collect::<Result<std::collections::BTreeMap<_, _>>>()?;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_symlink()
            && expected
                .get(entry.file_name().as_os_str())
                .is_none_or(|target| {
                    std::fs::read_link(entry.path()).ok().as_ref() != Some(*target)
                })
        {
            std::fs::remove_file(entry.path())?;
        }
    }
    for (name, target) in expected {
        let link = root.join(name);
        if link.is_symlink() {
            continue;
        }
        std::os::unix::fs::symlink(target, link)?;
    }
    Ok(())
}

/// 引擎特有的登录目录选择留在适配器边界内。
pub fn prepare_runtime_home(
    adapter: &dyn EngineAdapter,
    global: &GlobalConfig,
    spec: &SessionSpec,
) -> Result<()> {
    let auth = auth_home(adapter, global);
    adapter.prepare_home(&HomeSpec {
        home: spec.home.clone(),
        auth_home: auth,
        isolate_native_memory: global.memory.isolate_native,
        skill_dirs: spec.skills.dirs.clone(),
    })
}

pub fn auth_home(adapter: &dyn EngineAdapter, global: &GlobalConfig) -> PathBuf {
    match adapter.kind() {
        AdapterKind::CodexAppServer => crate::paths::expand_tilde(&global.auth.codex_home),
        AdapterKind::ClaudeHeadless => crate::paths::expand_tilde(&global.auth.claude_home),
        _ => PathBuf::new(),
    }
}

/// 解析项目角色的凭据目录。
///
/// 适配器特有的 `options` 只在适配器边界解释。Pi 的模型目录和凭据可以
/// 通过 `options.auth_home` 独立于全局配置指定，因此会话模型查询和实际
/// 会话启动必须使用同一来源。
pub fn auth_home_for_role(
    adapter: &dyn EngineAdapter,
    global: &GlobalConfig,
    agent: &crate::config::RoleConfig,
) -> PathBuf {
    if adapter.kind() == AdapterKind::Pi
        && let Some(path) = agent
            .options
            .get("auth_home")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return crate::paths::expand_tilde(path);
    }
    auth_home(adapter, global)
}

/// 在线和离线编辑器都只允许选择磁盘已校验的引擎和单个角色。
pub async fn saved_models(
    dirs: crate::paths::Dirs,
    engine_name: String,
    team: Option<crate::ids::TeamId>,
    member: Option<crate::ids::MemberId>,
) -> Result<serde_json::Value> {
    use crate::Error;
    if engine_name.trim().is_empty() || team.is_some() != member.is_some() {
        return Err(Error::InvalidParams(
            "需要 engine_name，team 和 member 必须同时提供".into(),
        ));
    }
    let (adapter, query) = tokio::task::spawn_blocking(move || {
        let _guard = crate::config::editor::lock(&dirs)?;
        let saved = crate::config::Config::load(&dirs, true)?;
        let config = saved
            .global
            .engines
            .get(&engine_name)
            .ok_or_else(|| Error::NotFound(format!("引擎 {engine_name}")))?;
        let adapter = build_adapter_in(config, Some(&dirs));
        let (auth, options) = match (team, member) {
            (Some(team), Some(member)) => {
                let role = saved.team(&team)?.role(member.as_str())?;
                if role.engine != engine_name {
                    return Err(Error::InvalidParams("所选引擎与已保存角色不符".into()));
                }
                (
                    auth_home_for_role(adapter.as_ref(), &saved.global, role),
                    role.options.clone(),
                )
            }
            _ => (auth_home(adapter.as_ref(), &saved.global), BTreeMap::new()),
        };
        Ok::<_, Error>((
            adapter,
            ModelQuery {
                auth_home: (!auth.as_os_str().is_empty()).then_some(auth),
                options,
            },
        ))
    })
    .await
    .map_err(anyhow::Error::from)??;
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        let supported = adapter.capabilities().await?.list_models;
        let models = if supported {
            adapter.list_models(&query).await?
        } else {
            vec![]
        };
        Ok(serde_json::json!({"supported":supported, "models":models}))
    })
    .await
    .map_err(|_| Error::InvalidState("模型查询超时".into()))?
}
