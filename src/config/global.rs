//! 全局配置 `~/.config/banzi/config.toml`(方案 3.1)。字段名与文档逐一对应;
//! `deny_unknown_fields` 让写错的键在加载时报错,而不是被悄悄忽略。

use crate::error::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GlobalConfig {
    #[serde(default)]
    pub gateway: GatewayConfig,
    #[serde(default)]
    pub engines: BTreeMap<String, EngineConfig>,
    /// 可被 agent 定义引用的外部 MCP 服务。密钥只写环境变量名(R-TEAM-5)。
    #[serde(default)]
    pub mcp: BTreeMap<String, McpServerConfig>,
    /// agent 定义:独立于项目组、可复用(R-TEAM-8)。项目组的成员和 superagent 都引用它。
    #[serde(default)]
    pub agents: BTreeMap<String, AgentConfig>,
    /// 具名 Git 技能源。Skill 的身份是 `source/name`。
    #[serde(default)]
    pub skill_sources: BTreeMap<String, SkillSourceConfig>,
    /// 项目组没有自己指定时,superagent 位置用哪个 agent 定义。
    #[serde(default)]
    pub superagent: SuperagentDefaults,
    #[serde(default)]
    pub skills: SkillsConfig,
    #[serde(default)]
    pub auth: AuthConfig,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub policies: PoliciesConfig,
    #[serde(default)]
    pub breakers: BreakersConfig,
    #[serde(default)]
    pub recovery: RecoveryConfig,
    #[serde(default)]
    pub records: RecordsConfig,
    #[serde(default)]
    pub notify: NotifyConfig,
    #[serde(default)]
    pub memory: MemoryConfig,
}

impl GlobalConfig {
    /// 返回引用某个引擎的 agent 模型发现选项。相同选项只保留一次，未被 agent
    /// 引用时仍返回一个空选项，确保普通引擎的模型查询行为不变。
    pub fn model_discovery_options(
        &self,
        engine_name: &str,
    ) -> Vec<BTreeMap<String, serde_json::Value>> {
        let mut seen = BTreeSet::new();
        let mut result = Vec::new();
        for agent in self
            .agents
            .values()
            .filter(|agent| agent.engine == engine_name)
        {
            let Ok(key) = serde_json::to_string(&agent.options) else {
                continue;
            };
            if seen.insert(key) {
                result.push(agent.options.clone());
            }
        }
        if result.is_empty() {
            result.push(BTreeMap::new());
        }
        result
    }

    /// 全局层面的引用校验:agent 定义引用的引擎和 MCP 必须存在,默认的 superagent 必须存在。
    pub fn validate(&self) -> Result<()> {
        for (name, source) in &self.skill_sources {
            if name.is_empty()
                || !name.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
                })
            {
                return Err(Error::Config(format!("技能来源名称无效: {name}")));
            }
            if source.url.trim().is_empty() || source.branch.trim().is_empty() {
                return Err(Error::Config(format!("技能来源 {name} 缺少 url 或 branch")));
            }
            if source.root.is_empty() || source.root.starts_with('/') || source.root.contains("..")
            {
                return Err(Error::Config(format!("技能来源 {name} 的 root 无效")));
            }
        }
        let mut sources = std::collections::BTreeSet::new();
        for (id, block) in &self.memory.blocks {
            block.validate(id)?;
            if let (Some(url), Some(branch)) = (&block.url, &block.branch)
                && !sources.insert((url, branch))
            {
                return Err(Error::Config(format!(
                    "重复登记 Git 记忆源 {id}，请共享已有块"
                )));
            }
        }
        for id in self.memory.blocks.keys() {
            if id.is_empty()
                || id == "global"
                || !id.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')
                })
            {
                return Err(Error::Config(format!("自定义记忆块名称无效: {id}")));
            }
        }
        if let Some(url) = &self.gateway.public_url {
            GatewayConfig::connection_url(url).map_err(|e| Error::Config(e.to_string()))?;
        }
        for (name, agent) in &self.agents {
            if name == crate::ids::MemberId::SUPERAGENT {
                return Err(Error::Config(
                    "agent 定义不能叫 superagent:谁是 superagent 由它在项目组里的位置决定".into(),
                ));
            }
            if !self.engines.contains_key(&agent.engine) {
                return Err(Error::Config(format!(
                    "agent 定义 {name} 引用了不存在的引擎 {}",
                    agent.engine
                )));
            }
            for mcp in &agent.mcp {
                if !self.mcp.contains_key(mcp) {
                    return Err(Error::Config(format!(
                        "agent 定义 {name} 引用了不存在的 MCP 服务 {mcp}"
                    )));
                }
            }
        }
        if let Some(agent) = &self.superagent.agent
            && !self.agents.contains_key(agent)
        {
            return Err(Error::Config(format!(
                "[superagent] 引用了不存在的 agent 定义 {agent}"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GatewayConfig {
    /// App 的 WebSocket 监听地址;只监听本机,经 VPN 或 frp 访问(N-SEC-1)。
    #[serde(default = "default_listen")]
    pub listen: String,
    /// CLI、`banzi acp`、`banzi mcp` 用的本机 socket。
    #[serde(default = "default_socket")]
    pub socket: String,
    /// App 实际访问的 WebSocket 地址(VPN/frp);不改变本机监听地址。
    #[serde(default)]
    pub public_url: Option<String>,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            listen: default_listen(),
            socket: default_socket(),
            public_url: None,
        }
    }
}

impl GatewayConfig {
    /// 统一为 WebSocket URL,不允许把凭据或 fragment 藏在地址中。
    pub fn connection_url(value: &str) -> Result<reqwest::Url> {
        let mut url = reqwest::Url::parse(value).map_err(|_| {
            Error::InvalidParams("对外地址必须是完整的 ws/wss/http/https URL".into())
        })?;
        let scheme = match url.scheme() {
            "http" | "ws" => "ws",
            "https" | "wss" => "wss",
            _ => {
                return Err(Error::InvalidParams(
                    "对外地址只支持 ws/wss/http/https".into(),
                ));
            }
        };
        if url.host_str().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::InvalidParams(
                "对外地址必须有主机名且不能包含用户名、密码或 fragment".into(),
            ));
        }
        url.set_scheme(scheme)
            .map_err(|_| Error::InvalidParams("无法规范化对外地址".into()))?;
        Ok(url)
    }
}

fn default_listen() -> String {
    "127.0.0.1:8765".into()
}
fn default_socket() -> String {
    "~/.local/state/banzi/control.sock".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
pub enum AdapterKind {
    /// Claude Code 官方 headless 模式(R-ENG-2)。
    #[serde(rename = "claude-headless")]
    ClaudeHeadless,
    /// Codex 官方 app-server(R-ENG-3,阶段 2b)。
    #[serde(rename = "codex-app-server")]
    CodexAppServer,
    /// Antigravity CLI (`agy`) 官方 headless stream-json 模式(R-ENG-15)。
    #[serde(rename = "agy-headless")]
    AgyHeadless,
    /// 随 banzi 打包的 Pi SDK，通过本程序的 pi 子命令启动。
    #[serde(rename = "pi")]
    Pi,
    /// 外置适配器:启动一个说 banzi 适配器协议的程序(R-ENG-8;`docs/adapter/protocol.md`)。
    /// 自研 agent 和各种边车用它。
    #[serde(rename = "external")]
    External,
    /// 测试和 App fake 环境(R-ENG-4)。
    #[serde(rename = "fake")]
    Fake,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct EngineConfig {
    pub adapter: AdapterKind,
    pub command: Option<String>,
    /// 外置适配器的启动参数。内置 Pi 也可通过此项指定 `--no-permissions`。
    #[serde(default)]
    pub args: Vec<String>,
    /// 固定版本,如 `2.1.x`;适配器启动时自检(R-ENG-5)。
    pub version: Option<String>,
    /// fake 适配器的脚本文件(相对配置目录)。
    pub script: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct McpServerConfig {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    /// 传给 MCP 进程的环境变量:键是变量名,值是 daemon 环境里的变量名(不是密钥本身)。
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// agent 定义(`[agents.<名>]`):一个可以独立描述、到处复用的 agent ——
/// 用哪个引擎(经适配器封装)、什么模型、什么 system prompt、带哪些技能。
///
/// 它不含任何项目相关的东西(外部目录权限、命令工具),那些在项目组的成员条目里。
/// 同一个定义可以被多个项目组、同一项目组的多个成员引用,也可以放在 superagent 的位置上:
/// **superagent 和成员用的是同一种定义**,差别由位置决定(系统按位置发编排工具、禁写),
/// 不由定义里的任何字段决定。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    pub engine: String,
    /// 职责说明的默认值;成员条目可以写自己的。superagent 靠它选人。
    pub description: Option<String>,
    pub model: Option<String>,
    /// 引擎的权限模式,原样传给适配器(Claude Code:`acceptEdits` 等;Codex:`read-only` 等)。
    pub mode: Option<String>,
    /// 思考深度,原样传给适配器(Claude Code:`--effort` 的取值;Codex:推理强度;
    /// pi:thinking level)。取值由引擎决定,banzi 不解释。
    pub thinking: Option<String>,
    /// 其余引擎特有的配置,键值原样传给适配器。认识哪些键由各适配器决定;
    /// 外置适配器把它整个放进 `session/start`。
    #[serde(default)]
    pub options: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub mcp: Vec<String>,
    /// system prompt 文件,相对配置目录。
    pub prompt_file: Option<String>,
    #[serde(skip)]
    pub prompt_text: Option<String>,
    /// 引擎自带工具的白名单 / 黑名单,名字是引擎自己的工具名。
    /// superagent 的禁写不靠这里:系统按位置加(`SessionSpec::deny_actions`)。
    #[serde(default)]
    pub allow_tools: Vec<String>,
    #[serde(default)]
    pub deny_tools: Vec<String>,
}

impl AgentConfig {
    pub fn system_prompt(&self, instructions: &str) -> Option<String> {
        let text = match &self.prompt_text {
            Some(role) => format!("{role}\n\n{instructions}"),
            None => instructions.to_owned(),
        };
        (!text.trim().is_empty()).then_some(text)
    }
}

/// 全局 `[superagent]`:只有一项,默认的 agent 定义。
#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuperagentDefaults {
    pub agent: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsConfig {
    /// 兼容旧配置的字段仅用于反序列化，不再作为运行时来源。
    #[serde(default = "default_skit")]
    pub skit: String,
    #[serde(default = "default_skit_cache")]
    pub cache: String,
    #[serde(default = "default_skill_file_limit")]
    pub max_file_bytes: u64,
    #[serde(default = "default_skill_bundle_limit")]
    pub max_bundle_bytes: u64,
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
            skit: default_skit(),
            cache: default_skit_cache(),
            max_file_bytes: default_skill_file_limit(),
            max_bundle_bytes: default_skill_bundle_limit(),
        }
    }
}

/// 具名 Git 技能源登记。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillSourceConfig {
    pub url: String,
    #[serde(default = "default_skill_branch")]
    pub branch: String,
    #[serde(default = "default_skill_root")]
    pub root: String,
}

fn default_skill_branch() -> String {
    "main".into()
}
fn default_skill_root() -> String {
    "skills".into()
}
fn default_skill_file_limit() -> u64 {
    4 * 1024 * 1024
}
fn default_skill_bundle_limit() -> u64 {
    16 * 1024 * 1024
}

fn default_skit() -> String {
    "skit".into()
}
fn default_skit_cache() -> String {
    "~/.cache/skit".into()
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    #[serde(default = "default_claude_home")]
    pub claude_home: String,
    #[serde(default = "default_codex_home")]
    pub codex_home: String,
}

impl Default for AuthConfig {
    fn default() -> Self {
        Self {
            claude_home: default_claude_home(),
            codex_home: default_codex_home(),
        }
    }
}

fn default_claude_home() -> String {
    "~/.claude".into()
}
fn default_codex_home() -> String {
    "~/.codex".into()
}

/// 分派轮次上限默认 50，等待和执行时长仅供用户查看。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct LimitsConfig {
    pub idle_timeout_minutes: u32,
    pub max_turns: u32,
    pub max_cards: u32,
    pub hint_dispatch: bool,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            idle_timeout_minutes: 30,
            max_turns: 50,
            max_cards: 20,
            hint_dispatch: false,
        }
    }
}

/// 会话工作区的默认授权策略(方案 4.7;R-AUTH-2)。类别名的含义见 `orchestrator::policy`。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct PoliciesConfig {
    pub worktree: PolicyConfig,
    pub read: PolicyConfig,
    pub direct: PolicyConfig,
}

impl Default for PoliciesConfig {
    fn default() -> Self {
        let strings = |items: &[&str]| items.iter().map(|item| item.to_string()).collect();
        Self {
            worktree: PolicyConfig {
                allow: strings(&["read", "search", "edit", "registered_commands"]),
                ask: strings(&["git push", "network_write", "delete_outside_workdir"]),
            },
            read: PolicyConfig {
                allow: strings(&["read", "search"]),
                ask: Vec::new(),
            },
            direct: PolicyConfig {
                allow: strings(&["read", "search", "edit"]),
                ask: Vec::new(),
            },
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    #[serde(default)]
    pub allow: Vec<String>,
    /// 明确交给我的类别;不在 allow 里的一律交给我,这里只是写明意图。
    #[serde(default)]
    pub ask: Vec<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BreakerWindow {
    pub count: u32,
    pub window_minutes: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct BreakersConfig {
    pub member_crash: BreakerWindow,
    pub tool_failures: BreakerWindow,
}

impl Default for BreakersConfig {
    fn default() -> Self {
        Self {
            member_crash: BreakerWindow {
                count: 3,
                window_minutes: 10,
            },
            tool_failures: BreakerWindow {
                count: 3,
                window_minutes: 30,
            },
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RecoveryConfig {
    /// 旧配置仍可读取，启动时一律等待用户确认。
    #[serde(default)]
    pub auto_resume: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct RecordsConfig {
    pub raw_retention_days: u32,
}

impl Default for RecordsConfig {
    fn default() -> Self {
        Self {
            raw_retention_days: 90,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NotifyConfig {
    pub ntfy_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct MemoryConfig {
    /// 用独立配置目录隔离 agent 自带记忆(R-MEM-5)。
    pub isolate_native: bool,
    pub blocks: BTreeMap<String, MemoryBlock>,
}

#[derive(Clone, Default, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryBlock {
    pub source: Option<String>,
    pub url: Option<String>,
    pub branch: Option<String>,
    pub access: Option<String>,
    pub curator: Option<String>,
    pub review_hours: Option<u32>,
    pub authority: Option<String>,
    #[serde(default)]
    pub sync_fields: Vec<String>,
    #[serde(default)]
    pub description: String,
    pub path: Option<String>,
    pub inject: Option<String>,
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            isolate_native: true,
            blocks: BTreeMap::new(),
        }
    }
}

impl MemoryBlock {
    pub fn is_git(&self) -> bool {
        self.source.as_deref() == Some("git")
    }
    pub fn writable(&self) -> bool {
        self.is_git() && self.access.as_deref() == Some("propose")
    }
    pub fn validate(&self, id: &str) -> Result<()> {
        let bad = |reason: &str| Error::Config(format!("记忆块 {id}: {reason}"));
        if !matches!(self.inject.as_deref(), None | Some("index" | "search_only"))
            || !matches!(self.access.as_deref(), None | Some("read_only" | "propose"))
        {
            return Err(bad("inject 或 access 无效"));
        }
        if self.is_git() {
            let url = self.url.as_deref().unwrap_or_default();
            let branch = self.branch.as_deref().unwrap_or_default();
            if self.path.is_some()
                || url.trim().is_empty()
                || url.starts_with('-')
                || url.contains("::")
                || url.chars().any(char::is_control)
                || !(url.starts_with('/')
                    || url.starts_with("ssh://")
                    || url.starts_with("https://")
                    || url.starts_with("file:///")
                    || url.starts_with("git@"))
                || url
                    .strip_prefix("https://")
                    .is_some_and(|s| s.split('/').next().is_some_and(|host| host.contains('@')))
                || url
                    .strip_prefix("ssh://")
                    .and_then(|s| s.split('/').next())
                    .and_then(|s| s.split_once('@'))
                    .is_some_and(|(user, _)| user.contains(':'))
                || url.contains(['?', '#'])
            {
                return Err(bad(
                    "请填写不含凭据的 Git URL 或绝对路径，不能同时填写 path",
                ));
            }
            if branch.is_empty()
                || branch.starts_with('-')
                || branch == "HEAD"
                || branch.contains("..")
                || branch.contains("@{")
                || branch.contains([' ', ':', '~', '^', '?', '*', '[', '\\'])
                || branch.chars().any(char::is_control)
                || branch.split('/').any(|p| {
                    p.is_empty() || p.starts_with('.') || p.ends_with(".lock") || p.ends_with('.')
                })
            {
                return Err(bad("Git 分支名无效"));
            }
        } else if !matches!(self.source.as_deref(), None | Some("directory"))
            || self.url.is_some()
            || self.branch.is_some()
            || self.access.as_deref() == Some("propose")
        {
            return Err(bad("目录只允许只读访问，Git 来源请填写 source = git"));
        }
        if self.review_hours == Some(0)
            || (!self.writable() && (self.review_hours.is_some() || !self.sync_fields.is_empty()))
        {
            return Err(bad("定期复核和字段同步需要可写块和正数间隔"));
        }
        if self
            .authority
            .as_deref()
            .is_some_and(|s| !std::path::Path::new(s).is_absolute())
            || (!self.sync_fields.is_empty() && self.authority.is_none())
            || self
                .sync_fields
                .iter()
                .any(|s| !matches!(s.as_str(), "status" | "fix_version"))
        {
            return Err(bad("同步须指定权威数据目录和 status 或 fix_version 字段"));
        }
        Ok(())
    }
}
