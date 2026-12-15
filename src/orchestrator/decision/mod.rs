//! 这里只判断输入的状态，不查询数据库或执行外部操作。
use super::assignment::AssignmentState as AS;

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

pub(super) fn recoverable(current: bool, state: AS) -> bool {
    current && state == AS::Interrupted
}

pub(super) fn end_blocker(
    cancel: bool,
    active: bool,
    requests: bool,
    merging: bool,
) -> Option<&'static str> {
    if cancel {
        None
    } else if merging {
        Some("任务正在合并")
    } else if active || requests {
        Some("仍有未结束的分派或协助请求")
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
    fn recovery_and_end_rules() {
        for (current, state, allowed) in [
            (false, AS::Interrupted, false),
            (true, AS::Interrupted, true),
            (true, AS::Failed, false),
            (true, AS::Done, false),
        ] {
            assert_eq!(recoverable(current, state), allowed);
        }
        for (a, r, m) in [
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            assert!(end_blocker(false, a, r, m).is_some());
            assert!(end_blocker(true, a, r, m).is_none());
        }
        assert!(end_blocker(false, false, false, false).is_none());
    }
}
