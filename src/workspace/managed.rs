//! 项目组的数据仓库和独立资料工作树。在 daemon 启动和显式重载时准备。
use super::git::sync as git;
use crate::config::TeamConfig;
use crate::error::{Error, Result};
use crate::ids::TeamId;
use crate::paths::Dirs;
use std::path::Path;

fn same_origin(actual: &str, expected: &str) -> bool {
    actual == expected
        || (Path::new(expected).is_absolute()
            && Path::new(actual)
                .canonicalize()
                .ok()
                .zip(Path::new(expected).canonicalize().ok())
                .is_some_and(|(a, b)| a == b))
}

pub fn prepare(dirs: &Dirs, team: &TeamConfig) -> Result<()> {
    let id = TeamId::from(team.name.clone());
    let parent = dirs.team(&id);
    std::fs::create_dir_all(&dirs.data)?;
    super::access::owned_dir(dirs, &parent, true)?;
    let repo = dirs.team_repo(&id);
    let meta = dirs.team_meta(&id);
    let spec = &team.repo;
    for branch in [&spec.branch, &spec.meta_branch] {
        if git(&parent, &["check-ref-format", "--branch", branch])? != *branch {
            return Err(Error::Config(format!("无效分支名 {branch}")));
        }
    }
    let new = !repo.try_exists()?;
    if new {
        if parent.join("repo").try_exists()? || meta.try_exists()? {
            return Err(Error::Config(
                "发现旧版 repo/ 或已有 meta/，请先备份、核对并迁移受管数据，禁止直接移动工作树"
                    .into(),
            ));
        }
        git(
            &parent,
            &["clone", "--branch", &spec.branch, "--", &spec.url, "main"],
        )?;
    }
    verify_main(dirs, team)?;
    super::access::owned_dir(dirs, &dirs.public(&id), new)?;
    super::access::check_public(dirs, &id)?;
    super::access::owned_dir(dirs, &dirs.tools(&id), true)?;
    super::programs::checked_root(dirs, &id)?;
    if !meta.exists() {
        let local = format!("refs/heads/{}", spec.meta_branch);
        let remote = format!("refs/remotes/origin/{}", spec.meta_branch);
        let refs = git(
            &repo,
            &["for-each-ref", "--format=%(refname)", &local, &remote],
        )?;
        if refs.lines().any(|r| r == local) {
            git(&repo, &["worktree", "add", "../meta", &spec.meta_branch])?;
        } else if refs.lines().any(|r| r == remote) {
            git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "--track",
                    "-b",
                    &spec.meta_branch,
                    "../meta",
                    &remote,
                ],
            )?;
        } else {
            let tree = git(&repo, &["mktree"])?;
            let first = git(
                &repo,
                &[
                    "-c",
                    "user.name=banzi",
                    "-c",
                    "user.email=banzi@localhost",
                    "commit-tree",
                    &tree,
                    "-m",
                    "Initialize project metadata",
                ],
            )?;
            git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "-b",
                    &spec.meta_branch,
                    "../meta",
                    &first,
                ],
            )?;
        }
    }
    verify_meta(dirs, &id, &spec.meta_branch)?;
    if super::git::query(
        &repo,
        &[
            "merge-base",
            "HEAD",
            &format!("refs/heads/{}", spec.meta_branch),
        ],
    )? {
        return Err(Error::Config(
            "资料分支必须与主分支具有独立的提交历史".into(),
        ));
    }
    for name in ["rules.md", "memory"] {
        let path = meta.join(name);
        match path.symlink_metadata() {
            Ok(m)
                if (name == "rules.md" && !m.is_file()) || (name != "rules.md" && !m.is_dir()) =>
            {
                return Err(Error::Config(format!(
                    "项目资料路径类型无效：{}",
                    path.display()
                )));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
    }
    Ok(())
}

/// 配置重载之间也可能手动切换分支。发布、建任务时重新核对实际仓库。
pub fn verify_main(dirs: &Dirs, team: &TeamConfig) -> Result<()> {
    let id = TeamId::from(team.name.as_str());
    let repo = super::access::owned_dir(dirs, &dirs.team_repo(&id), false)?;
    if !repo.join(".git").symlink_metadata()?.is_dir()
        || Path::new(&git(
            &repo,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?) != repo.join(".git")
        || !same_origin(
            &git(&repo, &["config", "--get", "remote.origin.url"])?,
            &team.repo.url,
        )
        || git(&repo, &["symbolic-ref", "HEAD"])? != format!("refs/heads/{}", team.repo.branch)
    {
        return Err(Error::Config(
            "main/ 的 origin 或当前分支与项目配置不符".into(),
        ));
    }
    Ok(())
}

/// 检查资料工作树仍属于指定仓库并停在资料分支。
pub fn verify_meta(dirs: &Dirs, id: &TeamId, branch: &str) -> Result<()> {
    let repo = super::access::owned_dir(dirs, &dirs.team_repo(id), false)?;
    let meta = super::worktree::linked_root(dirs, id, &dirs.team_meta(id), branch)?;
    let common = git(
        &meta,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    if !meta.join(".git").symlink_metadata()?.is_file()
        || Path::new(&common).canonicalize()? != repo.join(".git").canonicalize()?
        || git(&meta, &["symbolic-ref", "HEAD"])? != format!("refs/heads/{branch}")
    {
        return Err(Error::Config("meta/ 未检出受管仓库的资料分支".into()));
    }
    Ok(())
}

pub fn load(dirs: &Dirs) -> Result<crate::config::Config> {
    crate::config::Config::load_with(dirs, true, prepare)
}
