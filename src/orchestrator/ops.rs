//! **编排接口只有一套**(方案 4.2;R-TASK-12、R-API-7)。本文件是这套接口的参数和返回类型,
//! 三种暴露方式都用它们:
//!
//! | 暴露方式 | 调用方 | 怎么用这里的类型 |
//! |---|---|---|
//! | banzi 工具 | superagent、成员 | 参数 schema 由 `schemars` 从参数类型生成(`tools::catalog`) |
//! | banzi 协议 `tasks/*` | App、CLI | `params` / `result` 直接是这些类型(`api::dispatch`) |
//! | `banzi acp --task --member` | 我 | 桥接程序内部调 `tasks/assign` |
//!
//! “同名同参”靠共用类型保证,不靠人工对齐。字段上的文档注释会成为 MCP 工具参数的说明,
//! 是写给 agent 看的。
//!
//! `task` 字段:协议调用时必填;MCP 调用时由 MCP 层按会话凭据填入,并从 inputSchema 中去掉
//! (superagent 的会话只属于一个任务)。所以这里统一写成 `Option`,进入 `Orchestrator`
//! 之前由入口层保证为 `Some`。

use crate::ids::{AssignmentId, DelegationId, MemberId, SessionId, TaskId, TeamId, ToolRequestId};
use crate::orchestrator::assignment::{AssignmentState, ToolRequestState};
use crate::orchestrator::task::{Driver, TaskState};
use crate::router::attention::AttentionItem;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 谁在调用。每个操作都带调用方,写进事件表;语义差异只有审批(方案 4.2)。
#[derive(Debug, Clone)]
pub enum Caller {
    /// 我,经 CLI、App 或编辑器桥接。`device` 是设备名(本机 socket 为 `local`)。
    Me {
        device: String,
    },
    Superagent {
        session: SessionId,
        task: TaskId,
    },
    Member {
        session: SessionId,
        task: TaskId,
        assignment: AssignmentId,
    },
    /// 系统自身(恢复、超时)。
    System,
}

// ---------------------------------------------------------------------------
// 任务管理(只给我:CLI / App)
// ---------------------------------------------------------------------------

/// 让 superagent 接入一个任务(R-TASK-14)。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct HandOverParams {
    pub task: TaskId,
    /// 交给它之后的驱动方:`collab`(它驱动,我随时介入)或 `superagent`。不能是 `me`。
    pub driver: Driver,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateTaskParams {
    pub idempotency_key: Option<String>,
    pub memory: Option<crate::config::MemorySelection>,
    pub max_turns: Option<u32>,
    pub max_cards: Option<u32>,
    pub hint_dispatch: Option<bool>,
    pub team: TeamId,
    /// 任务说明;用模板时可省略,由模板的 prompt 渲染。
    pub prompt: Option<String>,
    /// 不写:用模板时按模板的 `driver`,否则是 `me`。
    pub driver: Option<Driver>,
    pub template: Option<String>,
    /// 模板参数。
    #[serde(default)]
    pub args: std::collections::BTreeMap<String, String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TaskSettings {
    pub memory: Option<crate::config::MemorySelection>,
    pub task: TaskId,
    pub max_turns: Option<u32>,
    pub max_cards: Option<u32>,
    pub hint_dispatch: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct TaskRef {
    pub task: TaskId,
}
#[derive(Debug, Deserialize)]
pub struct RecoverParams {
    pub task: TaskId,
    #[serde(default)]
    pub allow_fresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SaveTemplateParams {
    pub task: TaskId,
    /// 模板名。
    pub id: String,
}

/// 任务外直接对话的工作目录由系统独立分配。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateSessionParams {
    pub team: TeamId,
    pub member: MemberId,
    /// 不接受通过调用方指定工作目录。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    pub title: Option<String>,
}

// ---------------------------------------------------------------------------
// 编排(我和 superagent 共用)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DirectCard {
    pub expected_cycle: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory_refs: Vec<crate::config::MemoryRef>,
    pub task: TaskId,
    pub member: MemberId,
    pub brief: String,
    pub done_criteria: Option<String>,
    pub max_turns: Option<u32>,
    pub idempotency_key: Option<String>,
    pub request_id: Option<DelegationId>,
    pub continue_of: Option<String>,
    #[serde(default)]
    pub review_of: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DispatchCardParams {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory_refs: Vec<crate::config::MemoryRef>,
    pub task: TaskId,
    pub member: MemberId,
    /// 待分派的成员委派。填写后可沿用来源方的说明和完成标准。
    pub request_id: Option<DelegationId>,
    pub brief: Option<String>,
    pub done_criteria: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateCardBrief {
    pub assignment: AssignmentId,
    pub revision: i64,
    pub brief: String,
    pub done_criteria: Option<String>,
}

/// 执行记录引用实际分派 ID。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AssignParams {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub memory_refs: Vec<crate::config::MemoryRef>,
    pub task: Option<TaskId>,
    /// 成员 ID,只能从项目组名单中选。
    pub member: MemberId,
    pub idempotency_key: Option<String>,
    /// 关联待分派的委派信封。
    #[serde(rename = "request_id")]
    pub request: Option<DelegationId>,
    /// 任务说明:要做什么、背景、相关文件。成员看不到你的对话,说明要自足。
    pub brief: String,
    /// 完成标准。
    pub done_criteria: Option<String>,
    /// 关联同一成员的终态分派。跨次工作只保留关联，不复用旧会话或投递旧报告。
    pub continue_of: Option<AssignmentId>,
    /// 审查类分派:指定需要核对其共享成果的分派，不额外授权。
    pub review_of: Option<Vec<AssignmentId>>,
    /// 轮次上限,不得超过任务设置。
    pub max_turns: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AssignResult {
    pub assignment: AssignmentId,
    /// 立即返回;通常是 `queued` 或 `running`。结果通过唤醒消息或 `status` 得知。
    pub state: AssignmentState,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AssignmentRef {
    pub assignment: AssignmentId,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ToolRequestRef {
    pub request: ToolRequestId,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ResultRef {
    pub request: Option<DelegationId>,
    pub assignment: Option<AssignmentId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationState {
    Pending,
    Assigned,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

impl DelegationState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Assigned)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DelegationInfo {
    pub cycle: u32,
    #[serde(default)]
    pub delivered: bool,
    pub envelope: DelegateParams,
    pub id: DelegationId,
    pub task: TaskId,
    pub requester: AssignmentId,
    pub assignment: Option<AssignmentId>,
    pub state: DelegationState,
    pub report: Option<ReportParams>,
    pub reason: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestResult {
    Delegation(Box<DelegationInfo>),
    Command(Box<ToolRequestInfo>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LookupResult {
    Delegation(Box<DelegationInfo>),
    Assignment(Box<AssignmentInfo>),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryDecision {
    Delivered,
    Undelivered,
    Retry,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewDeliveryParams {
    pub task: TaskId,
    pub delivery_id: String,
    pub decision: DeliveryDecision,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SendMessageParams {
    pub idempotency_key: Option<String>,
    pub assignment: AssignmentId,
    /// 补充说明,或对成员问题的回答。
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReadTranscriptParams {
    pub assignment: AssignmentId,
    /// 从倒数第几个条目开始,默认 20。
    pub tail: Option<u32>,
    /// 或者:从这个 seq 之后读。
    pub after: Option<u64>,
    /// 最多返回多少条目,默认 20,上限 100。
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FinishParams {
    pub expected_cycle: u32,
    pub task: Option<TaskId>,
    /// 任务总结。
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FailParams {
    pub expected_cycle: u32,
    pub task: Option<TaskId>,
    pub reason: String,
}

/// 只给 superagent。异步:立即返回,我回答后以唤醒消息送达。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AskMeParams {
    pub task: Option<TaskId>,
    pub question: String,
    /// 我回答这个问题需要知道的背景。
    pub context: Option<String>,
}

/// 只给 superagent。首版只登记申请并返回“需要我在配置中登记并热加载”。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RequestAccessParams {
    pub task: Option<TaskId>,
    pub member: MemberId,
    pub path: String,
    pub reason: String,
}

// ---------------------------------------------------------------------------
// 成员
// ---------------------------------------------------------------------------

pub use crate::event::ReportStatus;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DelegateMode {
    /// 报告回到来源会话，来源成员继续处理。
    #[default]
    Assist,
    /// 独立移交，来源卡可先完成，结果只作为通知保留。
    Handoff,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DelegateParams {
    #[serde(default)]
    pub mode: DelegateMode,
    pub summary: String,
    pub brief: String,
    pub done_criteria: Option<String>,
    #[serde(default)]
    pub refs: Vec<String>,
    pub target_hint: Option<String>,
}

/// 唯一的上报途径;系统不解析回复文本(R-TASK-7)。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReportParams {
    pub request_id: Option<DelegationId>,
    pub status: ReportStatus,
    /// 一句话总结，供看板和来源成员查看。
    pub summary: String,
    /// 可选的结构化结果，由来源方解释。
    #[serde(default)]
    pub result: serde_json::Value,
    /// 相对任务根的 shared/ 文件引用。
    #[serde(default)]
    pub artifacts: Vec<String>,
}

/// 已核实的交付引用，指向文件当前内容。
#[derive(Debug, Clone, Serialize)]
pub struct ReportReceipt {
    pub artifacts: Vec<String>,
}

/// `team_info` 的返回:供上下文压缩后重新读取(方案 4.2)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamInfo {
    pub cycle: u32,
    pub cwd: String,
    pub public: String,
    pub shared: String,
    pub overview: String,
    pub team: TeamId,
    pub rules: String,
    pub task: TaskId,
    pub task_dir: String,
    pub assignment: Option<AssignmentId>,
    pub brief: Option<String>,
    pub done_criteria: Option<String>,
    pub allow_delegate: bool,
    pub handoff: Option<Handoff>,
}

/// 交接材料与当前执行说明分开，避免将原始信封中被修改的指令再次投递。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Handoff {
    pub request_id: DelegationId,
    pub requester: AssignmentId,
    pub mode: DelegateMode,
    pub refs: Vec<String>,
}

impl From<&DelegationInfo> for Handoff {
    fn from(request: &DelegationInfo) -> Self {
        let envelope = &request.envelope;
        Self {
            request_id: request.id.clone(),
            requester: request.requester.clone(),
            mode: envelope.mode,
            refs: envelope.refs.clone(),
        }
    }
}

/// 命令工具调用的立即返回(R-TOOL-3)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolAccepted {
    pub request: ToolRequestId,
    pub state: ToolRequestState,
    /// 提示语:结果反映命令开始时的工作目录状态;完成后会收到一条系统消息。
    pub note: String,
}

// ---------------------------------------------------------------------------
// 结构层:任务树(`status` / `tasks/get` / `tasks/list` / 总览)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskInfo {
    pub cycle: u32,
    pub cycle_started_at: String,
    pub workspace_mode: String,
    pub archive: ArchiveStatus,
    pub memory: Option<crate::config::MemorySelection>,
    pub max_turns: u32,
    pub max_cards: u32,
    pub hint_dispatch: bool,
    pub card_count: u32,
    pub recovery_pending: bool,
    /// 存在可由用户显式恢复的中断或挂起。恢复时仍须检查会话。
    pub recovery_available: bool,
    pub task_dir: String,
    pub id: TaskId,
    pub team: TeamId,
    pub title: String,
    pub driver: Driver,
    pub state: TaskState,
    pub wait_reason: Option<String>,
    pub superagent_session: Option<SessionId>,
    pub cost_usd: Option<f64>,
    pub usage: Option<crate::event::TokenUsage>,
    pub wakeups: u32,
    pub created_at: String,
    pub updated_at: String,
    pub ended_at: Option<String>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssignmentInfo {
    pub cycle: u32,
    pub dispatch_method: String,
    pub id: AssignmentId,
    pub task: TaskId,
    pub member: MemberId,
    /// 实际工作目录，分派尚未建立会话时为空。
    pub cwd: Option<String>,
    pub session: Option<SessionId>,
    pub continue_of: Option<AssignmentId>,
    /// 明确派发为 `me` 或 `superagent`，按建议派发为 `member`。
    pub created_by: String,
    pub created_at: String,
    pub request: Option<DelegationId>,
    pub done_criteria: Option<String>,
    pub state: AssignmentState,
    pub wait_reason: Option<String>,
    pub brief: String,
    pub branch: Option<String>,
    pub turns: u32,
    /// 轮次已结束，没有报告终态或待办。
    pub unreported: bool,
    /// 最后一次 report。
    pub report: Option<ReportParams>,
    /// 当前活动:最近一次工具调用的标题(R-API-6)。
    pub activity: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    /// 这次分派名下的工具请求,在任务树中显示在调用方下面(R-TOOL-6)。
    pub tool_requests: Vec<ToolRequestInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRequestInfo {
    pub trigger: Option<crate::config::HookTrigger>,
    pub program: Option<String>,
    pub program_sha256: Option<String>,
    pub error: Option<String>,
    pub result: Option<serde_json::Value>,
    pub id: ToolRequestId,
    pub tool: String,
    pub args: serde_json::Value,
    pub state: ToolRequestState,
    pub exit_code: Option<i32>,
    pub log_path: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
}

/// `status` / `tasks/get` 的返回:任务树(分派、工具请求、待处理项、驱动方)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskTree {
    pub completion_history: Vec<Completion>,
    pub requirements: Vec<Requirement>,
    pub reopen_preview: Option<ReopenPreview>,
    #[serde(default)]
    pub eligible_members: Vec<String>,
    #[serde(default)]
    pub approvals: Vec<AttentionItem>,
    pub board: BoardPlan,
    pub deliveries: Vec<crate::event::Delivery>,
    pub sessions: Vec<crate::router::SessionInfo>,
    pub task: TaskInfo,
    pub assignments: Vec<AssignmentInfo>,
    pub delegations: Vec<DelegationInfo>,
    /// 本任务未处理的待处理项。给 superagent 的 `status` 里为空(权限请求不经过它,R-AUTH-1)。
    pub attention: Vec<AttentionItem>,
    /// 业务事件表的当前 seq,即 `task:<id>` 资源的游标。
    pub cursor: i64,
}

/// `board/get` 的返回(需求设计 3.3“总览”)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Board {
    /// 运行中的实例进程数 / 上限。
    pub agents_running: u32,
    pub running: Vec<TaskTree>,
    pub queued: Vec<TaskInfo>,
    /// 最近完成的若干个任务。
    pub recent: Vec<TaskInfo>,
    pub teams: Vec<TeamId>,
    /// 不属于任务的直接对话数量。
    pub direct_sessions: u32,
    pub cursor: i64,
}

/// 卡片标识在同一任务内稳定。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BoardCard {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub brief: String,
    #[serde(default)]
    pub done_criteria: String,
    pub max_turns: Option<u32>,
    /// 续接同一任务内的已结束分派。
    pub continue_of: Option<String>,
    pub member: Option<MemberId>,
    pub request_id: Option<DelegationId>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishedCard {
    pub cycle: u32,
    pub card: BoardCard,
    pub version: i64,
    pub assignment: Option<AssignmentId>,
    pub issue: Option<String>,
    pub basis: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct BoardPlan {
    #[serde(default)]
    pub preparing: Vec<String>,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    pub controls: Vec<CardControl>,
    #[serde(default)]
    pub phases: Vec<CardPhase>,
    pub revision: i64,
    pub published: Vec<PublishedCard>,
    pub history: Vec<PublishedCard>,
    pub hold: Option<String>,
    pub reason: Option<String>,
    pub edit_blocked: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeSelection {
    pub task: TaskId,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitWorktree {
    pub task: TaskId,
    pub expected_cycle: u32,
    pub paths: Vec<String>,
    pub message: String,
    pub preview: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishOutcome {
    pub task: TaskId,
    pub expected_cycle: u32,
    pub source: String,
    pub target: String,
    pub preview: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetaSelection {
    pub team: TeamId,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitMeta {
    pub team: TeamId,
    pub paths: Vec<String>,
    pub message: String,
    pub preview: String,
}

#[derive(Debug, Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BoardAction {
    Pause,
    Resume,
    Edit,
    EditPaused,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ControlCard {
    pub task: TaskId,
    pub revision: i64,
    pub card: Option<String>,
    pub action: BoardAction,
    pub member: Option<MemberId>,
    pub brief: Option<String>,
    pub done_criteria: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardControl {
    pub card: String,
    pub paused: bool,
    pub released: bool,
    pub brief: Option<String>,
    pub done_criteria: Option<String>,
    pub changed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CardPhase {
    pub card: String,
    pub state: String,
    pub at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ArchiveStatus {
    pub pending: bool,
    pub error: Option<String>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Completion {
    pub cycle: u32,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub summary: Option<String>,
    pub event_seq: Option<i64>,
    pub deliverables: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Requirement {
    pub cycle: u32,
    pub text: String,
    pub done_criteria: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Quota {
    pub used: u32,
    pub limit: u32,
    pub remaining: u32,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReopenPreview {
    pub uncertain: u32,
    pub cards: Quota,
    pub tools: std::collections::BTreeMap<String, Quota>,
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CycleRef {
    pub task: TaskId,
    pub expected_cycle: u32,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReopenTask {
    pub task: TaskId,
    pub expected_cycle: u32,
    pub reason: Option<String>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AddRequirement {
    pub task: TaskId,
    pub expected_cycle: u32,
    pub text: String,
    pub done_criteria: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PromptMember {
    pub task: TaskId,
    pub expected_cycle: u32,
    pub member: MemberId,
    pub content: Vec<crate::event::PromptBlock>,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MemberDelivery {
    pub session: SessionId,
    pub delivery_id: String,
}

/// 带队人以受限范围内的相对路径检查任务材料。
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceScope {
    Task,
    Public,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceQuery {
    pub scope: WorkspaceScope,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub offset: u64,
    pub limit: Option<usize>,
}

/// Agent 只能提供候选字段。来源、接收位置和轮次由工具通道确定。
#[derive(Deserialize, JsonSchema)]
pub struct MemoryProposal {
    #[serde(default)]
    pub sources: Vec<crate::memory::DraftRef>,
    #[serde(flatten)]
    pub candidate: crate::memory::Candidate,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MemoryRead {
    pub block: Option<String>,
    pub key: Option<String>,
    pub items: Option<Vec<crate::memory::ReadItem>>,
    /// 沿正文中的引用查阅时，提供本轮已读条目。服务端重新核对版本和实际关联。
    pub via: Option<crate::memory::ReadItem>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftList {
    pub task: Option<TaskId>,
    pub cycle: Option<u32>,
    pub cursor: Option<usize>,
    pub limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DraftLookup {
    pub proposal_id: String,
    pub expected_revision: Option<u64>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DreamingList {
    pub cursor: Option<usize>,
    pub limit: Option<usize>,
}
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DreamingCheck {
    pub block: String,
    pub key: String,
    pub entry_version: String,
    #[serde(default)]
    pub insufficient: bool,
    #[serde(default)]
    pub investigate: bool,
}
#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuggestedTask {
    pub title: String,
    pub prompt: String,
    pub refs: Vec<crate::config::MemoryRef>,
    pub deliverables: String,
}

pub(crate) enum MemoryTool {
    List,
    Describe(String),
    Search(crate::memory::Browse),
    Read(MemoryRead),
    Propose(Box<MemoryProposal>),
    Drafts(DraftList),
    Draft(DraftLookup, bool),
    Dreaming(DreamingList),
    Check(DreamingCheck),
    Suggest(SuggestedTask),
}
