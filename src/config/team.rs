//! 项目组配置 `~/.config/banzi/teams/<项目组>.toml`(方案 3.2)。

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
    #[serde(default)]
    pub superagent: TeamSuperagentConfig,
    /// 成员:每个条目引用一个 agent 定义,加上只属于本项目的绑定。
    #[serde(default)]
    pub members: Vec<MemberConfig>,
    #[serde(default)]
    pub tools: Vec<CommandToolConfig>,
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
    pub setup_hook: Option<String>,
    #[serde(default)]
    pub commands: BTreeMap<String, String>,
}
fn default_branch() -> String {
    "main".into()
}
fn default_meta_branch() -> String {
    "banzi/meta".into()
}

/// 分派记录中标记受管仓库的工作目录名。
pub const MANAGED_REPO: &str = "@repo";

impl TeamConfig {
    pub(crate) fn import_legacy_commands(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        for tool in &self.tools {
            if self.repo.commands.contains_key(&tool.command) {
                continue;
            }
            let commands: std::collections::BTreeSet<_> = self
                .roots
                .values()
                .filter_map(|root| root.commands.get(&tool.command))
                .collect();
            if commands.len() > 1 {
                errors.push(format!(
                    "旧工具 {} 的同名命令定义不一致，请在 repo.commands 中指定",
                    tool.name
                ));
            } else if let Some(command) = commands.first() {
                self.repo
                    .commands
                    .insert(tool.command.clone(), (*command).clone());
            }
        }
        errors
    }
    pub fn commands_for(&self, workdir: &str) -> Option<&BTreeMap<String, String>> {
        if workdir == MANAGED_REPO {
            Some(&self.repo.commands)
        } else {
            self.roots.get(workdir).map(|root| &root.commands)
        }
    }

    pub fn member(&self, id: &str) -> Option<&MemberConfig> {
        self.members.iter().find(|member| member.id == id)
    }
    pub fn tool(&self, name: &str) -> Option<&CommandToolConfig> {
        self.tools.iter().find(|tool| tool.name == name)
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DirectWrite {
    #[default]
    Off,
    /// 允许直接写,独占租约(方案 5.4)。
    Exclusive,
}

/// 登记并命名的路径(R-TEAM-2)。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RootConfig {
    pub path: String,
    pub max_access: Access,
    /// 旧配置的读写权限迁移。
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    pub direct_write: DirectWrite,
    /// 仅为读取旧配置保留。
    #[serde(default, skip_serializing, rename = "require_clean")]
    #[schemars(skip)]
    _require_clean: bool,
    /// 旧工作区使用的命令，同时用来补齐 repo.commands。
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    pub commands: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceConfig {
    pub cache_disk_limit_gb: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields, default)]
pub struct TeamSuperagentConfig {
    pub memory_blocks: Option<Vec<String>>,
    /// 放在 superagent 位置上的 agent 定义;不写用全局 `[superagent] agent`(R-TEAM-6)。
    /// 两处都没有时这个项目组的配置无效。
    pub agent: Option<String>,
    pub extra_rules: Option<String>,
    /// 本位置可浏览的具名 Git 技能源。
    #[serde(default)]
    pub skill_sources: Vec<String>,
    /// 本位置原生暴露和可读取的 Skill，值为 `source/name`。
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub preload: Vec<String>,
}

/// 历史分派的工作区类型；新分派固定为 Worktree。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum WriteMode {
    /// 只读;cwd 是源码路径本身,不能配置命令工具(R-TOOL-2)。
    Read,
    /// 每个任务、每个成员实例一个 worktree 和分支。
    Worktree,
    /// 直接写源码路径,独占租约,用检查点审阅(阶段 2b)。
    Direct,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemberRole {
    /// 记忆管理员:任务结束后整理记忆提议(R-MEM-3)。没有工作目录。
    MemoryCurator,
}

/// 成员(`[[members]]`):名单中的一个岗位(R-TEAM-3)= 一个 agent 定义 + 只属于本项目的绑定
/// (外部目录权限、命令工具、放行规则)。同一个 agent 定义可以被多个成员引用。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemberConfig {
    pub memory_blocks: Option<Vec<String>>,
    pub id: String,
    /// 引用全局 `[agents.<名>]`。
    pub agent: String,
    /// 职责说明,superagent 靠它选人。不写用 agent 定义的;两处至少写一处。
    pub description: Option<String>,
    /// 外部目录名与此成员的权限；缺省时读取旧配置中的路径授权。
    pub add_dirs: Option<BTreeMap<String, Access>>,
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    mode: Option<WriteMode>,
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    workdir: Option<String>,
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    workdirs: Vec<String>,
    #[serde(default, skip_serializing)]
    #[schemars(skip)]
    read: Vec<String>,
    /// 可用的命令工具名。
    #[serde(default)]
    pub tools: Vec<String>,
    /// 成员能否向看板投递协助或独立移交。
    #[serde(default = "default_allow_delegate")]
    pub allow_delegate: bool,
    /// 本位置可浏览的具名 Git 技能源。
    #[serde(default)]
    pub skill_sources: Vec<String>,
    /// 本位置原生暴露和可读取的 Skill，值为 `source/name`。
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub preload: Vec<String>,
    /// 是否允许该普通成员提交 Skill 提议，默认关闭。
    #[serde(default)]
    pub allow_skill_propose: bool,
    /// 进程级环境变量;`{cache}` 替换为该实例的缓存目录(方案第 2 节)。
    #[serde(default)]
    pub cache_env: BTreeMap<String, String>,
    pub role: Option<MemberRole>,
    /// 在模式默认策略之上额外放行的类别(方案 4.7)。
    #[serde(default)]
    pub auto_approve: Vec<String>,
    /// 额外放行的命令前缀。
    #[serde(default)]
    pub auto_approve_commands: Vec<String>,
}

impl MemberConfig {
    pub fn external_access(&self, team: &TeamConfig) -> BTreeMap<String, Access> {
        if let Some(access) = &self.add_dirs {
            return access.clone();
        }
        let mut access = self
            .read
            .iter()
            .map(|name| (name.clone(), Access::Read))
            .collect::<BTreeMap<_, _>>();
        for name in self.workdir.iter().chain(&self.workdirs) {
            let writable = self.mode == Some(WriteMode::Direct)
                && team.roots.get(name).is_some_and(|root| {
                    root.max_access == Access::Write && root.direct_write == DirectWrite::Exclusive
                });
            access.insert(
                name.clone(),
                if writable {
                    Access::Write
                } else {
                    Access::Read
                },
            );
        }
        access
    }
}

/// 命令工具:登记过的命令由系统在调用方自己的工作目录里执行,不经过模型(方案 4.3)。
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommandToolConfig {
    pub name: String,
    pub description: String,
    /// 引用受管仓库 `repo.commands` 中的键。
    pub command: String,
    /// JSON Schema;作为 MCP 工具的 inputSchema,并用于校验参数(R-TOOL-1)。
    #[serde(default = "empty_object_schema")]
    pub input_schema: serde_json::Value,
    /// 校验后的参数按模板拼到命令末尾,拼接时做 shell 转义。
    pub args_template: Option<String>,
    #[serde(default = "default_tail_lines")]
    pub tail_lines: u32,
    #[serde(default = "default_max_calls")]
    pub max_calls_per_task: u32,
    /// 默认不限时。
    pub timeout_minutes: Option<u32>,
}

fn empty_object_schema() -> serde_json::Value {
    serde_json::json!({ "type": "object", "properties": {} })
}
fn default_tail_lines() -> u32 {
    200
}
fn default_max_calls() -> u32 {
    20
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
    pub key: String,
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
            || selection.refs.len() > 5
            || selection.refs.iter().any(|r| {
                !allowed.contains(&r.block)
                    || r.key.trim().is_empty()
                    || r.key.len() > 512
                    || r.key.chars().any(char::is_control)
            })
        {
            return Err(crate::Error::InvalidParams(
                "记忆选择须在本组挂载范围内，引用最多 5 条".into(),
            ));
        }
        Ok(())
    }
}
