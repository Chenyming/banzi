//! 记忆和技能来源在登记、重载和使用时共用真实路径检查。Git 的指针文件也属于绑定的一部分。
use super::{MemoryBlock, MemoryConfig, SkillSourceConfig};
use crate::error::{Error, Result};
use crate::paths::{Dirs, canonicalize_planned_dir, expand_tilde, isolated_git};
use std::path::{Path, PathBuf};

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}
fn invalid() -> Error {
    Error::Config("记忆来源与私有目录或其他来源重叠，或实际路径已变化".into())
}

fn has_parent(path: &Path) -> bool {
    path.components()
        .any(|c| c == std::path::Component::ParentDir)
}

fn checked(path: &Path) -> Result<PathBuf> {
    if path.is_symlink() || has_parent(path) {
        return Err(invalid());
    }
    Ok(canonicalize_planned_dir(path)?)
}

/// 不接受远端 file 主机、错误 UTF-8、部分转义或经百分号编码的空字节。
fn local_repo(url: &str) -> Result<Option<PathBuf>> {
    if url.starts_with('/') {
        if has_parent(Path::new(url)) {
            return Err(invalid());
        }
        return Ok(Some(PathBuf::from(url)));
    }
    let Some(path) = url.strip_prefix("file://") else {
        return Ok(None);
    };
    if !path.starts_with('/')
        || path.match_indices('%').any(|(i, _)| {
            !path
                .as_bytes()
                .get(i + 1..i + 3)
                .is_some_and(|b| b.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return Err(invalid());
    }
    let decoded = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .map_err(|_| invalid())?;
    if decoded.chars().any(char::is_control)
        || decoded.starts_with("//")
        || has_parent(Path::new(decoded.as_ref()))
    {
        return Err(invalid());
    }
    Ok(Some(PathBuf::from(decoded.as_ref())))
}

/// 格式检查也用于不访问文件系统的配置校验。先解码本地地址，保留目录名中的空格。
pub(super) fn valid_git_url(url: &str) -> bool {
    if url.chars().any(char::is_control) || url.contains(['?', '#']) || url.contains("::") {
        return false;
    }
    match local_repo(url) {
        Err(_) => return false,
        Ok(Some(_)) => return true,
        Ok(None) => {}
    }
    if url.chars().any(char::is_whitespace) || url.contains('\\') {
        return false;
    }
    if let Some(scp) = url.strip_prefix("git@") {
        return scp.split_once(':').is_some_and(|(host, path)| {
            !host.is_empty()
                && !host.starts_with('-')
                && host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-._".contains(&c))
                && !path.is_empty()
                && !path.contains('@')
        });
    }
    let ssh = url.starts_with("ssh://");
    if !(ssh || url.starts_with("https://")) {
        return false;
    }
    let authority = url
        .split_once("://")
        .and_then(|(_, s)| s.split('/').next())
        .unwrap_or_default();
    if authority.is_empty()
        || authority.contains('%')
        || authority.split_once('@').is_some_and(|(user, host)| {
            !ssh || user.is_empty() || user.contains(':') || host.contains('@')
        })
    {
        return false;
    }
    reqwest::Url::parse(url)
        .is_ok_and(|parsed| parsed.host().is_some() && parsed.password().is_none())
}

/// 工作树、裸库和链接工作树都要核对实际管理目录。尚未挂载的仓库只登记预期根。
fn local_git_roots(root: PathBuf) -> Result<Vec<PathBuf>> {
    if !root.try_exists()? {
        return Ok(vec![root]);
    }
    // 不允许在任意子目录向上搜索到宿主仓库。
    if !root.join(".git").try_exists()? && !root.join("HEAD").is_file() {
        return Err(invalid());
    }
    let result = isolated_git(
        &root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ],
    )
    .output()?;
    if !result.status.success() {
        return Err(invalid());
    }
    let text = String::from_utf8(result.stdout).map_err(|_| invalid())?;
    let lines: Vec<_> = text.lines().collect();
    if lines.len() != 2 {
        return Err(invalid());
    }
    let mut roots = vec![root];
    for line in lines {
        let dir = Path::new(line);
        if !dir.is_absolute() || !dir.is_dir() {
            return Err(invalid());
        }
        roots.push(checked(dir)?);
    }
    Ok(roots)
}

fn private_subdirs(config: &Path, data: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let private_config = ["teams", "team-templates", "prompts", "skills"]
        .into_iter()
        .map(|name| canonicalize_planned_dir(&config.join(name)))
        .collect::<std::io::Result<Vec<_>>>()?;
    let protected = [
        "teams",
        "memory",
        "memory-sources",
        "sessions",
        "logs",
        "runtime",
        "skill-sources",
    ]
    .into_iter()
    .map(|n| canonicalize_planned_dir(&data.join(n)))
    .collect::<std::io::Result<Vec<_>>>()?;
    Ok((private_config, protected))
}

impl SkillSourceConfig {
    fn local_paths(&self, dirs: &Dirs) -> Result<Vec<PathBuf>> {
        let Some(local) = local_repo(&self.url)? else {
            return Ok(vec![]);
        };
        let config = canonicalize_planned_dir(&dirs.config)?;
        let data = canonicalize_planned_dir(&dirs.data)?;
        let (mut private, protected) = private_subdirs(&config, &data)?;
        private.extend(protected);
        private.extend([
            config,
            data,
            std::path::absolute(&dirs.config)?,
            std::path::absolute(&dirs.data)?,
        ]);
        let overlaps = |p: &Path| private.iter().any(|d| overlap(p, d));
        // 即使保留目录本身是链接，声明路径和解析后的目标也都不可用作技能源。
        let root = checked(&local)?;
        if overlaps(&local) || overlaps(&root) {
            return Err(invalid());
        }
        let roots = local_git_roots(root)?;
        if roots.iter().skip(1).any(|p| overlaps(p)) {
            return Err(invalid());
        }
        Ok(roots)
    }

    pub(super) fn resolve_source(&mut self, dirs: &Dirs, name: &str) -> Result<()> {
        self.resolved_sources = self.local_paths(dirs).map_err(|_| {
            Error::Config(format!(
                "技能来源 {name} 必须是配置和数据目录以外的独立 Git 仓库，请核对路径和链接"
            ))
        })?;
        Ok(())
    }

    /// 拉取时只使用核对过的本地 Git 管理目录，不把可重定向的原始 URL 再交给 Git。
    pub(crate) fn verified_repo(&self, dirs: &Dirs) -> Result<Option<PathBuf>> {
        let roots = self
            .local_paths(dirs)
            .map_err(|_| Error::Config("技能源实际路径无效".into()))?;
        if roots.is_empty() {
            return Ok(None);
        }
        if let [_, git, _] = roots.as_slice()
            && roots.starts_with(&self.resolved_sources)
        {
            return Ok(Some(git.clone()));
        }
        Err(Error::InvalidState(
            "技能源不可用或实际路径已变化，请核对并重读配置".into(),
        ))
    }
}

impl MemoryBlock {
    pub(crate) fn directory(&self, dirs: &Dirs, name: &str) -> PathBuf {
        self.path
            .as_deref()
            .map(|s| dirs.config.join(expand_tilde(s)))
            .unwrap_or_else(|| dirs.global_memory().join("blocks").join(name))
    }
    fn sources(&self, dirs: &Dirs, id: &str) -> Result<Vec<PathBuf>> {
        let mut roots = vec![];
        if self.is_git() {
            let branch = self.branch.as_deref().ok_or_else(invalid)?;
            let result =
                isolated_git(Path::new("."), &["check-ref-format", "--branch", branch]).output()?;
            if !result.status.success() || result.stdout != format!("{branch}\n").as_bytes() {
                return Err(Error::Config(format!("记忆块 {id} 的分支名无效")));
            }
            if let Some(local) = local_repo(self.url.as_deref().ok_or_else(invalid)?)? {
                roots = local_git_roots(checked(&local)?)?;
            }
        } else {
            roots.push(checked(&self.directory(dirs, id))?);
        }
        if let Some(authority) = &self.authority {
            roots.push(checked(Path::new(authority))?);
        }
        Ok(roots)
    }

    /// 已绑定的目录不因更换父目录链接或改写 .git 指针而重定向。
    pub(crate) fn verify_source(&self, dirs: &Dirs, id: &str) -> Result<()> {
        let actual = if self.is_git()
            && self
                .url
                .as_deref()
                .is_some_and(|url| url.starts_with('/') || url.starts_with("file://"))
        {
            self.sources(dirs, id)?
        } else {
            let mut paths = vec![];
            if !self.is_git() {
                paths.push(checked(&self.directory(dirs, id))?);
            }
            if let Some(dir) = self.authority.as_deref() {
                paths.push(checked(Path::new(dir))?)
            }
            paths
        };
        if !self.resolved_sources.is_empty() && self.resolved_sources != actual {
            return Err(invalid());
        }
        Ok(())
    }
}

impl MemoryConfig {
    pub(crate) fn resolve_sources(&mut self, dirs: &Dirs) -> Result<()> {
        if self.blocks.is_empty() {
            return Ok(());
        }
        let data = canonicalize_planned_dir(&dirs.data)?;
        let config = canonicalize_planned_dir(&dirs.config)?;
        let (private_config, protected) = private_subdirs(&config, &data)?;
        let mut seen: Vec<(Vec<PathBuf>, Option<String>)> = vec![];
        for (name, block) in &mut self.blocks {
            let actual = block.sources(dirs, name)?;
            block.resolved_sources = actual.clone();
            let (main, authority) =
                actual.split_at(actual.len() - usize::from(block.authority.is_some()));
            // 配置区只允许显式相对路径登记的只读资料子目录，不能经别名进入私有目录。
            let relative = block
                .path
                .as_deref()
                .map(expand_tilde)
                .filter(|p| p.is_relative());
            for (roots, branch, directory) in [
                (main, block.branch.as_ref(), !block.is_git()),
                (authority, None, false),
            ] {
                if roots.is_empty() {
                    continue;
                }
                let default_directory = directory
                    && block.path.is_none()
                    && roots[0] == data.join("memory/blocks").join(name);
                if roots.iter().any(|p| {
                    let explicit_subdir = directory
                        && p != &config
                        && relative.as_ref().is_some_and(|r| config.join(r) == *p);
                    (overlap(p, &config) && !explicit_subdir)
                        || private_config.iter().any(|d| overlap(p, d))
                        || protected.iter().any(|d| {
                            overlap(p, d) && !(default_directory && d == &data.join("memory"))
                        })
                }) {
                    return Err(invalid());
                }
                for (old, prev_branch) in &seen {
                    if !roots.iter().any(|p| old.iter().any(|d| overlap(p, d))) {
                        continue;
                    }
                    // 同一对象库的多个分支可以共用仓库，但同一分支只能有一个登记。
                    if branch.is_some()
                        && prev_branch.is_some()
                        && branch != prev_branch.as_ref()
                        && roots.last() == old.last()
                    {
                        continue;
                    }
                    return Err(invalid());
                }
                seen.push((roots.to_vec(), branch.cloned()));
            }
        }
        Ok(())
    }

    pub(crate) fn check_repo_url(&self, dirs: &Dirs, url: &str) -> Result<()> {
        let mut probe = self.clone();
        // 已登记仓库也可列分支。用未登记的分支名触发同一套目录校验。
        let mut branch = "banzi-probe".to_owned();
        while probe
            .blocks
            .values()
            .any(|b| b.branch.as_ref() == Some(&branch))
        {
            branch.push('x')
        }
        let block = MemoryBlock {
            source: Some("git".into()),
            url: Some(url.into()),
            branch: Some(branch),
            ..Default::default()
        };
        block.validate("分支查询")?;
        probe.blocks.insert("@probe".into(), block);
        probe.resolve_sources(dirs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_local_urls_and_private_overlaps() {
        for url in [
            "file://host/repo",
            "file:///path%xx",
            "file:///path%00",
            "file:///path%ff",
            "file:///example/../repo",
            "file:///example/%2e%2E%2frepo",
        ] {
            assert!(local_repo(url).is_err());
        }
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: tmp.path().join("c"),
            data: tmp.path().join("d"),
        };
        let mut cfg = MemoryConfig::default();
        cfg.blocks.insert("a".into(), MemoryBlock::default());
        cfg.resolve_sources(&dirs).unwrap();
        for root in [
            dirs.data.clone(),
            dirs.team(&"g".into()).join("memory"),
            dirs.global_memory().join("blocks/a"),
            dirs.data.join("sessions"),
            dirs.config.clone(),
            dirs.config.join("prompts"),
        ] {
            cfg.blocks.insert(
                "b".into(),
                MemoryBlock {
                    path: Some(root.display().to_string()),
                    ..Default::default()
                },
            );
            assert!(cfg.resolve_sources(&dirs).is_err());
        }
    }

    #[test]
    fn offline_validation_checks_local_and_remote_git_syntax() {
        let validate = |url: &str| {
            MemoryBlock {
                source: Some("git".into()),
                branch: Some("main".into()),
                url: Some(url.into()),
                ..Default::default()
            }
            .validate("kb")
        };
        for url in [
            "file:///home/../repo",
            "file:///root/%2e%2e/dir",
            "/a/../b",
            "git@",
            "git@host",
            "git@host:",
            "git@:a",
            "git@a b:repo",
            "git@host:a b",
            "git@user@host:repo",
            "git@host:pass@other:repo",
            "https://user@host/repo",
            "ssh://git:pass@host/repo",
            "ssh://host/a b",
        ] {
            assert!(validate(url).is_err(), "{url}");
        }
        for url in [
            "file:///dir/a%20b",
            "/dir/a b",
            "git@host:org/repo",
            "ssh://git@host:22/repo",
            "https://host/repo",
        ] {
            assert!(validate(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn only_explicit_relative_reference_directories_can_use_the_config_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: tmp.path().join("settings/c"),
            data: tmp.path().join("d"),
        };
        std::fs::create_dir_all(dirs.config.join("prompts")).unwrap();
        std::os::unix::fs::symlink(dirs.config.join("prompts"), dirs.config.join("alias")).unwrap();
        let skills = tmp.path().join("shared-skills");
        std::fs::create_dir(&skills).unwrap();
        std::os::unix::fs::symlink(&skills, dirs.config.join("skills")).unwrap();
        let mut cfg = MemoryConfig::default();
        cfg.blocks.insert(
            "ref".into(),
            MemoryBlock {
                path: Some("reference/hardware".into()),
                ..Default::default()
            },
        );
        cfg.resolve_sources(&dirs).unwrap();
        for dir in [
            "",
            ".",
            "teams",
            "team-templates/a",
            "prompts/sub",
            "skills",
            "skills/sub",
            "alias/sub",
        ] {
            cfg.blocks.get_mut("ref").unwrap().path = Some(dir.into());
            assert!(cfg.resolve_sources(&dirs).is_err(), "{dir}");
        }
        for root in [
            skills.join("sub"),
            dirs.config.parent().unwrap().to_owned(),
            dirs.config.clone(),
            dirs.config.join("nested"),
        ] {
            let root = root.display().to_string();
            cfg.blocks.insert(
                "ref".into(),
                MemoryBlock {
                    authority: Some(root.clone()),
                    ..Default::default()
                },
            );
            assert!(cfg.resolve_sources(&dirs).is_err());
            cfg.blocks.clear();
            assert!(cfg.check_repo_url(&dirs, &root).is_err());
        }
    }
}
