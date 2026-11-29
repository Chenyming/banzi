//! 限额(方案 4.6;R-LIM-*)。纯检查函数:输入当前计数和配置,输出能不能做。
//! 计数从 SQLite 读(`tasks.wakeups`、`assignments` 的行数和状态、`tool_requests` 的行数),
//! 不在内存里另存一份。
//!
//! | 层级 | 限制 | 超出时 |
//! |---|---|---|
//! | 全局 | `max_agents_total`(实例进程) | 排队 |
//! | 项目组 | `max_concurrent_tasks` | 新任务排队 |
//! | 任务 | `max_workers`(并发成员数) | 分派排队 |
//! | 任务 | 分派总数、失败分派数、唤醒次数、费用上限 | 任务转“等待我” |
//! | 分派 | 轮次上限、墙钟上限(全局默认,`assign` 可指定更小值) | 分派失败,通知驱动方 |
//! | 成员 | `max_instances` | 排队 |
//! | 工具 | `max_calls_per_task`;可选 `timeout_minutes` | 返回错误或超时 |
//! | 深度 | 成员不能再分派 | 工具不提供(`tools::catalog`) |

use crate::config::{LimitsConfig, TeamConfig};
use crate::error::{Error, Result};

/// 一个任务当前的计数。
#[derive(Debug, Clone, Default)]
pub struct TaskCounters {
    pub assignments_total: u32,
    pub assignments_failed: u32,
    pub assignments_active: u32,
    pub wakeups: u32,
    pub cost_usd: f64,
}

/// 排队的原因;写进 `wait_reason`,在任务树里显示(R-LIM-1:排队状态可见)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueReason {
    /// 全局实例进程已满。
    AgentsTotal,
    /// 任务内并发成员数已满。
    TaskWorkers,
    /// 该成员的实例都在忙。
    MemberInstances,
    /// 等待直接写入的租约(方案 5.4);`holder` 是占用它的任务标题。
    WriteLease { holder: String },
    /// 成员熔断中。
    Breaker { reason: String },
}

impl QueueReason {
    pub fn describe(&self) -> String {
        match self {
            QueueReason::AgentsTotal => "等待进程名额".into(),
            QueueReason::TaskWorkers => "等待任务内的并发名额".into(),
            QueueReason::MemberInstances => "等待该成员的空闲实例".into(),
            QueueReason::WriteLease { holder } => format!("等待写入权,正被任务「{holder}」占用"),
            QueueReason::Breaker { reason } => format!("熔断中:{reason}"),
        }
    }
}

/// 新建分派前:分派总数上限。超出时返回 `LimitExceeded`,调用方把任务转“等待我”(R-LIM-2)。
pub fn check_new_assignment(limits: &LimitsConfig, counters: &TaskCounters) -> Result<()> {
    if counters.assignments_total >= limits.default_task_max_assignments {
        return Err(Error::LimitExceeded(format!(
            "任务的分派总数已达上限 {}",
            limits.default_task_max_assignments
        )));
    }
    Ok(())
}

/// 任务级限额是否已超出(失败分派数、唤醒次数、费用)。返回超出的原因。
pub fn task_exceeded(limits: &LimitsConfig, counters: &TaskCounters) -> Option<String> {
    if counters.assignments_failed >= limits.default_task_max_failed {
        return Some(format!("失败的分派已达 {} 个", counters.assignments_failed));
    }
    if counters.wakeups >= limits.default_task_max_wakeups {
        return Some(format!(
            "唤醒次数已达上限 {}",
            limits.default_task_max_wakeups
        ));
    }
    if let Some(max) = limits.default_task_max_cost_usd
        && counters.cost_usd >= max
    {
        // 费用超出时暂停而不是失败(R-LIM-5)。
        return Some(format!("费用 ${:.2} 已达上限 ${max:.2}", counters.cost_usd));
    }
    None
}

/// 分派实际生效的轮次和墙钟上限:`assign` 指定的值只能更小(方案 4.6)。
pub fn effective_assignment_limits(
    limits: &LimitsConfig,
    max_turns: Option<u32>,
    max_minutes: Option<u32>,
) -> (u32, u32) {
    let turns = max_turns
        .map(|value| value.min(limits.default_assignment_max_turns))
        .unwrap_or(limits.default_assignment_max_turns);
    let minutes = max_minutes
        .map(|value| value.min(limits.default_assignment_max_minutes))
        .unwrap_or(limits.default_assignment_max_minutes);
    (turns, minutes)
}

/// 任务内并发成员数是否还有名额。
pub fn task_has_worker_slot(team: &TeamConfig, counters: &TaskCounters) -> bool {
    counters.assignments_active < team.superagent.max_workers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assign_can_only_lower_limits() {
        let limits = LimitsConfig::default();
        assert_eq!(effective_assignment_limits(&limits, None, None), (50, 120));
        assert_eq!(
            effective_assignment_limits(&limits, Some(10), Some(500)),
            (10, 120)
        );
    }

    #[test]
    fn wakeup_limit_suspends_task() {
        let limits = LimitsConfig::default();
        let counters = TaskCounters {
            wakeups: 30,
            ..Default::default()
        };
        assert!(task_exceeded(&limits, &counters).unwrap().contains("唤醒"));
        assert!(task_exceeded(&limits, &TaskCounters::default()).is_none());
    }
}
