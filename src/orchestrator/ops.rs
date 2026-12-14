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

use crate::config::WriteMode;
use crate::ids::{
    AssignmentId, CapabilityRequestId, MemberId, SessionId, TaskId, TeamId, ToolRequestId,
};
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

/// `sessions/create`:只用于不属于任务的直接对话;任务内的成员会话一律经 `assign` 创建(R-TASK-15)。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateSessionParams {
    pub team: TeamId,
    pub member: MemberId,
    /// 旧请求字段。系统为直接对话分配独立 worktree，有值时拒绝。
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
    pub task: TaskId,
    pub member: MemberId,
    pub brief: String,
    pub done_criteria: Option<String>,
    pub result_format: Option<String>,
    pub max_turns: Option<u32>,
    pub max_minutes: Option<u32>,
    pub idempotency_key: Option<String>,
    pub request_id: Option<CapabilityRequestId>,
    #[serde(default)]
    pub after: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<CardInput>,
    pub continue_of: Option<String>,
    #[serde(default)]
    pub review_of: Vec<String>,
}

/// 执行记录只存实际绑定的分派。协议入口通过 DirectCard 引用当前卡片。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AssignParams {
    pub task: Option<TaskId>,
    /// 成员 ID,只能从项目组名单中选。
    pub member: MemberId,
    #[serde(default)]
    pub after: Vec<AssignmentId>,
    #[serde(default)]
    pub inputs: Vec<ArtifactInput>,
    pub idempotency_key: Option<String>,
    /// 关联待分派的委派信封。
    #[serde(rename = "request_id")]
    pub request: Option<CapabilityRequestId>,
    /// 任务说明:要做什么、背景、相关文件。成员看不到你的对话,说明要自足。
    pub brief: String,
    /// 完成标准。
    pub done_criteria: Option<String>,
    /// 希望 report 里的结构化结果包含哪些字段。
    pub result_format: Option<String>,
    /// 内部记录中的工作目录标识。新分派由系统分配独立 worktree。
    #[schemars(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    /// 续接本任务中同一成员的上一次分派(已完成或失败),保留它的会话上下文和分支。
    pub continue_of: Option<AssignmentId>,
    /// 审查类分派:要读哪些分派的 worktree(只读加入目录列表,R-WS-4)。
    pub review_of: Option<Vec<AssignmentId>>,
    /// 轮次上限,只能小于全局默认值。
    pub max_turns: Option<u32>,
    /// 墙钟上限(分钟),只能小于全局默认值。
    pub max_minutes: Option<u32>,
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
    pub request: Option<CapabilityRequestId>,
    pub assignment: Option<AssignmentId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AssignmentReplayParams {
    pub task: TaskId,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityRequestState {
    Pending,
    Assigned,
    Done,
    Failed,
    Cancelled,
    TimedOut,
    Interrupted,
}

impl CapabilityRequestState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Assigned)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityRequestInfo {
    pub envelope: DelegateParams,
    pub id: CapabilityRequestId,
    pub task: TaskId,
    pub requester: AssignmentId,
    pub assignment: Option<AssignmentId>,
    pub capability: String,
    pub args: serde_json::Value,
    pub state: CapabilityRequestState,
    pub report: Option<ReportParams>,
    pub reason: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestResult {
    Capability(Box<CapabilityRequestInfo>),
    Command(ToolRequestInfo),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LookupResult {
    Capability(Box<CapabilityRequestInfo>),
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

/// 我调用 `tasks/merge`:直接执行。superagent 调用 `propose_merge`:进入待处理项等我确认。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MergeParams {
    pub task: Option<TaskId>,
    /// 通过成员名选择任务内成员分支及顺序。省略时合并全部待合并分支。
    #[serde(default)]
    pub members: Vec<MemberId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FinishParams {
    pub task: Option<TaskId>,
    /// 任务总结。
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FailParams {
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

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ArtifactInput {
    pub from_assignment: AssignmentId,
    pub artifact: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DelegateParams {
    pub summary: String,
    pub brief: String,
    pub done_criteria: String,
    pub result_format: Option<String>,
    #[serde(default)]
    pub refs: Vec<String>,
    pub target_hint: Option<String>,
    pub kind: Option<String>,
    pub args: Option<serde_json::Value>,
}

/// 唯一的上报途径;系统不解析回复文本(R-TASK-7)。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReportParams {
    pub request_id: Option<CapabilityRequestId>,
    pub status: ReportStatus,
    /// 一句话总结;分派结束时用作自动提交的提交信息。
    pub summary: String,
    /// 结构化结果,按分派说明里的结果格式填写。
    #[serde(default)]
    pub result: serde_json::Value,
    /// 产出文件:相对于任务交付目录的文件或子目录。
    #[serde(default)]
    pub artifacts: Vec<String>,
}

/// `team_info` 的返回:供上下文压缩后重新读取(方案 4.2)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamInfo {
    pub overview: String,
    pub team: TeamId,
    pub rules: String,
    pub task: TaskId,
    pub task_dir: String,
    pub assignment: AssignmentId,
    pub brief: String,
    pub done_criteria: Option<String>,
    pub result_format: Option<String>,
    pub capability_requests: Vec<String>,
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
    pub recovery_pending: bool,
    /// 存在可由用户显式恢复的中断或挂起。恢复时仍须检查限额和会话。
    pub recovery_available: bool,
    pub legacy_artifacts: bool,
    pub task_dir: String,
    pub id: TaskId,
    pub team: TeamId,
    pub title: String,
    pub driver: Driver,
    pub state: TaskState,
    pub wait_reason: Option<String>,
    pub assignment_replay: bool,
    pub superagent_session: Option<SessionId>,
    pub cost_usd: f64,
    pub wakeups: u32,
    pub created_at: String,
    pub updated_at: String,
    pub ended_at: Option<String>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssignmentInfo {
    pub after: Vec<AssignmentId>,
    pub inputs: Vec<ArtifactInput>,
    pub id: AssignmentId,
    pub task: TaskId,
    pub member: MemberId,
    /// 实际工作目录，分派尚未建立会话时为空。
    pub cwd: Option<String>,
    pub session: Option<SessionId>,
    pub continue_of: Option<AssignmentId>,
    /// `me`、`superagent` 或历史代分派的 `system`。
    pub created_by: String,
    pub created_at: String,
    pub request: Option<CapabilityRequestId>,
    pub replay_basis: Option<serde_json::Value>,
    pub done_criteria: Option<String>,
    pub state: AssignmentState,
    pub wait_reason: Option<String>,
    pub brief: String,
    pub workdir: Option<String>,
    pub mode: Option<WriteMode>,
    pub branch: Option<String>,
    pub turns: u32,
    /// 最后一次 report。
    pub report: Option<ReportParams>,
    pub merged: bool,
    /// 当前活动:最近一次工具调用的标题(R-API-6)。
    pub activity: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    /// 这次分派名下的工具请求,在任务树中显示在调用方下面(R-TOOL-6)。
    pub tool_requests: Vec<ToolRequestInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolRequestInfo {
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
    pub board: BoardPlan,
    pub deliveries: Vec<crate::event::Delivery>,
    pub sessions: Vec<crate::router::SessionInfo>,
    pub task: TaskInfo,
    pub assignments: Vec<AssignmentInfo>,
    pub capability_requests: Vec<CapabilityRequestInfo>,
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

/// 卡片标识在同一需求内稳定。硬依赖和产物输入引用卡片标识。
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct BoardCard {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub brief: String,
    #[serde(default)]
    pub done_criteria: String,
    pub result_format: Option<String>,
    pub max_turns: Option<u32>,
    pub max_minutes: Option<u32>,
    /// 引用同一任务内的卡片标识。续接沿用该卡成员。
    pub continue_of: Option<String>,
    #[serde(default)]
    pub review_of: Vec<String>,
    pub member: Option<MemberId>,
    #[serde(default)]
    pub after: Vec<String>,
    #[serde(default)]
    pub inputs: Vec<CardInput>,
    pub request_id: Option<CapabilityRequestId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
pub struct CardInput {
    pub card: String,
    pub artifact: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum BoardAction {
    Save,
    Publish,
    PublishOnly,
    Pause,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct EditBoard {
    pub task: TaskId,
    pub revision: i64,
    pub action: BoardAction,
    pub preview: Option<String>,
    /// save 保存完整草稿。publish 发布已保存版本。
    pub cards: Option<Vec<BoardCard>>,
    /// 暂停后由用户显式选择按原说明重新执行的卡片。
    #[serde(default)]
    pub redo: Vec<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardValidation {
    pub revision: i64,
    pub valid: bool,
    pub errors: Vec<BoardIssue>,
    pub warnings: Vec<BoardIssue>,
    pub impact: BoardImpact,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ValidateBoard {
    pub task: TaskId,
    pub revision: i64,
    #[serde(default)]
    pub redo: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoardIssue {
    pub card: Option<String>,
    pub field: String,
    pub message: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct BoardImpact {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub modified: Vec<String>,
    pub affected_completed: Vec<String>,
    pub rebind_queued: Vec<String>,
    pub unchanged: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishedCard {
    /// 仅终态后发布的记忆整理卡具有独立会话和状态。
    pub curation_state: Option<String>,
    pub curation_session: Option<SessionId>,
    pub card: BoardCard,
    pub version: i64,
    pub assignment: Option<AssignmentId>,
    pub issue: Option<String>,
    pub basis: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct BoardPlan {
    pub revision: i64,
    pub draft: Vec<BoardCard>,
    pub published: Vec<PublishedCard>,
    pub history: Vec<PublishedCard>,
    pub hold: Option<String>,
    pub reason: Option<String>,
    pub drain: Vec<AssignmentId>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DispatchChoice {
    pub card: String,
    /// 候选成员。信息不足时省略并在 reason 中说明。
    pub member: Option<MemberId>,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CardProposal {
    pub brief: String,
    pub done_criteria: String,
}
