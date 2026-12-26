//! 项目组配置 `~/.config/banzi/teams/<项目组>.toml`(方案 3.2)。

use super::{CommandToolConfig, HookConfig};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamConfig {
    pub name: String,
    #[serde(skip)]
    pub config_path: std::path::PathBuf,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub repo: RepoConfig,
    #[serde(skip)]
    pub rules_text: String,
    #[serde(default)]
    pub memory: TeamMemory,
    #[serde(default)]
    pub roots: BTreeMap<String, RootConfig>,
    #[serde(default)]
    pub workspace: WorkspaceConfig,
    /// superagent 位置:每个项目组有且只有一个(R-TEAM-9)。
    pub superagent: TeamSuperagentConfig,
    /// 独立的组级会话，不进入任务成员名册。
    pub memory_curator: Option<MemoryCuratorConfig>,
    /// 每个普通角色直接对应一个可派卡的成员。
    #[serde(default)]
    pub members: Vec<MemberConfig>,
    #[serde(default)]
    pub tools: Vec<CommandToolConfig>,
    #[serde(default)]
    pub hooks: Vec<HookConfig>,
    #[serde(default)]
    pub templates: Vec<TemplateConfig>,
}

#[derive(Debug, Default, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamMemory {
    pub blocks: Option<Vec<String>>,
}
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepoConfig {
    pub url: String,
    #[serde(default = "default_branch")]
    pub branch: String,
    #[serde(default = "default_meta_branch")]
    pub meta_branch: String,
}
fn default_branch() -> String {
    "main".into()
}
fn default_meta_branch() -> String {
    "banzi/meta".into()
}

/// 旧版分派记录使用的保留名称，不可用作外部目录名。
pub const MANAGED_REPO: &str = "@repo";

impl TeamConfig {
    pub fn member(&self, id: &str) -> Option<&MemberConfig> {
        self.members.iter().find(|member| member.id == id)
    }
    pub fn tool(&self, name: &str) -> Option<&CommandToolConfig> {
        self.tools.iter().find(|tool| tool.name == name)
    }
    pub fn hook(&self, name: &str) -> Option<&HookConfig> {
        self.hooks.iter().find(|hook| hook.name == name)
    }
    pub fn template(&self, id: &str) -> Option<&TemplateConfig> {
        self.templates.iter().find(|template| template.id == id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Access {
    Read,
    Write,
}

/// 登记并命名的路径(R-TEAM-2)。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RootConfig {
    pub path: String,
    pub max_access: Access,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceConfig {
    pub cache_disk_limit_gb: Option<u64>,
}

/// 所有位置共用的运行参数。工具与资源授权由外层位置定义，TOML 中内联书写。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RoleConfig {
    pub engine: String,
    pub model: Option<String>,
    pub mode: Option<String>,
    pub thinking: Option<String>,
    #[serde(default)]
    pub options: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub system_prompt: Option<String>,
    pub memory_blocks: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TeamSuperagentConfig {
    #[serde(flatten)]
    pub role: RoleConfig,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub preload: Vec<String>,
}

/// 管理员没有技能、外部服务、目录及命令授权。
pub type MemoryCuratorConfig = RoleConfig;

/// 普通成员首次绑定分派时采用的会话策略，与引擎自身的会话设置分开。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionPolicy {
    #[default]
    Persistent,
    PerAssignment,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemberConfig {
    #[serde(flatten)]
    pub role: RoleConfig,
    pub id: String,
    pub display_name: Option<String>,
    pub description: String,
    #[serde(default)]
    pub session_policy: SessionPolicy,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub allow_tools: Vec<String>,
    #[serde(default)]
    pub deny_tools: Vec<String>,
    #[serde(default)]
    pub add_dirs: BTreeMap<String, Access>,
    /// 可用的命令工具名。
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    /// 成员能否向看板投递协助或独立移交。
    #[serde(default = "default_allow_delegate")]
    pub allow_delegate: bool,
    /// 本位置原生暴露和可读取的 Skill，值为 `source/name`。
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub preload: Vec<String>,
    /// 在模式默认策略之上额外放行的类别(方案 4.7)。
    #[serde(default)]
    pub auto_approve: Vec<String>,
    /// 额外放行的命令前缀。
    #[serde(default)]
    pub auto_approve_commands: Vec<String>,
}

impl TeamConfig {
    pub fn role(&self, member: &str) -> crate::Result<&RoleConfig> {
        use crate::ids::MemberId;
        match member {
            MemberId::SUPERAGENT => Some(&self.superagent.role),
            MemberId::CURATOR => self.memory_curator.as_ref(),
            _ => self.member(member).map(|m| &m.role),
        }
        .ok_or_else(|| crate::Error::NotFound(format!("项目 {} 的角色 {member}", self.name)))
    }

    pub fn roles(&self) -> impl Iterator<Item = (&str, &RoleConfig)> {
        use crate::ids::MemberId;
        std::iter::once((MemberId::SUPERAGENT, &self.superagent.role))
            .chain(self.memory_curator.iter().map(|r| (MemberId::CURATOR, r)))
            .chain(self.members.iter().map(|m| (m.id.as_str(), &m.role)))
    }

    pub fn selected_skills(&self, member: &str) -> (&[String], &[String]) {
        if member == crate::ids::MemberId::SUPERAGENT {
            (&self.superagent.skills, &self.superagent.preload)
        } else if let Some(m) = self.member(member) {
            (&m.skills, &m.preload)
        } else {
            (&[], &[])
        }
    }
}

fn default_allow_delegate() -> bool {
    true
}

/// 任务模板。reference_flow 仅保存分工示例，供用户编辑时参考。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TemplateConfig {
    pub memory: Option<MemorySelection>,
    pub max_turns: Option<u32>,
    pub max_cards: Option<u32>,
    pub hint_dispatch: Option<bool>,
    pub id: String,
    pub title: String,
    /// 用这个模板创建任务时的驱动方:`me`(默认)、`collab`、`superagent`。
    pub driver: Option<String>,
    #[serde(default)]
    pub members: Vec<String>,
    /// 带 `{参数}` 占位的提示词。
    pub prompt: String,
    #[serde(default)]
    pub reference_flow: Vec<FlowStep>,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FlowStep {
    pub member: String,
    /// 分派说明模板。
    pub brief: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemorySelection {
    pub blocks: Option<Vec<String>>,
    #[serde(default)]
    pub refs: Vec<MemoryRef>,
}
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryRef {
    pub block: String,
    #[serde(default)]
    pub key: String,
}

/// 结构化选择和文字引用共用的相对路径段校验。调用者先处理整块与目录结尾。
pub(crate) fn valid_memory_path(path: &str) -> bool {
    path.len() <= 4096
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && part.len() <= 255)
}

impl MemoryRef {
    fn valid_key(&self) -> bool {
        if self.key.is_empty() {
            return true;
        }
        if let Some(dir) = self.key.strip_suffix('/') {
            return valid_memory_path(dir);
        }
        valid_memory_path(&self.key)
            && (self.key.ends_with(".md") || valid_memory_path(&format!("{}.md", self.key)))
    }
}
impl TeamConfig {
    pub fn mounted_memory(&self) -> Vec<String> {
        self.memory.blocks.clone().unwrap_or_else(|| {
            vec![
                format!("team:{}", self.name),
                format!("tasks:{}", self.name),
                "global".into(),
            ]
        })
    }
    pub fn check_memory(&self, selection: &MemorySelection) -> crate::Result<()> {
        let mounted = self.mounted_memory();
        let allowed = selection.blocks.as_ref().unwrap_or(&mounted);
        if allowed.iter().any(|b| !mounted.contains(b))
            || allowed
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != allowed.len()
            || selection
                .refs
                .iter()
                .any(|r| !allowed.contains(&r.block) || !r.valid_key())
        {
            return Err(crate::Error::InvalidParams(
                "记忆选择须在本组挂载范围内，引用须为有效键".into(),
            ));
        }
        Ok(())
    }
}
