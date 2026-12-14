//! 这里只判断输入的状态，不查询数据库或执行外部操作。
use super::{assignment::AssignmentState as AS, task};
pub(super) mod publication;

pub(super) fn commit_message(
    task: &super::TaskId,
    a: &super::AssignmentInfo,
    card: &super::PublishedCard,
    report: &super::ReportParams,
    state: &str,
) -> String {
    let line = |v: &str| v.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "banzi({task}/{}): {}\n\nMember: {}\nCard: {}\nCard-Version: {}\nStatus: {state}",
        a.id,
        line(&report.summary),
        a.member,
        line(&card.card.key),
        card.version
    )
}

/// 暂停只放行已划入收尾的工作。未知状态保守停止。
pub(crate) fn may_advance(hold: Option<&str>, draining: bool) -> bool {
    match hold {
        None => true,
        Some("drain") => draining,
        _ => false,
    }
}

pub(crate) fn may_select(
    driver: task::Driver,
    assistance: bool,
    published: bool,
    replay: bool,
) -> bool {
    !assistance || driver.auto_wake() || published || replay
}

pub(crate) fn needs_intervention(state: &str, active_request: bool) -> bool {
    matches!(state, "failed" | "interrupted")
        || active_request && matches!(state, "cancelled" | "interrupted" | "timed_out")
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Dependency {
    Ready,
    Wait,
    NeedsUser,
}

/// 发布时可保留等待中的关系，创建实际执行记录时须已就绪。
pub(super) fn continuation(state: AS, member_matches: bool) -> Result<Dependency, &'static str> {
    if !member_matches {
        return Err("续接成员不匹配");
    }
    Ok(if state.can_be_continued() {
        Dependency::Ready
    } else if state == AS::Interrupted {
        Dependency::NeedsUser
    } else {
        Dependency::Wait
    })
}

pub(super) fn dependency(state: AS) -> Dependency {
    match state {
        AS::Done => Dependency::Ready,
        AS::Queued | AS::Running | AS::Waiting | AS::Blocked => Dependency::Wait,
        _ => Dependency::NeedsUser,
    }
}

/// 只有明确恢复可以清除中断，单纯发布不能使未处理的分派失去入口。
pub(super) fn publication_hold(
    interrupted: bool,
    publish_only: bool,
) -> (Option<&'static str>, Option<&'static str>) {
    match (interrupted, publish_only) {
        (true, _) => (
            Some("interrupted"),
            Some("仍有中断执行，等待用户恢复、重做或移除"),
        ),
        (false, true) => (Some("paused"), Some("已发布，等待用户继续")),
        (false, false) => (None, None),
    }
}

pub(super) fn recoverable(current: bool, state: AS) -> bool {
    current && state == AS::Interrupted
}

pub(super) fn end_blocker(
    cancel: bool,
    active: bool,
    requests: bool,
    cards: bool,
    merging: bool,
) -> Option<&'static str> {
    if cancel {
        None
    } else if merging {
        Some("任务正在合并")
    } else if active || requests {
        Some("仍有未结束的分派或协助请求")
    } else if cards {
        Some("任务板仍有未执行卡片")
    } else {
        None
    }
}

/// 按成员定位当前分支，分派 ID 仅用来关联执行记录和合并事件。
pub(super) fn merge_members(
    rows: &[super::AssignmentInfo],
    members: &[crate::ids::MemberId],
) -> crate::error::Result<Vec<crate::ids::AssignmentId>> {
    let mut seen = std::collections::HashSet::new();
    let mut pending = rows
        .iter()
        .rev()
        .filter(|a| a.branch.is_some() && seen.insert(&a.member) && !a.merged)
        .collect::<Vec<_>>();
    pending.reverse();
    let mut result = Vec::new();
    if members.is_empty() {
        result.extend(pending.iter().map(|a| a.id.clone()));
    } else {
        for member in members {
            let a = pending
                .iter()
                .find(|a| a.member == *member)
                .ok_or_else(|| {
                    crate::Error::InvalidState(format!("成员 {member} 没有待合并分支"))
                })?;
            if !result.contains(&a.id) {
                result.push(a.id.clone());
            }
        }
    }
    if result.is_empty() {
        return Err(crate::Error::InvalidState("没有待合并的成员分支".into()));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn publish_does_not_implicitly_recover() {
        for (interrupted, only, hold) in [
            (true, true, Some("interrupted")),
            (true, false, Some("interrupted")),
            (false, true, Some("paused")),
            (false, false, None),
        ] {
            assert_eq!(publication_hold(interrupted, only).0, hold);
            assert_eq!(may_advance(hold, true), hold.is_none());
        }
    }
    #[test]
    fn continuation_checks_same_member_and_current_branch() {
        assert_eq!(continuation(AS::Cancelled, true), Ok(Dependency::Ready));
        assert_eq!(
            continuation(AS::Interrupted, true),
            Ok(Dependency::NeedsUser)
        );
        assert_eq!(continuation(AS::Running, true), Ok(Dependency::Wait));
        assert_eq!(continuation(AS::Done, true), Ok(Dependency::Ready));
        assert!(continuation(AS::Failed, false).is_err());
    }
    #[test]
    fn recovery_and_end_rules() {
        for (state, expected) in [
            (AS::Running, Dependency::Wait),
            (AS::Done, Dependency::Ready),
            (AS::Failed, Dependency::NeedsUser),
            (AS::Interrupted, Dependency::NeedsUser),
        ] {
            assert_eq!(dependency(state), expected);
        }
        for (current, state, allowed) in [
            (false, AS::Interrupted, false),
            (true, AS::Interrupted, true),
            (true, AS::Failed, false),
            (true, AS::Done, false),
        ] {
            assert_eq!(recoverable(current, state), allowed);
        }
        for (a, r, c, m) in [
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (false, false, false, true),
        ] {
            assert!(end_blocker(false, a, r, c, m).is_some());
            assert!(end_blocker(true, a, r, c, m).is_none());
        }
        assert!(end_blocker(false, false, false, false, false).is_none());
    }
}
