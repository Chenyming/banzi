//! 任务目录和任务共享文件(方案 5.2;R-WS-1、R-WS-6)。

use crate::error::Result;
use std::path::Path;

/// 创建任务目录骨架:`worktrees/`、`scratch/`、`records/{sessions,tools}/`。
pub fn create_task_dir(task_dir: &Path) -> Result<()> {
    for sub in [
        "artifacts",
        "worktrees",
        "scratch",
        "records/sessions",
        "records/tools",
    ] {
        std::fs::create_dir_all(task_dir.join(sub))?;
    }
    Ok(())
}

pub fn relative_path(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(crate::Error::InvalidParams(format!(
            "需要目录内的相对路径：{}",
            path.display()
        )));
    }
    Ok(())
}

pub fn checked_path(root: &Path, path: &Path) -> Result<std::path::PathBuf> {
    relative_path(path)?;
    let root = root.canonicalize()?;
    let resolved = root.join(path).canonicalize()?;
    if resolved == root || !resolved.starts_with(&root) {
        return Err(crate::Error::Denied(format!(
            "引用超出目录：{}",
            path.display()
        )));
    }
    Ok(resolved)
}

pub fn artifact_dir(task: &Path) -> Result<std::path::PathBuf> {
    let root = task.canonicalize()?.join("artifacts");
    match std::fs::create_dir(&root) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        result => result?,
    }
    if !std::fs::symlink_metadata(&root)?.is_dir() {
        return Err(crate::Error::Denied(format!(
            "交付目录必须为真实目录：{}",
            root.display()
        )));
    }
    Ok(root)
}

fn subdir(root: &Path, name: &str) -> Result<std::path::PathBuf> {
    relative_path(Path::new(name))?;
    let dir = root.join(name);
    match std::fs::create_dir(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
        result => result?,
    }
    if !std::fs::symlink_metadata(&dir)?.is_dir() {
        return Err(crate::Error::Denied("交付目录不能是链接".into()));
    }
    Ok(dir)
}

/// 只向执行成员开放自己的草稿目录。上报时才复制明确列出的文件。
pub fn outbox(task: &Path, member: &str, assignment: &str) -> Result<std::path::PathBuf> {
    subdir(&subdir(&subdir(task, "scratch")?, member)?, assignment)
}

pub fn archive_artifacts(
    task: &Path,
    member: &str,
    assignment: &str,
    paths: &[String],
) -> Result<(tempfile::TempDir, Vec<String>)> {
    let source = outbox(task, member, assignment)?;
    let root = artifact_dir(task)?;
    let folder = subdir(&root, assignment)?;
    let archive = tempfile::Builder::new()
        .prefix("report-")
        .tempdir_in(folder)?;
    let mut refs = Vec::new();
    for value in paths {
        let path = Path::new(value);
        relative_path(path)?;
        let mut file = source.clone();
        for part in path.components() {
            file.push(part);
            if std::fs::symlink_metadata(&file)?.is_symlink() {
                return Err(crate::Error::Denied("附件路径不能包含链接".into()));
            }
        }
        let target = archive.path().join(path);
        let mut pending = vec![(file, target.clone())];
        while let Some((src, dst)) = pending.pop() {
            let ty = std::fs::symlink_metadata(&src)?.file_type();
            if ty.is_file() {
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::copy(src, dst)?;
            } else if ty.is_dir() {
                std::fs::create_dir_all(&dst)?;
                for item in std::fs::read_dir(src)? {
                    let item = item?;
                    pending.push((item.path(), dst.join(item.file_name())));
                }
            } else {
                return Err(crate::Error::Denied(
                    "附件只接受普通文件或目录，不接受链接".into(),
                ));
            }
        }
        refs.push(
            target
                .strip_prefix(&root)
                .map_err(|e| crate::Error::Other(e.into()))?
                .to_string_lossy()
                .into_owned(),
        );
    }
    Ok((archive, refs))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reports_are_independent_and_cannot_follow_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = outbox(dir.path(), "dev", "a_1").unwrap();
        std::fs::create_dir(root.join("reports")).unwrap();
        std::fs::write(root.join("reports/result"), "ok").unwrap();
        let save = |path: &str| archive_artifacts(dir.path(), "dev", "a_1", &[path.into()]);
        let (first, refs) = save("reports").unwrap();
        assert!(refs[0].starts_with("a_1/"));
        std::fs::write(root.join("reports/result"), "changed").unwrap();
        let (_second, more) = save("reports").unwrap();
        assert_ne!(refs, more);
        assert_eq!(
            std::fs::read_to_string(first.path().join("reports/result")).unwrap(),
            "ok"
        );
        assert!(save("../reports").is_err());
        assert!(save("missing").is_err());
        std::os::unix::fs::symlink(dir.path(), root.join("reports/escape")).unwrap();
        assert!(save("reports").is_err());
    }
}
