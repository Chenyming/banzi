//! 协议层自己的参数和返回类型。编排操作的类型在 `orchestrator::ops`,会话和待处理项的类型在
//! `router`,这里只放握手、订阅、会话方法和零散方法的类型,并把其余的统一 re-export,
//! 方便 CLI、桥接和接口文档从一个地方引用。

pub use crate::event::{SessionEvent, Source};
pub use crate::host::SessionRole;
pub use crate::orchestrator::assignment::{AssignmentState, ToolRequestState};
pub use crate::orchestrator::breaker::BreakerInfo;
pub use crate::orchestrator::ops::*;
pub use crate::orchestrator::task::{Driver, TaskState};
pub use crate::records::trace::TaskTrace;
pub use crate::router::attention::{Answer, AttentionItem, AttentionKind, AttentionOption};
pub use crate::router::{HistoryPage, SessionInfo, TurnState};

use crate::engine::EngineHealth;
use crate::error::{Error, Result};
use crate::event::PromptBlock;
use crate::ids::{AttentionId, MemberId, SessionId, TaskId, TeamId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

// ---- 握手(R-API-2)----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloParams {
    pub protocol: u32,
    pub client: ClientInfo,
    /// 设备令牌。WebSocket 连接必填;本机 socket 不需要(能连上 socket 就是我本人)。
    pub token: Option<String>,
    /// `banzi mcp` 转接程序用(只有工具走转接的引擎才会有):会话 ID 和该会话的凭据。带了它,这条连接的身份就是
    /// 那个 agent 会话,只能调 `mcp/message`。
    pub mcp: Option<McpIdentity>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientInfo {
    /// `banzi-cli`、`banzi-acp`、`banzi-mcp`、`banzi-android`…
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpIdentity {
    pub session: SessionId,
    pub token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloResult {
    /// 服务端 ID(首次启动时生成并保存);App 用它区分多个服务端、发现地址指向了另一台(R-API-9)。
    pub server_id: String,
    pub version: String,
    pub protocol: u32,
    /// 这条连接被识别成的设备名。
    pub device: String,
    /// 已实现的方法分组,如 `sessions`、`tasks`、`memory`;客户端据此隐藏还没有的功能。
    pub capabilities: Vec<String>,
}

// ---- 订阅(R-API-4)----

/// 可订阅的资源。线上写成字符串:`board`、`attention`、`task:<id>`、`session:<id>`。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Resource {
    Board,
    Attention,
    Task(TaskId),
    Session(SessionId),
    Curator(TeamId, SessionId),
}

impl Resource {
    pub fn parse(text: &str) -> Result<Self> {
        match text.split_once(':') {
            None if text == "board" => Ok(Resource::Board),
            None if text == "attention" => Ok(Resource::Attention),
            Some(("task", id)) if !id.is_empty() => Ok(Resource::Task(id.into())),
            Some(("session", id)) if !id.is_empty() => Ok(Resource::Session(id.into())),
            Some(("memory_curator", rest)) => {
                let (team, session) = rest
                    .split_once(':')
                    .filter(|(team, _)| crate::config::valid_name(team))
                    .ok_or_else(|| Error::InvalidParams("无效的管理员资源".into()))?;
                crate::ids::parse_seq(session, "s_")?;
                Ok(Resource::Curator(team.into(), session.into()))
            }
            _ => Err(Error::InvalidParams(format!("未知资源:{text}"))),
        }
    }
}

impl std::fmt::Display for Resource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Resource::Board => f.write_str("board"),
            Resource::Attention => f.write_str("attention"),
            Resource::Task(id) => write!(f, "task:{id}"),
            Resource::Session(id) => write!(f, "session:{id}"),
            Resource::Curator(team, id) => write!(f, "memory_curator:{team}:{id}"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscribeParams {
    pub resource: String,
    /// 上次收到的游标;服务端先补发游标之后的事件,再推实时事件,不丢不重。
    /// 省略表示只要之后的新事件。会话资源用会话 seq,attention 用独立持久通知 seq,task/board 用业务事件 seq。
    pub cursor: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscribeResult {
    /// 订阅建立时资源的当前游标。
    pub cursor: u64,
}

// ---- 项目组 ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamSummary {
    pub name: TeamId,
    pub aliases: Vec<String>,
    /// 配置出错时标红,`errors` 逐条说明(R-TEAM-4)。
    pub ok: bool,
    pub errors: Vec<String>,
    /// superagent 位置上的 agent 定义名。配置出错时为 None。
    pub superagent: Option<String>,
    pub members: Vec<MemberSummary>,
    pub templates: Vec<String>,
    pub roots: Vec<RootSummary>,
    pub repo: Option<RepoSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoSummary {
    pub path: std::path::PathBuf,
    #[serde(flatten)]
    pub config: crate::config::RepoConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RootSummary {
    pub max_access: crate::config::Access,
    pub name: String,
    pub path: std::path::PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberSummary {
    pub id: MemberId,
    pub description: String,
    /// 引用的 agent 定义名。
    pub agent: String,
    /// 该定义用的引擎(配置里的引擎名)。
    pub engine: String,
    pub add_dirs: std::collections::BTreeMap<String, crate::config::Access>,
    pub tools: Vec<String>,
    pub allow_delegate: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptFileParams {
    pub scope: crate::config::PromptScope,
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptSaveParams {
    #[serde(flatten)]
    pub file: PromptFileParams,
    pub content: String,
    pub previous: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamMemberParams {
    pub team: TeamId,
    pub member: MemberId,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSaveParams {
    #[serde(flatten)]
    pub target: TeamMemberParams,
    pub previous: Vec<String>,
    pub selected: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillSyncParams {
    pub team: TeamId,
    pub member: Option<MemberId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkillProposalsParams {
    pub id: Option<String>,
    pub team: Option<TeamId>,
    pub member: Option<MemberId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkillDecideParams {
    pub team: TeamId,
    pub member: MemberId,
    pub id: String,
    pub accept: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub push: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SkillPushParams {
    pub team: TeamId,
    pub member: MemberId,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamRef {
    pub team: TeamId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamsCheckResult {
    pub teams: Vec<TeamSummary>,
    pub engines: BTreeMap<String, EngineHealth>,
}

pub const DEFAULT_LIST_LIMIT: u32 = 100;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListPageParams {
    pub limit: Option<u32>,
    pub before: Option<String>,
}

impl ListPageParams {
    pub(super) fn bounds(&self, prefix: &str) -> Result<(u32, Option<i64>)> {
        let limit = self.limit.unwrap_or(DEFAULT_LIST_LIMIT);
        if !(1..=500).contains(&limit) {
            return Err(Error::InvalidParams("limit 必须在 1 到 500 之间".into()));
        }
        let before = self
            .before
            .as_deref()
            .map(|id| crate::ids::parse_seq(id, prefix))
            .transpose()?;
        Ok((limit, before))
    }
}

// ---- 任务(零散方法)----

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TasksListParams {
    #[serde(flatten)]
    pub page: ListPageParams,
    pub team: Option<TeamId>,
    /// 是否包含已结束的任务。
    #[serde(default)]
    pub all: bool,
}

// ---- 会话 ----

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionsListParams {
    #[serde(flatten)]
    pub page: ListPageParams,
    pub team: Option<TeamId>,
    pub task: Option<TaskId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRef {
    pub session: SessionId,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionsHistoryParams {
    pub session: SessionId,
    /// 取这个 seq 之前的条目;省略表示最新的一页。
    pub before: Option<u64>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionsPromptParams {
    #[serde(default)]
    pub allow_fresh: bool,
    /// 由客户端绑定发送时看到的分派。空字符串表示没有活动分派。
    #[serde(default)]
    pub expected_assignment: Option<String>,
    pub session: SessionId,
    /// ACP 的内容块:文本、图片、资源引用。
    pub content: Vec<PromptBlock>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionsSetModelParams {
    pub session: SessionId,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionsSetModeParams {
    pub session: SessionId,
    pub mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionsSetThinkingParams {
    pub session: SessionId,
    /// 取值由引擎决定,与 agent 定义的 `thinking` 相同。
    pub thinking: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionsRenameParams {
    pub session: SessionId,
    pub title: String,
}

// ---- 待处理项 ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttentionAnswerParams {
    pub id: AttentionId,
    #[serde(flatten)]
    pub answer: Answer,
}

// ---- 熔断、记忆、设备、服务 ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BreakersResetParams {
    /// `member:<项目组>/<成员>` 或 `tool:<项目组>/<工具>`。
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevicesAddParams {
    pub name: String,
    /// 覆盖 gateway.public_url;必须提供其中一个。
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DevicesAddResult {
    pub name: String,
    /// 明文令牌只在这里出现一次;系统只存哈希。
    pub token: String,
    /// `banzi://add?url=…&token=…`,可复制导入 App。
    pub link: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub name: String,
    pub created_at: String,
    pub last_seen: Option<String>,
    pub revoked: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DaemonRestartParams {
    /// 等所有 agent 空闲后再退出。
    #[serde(default)]
    pub drain: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpMessageParams {
    pub message: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigFileParams {
    pub file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigRenderParams {
    pub text: String,
    pub changes: Vec<crate::config::editor::Change>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigSaveParams {
    pub file: String,
    pub previous: Option<String>,
    pub text: String,
    pub changes: Vec<crate::config::editor::Change>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigModelsParams {
    pub engine_name: String,
    pub auth_home: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_round_trip() {
        for text in ["board", "attention", "task:t_3", "session:s_42"] {
            assert_eq!(Resource::parse(text).unwrap().to_string(), text);
        }
        assert!(Resource::parse("task:").is_err());
        assert!(Resource::parse("nope").is_err());
    }
}
