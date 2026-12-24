//! 这里只判断输入的状态，不查询数据库或执行外部操作。
use super::assignment::AssignmentState as AS;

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
