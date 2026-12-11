//! 新建 worktree 的初始化进程。排队分派保留成员名额，命令在调度锁外运行。
use super::db::id;
use super::*;
use crate::error::Error;
use crate::ids::{InstanceId, MemberId};
use crate::store::events::EventKind;
use crate::workspace::command::{self, CommandResult, CommandSpec};
use rusqlite::params;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::watch;

pub(super) struct WorktreeSetup {
    task: TaskId,
    team: TeamId,
    instance: InstanceId,
    cancel: watch::Sender<bool>,
    finished: watch::Receiver<()>,
}

impl Orchestrator {
    pub(super) fn worktree_setup_active(&self, assignment: &AssignmentId) -> bool {
        self.runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .worktree_setups
            .contains_key(assignment)
    }

    pub(super) fn worktree_setup_slots(
        &self,
        task: Option<&TaskId>,
        team: &TeamId,
        member: &MemberId,
    ) -> (usize, Vec<u32>) {
        let runtime = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let task_slots = runtime
            .worktree_setups
            .values()
            .filter(|setup| task == Some(&setup.task))
            .count();
        let reserved = runtime
            .worktree_setups
            .values()
            .filter(|setup| &setup.team == team && &setup.instance.member == member)
            .map(|setup| setup.instance.index)
            .collect();
        (task_slots, reserved)
    }

    pub(super) fn check_worktree_setup(&self, path: &Path) -> Result<bool> {
        let exists = path.try_exists()?;
        let conn = self.store.conn();
        let path = path.to_string_lossy();
        if exists {
            let pending: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM intents WHERE kind='worktree_setup' AND json_extract(data,'$.path')=?)",
                [path.as_ref()], |row| row.get(0),
            )?;
            if pending {
                return Err(Error::InvalidState(
                    "worktree 初始化未完成，请核对日志并移除该 worktree 后再分派".into(),
                ));
            }
        } else {
            conn.execute(
                "DELETE FROM intents WHERE kind='worktree_setup' AND json_extract(data,'$.path')=?",
                [path.as_ref()],
            )?;
        }
        Ok(exists)
    }

    pub(super) fn start_worktree_setup(
        &self,
        task: &TaskInfo,
        assignment: &AssignmentInfo,
        instance: InstanceId,
        path: PathBuf,
        command_line: &str,
        add_intent: i64,
    ) -> Result<()> {
        let this = self
            .self_ref
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| Error::InvalidState("编排器尚未装配".into()))?;
        let mut runtime = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if runtime.commands_stopping || self.router.is_stopping() {
            return Ok(());
        }
        let log_path = self
            .dirs
            .task_records(&task.team, &task.id)
            .join("tools")
            .join(format!("setup-{}.log", assignment.id));
        let assignment_seq = id(assignment.id.as_str(), "a_")?;
        let intent = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            if tx.execute(
                "UPDATE assignments SET wait_reason='waiting_setup：worktree 初始化中'
                 WHERE id=? AND state='queued' AND task_id IN (SELECT id FROM tasks WHERE state='running')",
                [assignment_seq],
            )? == 0 {
                return Ok(());
            }
            tx.execute("INSERT INTO intents(kind,data,created_at) VALUES('worktree_setup',?,?)",
                params![json!({"task":task.id,"assignment":assignment.id,"path":path,"log_path":log_path}).to_string(),
                        chrono::Utc::now().to_rfc3339()])?;
            let intent = tx.last_insert_rowid();
            tx.execute("DELETE FROM intents WHERE id=?", [add_intent])?;
            tx.commit()?;
            intent
        };
        let (cancel, mut cancelled) = watch::channel(false);
        let (finish, finished) = watch::channel(());
        runtime.worktree_setups.insert(
            assignment.id.clone(),
            WorktreeSetup {
                task: task.id.clone(),
                team: task.team.clone(),
                instance,
                cancel,
                finished,
            },
        );
        let task = task.clone();
        let assignment = assignment.clone();
        let spec = CommandSpec {
            command_line: command_line.to_owned(),
            cwd: path,
            env: Default::default(),
            log_path: log_path.clone(),
            tail_lines: 20,
            timeout: Some(Duration::from_secs(600)),
        };
        tokio::spawn(async move {
            let result = tokio::select! {
                biased;
                _ = cancelled.wait_for(|v| *v) => None,
                result = command::run(spec) => Some(result),
            };
            if let Err(error) =
                this.finish_worktree_setup(&task, &assignment, intent, &log_path, result)
            {
                tracing::error!(assignment=%assignment.id,%error,"worktree 初始化结果登记失败");
            }
            this.runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .worktree_setups
                .remove(&assignment.id);
            // 通知取消方后再调度，取消请求无需等全局调度，也不会与持锁的调度入口互等。
            drop(finish);
            if let Err(error) = this.schedule().await {
                tracing::error!(assignment=%assignment.id,%error,"worktree 初始化后调度失败");
            }
        });
        Ok(())
    }

    fn finish_worktree_setup(
        &self,
        task: &TaskInfo,
        assignment: &AssignmentInfo,
        intent: i64,
        log_path: &Path,
        result: Option<Result<CommandResult>>,
    ) -> Result<()> {
        let success =
            matches!(&result, Some(Ok(result)) if result.exit_code == Some(0) && !result.timed_out);
        let outcome = match &result {
            Some(Ok(r)) => json!({"exit_code":r.exit_code,"timed_out":r.timed_out}),
            Some(Err(err)) => json!({"error":err.to_string()}),
            None => json!({"error":"初始化已取消"}),
        };
        self.mutate(
            self.event(
                &Caller::System,
                task,
                Some(assignment.id.clone()),
                EventKind::WorktreeSetupFinished,
                json!({"success":success,"log_path":log_path,"outcome":outcome}),
            ),
            |tx| {
                if success {
                    tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
                }
                Ok(())
            },
        )?;
        if result.is_some() && !success {
            let error =
                Error::InvalidState(format!("worktree 初始化失败，日志：{}", log_path.display()));
            self.assignment_start_failed(task, assignment, &error)?;
        }
        Ok(())
    }

    pub(super) async fn cancel_worktree_setups(
        &self,
        task: Option<&TaskId>,
        assignment: Option<&AssignmentId>,
    ) {
        let pending: Vec<_> = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .worktree_setups
            .iter()
            .filter(|(id, setup)| {
                task.is_none_or(|t| &setup.task == t) && assignment.is_none_or(|a| *id == a)
            })
            .map(|(_, setup)| {
                let _ = setup.cancel.send(true);
                setup.finished.clone()
            })
            .collect();
        for mut finished in pending {
            let _ = finished.changed().await;
        }
    }
}
