//! 项目组的业务仓库和独立资料工作树。在 daemon 启动和显式重载时准备。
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
    std::fs::create_dir_all(&parent)?;
    let repo = dirs.team_repo(&id);
    let meta = dirs.team_meta(&id);
    let spec = &team.repo;
    for branch in [&spec.branch, &spec.meta_branch] {
        if git(&parent, &["check-ref-format", "--branch", branch])? != *branch {
            return Err(Error::Config(format!("无效分支名 {branch}")));
        }
    }
    if !repo.exists() {
        git(
            &parent,
            &["clone", "--branch", &spec.branch, "--", &spec.url, "repo"],
        )?;
    }
    if !repo.join(".git").is_dir()
        || !same_origin(
            &git(&repo, &["config", "--get", "remote.origin.url"])?,
            &spec.url,
        )
        || git(&repo, &["symbolic-ref", "--short", "HEAD"])? != spec.branch
    {
        return Err(Error::Config(
            "repo/ 的 origin 或当前分支与项目配置不符".into(),
        ));
    }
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
            "资料分支必须与业务分支具有独立的提交历史".into(),
        ));
    }
    for name in ["rules.md", "memory", "skills"] {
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

/// 检查资料工作树仍属于指定仓库并停在资料分支。
pub fn verify_meta(dirs: &Dirs, id: &TeamId, branch: &str) -> Result<()> {
    let repo = dirs.team_repo(id);
    let meta = dirs.team_meta(id);
    let common = git(
        &meta,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    if !meta.join(".git").is_file()
        || Path::new(&common).canonicalize()? != repo.join(".git").canonicalize()?
        || git(&meta, &["symbolic-ref", "--short", "HEAD"])? != branch
    {
        return Err(Error::Config("meta/ 未检出受管仓库的资料分支".into()));
    }
    Ok(())
}

/// 通过私有 Git 目录里的内容摘要辨认 banzi 生成的兜底规则。
pub(super) fn fallback_rules(tree: &Path, text: &str) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    let path = tree.join("AGENTS.md");
    let git_dir = git(tree, &["rev-parse", "--absolute-git-dir"])?;
    let stamp = Path::new(&git_dir).join("banzi-rules.sha256");
    if text.trim().is_empty() {
        let recorded = match std::fs::read_to_string(&stamp) {
            Ok(hash) => hash,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        match path.symlink_metadata() {
            Ok(meta)
                if meta.is_file() && git(tree, &["ls-files", "--", "AGENTS.md"])?.is_empty() =>
            {
                if format!("{:x}", Sha256::digest(std::fs::read(&path)?)) == recorded {
                    std::fs::remove_file(&path)?;
                }
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => (),
        }
        std::fs::remove_file(stamp)?;
        return Ok(());
    }
    if !git(tree, &["ls-files", "--", "AGENTS.md"])?.is_empty() {
        return Ok(());
    }
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && stamp.is_file() => {
            let contents = std::fs::read(&path)?;
            if contents == text.as_bytes()
                || std::fs::read_to_string(&stamp)? != format!("{:x}", Sha256::digest(contents))
            {
                return Ok(());
            }
        }
        Ok(_) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let exclude = git(
        tree,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
        ],
    )?;
    let exclude = Path::new(&exclude);
    if !std::fs::read_to_string(exclude)
        .unwrap_or_default()
        .lines()
        .any(|s| s == "/AGENTS.md")
    {
        if let Some(parent) = exclude.parent() {
            std::fs::create_dir_all(parent)?;
        }
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(exclude)?,
            "\n/AGENTS.md"
        )?;
    }
    // 仓库自身的否定规则可以覆盖 info/exclude，此时仅通过系统提示词送达。
    if !super::git::query(tree, &["check-ignore", "-q", "--", "AGENTS.md"])? {
        return Ok(());
    }
    let mut new = tempfile::NamedTempFile::new_in(tree)?;
    new.write_all(text.as_bytes())?;
    new.persist(path).map_err(|e| e.error)?;
    std::fs::write(stamp, format!("{:x}", Sha256::digest(text.as_bytes())))?;
    Ok(())
}

pub fn load(dirs: &Dirs) -> Result<crate::config::Config> {
    use crate::config::{Config, TeamEntry};
    let mut config = Config::load_with(dirs, true, prepare)?;
    for (id, entry) in &mut config.teams {
        if let TeamEntry::Ok(team) = entry
            && let Err(e) = refresh_rules(dirs, id, &team.rules_text)
        {
            *entry = TeamEntry::Broken {
                errors: vec![e.to_string()],
            };
        }
    }
    Ok(config)
}

fn refresh_rules(dirs: &Dirs, id: &TeamId, rules: &str) -> Result<()> {
    let parent = dirs.team(id).canonicalize()?;
    let list = git(
        &dirs.team_repo(id),
        &["worktree", "list", "--porcelain", "-z"],
    )?;
    for entry in list.split('\0').filter_map(|s| s.strip_prefix("worktree ")) {
        let path = Path::new(entry);
        if path.is_dir()
            && (path.starts_with(parent.join("tasks"))
                || path.starts_with(parent.join("direct-worktrees")))
        {
            fallback_rules(path, rules)?;
        }
    }
    Ok(())
}
