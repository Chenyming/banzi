//! banzi 会话流、适配器控制和输入的公共类型。
use crate::ids::{AssignmentId, SessionId};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    EndTurn,
    Cancelled,
    MaxTurns,
    Timeout,
    Error,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionReason {
    Completed,
    Interrupted,
    MaxTurns,
    Timeout,
    Error,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolKind {
    Read,
    Search,
    Edit,
    Command,
    NetworkRead,
    BanziTool,
    Mcp,
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Running,
    Completed,
    Failed,
    Declined,
    Cancelled,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    File,
    Image,
    Text,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
    Blocked,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardStatus {
    Pending,
    Resolved,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationStatus {
    #[serde(rename = "open")]
    Accepted,
    AwaitingDispatch,
    Dispatched,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    Permission,
    Question,
    PlanApproval,
    MergeProposal,
    DelegationDispatch,
    AccessRequest,
    PlanModified,
    TaskWaiting,
    AssignmentEnded,
    BreakerOpened,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub kind: AttachmentKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDiff {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanEntry {
    pub id: String,
    pub title: String,
    pub status: PlanStatus,
}
/// 统一计量的三个互斥类别。汇总时先加整数计数，最后按同一套参考价折算。
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub uncached_input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub reference_cost_usd: f64,
}

impl TokenUsage {
    pub fn new(input: u64, output: u64, cached: u64) -> Self {
        // 每百万 Token 的美元参考价分别为 1、5、0.10。用十分之一个输入 Token 作整数单位。
        let units = u128::from(input) * 10 + u128::from(output) * 50 + u128::from(cached);
        Self {
            uncached_input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cached,
            reference_cost_usd: units as f64 / 10_000_000.0,
        }
    }

    pub fn combined(self, other: Self) -> Self {
        Self::new(
            self.uncached_input_tokens
                .saturating_add(other.uncached_input_tokens),
            self.output_tokens.saturating_add(other.output_tokens),
            self.cache_read_tokens
                .saturating_add(other.cache_read_tokens),
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UsageStats {
    /// 可选上下文窗口及占用量，供支持窗口展示的客户端使用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_used: Option<u64>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    /// 引擎输入是否已包含缓存读取。单列的缓存写入按普通输入计。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input_includes_cache_read: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    /// 由 daemon 按统一参考价填写，独立于引擎上报的 cost_usd。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
}
impl UsageStats {
    pub fn tokens(&self) -> TokenUsage {
        let cached = self.cache_read_tokens.unwrap_or_default();
        let input = if self.input_includes_cache_read {
            self.input_tokens.saturating_sub(cached)
        } else {
            self.input_tokens
        };
        // 推理是输出明细，不能再加到输出中。
        TokenUsage::new(
            input.saturating_add(self.cache_write_tokens.unwrap_or_default()),
            self.output_tokens,
            cached,
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardResolution {
    pub by: String,
    pub at: String,
    pub choice: String,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolProgress {
    /// 合并历史条目时携带的启动信息。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<ToolOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_delta: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diff: Vec<FileDiff>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolOrigin {
    pub name: String,
    pub kind: ToolKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<serde_json::Value>,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// 三态设置补丁。外层 `None` 表示省略，`Some(None)` 表示清除，
    /// `Some(Some(value))` 表示设置为指定值。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_optional_string"
    )]
    pub thinking: Option<Option<String>>,
}

fn deserialize_optional_optional_string<'de, D>(
    deserializer: D,
) -> Result<Option<Option<String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(deserializer)?))
}

#[cfg(test)]
mod settings_tests {
    use super::Settings;
    use serde_json::json;

    #[test]
    fn settings_distinguish_omitted_and_cleared_thinking() {
        let omitted: Settings = serde_json::from_value(json!({})).unwrap();
        assert_eq!(omitted.thinking, None);

        let cleared: Settings = serde_json::from_value(json!({ "thinking": null })).unwrap();
        assert_eq!(cleared.thinking, Some(None));
        assert_eq!(
            serde_json::to_value(cleared).unwrap(),
            json!({ "thinking": null })
        );
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PromptBlock {
    Text { text: String },
    Attachment(Attachment),
}
impl From<String> for PromptBlock {
    fn from(text: String) -> Self {
        Self::Text { text }
    }
}
impl From<&str> for PromptBlock {
    fn from(text: &str) -> Self {
        Self::Text {
            text: text.to_owned(),
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ReportStatus {
    /// 阶段性进展,不改变分派状态。
    Progress,
    /// 受阻,需要回答才能继续;`result.question` 写明问题。
    Blocked,
    Done,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Delivery {
    pub delivery_id: String,
    pub session_id: SessionId,
    pub assignment_id: Option<crate::ids::AssignmentId>,
    pub generation: i64,
    pub turn_id: Option<String>,
    pub state: String,
    pub reason: Option<String>,
    pub retry_of: Option<String>,
    pub retry_allowed: bool,
    pub preview: String,
}

/// 自研事件仅由 daemon 产生，不接受适配器伪造的参考记录。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryOrigin {
    UserMessage,
    UserSelection,
    SystemPrompt,
    ProjectRule,
    Template,
    Task,
    Assignment,
    Delegation,
    Pinned,
    Index,
    AutoMatch,
    Tool,
    Link,
    Dreaming,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferenceAction {
    Matched,
    Injected,
    Read,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    None,
    Summary,
    Excerpt,
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryReference {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    pub origins: Vec<MemoryOrigin>,
    pub deduplicated: usize,
    pub action: ReferenceAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub coverage: Coverage,
    pub start_char: usize,
    pub chars: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventPayload {
    MemoryReference(MemoryReference),
    UserMessage {
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
    },
    AssistantDelta {
        text: String,
    },
    ThoughtDelta {
        text: String,
    },
    TurnStarted(Settings),
    TurnCompleted {
        reason: CompletionReason,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        usage: Option<TokenUsage>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_usage: Option<TokenUsage>,
        /// 最终本轮费用与本会话已结束轮次的已知费用小计，均以美元计。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cost_usd: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_cost_usd: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    ToolCallStarted {
        call_id: String,
        name: String,
        title: String,
        kind: ToolKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input: Option<serde_json::Value>,
    },
    ToolCallUpdated {
        call_id: String,
        status: ToolStatus,
        #[serde(flatten)]
        progress: ToolProgress,
    },
    PlanUpdated {
        entries: Vec<PlanEntry>,
    },
    SettingsChanged(Settings),
    UsageUpdated {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<UsageStats>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        total: Option<UsageStats>,
    },
    AttentionRef {
        attention_id: String,
        kind: CardKind,
        summary: String,
        status: CardStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<CardResolution>,
    },
    AssignmentBrief {
        assignment_id: String,
        brief: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        criteria: Option<String>,
        workdir: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        continue_of: Option<String>,
    },
    MemberReport {
        generation: i64,
        request_id: Option<String>,
        assignment_id: String,
        status: ReportStatus,
        summary: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        artifacts: Vec<String>,
    },
    DeliveryStateChanged(Delivery),
    DelegateEnvelopeUpdated {
        request_id: String,
        kind: Option<String>,
        from_member: String,
        from_assignment: String,
        refs: Vec<String>,
        artifacts: Vec<String>,
        status: DelegationStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        executor_member: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        executor_assignment: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        log_path: Option<String>,
    },
    #[serde(other)]
    Unknown,
}

/// 消息的发送方(R-AUTH-7)。对用户消息必填;ACP 投影时放进 `_meta`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// 我(任一客户端)。
    Me,
    /// superagent 经编排工具发给成员的消息。
    Superagent,
    /// 系统:唤醒、恢复说明、协作时对我的操作的告知。
    System,
    /// agent 自己的输出。
    Agent,
}

/// 会话流事件:banzi 协议 `sessions/event` 通知的载荷,也是快照条目的存储格式(方案 11.2)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEvent {
    pub session: SessionId,
    /// 会话内单调递增,同时是 `session:<id>` 资源的订阅游标。
    pub seq: u64,
    #[serde(serialize_with = "timestamp_millis")]
    pub ts: DateTime<Utc>,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<AssignmentId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    pub event: EventPayload,
}

fn timestamp_millis<S: serde::Serializer>(
    ts: &DateTime<Utc>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&ts.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

impl EventPayload {
    /// 轮次边界由路由根据 prompt 和终态应答写入，编排卡片只接受 daemon 写入。
    pub(crate) fn is_engine_update(&self) -> bool {
        matches!(
            self,
            Self::AssistantDelta { .. }
                | Self::ThoughtDelta { .. }
                | Self::ToolCallStarted { .. }
                | Self::ToolCallUpdated { .. }
                | Self::PlanUpdated { .. }
                | Self::SettingsChanged(_)
                | Self::UsageUpdated { .. }
        )
    }
}
/// 发给引擎的一条 prompt。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prompt {
    pub source: Source,
    pub content: Vec<PromptBlock>,
}

impl Prompt {
    pub fn text(source: Source, text: impl Into<String>) -> Self {
        Self {
            source,
            content: vec![PromptBlock::Text { text: text.into() }],
        }
    }
}

/// 适配器向上游报告的事件。编排、记录、客户端代码只看到这个类型。
// `Event` 占绝大多数,装箱只会给热路径多一次分配。
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum EngineEvent {
    /// 消息块、思考块、工具调用及更新(含 diff、终端输出)、计划、用量、模式变化。
    Event(EventPayload),
    /// 权限请求。所有引擎都从适配器自己的通道到达(Claude Code:stdout 上的
    /// `can_use_tool` 控制请求;Codex:app-server 的审批请求),不经 MCP。
    Permission(PermissionRequest),
    /// 提问(AskUserQuestion / elicitation)。同样从适配器的通道到达。
    Question(QuestionRequest),
    /// agent 调用 banzi 提供的工具(编排、上报、命令工具),适配器内带投递时从这里上来;
    /// 做不到内带的引擎走 `banzi mcp` 转接,两条路在 `tools::ToolService` 汇合。
    ToolCall(ToolCallRequest),
    /// 一轮结束。
    TurnEnded {
        stop_reason: StopReason,
        /// 这一轮的费用(美元),引擎不报时为 None(R-LIM-5)。
        cost_usd: Option<f64>,
        /// 这一轮因为引擎自身的故障(接口报错、限流…)没有正常完成时的原因;
        /// 此时 `stop_reason` 没有意义。会话仍然可用,进程退出另有 [`EngineEvent::Exited`]。
        error: Option<String>,
    },
    /// 引擎自己的会话 ID 已知或变化(resume 用),由 host 存进 `sessions.engine_session_id`。
    EngineSessionId(String),
    /// 原始消息,适配器原生格式,原样写进 NDJSON(R-REC-2)。
    Raw { dir: RawDir, message: String },
    /// 进程退出。`code` 为 None 表示被信号结束。
    Exited { code: Option<i32> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RawDir {
    /// banzi → 引擎。
    Out,
    /// 引擎 → banzi。
    In,
}

/// 权限请求,带完整的工具输入(R-ENG-6),供默认策略匹配登记命令和越界路径。
///
/// 各引擎的工具名和输入格式都不一样(`Bash` / `shell` / `bash`…),所以由适配器归一成
/// [`ToolAction`];策略只看 `action`,`tool_name` 和 `input` 原样留着给我看、写进记录。
///
/// 回答走 `responder`:适配器在自己的读循环里等这个 oneshot,拿到决定后按引擎的格式写回
/// (Claude Code 写 `control_response`,Codex 回应审批请求),上游不用区分引擎。
/// 不发权限请求的引擎(`Capabilities::permission_requests == false`)不会产生这个事件。
#[derive(Debug)]
pub struct PermissionRequest {
    /// 归一后的动作,授权策略按它判定(`orchestrator::policy`)。
    pub action: ToolAction,
    /// 引擎的工具名,如 `Bash`、`Edit`。只用于展示和记录,上游不要按它分支。
    pub tool_name: String,
    /// 完整工具输入:命令全文、文件路径等。
    pub input: serde_json::Value,
    /// 对应会话流里的哪个工具调用(用于在会话流中插入引用事件)。
    pub tool_call_id: Option<String>,
    pub proposed_diff: Vec<FileDiff>,
    pub responder: oneshot::Sender<PermissionDecision>,
}

/// 引擎工具调用归一后的动作。适配器负责从各引擎的工具名和输入里取出命令全文和路径;
/// 认不出来的一律 `Other`(策略对 `Other` 默认交给我)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolAction {
    Read {
        paths: Vec<PathBuf>,
    },
    /// grep、glob、列目录。
    Search,
    /// 新建、修改、删除、移动文件。
    Edit {
        paths: Vec<PathBuf>,
    },
    /// 执行命令,带命令全文。
    Execute {
        command: String,
    },
    /// 网络读取。
    Fetch,
    /// 调 banzi 自己的工具(有的引擎对外部工具也发权限请求):总是放行,由编排逻辑约束。
    BanziTool,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "lowercase")]
pub enum PermissionDecision {
    Allow {
        /// 修改后的工具输入;None 表示按原样执行。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_input: Option<serde_json::Value>,
    },
    Deny {
        /// 给 agent 的说明。
        message: String,
    },
}

/// agent 对 banzi 工具的一次调用(适配器内带投递)。工具表来自 `engine::SessionSpec::banzi_tools`。
///
/// 和权限请求不同,它不会长时间挂起:编排工具和命令工具都是“立即返回,结果稍后以系统消息送回”。
#[derive(Debug)]
pub struct ToolCallRequest {
    /// banzi 的工具名,不带引擎加的前缀(适配器负责去掉 `mcp__banzi__` 之类的前缀)。
    pub name: String,
    pub arguments: serde_json::Value,
    pub responder: oneshot::Sender<ToolCallResult>,
}

/// 工具结果:一段给模型看的文字(通常是 JSON)。出错时 `is_error` 为真,文字是原因,
/// 这样 agent 看到的是可读的说明而不是断开的连接。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub text: String,
    pub is_error: bool,
}

impl ToolCallResult {
    pub fn ok(value: &serde_json::Value) -> Self {
        let text = match value {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Null => "ok".to_owned(),
            other => other.to_string(),
        };
        Self {
            text,
            is_error: false,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            text: message.into(),
            is_error: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(from = "QuestionOptionInput")]
pub struct QuestionOption {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum QuestionOptionInput {
    Label(String),
    Structured {
        id: String,
        label: String,
        desc: Option<String>,
    },
}

impl From<QuestionOptionInput> for QuestionOption {
    fn from(input: QuestionOptionInput) -> Self {
        match input {
            QuestionOptionInput::Label(label) => Self {
                id: label.clone(),
                label,
                desc: None,
            },
            QuestionOptionInput::Structured { id, label, desc } => Self { id, label, desc },
        }
    }
}

/// 成员的提问。默认交给 superagent 回答(R-AUTH-3)。
#[derive(Debug)]
pub struct QuestionRequest {
    pub question: String,
    /// 可选项;为空表示自由回答。
    pub options: Vec<QuestionOption>,
    pub responder: oneshot::Sender<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_prices_are_independent_of_model_cost_and_native_cache_accounting() {
        let included = UsageStats {
            input_tokens: 1_500_000,
            output_tokens: 200_000,
            cache_read_tokens: Some(500_000),
            input_includes_cache_read: true,
            reasoning_tokens: Some(80_000),
            cost_usd: Some(300.0),
            ..Default::default()
        };
        let separate = UsageStats {
            input_tokens: 900_000,
            output_tokens: 200_000,
            cache_read_tokens: Some(500_000),
            cache_write_tokens: Some(100_000),
            ..Default::default()
        };
        assert_eq!(included.tokens(), separate.tokens());
        assert_eq!(included.tokens().reference_cost_usd, 2.05);
        assert_eq!(
            included
                .tokens()
                .combined(separate.tokens())
                .reference_cost_usd,
            4.1
        );
        assert_eq!(TokenUsage::new(0, 0, 1).reference_cost_usd, 0.0000001);
        assert_eq!(UsageStats::default().tokens().reference_cost_usd, 0.0);
    }

    /// 线上格式与方案 11.2 的示例一致:序列化与回读保留原始内容。
    #[test]
    fn session_event_wire_format() {
        let event = SessionEvent {
            session: SessionId::from_seq(42),
            seq: 1187,
            ts: DateTime::parse_from_rfc3339("2026-11-12T10:02:03.123Z")
                .unwrap()
                .to_utc(),
            source: Source::Me,
            assignment: None,
            turn_id: Some("t_1".into()),
            event: EventPayload::UserMessage {
                text: "改名同步".into(),
                attachments: vec![],
            },
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["session"], "s_42");
        assert_eq!(json["source"], "me");
        assert_eq!(json["event"]["type"], "user_message");
        assert_eq!(json["event"]["text"], "改名同步");
        assert!(json.get("assignment").is_none());
        let back: SessionEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back.seq, 1187);
    }
}
