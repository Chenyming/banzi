//! 分派和工具请求的状态机(方案 4.4)。纯函数。
//!
//! **续接的表示:** `assign(continue_of = a_3)` 新建一条分派记录(新 ID,`continue_of` 指向
//! a_3),复用 a_3 的实例、会话和分支;a_3 本身停在终态不动。方案 4.4 图里的
//! “已完成 → 运行中:continue_of 续接”说的是会话接着跑,不是同一条记录回到运行中。
//! 这样事件表里每次分派都有独立的说明、结果和提交,从任务生成模板(方案 4.9)
//! 时也能直接读出续接关系。

use crate::error::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AssignmentState {
    /// 排队:等空闲实例、任务内并发名额,或成员熔断中。原因记在 `wait_reason`。
    Queued,
    Running,
    /// 等待工具结果(调用命令工具后结束了本轮)或等待写入权(直接写入的租约)。
    Waiting,
    /// 受阻:`report blocked` 或提问,等回答。
    Blocked,
    /// `report done` → 保存上报结果。
    Done,
    /// `report failed`;轮次或墙钟超限。
    Failed,
    Cancelled,
    /// daemon 或 agent 进程退出。
    Interrupted,
}

impl AssignmentState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            AssignmentState::Done
                | AssignmentState::Failed
                | AssignmentState::Cancelled
                | AssignmentState::Interrupted
        )
    }

    /// 可以被 `continue_of` 指向的状态(已完成、失败或取消)。
    pub fn can_be_continued(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignmentEvent {
    /// 拿到实例,会话已启动(或续接的会话已就绪),首条 prompt 已发出。
    Started,
    StartFailed,
    RecoveryRequested,
    /// 本轮结束时有未完成的工具请求,或在等写入权。
    WaitingBegan,
    /// 工具结果或写入权到了,唤醒消息已投递。
    Woken,
    /// `report blocked` 或提问。
    BlockedOn,
    /// 得到回答。
    Answered,
    ReportedDone,
    ReportedFailed,
    /// 轮次或墙钟超限(R-LIM-3)。
    LimitExceeded,
    Cancelled,
    /// daemon 或进程退出。
    Interrupted,
}

/// 与方案 4.4 的图相比的放宽(图只画了从“运行中”出发的边):取消、超限、中断可以从
/// 任何非终态发起,否则排队中或等工具结果的分派无法被取消,等待期间也无法触发墙钟上限。
pub fn transition(state: AssignmentState, event: AssignmentEvent) -> Result<AssignmentState> {
    use AssignmentEvent as E;
    use AssignmentState as S;
    let next = match (state, event) {
        (S::Interrupted, E::RecoveryRequested) => S::Queued,
        (S::Queued, E::StartFailed) => S::Failed,
        (S::Queued, E::Started) => S::Running,
        (S::Running, E::WaitingBegan) => S::Waiting,
        (S::Waiting, E::Woken) => S::Running,
        (S::Running, E::BlockedOn) => S::Blocked,
        (S::Blocked, E::Answered) => S::Running,
        (S::Running, E::ReportedDone) => S::Done,
        (S::Running, E::ReportedFailed) => S::Failed,
        (S::Running | S::Waiting | S::Blocked, E::LimitExceeded) => S::Failed,
        (S::Running | S::Waiting | S::Blocked, E::Interrupted) => S::Interrupted,
        (state, E::Cancelled) if !state.is_terminal() => S::Cancelled,
        _ => {
            return Err(Error::InvalidState(format!(
                "分派处于 {state:?},不能 {event:?}"
            )));
        }
    };
    Ok(next)
}

/// 工具请求:排队 → 执行中 → 已完成 / 失败 / 超时 / 已取消(daemon 退出时为已中断)。
/// 同一实例同一时间只执行一个命令工具,其余排队(R-TOOL-4)。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolRequestState {
    Queued,
    Running,
    /// 退出码为 0。
    Done,
    /// 非零退出。计入熔断(R-BRK-2)。
    Failed,
    /// 计入熔断。
    TimedOut,
    Cancelled,
    Interrupted,
}

impl ToolRequestState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, ToolRequestState::Queued | ToolRequestState::Running)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AssignmentEvent as E;
    use AssignmentState as S;

    #[test]
    fn tool_wait_round_trip_then_done() {
        let mut state = S::Queued;
        for event in [E::Started, E::WaitingBegan, E::Woken, E::ReportedDone] {
            state = transition(state, event).unwrap();
        }
        assert_eq!(state, S::Done);
        assert!(state.can_be_continued());
    }

    #[test]
    fn continuation_sources() {
        for state in [S::Done, S::Failed, S::Cancelled] {
            assert!(state.can_be_continued());
        }
        for state in [
            S::Running,
            S::Waiting,
            S::Queued,
            S::Blocked,
            S::Interrupted,
        ] {
            assert!(!state.can_be_continued());
        }
    }

    #[test]
    fn report_requires_running() {
        // 成员未在运行中调用 report done(例如排队中)不进入完成(R-TASK-7)。
        assert!(transition(S::Queued, E::ReportedDone).is_err());
        assert!(transition(S::Done, E::ReportedDone).is_err());
    }

    #[test]
    fn blocked_until_answered() {
        let state = transition(S::Running, E::BlockedOn).unwrap();
        assert_eq!(transition(state, E::Answered).unwrap(), S::Running);
    }

    #[test]
    fn limits_and_cancel_apply_while_waiting() {
        assert_eq!(transition(S::Waiting, E::LimitExceeded).unwrap(), S::Failed);
        assert_eq!(transition(S::Queued, E::Cancelled).unwrap(), S::Cancelled);
        assert_eq!(
            transition(S::Blocked, E::Interrupted).unwrap(),
            S::Interrupted
        );
        assert!(transition(S::Cancelled, E::Cancelled).is_err());
    }
}
