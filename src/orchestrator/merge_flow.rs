//! 任务内各成员分支的差异与顺序合并。
use super::db::id;
use super::task::{TaskEvent as TE, TaskState as TS};
use super::*;
use crate::config::WriteMode;
use crate::error::Error;
use crate::router::attention::AttentionKind as AK;
use crate::store::events::EventKind as EK;
use crate::workspace::{merge, worktree};
use rusqlite::{OptionalExtension, params};
use serde_json::json;

use super::task_flow::task_required;

pub(super) fn mark_branch_merged(
    tx: &rusqlite::Connection,
    aid: &AssignmentId,
    source: &str,
) -> Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO branch_merges(task_id,branch,source_commit)
        SELECT task_id,branch,? FROM assignments WHERE id=? AND branch IS NOT NULL",
        params![source, id(aid.as_str(), "a_")?],
    )?;
    tx.execute(
        "UPDATE assignments SET merged_at=?1 WHERE merged_at IS NULL AND state IN ('done','failed','cancelled','interrupted')
         AND (task_id,branch)=(SELECT task_id,branch FROM assignments WHERE id=?2)",
        params![chrono::Utc::now().to_rfc3339(), id(aid.as_str(), "a_")?],
    )?;
    Ok(())
}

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
        if cwd.is_dir() {
            let tree = worktree::capture_tree(&cwd, &self.index_scratch(), "HEAD", &[]).await?;
            return crate::workspace::git::run_ok(
                &cwd,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--binary",
                    &base,
                    &tree,
                    "--",
                ],
            )
            .await;
        }
        worktree::diff(&worktree::Worktree {
            repo: self.dirs.team_repo(&task.team),
            path: cwd,
            base,
            branch: a
                .branch
                .ok_or_else(|| Error::InvalidState("缺少分支".into()))?,
        })
        .await
    }
    /// 仅已发生过合并的分支需要核对 Git。未通过检查的提交不写成功记录。
    pub(super) async fn refresh_merges(
        &self,
        task: &TaskInfo,
        rows: &mut [AssignmentInfo],
    ) -> Result<()> {
        let mut states = std::collections::HashMap::new();
        let repo = self.dirs.team_repo(&task.team);
        for row in rows.iter_mut().rev() {
            let Some(branch) = row.branch.as_ref() else {
                continue;
            };
            if let Some(&merged) = states.get(branch) {
                row.merged = merged;
                continue;
            }
            let previous: Option<String> = self
                .store
                .conn()
                .query_row(
                    "SELECT source_commit FROM branch_merges WHERE task_id=? AND branch=?",
                    params![id(task.id.as_str(), "t_")?, branch],
                    |r| r.get(0),
                )
                .optional()?;
            if previous.is_some() || row.merged {
                let (base, _) = self.base(
                    task,
                    row.workdir
                        .as_deref()
                        .unwrap_or(crate::config::MANAGED_REPO),
                )?;
                let tip = crate::workspace::git::run(
                    &repo,
                    &[
                        "rev-parse",
                        "--verify",
                        &format!("refs/heads/{branch}^{{commit}}"),
                    ],
                )
                .await?;
                if tip.success {
                    let hash = tip.stdout.trim();
                    row.merged = previous.as_ref().is_none_or(|p| p == hash)
                        && crate::workspace::git::run(
                            &repo,
                            &[
                                "merge-base",
                                "--is-ancestor",
                                hash,
                                &format!("refs/heads/{base}"),
                            ],
                        )
                        .await?
                        .success;
                }
            }
            states.insert(branch.clone(), row.merged);
        }
        Ok(())
    }
    pub(super) async fn merge_flow(&self, caller: Caller, p: MergeParams) -> Result<()> {
        let task = self.task_info(&task_required(p.task)?)?;
        self.authorize_task(&caller, &task)?;
        if task.state != TS::Running
            && !(task.state.is_terminal() && matches!(caller, Caller::Me { .. }))
        {
            return Err(Error::InvalidState("当前任务状态不接受合并".into()));
        }
        let mut rows = self.task_assignments(&task.id)?;
        self.refresh_merges(&task, &mut rows).await?;
        let assignments = decision::merge_members(&rows, &p.members)?;
        self.validate_merge(&task, &assignments)?;
        let members = assignments
            .iter()
            .filter_map(|id| rows.iter().find(|a| a.id == *id).map(|a| &a.member))
            .collect::<Vec<_>>();
        if matches!(caller, Caller::Superagent { .. }) {
            // 仅当提议时仍在板上的执行被替换，才撤销这次确认。历史分支也可合并。
            let plan = self.board_plan(&task.id)?;
            let current: Vec<_> = assignments
                .iter()
                .filter(|id| {
                    plan.published
                        .iter()
                        .any(|c| c.assignment.as_ref() == Some(*id))
                })
                .collect();
            self.task_attention(
                &task,
                AK::MergeConfirm,
                "确认合并任务分支",
                json!({"members":members,"assignments":assignments,"current_assignments":current}),
                &[("merge", "合并"), ("reject", "拒绝")],
            )?;

            Ok(())
        } else {
            self.merge_assignments(&task.id, &assignments, None).await
        }
    }
    pub(super) fn validate_merge(
        &self,
        task: &TaskInfo,
        assignments: &[AssignmentId],
    ) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        let rows = self.task_assignments(&task.id)?;
        for aid in assignments {
            let a = self.assignment_info(aid)?;
            if !seen.insert(a.branch.clone())
                || a.branch.is_none()
                || a.task != task.id
                || a.mode != Some(WriteMode::Worktree)
                || a.session
                    .as_ref()
                    .is_some_and(|s| self.router.turn_state(s) != crate::router::TurnState::Idle)
                || !a.state.is_terminal()
                || rows
                    .iter()
                    .any(|row| row.member == a.member && !row.state.is_terminal())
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
        confirmation: Option<&AttentionId>,
    ) -> Result<()> {
        let _merge = self.merging.lock().await;
        let launch = self.launching.lock().await;
        let task = self.task_info(task_id)?;
        let seq = id(task.id.as_str(), "t_")?;
        self.validate_merge(&task, assignments)?;
        let mut rows = self.task_assignments(task_id)?;
        self.refresh_merges(&task, &mut rows).await?;
        if assignments
            .iter()
            .any(|aid| rows.iter().any(|a| a.id == *aid && a.merged))
        {
            return Err(Error::InvalidState("分支已合并，请刷新任务".into()));
        }
        if self.store.conn().execute(
            "UPDATE task_boards SET merging=1 WHERE task_id=?1 AND merging=0
             AND EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND (
                (?3 IS NULL AND state IN ('running','done','failed','cancelled')) OR
                (state='waiting_for_me' AND recovery_pending=0 AND EXISTS(
                  SELECT 1 FROM attention n WHERE n.id=?3 AND n.task_id=?1 AND n.kind='merge_confirm' AND n.resolved_at IS NULL))))
             AND NOT EXISTS(SELECT 1 FROM assignments WHERE task_id=?1 AND state IN ('queued','running','waiting','blocked')
             AND member IN (SELECT member FROM assignments WHERE 'a_'||id IN (SELECT value FROM json_each(?2))))",
            params![seq,serde_json::to_string(assignments)?,confirmation.map(|n|id(n.as_str(),"n_")).transpose()?],
        )? != 1
        {
            return Err(Error::InvalidState("任务正在合并".into()));
        }
        drop(launch);
        let result = self.apply_steps(&task, assignments).await;
        self.store
            .conn()
            .execute("UPDATE task_boards SET merging=0 WHERE task_id=?", [seq])?;
        result
    }
    async fn apply_steps(&self, task: &TaskInfo, assignments: &[AssignmentId]) -> Result<()> {
        let task_id = &task.id;
        for aid in assignments {
            let a = self.assignment_info(aid)?;
            let config = self.config.current();
            let team = config.team(&task.team)?;
            let root_name = a
                .workdir
                .as_deref()
                .ok_or_else(|| Error::InvalidState("分派缺少目录".into()))?;
            let (base, _) = self.base(task, root_name)?;
            let mut step = merge::MergeStep {
                assignment: aid.clone(),
                repo: self.dirs.team_repo(&task.team),
                branch: a
                    .branch
                    .clone()
                    .ok_or_else(|| Error::InvalidState("缺少分支".into()))?,
                base,
                message: String::new(),
                check: team.repo.commands.get("check").cloned(),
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
            step.message = format!(
                "merge({}/{}): 合并成员开发成果\n\nMember: {}\nSource-Commit: {}",
                task.id, a.member, a.member, branch_commit
            );
            step.branch = branch_commit.clone();
            let outcome = merge::merge_one(&step).await?;
            let success = matches!(
                outcome,
                merge::MergeOutcome::Merged { .. } | merge::MergeOutcome::AlreadyMerged
            );
            let mut details = serde_json::to_value(&outcome)?;
            details["member"] = json!(a.member);
            details["source_commit"] = json!(branch_commit);
            details["check_configured"] = json!(step.check.is_some());
            self.mutate(
                self.event(
                    &Caller::System,
                    task,
                    Some(aid.clone()),
                    if success {
                        EK::MergeStepDone
                    } else {
                        EK::MergeStopped
                    },
                    details,
                ),
                |tx| {
                    if success {
                        mark_branch_merged(tx, aid, &branch_commit)?;
                    }
                    tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
                    Ok(())
                },
            )?;
            if !success {
                let current = self.task_info(task_id)?;
                if current.state.is_terminal() || current.state == TS::WaitingForMe {
                    return Err(Error::InvalidState(format!("合并停止 {outcome:?}")));
                }
                if current.state == TS::Running {
                    self.change_task(&Caller::System, &current, TE::Suspended, Some("合并停止"))?;
                }
                self.task_attention(
                    task,
                    AK::TaskWaiting,
                    "合并停止",
                    json!({"assignment":aid,"outcome":outcome}),
                    &[("recover", "恢复"), ("cancel", "取消")],
                )?;
                return Ok(());
            }
        }
        if self.task_info(task_id)?.state.is_terminal() {
            return Ok(());
        }
        self.wake_driver(
            task,
            wake::Wake::Notice {
                text: "所有请求的成员分支已合并".into(),
            },
        )
        .await
    }
}
