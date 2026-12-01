//! 分派差异与顺序合并。
use super::assignment::AssignmentState as AS;
use super::db::id;
use super::task::{TaskEvent as TE, TaskState as TS};
use super::*;
use crate::config::WriteMode;
use crate::error::Error;
use crate::router::attention::AttentionKind as AK;
use crate::store::events::EventKind as EK;
use crate::workspace::{merge, worktree};
use rusqlite::params;
use serde_json::json;

use super::task_flow::task_required;

impl Orchestrator {
    pub(super) async fn assignment_diff(
        &self,
        caller: Caller,
        aid: AssignmentId,
    ) -> Result<String> {
        let a = self.assignment_info(&aid)?;
        let task = self.task_info(&a.task)?;
        if let Caller::Member {
            task: own,
            assignment,
            ..
        } = &caller
        {
            let p = self.assignment_params(assignment)?;
            if own != &a.task || !p.review_of.as_ref().is_some_and(|ids| ids.contains(&a.id)) {
                return Err(Error::Denied("成员只能读取 review_of 的 diff".into()));
            }
        } else {
            self.authorize_task_lookup(&caller, &task)?;
        }
        if a.mode == Some(WriteMode::Direct) {
            let (start, end): (Option<String>, Option<String>) = self.store.conn().query_row(
                "SELECT checkpoint_start,checkpoint_end FROM assignments WHERE id=?",
                [id(a.id.as_str(), "a_")?],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let cwd = self.assignment_cwd(&a)?;
            let end = match end {
                Some(end) => Some(end),
                None => {
                    crate::workspace::direct::checkpoint(
                        &cwd,
                        &self.dirs.data.join("tmp/checkpoints"),
                    )
                    .await?
                }
            };
            return match (start, end) {
                (Some(start), Some(end)) => {
                    crate::workspace::direct::diff(&cwd, &start, &end).await
                }
                _ => Err(Error::InvalidState("非 Git 目录没有检查点 diff".into())),
            };
        }
        if a.mode != Some(WriteMode::Worktree) {
            return Err(Error::InvalidState("只读分派没有写入 diff".into()));
        }
        let (_, base) = self.base(
            &task,
            a.workdir
                .as_deref()
                .ok_or_else(|| Error::InvalidState("缺少目录".into()))?,
        )?;
        let cwd = self.assignment_cwd(&a)?;
        worktree::diff(&worktree::Worktree {
            repo: cwd.clone(),
            path: cwd,
            base,
            branch: a
                .branch
                .ok_or_else(|| Error::InvalidState("缺少分支".into()))?,
        })
        .await
    }
    pub(super) async fn merge_flow(&self, caller: Caller, p: MergeParams) -> Result<()> {
        let task = self.task_info(&task_required(p.task)?)?;
        self.authorize_task(&caller, &task)?;
        if task.state != TS::Running || p.assignments.is_empty() {
            return Err(Error::InvalidState(
                "仅运行中的任务可以合并非空分派列表".into(),
            ));
        }
        self.validate_merge(&task, &p.assignments)?;
        if matches!(caller, Caller::Superagent { .. }) {
            self.task_attention(
                &task,
                AK::MergeConfirm,
                "确认合并分派",
                json!({"assignments":p.assignments}),
                &[("merge", "合并"), ("reject", "拒绝")],
            )?;
            self.change_task(&caller, &task, TE::Suspended, Some("等待合并确认"))?;
            Ok(())
        } else {
            self.run_merge(&task.id, &p.assignments).await
        }
    }
    pub(super) fn validate_merge(
        &self,
        task: &TaskInfo,
        assignments: &[AssignmentId],
    ) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for aid in assignments {
            let a = self.assignment_info(aid)?;
            if !seen.insert(aid)
                || a.request.is_some()
                || a.task != task.id
                || a.mode != Some(WriteMode::Worktree)
                || a.state != AS::Done
                || a.merged
            {
                return Err(Error::InvalidState(format!("分派 {aid} 不可合并")));
            }
        }
        Ok(())
    }
    pub(super) async fn merge_assignments(
        &self,
        task_id: &TaskId,
        assignments: &[AssignmentId],
    ) -> Result<()> {
        let _merge = self.merging.lock().await;
        let task = self.task_info(task_id)?;
        self.validate_merge(&task, assignments)?;
        for aid in assignments {
            let a = self.assignment_info(aid)?;
            let config = self.config.current();
            let team = config.team(&task.team)?;
            let root_name = a
                .workdir
                .as_deref()
                .ok_or_else(|| Error::InvalidState("分派缺少目录".into()))?;
            let root = team
                .roots
                .get(root_name)
                .ok_or_else(|| Error::Config("目录已被删除".into()))?;
            let (base, _) = self.base(&task, root_name)?;
            let step = merge::MergeStep {
                assignment: aid.clone(),
                repo: crate::paths::expand_tilde(&root.path),
                branch: a
                    .branch
                    .clone()
                    .ok_or_else(|| Error::InvalidState("缺少分支".into()))?,
                base,
                message: format!("merge: {} {}", task.id, aid),
                check: root.commands.get("check").cloned(),
            };
            let branch_commit = crate::workspace::git::run_ok(
                &step.repo,
                &[
                    "rev-parse",
                    "--verify",
                    &format!("{}^{{commit}}", step.branch),
                ],
            )
            .await?
            .trim()
            .to_owned();
            let intent=self.intent("merge",json!({"task":task.id,"assignment":aid,"repo":step.repo,"branch":step.branch,"branch_commit":branch_commit,"base":step.base,"check":step.check}))?;
            let outcome = merge::merge_one(&step).await?;
            let success = matches!(
                outcome,
                merge::MergeOutcome::Merged { .. } | merge::MergeOutcome::AlreadyMerged
            );
            self.mutate(
                self.event(
                    &Caller::System,
                    &task,
                    Some(aid.clone()),
                    if success {
                        EK::MergeStepDone
                    } else {
                        EK::MergeStopped
                    },
                    json!(outcome),
                ),
                |tx| {
                    if success {
                        tx.execute(
                            "UPDATE assignments SET merged_at=? WHERE id=?",
                            params![chrono::Utc::now().to_rfc3339(), id(aid.as_str(), "a_")?],
                        )?;
                    }
                    tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
                    Ok(())
                },
            )?;
            if !success {
                let current = self.task_info(task_id)?;
                if current.state == TS::Running {
                    self.change_task(&Caller::System, &current, TE::Suspended, Some("合并停止"))?;
                }
                self.task_attention(
                    &task,
                    AK::TaskWaiting,
                    "合并停止",
                    json!({"assignment":aid,"outcome":outcome}),
                    &[("recover", "恢复"), ("cancel", "取消")],
                )?;
                return Ok(());
            }
        }
        self.wake_driver(
            &task,
            wake::Wake::Notice {
                text: "所有请求的分派已合并".into(),
            },
        )
        .await
    }
}
