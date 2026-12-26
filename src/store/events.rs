//! 业务事件(R-REC-3、N-SEC-3)。追加式;任务树、审计、“需要我处理”、
//! 从任务生成模板(方案 4.9)、任务级交还时的摘要(方案 4.8)都从这张表读。
//!
//! R-TASK-12 的验收口径:同一个操作由我(CLI)和 superagent(MCP)各做一次,
//! 事件记录除 `actor` 外相同。所以事件只能在 `orchestrator` 的操作内部写,
//! 不能在 CLI、api、tools 这些入口层写。

use crate::ids::{AssignmentId, SessionId, TaskId, TeamId};
use serde::{Deserialize, Serialize};

macro_rules! event_kinds {
    ($($variant:ident => $name:literal),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum EventKind { $($variant),* }

        impl EventKind {
            pub fn as_str(self) -> &'static str {
                match self { $(EventKind::$variant => $name),* }
            }
        }
    };
}

event_kinds! {
    // 任务
    TaskSettingsChanged => "task_settings_changed",
    TaskCreated => "task_created",
    RequirementAdded => "requirement_added",
    OutcomePublished => "outcome_published",
    TaskStateChanged => "task_state_changed",
    TaskUsageRecorded => "task_usage_recorded",
    PlanSubmitted => "plan_submitted",
    PlanDecided => "plan_decided",
    PlanFileTampered => "plan_file_tampered",
    TaskTakenOver => "task_taken_over",
    TaskHandedOver => "task_handed_over",
    // 分派
    BoardChanged => "board_changed",
    AssignmentCreated => "assignment_created",
    AssignmentStateChanged => "assignment_state_changed",
    ReportRejected => "report_rejected",
    DeliveryStateChanged => "delivery_state_changed",
    AssignmentReported => "assignment_reported",
    MessageSent => "message_sent",
    MetaCommitted => "meta_committed",
    ToolsCommitted => "tools_committed",
    WorktreeCommitted => "worktree_committed",
    AutoCommitted => "auto_committed",
    // 合并
    MergeProposed => "merge_proposed",
    MergeStarted => "merge_started",
    MergeStepDone => "merge_step_done",
    WorktreesCleaned => "worktrees_cleaned",
    MergeStopped => "merge_stopped",
    // 命令工具
    ToolRequested => "tool_requested",
    ToolStateChanged => "tool_state_changed",
    WorktreeSetupFinished => "worktree_setup_finished",
    DelegationRequested => "delegation_requested",
    DelegationStateChanged => "delegation_state_changed",
    AssignmentReplayChanged => "assignment_replay_changed",
    // 授权与问题
    PermissionDecided => "permission_decided",
    QuestionAsked => "question_asked",
    QuestionAnswered => "question_answered",
    AccessRequested => "access_requested",
    // 待处理项
    AttentionAdded => "attention_added",
    AttentionResolved => "attention_resolved",
    // 唤醒与限额
    WakeDelivered => "wake_delivered",
    LimitExceeded => "limit_exceeded",
    // 会话与控制权
    SessionCreated => "session_created",
    SessionClosed => "session_closed",
    SessionTakenOver => "session_taken_over",
    SessionHandedBack => "session_handed_back",
    // 实例、租约、熔断、配置、恢复
    InstanceStarted => "instance_started",
    InstanceExited => "instance_exited",
    LeaseAcquired => "lease_acquired",
    LeaseReleased => "lease_released",
    BreakerOpened => "breaker_opened",
    BreakerReset => "breaker_reset",
    ConfigChanged => "config_changed",
    DaemonRecovered => "daemon_recovered",
    // 技能与记忆
    SkillLoaded => "skill_loaded",
    SkillSourceRefreshed => "skill_source_refreshed",
    RoleReloaded => "role_reloaded",
    MemoryProposed => "memory_proposed",
    MemoryDecided => "memory_decided",
    MemorySourceChanged => "memory_source_changed",
    MemoryReviewed => "memory_reviewed",
}

/// 谁做的。与 `orchestrator::ops::Caller` 对应,但只保留角色,不带会话细节。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Actor {
    Me,
    Superagent,
    Member,
    System,
}

impl Actor {
    pub fn as_str(self) -> &'static str {
        match self {
            Actor::Me => "me",
            Actor::Superagent => "superagent",
            Actor::Member => "member",
            Actor::System => "system",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BusinessEvent {
    pub kind: EventKind,
    pub actor: Actor,
    pub team: Option<TeamId>,
    pub task: Option<TaskId>,
    pub assignment: Option<AssignmentId>,
    pub session: Option<SessionId>,
    /// 事件特有的数据。每种事件的字段在实现时定下来,并写进 docs/api/(`tasks/trace` 会原样返回)。
    pub data: serde_json::Value,
}

impl BusinessEvent {
    pub fn new(kind: EventKind, actor: Actor) -> Self {
        Self {
            kind,
            actor,
            team: None,
            task: None,
            assignment: None,
            session: None,
            data: serde_json::Value::Null,
        }
    }
}
