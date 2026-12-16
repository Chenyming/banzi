//! worktree 模式:创建、diff、删除(方案 5.3;R-WS-2、3、4)。

use super::git;
use crate::error::{Error, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// 一个成员实例在一个任务里的 worktree。路径和分支名由 `paths` 生成后传进来。
#[derive(Debug, Clone)]
pub struct Worktree {
    /// 源码路径(主仓库)。
    pub repo: PathBuf,
    /// `<数据目录>/teams/<项目组>/tasks/<任务>/worktrees/<成员>-<实例>`
    pub path: PathBuf,
    /// `banzi/<项目组>/<任务>/<成员>-<实例>`
    pub branch: String,
    /// 任务创建时记录的基准分支。
    pub base: String,
}

/// `git -C <repo> worktree add <path> -b <branch> <base>`;已存在(续接)时直接复用。
/// 仓库用 submodule 时 `git submodule update --init`。放在数据目录,不出现在主仓库的
/// `git status` 中。同时在 worktree 里写入 `AGENTS.md`(长期规则双保险,方案 6.1),
/// 并用 `.git/info/exclude` 排除它,避免被自动提交。
pub async fn ensure(_worktree: &Worktree, _agents_md: Option<&str>) -> Result<()> {
    ensure_at(
        &_worktree.repo,
        &_worktree.path,
        Some(&_worktree.branch),
        &_worktree.base,
        _agents_md,
    )
    .await
}

pub async fn ensure_detached(
    repo: &Path,
    path: &Path,
    base: &str,
    agents_md: Option<&str>,
) -> Result<()> {
    ensure_at(repo, path, None, base, agents_md).await
}

async fn ensure_at(
    repo: &Path,
    path: &Path,
    branch: Option<&str>,
    base: &str,
    agents_md: Option<&str>,
) -> Result<()> {
    if let Some(branch) = branch {
        git::run_ok(repo, &["check-ref-format", "--branch", branch]).await?;
    }
    let base = git::run_ok(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{}^{{commit}}", base),
        ],
    )
    .await?;
    if path.exists() {
        verify_checkout(repo, path, branch).await?;
    } else {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let path = path.to_string_lossy();
        match branch {
            Some(branch) => {
                git::run_ok(repo, &["worktree", "add", &path, "-b", branch, base.trim()]).await?
            }
            None => git::run_ok(repo, &["worktree", "add", "--detach", &path, base.trim()]).await?,
        };
    }
    if path.join(".gitmodules").exists() {
        git::run_ok(path, &["submodule", "update", "--init", "--recursive"]).await?;
    }
    if let Some(text) = agents_md {
        super::managed::fallback_rules(path, text)?;
    }
    Ok(())
}

/// 续接时保留当前提交、子模块和本地文件，只刷新受管的规则副本。
pub async fn reopen_detached(repo: &Path, path: &Path, rules: &str) -> Result<()> {
    verify_checkout(repo, path, None).await?;
    super::managed::fallback_rules(path, rules)
}

async fn verify_checkout(repo: &Path, path: &Path, branch: Option<&str>) -> Result<()> {
    let top = git::run_ok(path, &["rev-parse", "--show-toplevel"]).await?;
    if std::fs::canonicalize(top.trim())? != std::fs::canonicalize(path)?
        || git::current_branch(path).await? != branch.unwrap_or("HEAD")
    {
        return Err(Error::InvalidState("已有 worktree 与请求不一致".into()));
    }
    let common = git::run_ok(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    let expected = git::run_ok(
        repo,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    if std::fs::canonicalize(common.trim())? != std::fs::canonicalize(expected.trim())? {
        return Err(Error::InvalidState("worktree 属于另一仓库".into()));
    }
    Ok(())
}

/// 分支相对基准分支的 diff(`git diff <base>...<branch>`)。展示已提交的改动。
pub async fn diff(_worktree: &Worktree) -> Result<String> {
    git::run_ok(
        &_worktree.repo,
        &[
            "diff",
            "--no-ext-diff",
            &format!("{}...{}", _worktree.base, _worktree.branch),
            "--",
        ],
    )
    .await
}

/// 合并或放弃后:`git worktree remove` + `prune`;分支保留,由我用 CLI 清理。
pub async fn remove(_worktree: &Worktree) -> Result<()> {
    if _worktree.path.exists() {
        git::run_ok(
            &_worktree.repo,
            &["worktree", "remove", &_worktree.path.to_string_lossy()],
        )
        .await?;
    }
    reconcile(&_worktree.repo).await
}

/// 重启恢复:`git worktree prune`,并按数据库记录核对目录(方案第 9 节恢复步骤 3)。
pub async fn reconcile(_repo: &Path) -> Result<()> {
    git::run_ok(_repo, &["worktree", "prune"]).await?;
    Ok(())
}

/// 基于 HEAD 在独立索引中记录所选工作区内容。原索引始终保持原样。
pub async fn capture_tree(
    cwd: &Path,
    scratch: &Path,
    head: &str,
    paths: &[String],
) -> Result<String> {
    let (index, _) = super::direct::IndexFile::create(scratch)?;
    let env = index.env();
    git::run_env(cwd, &["read-tree", head], &env).await?;
    let mut args = vec!["--literal-pathspecs", "add", "-A", "--"];
    if paths.is_empty() {
        args.push(".");
    } else {
        args.extend(paths.iter().map(String::as_str));
    }
    git::run_env(cwd, &args, &env).await?;
    Ok(git::run_env(cwd, &["write-tree"], &env)
        .await?
        .trim()
        .to_owned())
}

/// 从同一份独立索引筛选成员工作树的提交内容，保留未选路径在 HEAD 中的版本。
pub(crate) async fn capture_text_tree(
    cwd: &Path,
    scratch: &Path,
    head: &str,
    paths: &[String],
) -> Result<(String, HashSet<String>)> {
    let (index, _) = super::direct::IndexFile::create(scratch)?;
    let env = index.env();
    git::run_env(cwd, &["read-tree", head], &env).await?;
    git::run_env(cwd, &["add", "-A", "--", "."], &env).await?;

    let args = [
        "diff-index",
        "--cached",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        "--ignore-submodules=none",
        "-z",
        head,
        "--",
    ];
    let raw = git::run_env(cwd, &args, &env).await?;
    let changes = staged_changes(&raw)?;
    let objects = changes
        .iter()
        .filter_map(|c| c.regular_file().then_some(c.oid))
        .collect();
    let binary = git::non_text_blobs(cwd, objects).await?;
    let excluded: HashSet<String> = changes
        .iter()
        .filter(|c| c.regular_file() && binary.contains(c.oid))
        .map(|c| c.path.to_owned())
        .collect();
    let paths: HashSet<&str> = paths.iter().map(String::as_str).collect();
    let selected: Vec<_> = changes
        .iter()
        .filter(|c| paths.contains(c.path) && !excluded.contains(c.path))
        .cloned()
        .collect();

    if selected.len() != changes.len() {
        git::run_env(cwd, &["read-tree", head], &env).await?;
        let mut entries = String::new();
        // 文件和目录互换时先移除旧条目，再应用新增和修改。
        for remove in [true, false] {
            for change in selected.iter().filter(|c| (c.mode == "000000") == remove) {
                use std::fmt::Write;
                let _ = write!(entries, "{} {}\t{}\0", change.mode, change.oid, change.path);
            }
        }
        if !entries.is_empty() {
            git::update_index(cwd, &env, entries.as_bytes()).await?;
            let actual = git::run_env(cwd, &args, &env).await?;
            if staged_changes(&actual)? != selected {
                return Err(Error::InvalidParams(
                    "所选路径与原文件或目录冲突，请重新选择".into(),
                ));
            }
        }
    }
    let tree = git::run_env(cwd, &["write-tree"], &env).await?;
    Ok((tree.trim().to_owned(), excluded))
}

#[derive(Clone, PartialEq, Eq)]
struct StagedChange<'a> {
    mode: &'a str,
    oid: &'a str,
    path: &'a str,
}

impl StagedChange<'_> {
    fn regular_file(&self) -> bool {
        matches!(self.mode, "100644" | "100755")
    }
}

fn staged_changes(raw: &str) -> Result<Vec<StagedChange<'_>>> {
    let mut records = raw.split_terminator('\0');
    let mut changes = Vec::new();
    let invalid = || Error::InvalidState("无法读取临时 Git 索引的改动".into());
    while let Some(metadata) = records.next() {
        let mut fields = metadata.split_ascii_whitespace();
        let mode = fields.nth(1).ok_or_else(invalid)?;
        let oid = fields.nth(1).ok_or_else(invalid)?;
        let path = records.next().ok_or_else(invalid)?;
        changes.push(StagedChange { mode, oid, path });
    }
    Ok(changes)
}

/// 从预检树创建 Git 对象，再按预期旧分支头更新引用。
pub async fn commit_tree(
    cwd: &Path,
    branch: &str,
    head: &str,
    tree: &str,
    message: &str,
) -> Result<String> {
    let commit = git::run_ok(cwd, &["commit-tree", tree, "-p", head, "-m", message]).await?;
    let commit = commit.trim();
    git::run_ok(
        cwd,
        &[
            "update-ref",
            "-m",
            "banzi manual worktree commit",
            &format!("refs/heads/{branch}"),
            commit,
            head,
        ],
    )
    .await?;
    Ok(commit.to_owned())
}

pub async fn reset_committed_paths(cwd: &Path, paths: &[String]) -> Result<()> {
    let mut args = vec!["--literal-pathspecs", "reset", "-q", "HEAD", "--"];
    args.extend(paths.iter().map(String::as_str));
    git::run_ok(cwd, &args).await?;
    Ok(())
}
