//! 任务状态机(方案 4.4)。纯函数,不碰存储和 IO;`Orchestrator` 在锁内调用它,
//! 迁移成功后把新状态和一条 `TaskStateChanged` 事件写进同一个事务。

use crate::error::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// 驱动方(R-TASK-11):现在由谁编排这个任务。我和 superagent 是对等的编排者,
/// **默认是我**;需要时我让 superagent 接入(`hand_over`),也可以随时拿回来(`take_over`)。
/// 流程固定的任务(模板)可以一开始就交给 superagent。驱动方在任务进行中可以切换(R-TASK-14)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Driver {
    /// 我驱动。superagent 不被唤醒,它的编排调用被拒绝;它的会话可能还没启动过。
    #[default]
    Me,
    /// superagent 驱动。
    Superagent,
    /// superagent 驱动、我随时介入;我的每个编排操作以“系统”消息告知它(R-TASK-13)。
    Collab,
}

impl Driver {
    /// 这种驱动方下 superagent 是否在编排(要不要唤醒它、接受它的编排调用)。
    pub fn has_superagent(self) -> bool {
        !matches!(self, Driver::Me)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// 新建。项目组并发任务数已满时停在这里排队(R-TASK-9),`wait_reason = "queued"`。
    New,
    /// 规划中:superagent 会话就绪,还没提交计划。
    Planning,
    /// 待批准计划。
    AwaitingPlan,
    /// 执行中。
    Running,
    /// 等待我:限额超出、ask_me、合并待确认、中断。原因记在 `wait_reason`。
    WaitingForMe,
    Done,
    Failed,
    Cancelled,
}

impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            TaskState::Done | TaskState::Failed | TaskState::Cancelled
        )
    }

    /// 允许创建分派的状态。计划未批准时 `assign` 返回错误(R-TASK-2)。
    pub fn accepts_assignments(self) -> bool {
        matches!(self, TaskState::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskEvent {
    /// superagent 会话就绪(驱动方为 superagent / collab,且已拿到并发名额)。
    SuperagentReady,
    StartupFailed,
    /// 驱动方为我,且已拿到并发名额。
    StartedByMe,
    /// 提交计划;任务开启了计划审批。
    PlanSubmitted,
    /// 任务未开启计划审批:superagent 就绪后直接进入执行。
    PlanNotRequired,
    PlanApproved,
    PlanRejected,
    /// 需要我处理才能继续。
    Suspended,
    /// 我处理后继续。
    Resumed,
    Finished,
    Failed,
    Cancelled,
}

/// 状态迁移表。不在表里的组合返回 `InvalidState`。
///
/// 与方案 4.4 的图相比有一处放宽:取消可以从任何非终态发起(图里只画了执行中和等待我,
/// 但 R-TASK-6 写的是“我可以随时取消任务”,以需求为准)。
pub fn transition(state: TaskState, event: TaskEvent) -> Result<TaskState> {
    use TaskEvent as E;
    use TaskState as S;
    let next = match (state, event) {
        (S::New, E::StartupFailed) => S::WaitingForMe,
        (S::New, E::SuperagentReady) => S::Planning,
        (S::New, E::StartedByMe) => S::Running,
        (S::Planning, E::PlanSubmitted) => S::AwaitingPlan,
        (S::Planning, E::PlanNotRequired) => S::Running,
        (S::AwaitingPlan, E::PlanApproved) => S::Running,
        (S::AwaitingPlan, E::PlanRejected) => S::Planning,
        (S::Running, E::Suspended) => S::WaitingForMe,
        (S::WaitingForMe, E::Resumed) => S::Running,
        (S::Running, E::Finished) => S::Done,
        (S::Running, E::Failed) => S::Failed,
        (state, E::Cancelled) if !state.is_terminal() => S::Cancelled,
        _ => {
            return Err(Error::InvalidState(format!(
                "任务处于 {state:?},不能 {event:?}"
            )));
        }
    };
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use TaskEvent as E;
    use TaskState as S;

    #[test]
    fn superagent_driven_happy_path() {
        let mut state = S::New;
        for event in [
            E::SuperagentReady,
            E::PlanSubmitted,
            E::PlanApproved,
            E::Finished,
        ] {
            state = transition(state, event).unwrap();
        }
        assert_eq!(state, S::Done);
    }

    #[test]
    fn me_driven_skips_planning() {
        assert_eq!(transition(S::New, E::StartedByMe).unwrap(), S::Running);
    }

    #[test]
    fn rejected_plan_goes_back_to_planning() {
        assert_eq!(
            transition(S::AwaitingPlan, E::PlanRejected).unwrap(),
            S::Planning
        );
    }

    #[test]
    fn cannot_finish_while_waiting_or_after_end() {
        assert!(transition(S::WaitingForMe, E::Finished).is_err());
        assert!(transition(S::Done, E::Cancelled).is_err());
        assert!(transition(S::AwaitingPlan, E::Finished).is_err());
    }

    #[test]
    fn cancel_from_any_non_terminal_state() {
        for state in [
            S::New,
            S::Planning,
            S::AwaitingPlan,
            S::Running,
            S::WaitingForMe,
        ] {
            assert_eq!(transition(state, E::Cancelled).unwrap(), S::Cancelled);
        }
    }

    #[test]
    fn assignments_only_while_running() {
        assert!(S::Running.accepts_assignments());
        assert!(!S::AwaitingPlan.accepts_assignments());
        assert!(!S::WaitingForMe.accepts_assignments());
    }
}
