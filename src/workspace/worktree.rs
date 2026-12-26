//! 同一任务的成员共享一个没有初始提交的独立工作树。
use super::{access, git};
use crate::error::{Error, Result};
use crate::ids::{TaskId, TeamId};
use crate::paths::{Dirs, task_branch};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// 只在创建任务时调用，恢复和重开只验证，不创建或覆盖原现场。
pub async fn create_task(dirs: &Dirs, team: &TeamId, task: &TaskId) -> Result<PathBuf> {
    let repo = access::owned_dir(dirs, &dirs.team_repo(team), false)?;
    let parent = access::owned_dir(dirs, &dirs.team(team).join("tasks"), true)?;
    let path = parent.join(task.as_str());
    if path.try_exists()? {
        return Err(Error::InvalidState(format!(
            "任务目录已存在，请核对 {}",
            path.display()
        )));
    }
    git::run_ok(
        &repo,
        &[
            "worktree",
            "add",
            "--orphan",
            "-b",
            &task_branch(task),
            &path.to_string_lossy(),
        ],
    )
    .await?;
    for sub in ["homes", "shared", ".banzi/conversations", ".banzi/tools"] {
        access::owned_dir(dirs, &path.join(sub), true)?;
    }
    verify_task(dirs, team, task).await
}

pub async fn verify_task(dirs: &Dirs, team: &TeamId, task: &TaskId) -> Result<PathBuf> {
    let path = access::owned_dir(dirs, &dirs.task(team, task), false)?;
    let common = access::owned_dir(dirs, &dirs.team_repo(team).join(".git"), false)?;
    if !path
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|m| m.is_file())
    {
        return Err(Error::InvalidState(
            "缺少原任务工作树，请先恢复并核对，旧版工作树需要单独迁移".into(),
        ));
    }
    let info = git::run_ok(
        &path,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
            "--absolute-git-dir",
        ],
    )
    .await?;
    let mut lines = info.lines().map(Path::new);
    let top = lines.next();
    let git_dir = lines.next();
    let metadata = lines.next();
    if top != Some(path.as_path())
        || git_dir != Some(common.as_path())
        || !metadata.is_some_and(|dir| {
            dir.starts_with(common.join("worktrees"))
                && std::fs::read_to_string(dir.join("gitdir")).is_ok_and(|s| {
                    dir.join(s.trim()).canonicalize().ok().as_ref() == Some(&path.join(".git"))
                })
        })
        || git::run_ok(&path, &["symbolic-ref", "HEAD"]).await?.trim()
            != format!("refs/heads/{}", task_branch(task))
    {
        return Err(Error::InvalidState(
            "任务工作树归属或 HEAD 分支与登记不符，请核对原工作树".into(),
        ));
    }
    Ok(path)
}

/// 临时索引只纳入用户选择的文件。预览对象放在临时目录，避免把未确认的版本留在公共对象库。
pub struct Captured {
    pub tree: String,
    pub diff: String,
    pub truncated: bool,
    index_entries: Vec<u8>,
    _objects: tempfile::TempDir,
    env: Vec<(String, String)>,
}

impl Captured {
    pub async fn install(&self, cwd: &Path, head: &str, index: &mut PendingIndex) -> Result<()> {
        git::import_tree(cwd, &self.env, &self.tree, head).await?;
        index.prepare(cwd, &self.index_entries).await
    }
}

pub async fn capture(cwd: &Path, scratch: &Path, head: &str, paths: &[String]) -> Result<Captured> {
    use crate::records::redact;
    use std::fmt::Write;
    let index = super::index::IndexFile::create(scratch)?;
    let mut env = index.env();
    let objects = tempfile::tempdir_in(scratch)?;
    let common = git::run_ok(
        cwd,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .await?;
    env.push((
        "GIT_OBJECT_DIRECTORY".into(),
        objects.path().to_string_lossy().into_owned(),
    ));
    env.push((
        "GIT_ALTERNATE_OBJECT_DIRECTORIES".into(),
        serde_json::to_string(&format!("{}/objects", common.trim()))?,
    ));
    let baseline = if head.is_empty() {
        git::with_input(cwd, &["mktree"], &env, &[])
            .await?
            .trim()
            .to_string()
    } else {
        head.to_string()
    };
    git::run_env(cwd, &["read-tree", &baseline], &env).await?;
    let mut remove = String::new();
    let mut add = String::new();
    for name in paths {
        super::shared::relative_path(Path::new(name))?;
        let path = cwd.join(name);
        if !access::safe_path(&path) || redact::sensitive(name) {
            return Err(Error::Denied("所选路径不安全或包含疑似凭据".into()));
        }
        // 禁止父目录被符号链接替换。已删除的文件可以没有父目录。
        let mut parent = path.parent();
        while let Some(dir) = parent.filter(|d| *d != cwd) {
            if dir.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
                return Err(Error::Denied(format!("不能通过链接提交文件：{name}")));
            }
            parent = dir.parent();
        }
        match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let _ = write!(remove, "0 {}\t{name}\0", "0".repeat(baseline.len()));
            }
            Ok(m) if m.is_file() => {
                use std::io::Read;
                let mut file = std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&path)?;
                let metadata = file.metadata()?;
                if !metadata.is_file() || metadata.nlink() != 1 {
                    return Err(Error::Denied(format!("仅支持独立普通文件：{name}")));
                }
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                if redact::sensitive(&String::from_utf8_lossy(&bytes)) {
                    return Err(Error::Denied(format!(
                        "所选文件可能包含凭据，请核对 {name}"
                    )));
                }
                // 写入刚刚检查过的字节，不让 git add 再从可能已被改写的路径取内容。
                let oid =
                    git::with_input(cwd, &["hash-object", "-w", "--stdin"], &env, &bytes).await?;
                let mode = if metadata.mode() & 0o111 != 0 {
                    "100755"
                } else {
                    "100644"
                };
                let _ = write!(add, "{mode} {}\t{name}\0", oid.trim());
            }
            Ok(_) => {
                return Err(Error::Denied(format!(
                    "不能提交链接、嵌套仓库或设备文件：{name}"
                )));
            }
            Err(error) => return Err(error.into()),
        }
    }
    remove.push_str(&add);
    git::update_index(cwd, &env, remove.as_bytes()).await?;
    let tree = git::run_env(cwd, &["write-tree"], &env)
        .await?
        .trim()
        .to_owned();
    let changed = git::run_env(
        cwd,
        &[
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            &baseline,
            &tree,
            "--",
        ],
        &env,
    )
    .await?;
    if changed
        .split_terminator('\0')
        .any(|name| !paths.iter().any(|p| p == name))
    {
        return Err(Error::InvalidState("所选文件与未选目录冲突，请核对".into()));
    }
    let (diff, truncated) = git::tree_diff(cwd, &baseline, &tree, &env).await?;
    let diff = if redact::sensitive(&diff) {
        "差异中有疑似凭据，已隐藏内容。".into()
    } else {
        diff
    };
    Ok(Captured {
        tree,
        diff,
        truncated,
        index_entries: remove.into_bytes(),
        _objects: objects,
        env,
    })
}

/// 从预检树创建 Git 对象，再按预期旧分支头更新引用。
pub async fn commit_tree(
    cwd: &Path,
    branch: &str,
    head: &str,
    tree: &str,
    message: &str,
) -> Result<String> {
    let mut args = vec!["commit-tree", tree];
    if !head.is_empty() {
        args.extend(["-p", head]);
    }
    args.extend(["-m", message]);
    let commit = git::run_ok(cwd, &args).await?;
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

/// 与 Git 使用相同的 index.lock 约定。确认期间保留未选中的暂存项，
/// 在临时索引上只应用已经预览的条目，不在更新 HEAD 后再执行 reset。
pub struct PendingIndex {
    path: PathBuf,
    lock: PathBuf,
    file: std::fs::File,
}

impl PendingIndex {
    pub async fn lock(dirs: &Dirs, team: &TeamId, cwd: &Path) -> Result<Self> {
        let dir = git::run_ok(cwd, &["rev-parse", "--absolute-git-dir"]).await?;
        let dir = access::owned_dir(dirs, Path::new(dir.trim()), false)?;
        let main = access::owned_dir(dirs, &dirs.team_repo(team), false)?;
        let actual = cwd.canonicalize()?;
        let valid = if actual == main {
            dir == main.join(".git")
        } else {
            let common = access::owned_dir(dirs, &main.join(".git/worktrees"), false)?;
            dir.parent() == Some(common.as_path())
                && dir
                    .join(std::fs::read_to_string(dir.join("gitdir"))?.trim())
                    .canonicalize()?
                    == actual.join(".git")
        };
        if !valid {
            return Err(Error::InvalidState("工作树索引与原仓库不符".into()));
        }
        let path = dir.join("index");
        let lock = dir.join("index.lock");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&lock)
            .map_err(|error| match error.kind() {
                std::io::ErrorKind::AlreadyExists => {
                    Error::InvalidState("Git 索引已锁定，请先核对其他 Git 操作".into())
                }
                _ => error.into(),
            })?;
        Ok(Self { path, lock, file })
    }

    async fn prepare(&mut self, cwd: &Path, entries: &[u8]) -> Result<()> {
        let dir = self
            .path
            .parent()
            .ok_or_else(|| Error::InvalidState("缺少索引目录".into()))?;
        let stage = super::index::IndexFile::create(dir)?;
        stage.copy_from(&self.path)?;
        git::update_index(cwd, &stage.env(), entries).await?;
        stage.write_to(&mut self.file)?;
        self.file.sync_all()?;
        Ok(())
    }

    fn owns_lock(&self) -> bool {
        self.lock.symlink_metadata().is_ok_and(|entry| {
            entry.is_file()
                && entry.nlink() == 1
                && self
                    .file
                    .metadata()
                    .is_ok_and(|own| (own.dev(), own.ino()) == (entry.dev(), entry.ino()))
        })
    }

    pub fn publish(self, commit: &str) -> Result<()> {
        if !self.owns_lock() || self.file.metadata()?.len() == 0 {
            return Err(Error::InvalidState(format!(
                "已提交 {commit}，索引锁发生变化，请手动核对索引"
            )));
        }
        std::fs::rename(&self.lock, &self.path)
            .map_err(|e| Error::InvalidState(format!("已提交 {commit}，请核对索引：{e}")))
    }
}

impl Drop for PendingIndex {
    fn drop(&mut self) {
        if self.owns_lock() {
            let _ = std::fs::remove_file(&self.lock);
        }
    }
}

/// 写档前同步核对工作树指针，不解析 HEAD 提交。首次提交前分支引用还不存在。
pub fn task_root(dirs: &Dirs, team: &TeamId, task: &TaskId) -> Result<PathBuf> {
    linked_root(dirs, team, &dirs.task(team, task), &task_branch(task))
}

/// 从工作树和公共目录两端核对登记关系，防止把另一个检出的 .git 指针当作自己的。
pub(super) fn linked_root(
    dirs: &Dirs,
    team: &TeamId,
    root: &Path,
    branch: &str,
) -> Result<PathBuf> {
    let path = access::owned_dir(dirs, root, false)?;
    let pointer = path.join(".git");
    let mismatch =
        || Error::InvalidState("工作树的 Git 归属或分支不符，请先恢复并核对原工作树".into());
    if !pointer.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(mismatch());
    }
    let raw = std::fs::read_to_string(&pointer)?;
    let git_dir = path
        .join(raw.trim().strip_prefix("gitdir: ").ok_or_else(mismatch)?)
        .canonicalize()?;
    let common = access::owned_dir(dirs, &dirs.team_repo(team).join(".git"), false)?;
    if git_dir.parent() != Some(common.join("worktrees").as_path())
        || git_dir
            .join(std::fs::read_to_string(git_dir.join("commondir"))?.trim())
            .canonicalize()?
            != common
        || git_dir
            .join(std::fs::read_to_string(git_dir.join("gitdir"))?.trim())
            .canonicalize()?
            != pointer
        || std::fs::read_to_string(git_dir.join("HEAD"))?.trim()
            != format!("ref: refs/heads/{branch}")
    {
        return Err(mismatch());
    }
    Ok(path)
}
