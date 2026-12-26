//! 全局配置 `~/.config/banzi/config.toml`(方案 3.1)。字段名与文档逐一对应;
//! `deny_unknown_fields` 让写错的键在加载时报错,而不是被悄悄忽略。

use crate::error::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GlobalConfig {
    #[serde(default)]
    pub gateway: GatewayConfig,
    #[serde(default)]
    pub engines: BTreeMap<String, EngineConfig>,
    /// 可被普通角色引用的外部 MCP 服务。密钥只写环境变量名(R-TEAM-5)。
    #[serde(default)]
    pub mcp: BTreeMap<String, McpServerConfig>,
    /// 具名 Git 技能源。Skill 的身份是 `source/name`。
    #[serde(default)]
    pub skill_sources: BTreeMap<String, SkillSourceConfig>,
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
    pub fn validate(&self) -> Result<()> {
        if self.limits.max_turns == 0 || self.limits.max_cards == 0 {
            return Err(Error::Config("max_turns 和 max_cards 必须大于零".into()));
        }
        for (name, source) in &self.skill_sources {
            if !super::valid_skill_source(name) {
                return Err(Error::Config(format!(
                    "技能来源名称无效: {name}，仅允许小写字母、数字、下划线和短横线，不能以短横线开头"
                )));
            }
            if !super::sources::valid_git_url(&source.url) || !valid_branch(&source.branch) {
                return Err(Error::Config(format!(
                    "技能来源 {name} 的 Git 地址或分支无效"
                )));
            }
            if source.root.contains('\\')
                || source.root.chars().any(char::is_control)
                || source.root != "."
                    && source
                        .root
                        .split('/')
                        .any(|p| p.is_empty() || p.starts_with('.'))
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
        if self.mcp.contains_key("banzi") {
            return Err(Error::Config("banzi 是内部工具转接服务的保留名".into()));
        }
        if self.skills.max_file_bytes == 0 || self.skills.max_bundle_bytes == 0 {
            return Err(Error::Config("技能文件及整包上限须大于零".into()));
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

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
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

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SkillsConfig {
    #[serde(default = "default_skill_file_limit")]
    pub max_file_bytes: u64,
    #[serde(default = "default_skill_bundle_limit")]
    pub max_bundle_bytes: u64,
}

impl Default for SkillsConfig {
    fn default() -> Self {
        Self {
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
    /// 加载时核对的本地仓库根、Git 管理目录与共享目录，不写入用户配置。
    #[serde(skip)]
    pub(crate) resolved_sources: Vec<std::path::PathBuf>,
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
    pub match_version: Option<String>,
    pub authority: Option<String>,
    #[serde(skip)]
    pub resolved_sources: Vec<std::path::PathBuf>,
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
            if self.path.is_some() || !super::sources::valid_git_url(url) {
                return Err(bad(
                    "请填写不含凭据的 Git URL 或绝对路径，不能同时填写 path",
                ));
            }
            if !valid_branch(branch) {
                return Err(bad("Git 分支名无效"));
            }
        } else if !matches!(self.source.as_deref(), None | Some("directory"))
            || self.url.is_some()
            || self.branch.is_some()
            || self.access.as_deref() == Some("propose")
        {
            return Err(bad("目录只允许只读访问，Git 来源请填写 source = git"));
        }
        if self
            .authority
            .as_deref()
            .is_some_and(|s| !std::path::Path::new(s).is_absolute())
        {
            return Err(bad("快照根目录须为绝对路径"));
        }
        if self
            .match_version
            .as_deref()
            .is_some_and(|s| s.len() != 64 || !s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(bad("match_version 应使用说明页返回的完整版本"));
        }
        Ok(())
    }
}

fn valid_branch(branch: &str) -> bool {
    !(branch.is_empty()
        || branch.starts_with('-')
        || branch == "HEAD"
        || branch.contains("..")
        || branch.contains("@{")
        || branch.contains([' ', ':', '~', '^', '?', '*', '[', '\\'])
        || branch.chars().any(char::is_control)
        || branch.split('/').any(|p| {
            p.is_empty() || p.starts_with('.') || p.ends_with(".lock") || p.ends_with('.')
        }))
}
