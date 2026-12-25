//! 记忆来源在登记、重载和使用时共用真实路径检查。Git 的指针文件也属于绑定的一部分。
use super::{MemoryBlock, MemoryConfig};
use crate::error::{Error, Result};
use crate::paths::{Dirs, canonicalize_planned_dir, expand_tilde, isolated_git};
use std::path::{Path, PathBuf};

fn overlap(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}
fn invalid() -> Error {
    Error::Config("记忆来源与私有目录或其他来源重叠，或实际路径已变化".into())
}

fn checked(path: &Path) -> Result<PathBuf> {
    if path.is_symlink()
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err(invalid());
    }
    Ok(canonicalize_planned_dir(path)?)
}

/// 不接受远端 file 主机、错误 UTF-8、部分转义或经百分号编码的空字节。
fn local_repo(url: &str) -> Result<Option<PathBuf>> {
    if url.starts_with('/') {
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
    if decoded.chars().any(char::is_control) || decoded.starts_with("//") {
        return Err(invalid());
    }
    Ok(Some(PathBuf::from(decoded.as_ref())))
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
                let root = checked(&local)?;
                roots.push(root.clone());
                if root.exists() {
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
                    for line in lines {
                        let dir = Path::new(line);
                        if !dir.is_absolute() || !dir.is_dir() {
                            return Err(invalid());
                        }
                        roots.push(checked(dir)?);
                    }
                }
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
        let mut seen: Vec<(Vec<PathBuf>, Option<String>)> = vec![];
        for (name, block) in &mut self.blocks {
            let actual = block.sources(dirs, name)?;
            block.resolved_sources = actual.clone();
            let (main, authority) =
                actual.split_at(actual.len() - usize::from(block.authority.is_some()));
            for (roots, branch) in [(main, block.branch.as_ref()), (authority, None)] {
                if roots.is_empty() {
                    continue;
                }
                let default_directory = !(block.is_git() || block.path.is_some())
                    && roots == main
                    && roots[0] == data.join("memory/blocks").join(name);
                if roots.iter().any(|p| {
                    protected
                        .iter()
                        .any(|d| overlap(p, d) && !(default_directory && d == &data.join("memory")))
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
}
