//! 工作区生命周期。未提交改动保留现场,不强制删除。
use crate::error::{Error, Result};
use std::path::Path;
fn size(path: &Path) -> Result<u64> {
    let meta = std::fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok(0);
    }
    if meta.is_file() {
        return Ok(meta.len());
    }
    let mut total = 0;
    for entry in std::fs::read_dir(path)? {
        total += size(&entry?.path())?;
    }
    Ok(total)
}
pub fn evict_caches(dir: &Path, limit_gb: u64, in_use: &[String]) -> Result<u64> {
    if !dir.exists() {
        return Ok(0);
    }
    let limit = limit_gb.saturating_mul(1024 * 1024 * 1024);
    let mut entries = Vec::new();
    let mut total = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let bytes = size(&entry.path())?;
        total += bytes;
        entries.push((
            entry.metadata()?.modified()?,
            entry.path(),
            bytes,
            in_use.contains(&entry.file_name().to_string_lossy().into_owned()),
        ));
    }
    entries.sort_by_key(|e| e.0);
    let mut removed = 0;
    for (_, path, bytes, busy) in entries {
        if total <= limit {
            break;
        }
        if !busy {
            std::fs::remove_dir_all(path)?;
            removed += bytes;
            total = total.saturating_sub(bytes);
        }
    }
    Ok(removed)
}
pub async fn finish_task(task_dir: &Path) -> Result<()> {
    let dir = task_dir.join("worktrees");
    let mut retained = Vec::new();
    if dir.is_dir() {
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if !path.join(".git").is_file() {
                continue;
            }
            if !super::git::is_clean(&path).await? {
                retained.push(path);
                continue;
            }
            super::git::run_ok(
                &path,
                &["worktree", "remove", path.to_string_lossy().as_ref()],
            )
            .await?;
        }
    }
    if !retained.is_empty() {
        return Err(Error::InvalidState(format!(
            "未提交改动仍保留在:{}",
            retained
                .iter()
                .map(|p| p.to_string_lossy())
                .collect::<Vec<_>>()
                .join("、")
        )));
    }
    let scratch = task_dir.join("scratch");
    if scratch.is_dir() {
        std::fs::remove_dir_all(scratch)?;
    }
    Ok(())
}
pub fn archive_task(task_dir: &Path, delete: bool) -> Result<()> {
    if delete {
        std::fs::remove_dir_all(task_dir)?;
        return Ok(());
    }
    let target = task_dir.with_extension("tar.gz");
    if target.exists() {
        return Err(Error::InvalidState("归档文件已存在".into()));
    }
    let parent = task_dir
        .parent()
        .ok_or_else(|| Error::InvalidParams("任务目录无父目录".into()))?;
    let name = task_dir
        .file_name()
        .ok_or_else(|| Error::InvalidParams("任务目录无名称".into()))?;
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&target)
        .arg("-C")
        .arg(parent)
        .arg("--")
        .arg(name)
        .status()?;
    if !status.success() {
        let _ = std::fs::remove_file(&target);
        return Err(Error::Other(anyhow::anyhow!("任务归档失败")));
    }
    Ok(())
}
