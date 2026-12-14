//! 合并(方案 5.3“合并”;R-WS-5)。固定 `merge --no-ff`,按给定顺序逐个合并,
//! 每次合并后跑该路径登记的 `check` 命令;冲突或 check 失败时**停在当前步骤,不回滚**。

use super::{command, git};
use crate::error::Result;
use crate::ids::AssignmentId;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct MergeStep {
    pub assignment: AssignmentId,
    pub repo: PathBuf,
    pub branch: String,
    /// 任务的基准分支;合并前要求 repo 当前检出的就是它,且工作区干净。
    pub base: String,
    /// `merge(<任务>/<成员>)` 和源提交信息。
    pub message: String,
    /// 路径 `commands.check` 的命令全文;没登记则跳过。
    pub check: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum MergeOutcome {
    Merged {
        commit: String,
    },
    /// 已包含该分支且本次检查通过。
    AlreadyMerged,
    /// 工作区不干净或当前分支不是基准分支。
    NotReady {
        reason: String,
    },
    Conflict {
        files: Vec<String>,
    },
    CheckFailed {
        exit_code: i32,
        tail: String,
    },
}

/// 执行一步。调用方(`orchestrator`)负责:先写意图、每步写事件(`MergeStepDone` /
/// `MergeStopped`)、第一个非成功结果处停下并通知我、保留 worktree。
/// 冲突时这里执行 `git merge --abort` 把仓库恢复到这一步之前,已合并的前序步骤保留。
pub async fn merge_one(_step: &MergeStep) -> Result<MergeOutcome> {
    if git::current_branch(&_step.repo).await? != _step.base || !git::is_clean(&_step.repo).await? {
        return Ok(MergeOutcome::NotReady {
            reason: "基准分支未检出或工作区不干净".into(),
        });
    }
    let already_merged = git::run(
        &_step.repo,
        &["merge-base", "--is-ancestor", &_step.branch, "HEAD"],
    )
    .await?
    .success;
    if !already_merged {
        let merged = git::run(
            &_step.repo,
            &["merge", "--no-ff", "-m", &_step.message, &_step.branch],
        )
        .await?;
        if !merged.success {
            let files = git::run_ok(&_step.repo, &["diff", "--name-only", "--diff-filter=U"])
                .await?
                .lines()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            if !files.is_empty() {
                git::run_ok(&_step.repo, &["merge", "--abort"]).await?;
                return Ok(MergeOutcome::Conflict { files });
            }
            return Err(crate::Error::Other(anyhow::anyhow!(
                "合并失败:{}",
                merged.stderr
            )));
        }
    }
    if let Some(check) = &_step.check {
        let git_dir = git::run_ok(
            &_step.repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?;
        let result = command::run(command::CommandSpec {
            command_line: check.clone(),
            cwd: _step.repo.clone(),
            env: Default::default(),
            log_path: PathBuf::from(git_dir.trim()).join("banzi-check.log"),
            tail_lines: 100,
            timeout: Some(std::time::Duration::from_secs(1800)),
        })
        .await?;
        if result.exit_code != Some(0) {
            return Ok(MergeOutcome::CheckFailed {
                exit_code: result.exit_code.unwrap_or(-1),
                tail: result.tail,
            });
        }
    }
    if already_merged {
        return Ok(MergeOutcome::AlreadyMerged);
    }
    Ok(MergeOutcome::Merged {
        commit: git::run_ok(&_step.repo, &["rev-parse", "HEAD"])
            .await?
            .trim()
            .to_owned(),
    })
}
