//! 仅观察调度器实际走过的分支。锁随调度串行持有，记录不参与选人和状态迁移。
use super::*;
use std::collections::HashMap;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    task: TaskId,
    assignment: Option<AssignmentId>,
}

#[derive(Default)]
pub(super) struct ScheduleLog {
    last: HashMap<Key, &'static str>,
    current: HashMap<Key, &'static str>,
}

impl ScheduleLog {
    pub fn begin(&mut self) {
        self.current.clear();
    }
    pub fn task(&mut self, task: &TaskInfo, reason: &'static str) {
        self.observe(&task.id, None, reason);
    }
    pub fn assignment(&mut self, a: &AssignmentInfo, reason: &'static str) {
        self.observe(&a.task, Some(&a.id), reason);
    }
    fn observe(&mut self, task: &TaskId, assignment: Option<&AssignmentId>, reason: &'static str) {
        let key = Key {
            task: task.clone(),
            assignment: assignment.cloned(),
        };
        if self.last.get(&key) != Some(&reason) {
            tracing::info!(event="scheduler.deferred", task_id=%task,
                assignment_id=assignment.map(AssignmentId::as_str), reason_code=reason);
        }
        self.current.insert(key, reason);
    }
    pub fn finish(&mut self) {
        for key in self
            .last
            .keys()
            .filter(|key| !self.current.contains_key(*key))
        {
            tracing::info!(event="scheduler.cleared",task_id=%key.task,
                assignment_id=key.assignment.as_ref().map(AssignmentId::as_str));
        }
        std::mem::swap(&mut self.last, &mut self.current);
        self.current.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_only_changes_and_clears_after_a_successful_scan() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace");
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(std::sync::Mutex::new(std::fs::File::create(&path).unwrap()))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            let mut log = ScheduleLog::default();
            let task = TaskId::from_seq(1);
            let assignment = AssignmentId::from_seq(2);
            for reason in [
                Some("member_busy"),
                Some("member_busy"),
                Some("task_capacity"),
                None,
                None,
                Some("member_busy"),
            ] {
                log.begin();
                if let Some(reason) = reason {
                    log.observe(&task, Some(&assignment), reason);
                }
                log.finish();
            }
        });
        let data = std::fs::read_to_string(path).unwrap();
        assert_eq!(data.matches("scheduler.deferred").count(), 3);
        assert_eq!(data.matches("scheduler.cleared").count(), 1);
        assert_eq!(data.matches("member_busy").count(), 2);
        assert_eq!(data.matches("task_capacity").count(), 1);
    }
}
