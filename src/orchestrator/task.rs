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
    /// 我驱动。superagent 只在用户发起的轮次内执行编排，重开后按需启动。
    #[default]
    Me,
    /// superagent 驱动。
    Superagent,
    /// superagent 驱动、我随时介入;我的每个编排操作以“系统”消息告知它(R-TASK-13)。
    Collab,
}

impl Driver {
    /// 是否让系统自动唤醒 superagent。
    pub fn auto_wake(self) -> bool {
        !matches!(self, Driver::Me)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    /// 新建，等待启动带队会话，`wait_reason = "queued"`。
    New,
    /// 执行中。
    Running,
    /// 等待我处理 ask_me 或中断。原因记在 `wait_reason`。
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

    /// 允许创建分派的状态。运行阶段接受分派。
    pub fn accepts_assignments(self) -> bool {
        matches!(self, TaskState::Running)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskEvent {
    /// superagent 会话就绪(驱动方为 superagent / collab,带队会话已启动)。
    SuperagentReady,
    StartupFailed,
    /// 驱动方为我,带队会话已启动。
    StartedByMe,
    /// 需要我处理才能继续。
    Suspended,
    /// 我处理后继续。
    Resumed,
    Reopened,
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
        (S::New, E::SuperagentReady) => S::Running,
        (S::New, E::StartedByMe) => S::Running,
        (S::Running | S::WaitingForMe, E::Suspended) => S::WaitingForMe,
        (S::WaitingForMe, E::Resumed) => S::Running,
        (S::Running, E::Finished) => S::Done,
        (S::Done, E::Reopened) => S::Running,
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
        for event in [E::SuperagentReady, E::Finished] {
            state = transition(state, event).unwrap();
        }
        assert_eq!(state, S::Done);
    }

    #[test]
    fn me_driven_starts_running() {
        assert_eq!(transition(S::New, E::StartedByMe).unwrap(), S::Running);
    }

    #[test]
    fn cannot_finish_while_waiting_or_after_end() {
        assert!(transition(S::WaitingForMe, E::Finished).is_err());
        assert!(transition(S::Done, E::Cancelled).is_err());
    }

    #[test]
    fn cancel_from_any_non_terminal_state() {
        for state in [S::New, S::Running, S::WaitingForMe] {
            assert_eq!(transition(state, E::Cancelled).unwrap(), S::Cancelled);
        }
    }

    #[test]
    fn assignments_only_while_running() {
        assert!(S::Running.accepts_assignments());
        assert!(!S::WaitingForMe.accepts_assignments());
    }
}
