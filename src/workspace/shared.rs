//! 任务目录和任务共享文件(方案 5.2;R-WS-1、R-WS-6)。

use crate::error::Result;
use std::path::Path;

/// 创建任务目录骨架:`worktrees/`、`scratch/`、`records/{sessions,tools}/`、空的 `PLAN.md`。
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
    let plan = task_dir.join("PLAN.md");
    if !plan.exists() {
        std::fs::write(plan, "")?;
    }
    Ok(())
}

/// `shared_write` / `tasks plan-write`:只有驱动方能写 `PLAN.md`。
/// 写文件的同时保存副本(建议 `records/PLAN.md.saved`)和哈希,供 [`check_plan`] 比对。
pub fn write_plan(_task_dir: &Path, _content: &str) -> Result<()> {
    std::fs::create_dir_all(_task_dir.join("records"))?;
    std::fs::write(_task_dir.join("records/PLAN.md.saved"), _content)?;
    std::fs::write(_task_dir.join("PLAN.md"), _content)?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub enum PlanStatus {
    Intact,
    /// 被驱动方以外的途径改动;调用方提醒我和 superagent(待处理项 `PlanTampered`),可用副本恢复。
    Tampered,
}

/// 每次唤醒前检查哈希。
pub fn check_plan(_task_dir: &Path) -> Result<PlanStatus> {
    let plan = match std::fs::read(_task_dir.join("PLAN.md")) {
        Ok(v) => v,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(PlanStatus::Tampered),
        Err(e) => return Err(e.into()),
    };
    let saved = match std::fs::read(_task_dir.join("records/PLAN.md.saved")) {
        Ok(saved) => saved,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    Ok(if plan == saved {
        PlanStatus::Intact
    } else {
        PlanStatus::Tampered
    })
}

/// 输入和上报均使用交付目录内的相对路径。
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

pub fn artifact_dir(
    task: &Path,
    assignment: &crate::ids::AssignmentId,
) -> Result<std::path::PathBuf> {
    crate::ids::parse_seq(assignment.as_str(), "a_")?;
    let mut root = task.canonicalize()?;
    for part in ["artifacts", assignment.as_str()] {
        root.push(part);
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
    }
    Ok(root)
}

pub fn validate_artifact(
    task: &Path,
    assignment: &crate::ids::AssignmentId,
    path: &Path,
) -> Result<std::path::PathBuf> {
    let root = artifact_dir(task, assignment)?;
    let resolved = checked_path(&root, path)?;
    let mut pending = vec![resolved.clone()];
    let mut visited = std::collections::HashSet::new();
    while let Some(entry) = pending.pop() {
        if !entry.starts_with(&root) || entry == root {
            return Err(crate::Error::Denied("产物目录中存在越界链接".into()));
        }
        if !visited.insert(entry.clone()) || entry.is_file() {
            continue;
        }
        if !entry.is_dir() {
            return Err(crate::Error::InvalidParams("产物必须为文件或目录".into()));
        }
        for child in std::fs::read_dir(entry)? {
            pending.push(child?.path().canonicalize()?);
        }
    }
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_nested_deliveries_and_rejects_escaping_links() {
        let dir = tempfile::tempdir().unwrap();
        let assignment = crate::ids::AssignmentId::from_seq(1);
        let root = artifact_dir(dir.path(), &assignment).unwrap();
        std::fs::create_dir(root.join("reports")).unwrap();
        std::fs::write(root.join("reports/result"), "ok").unwrap();
        let check = |path: &str| validate_artifact(dir.path(), &assignment, Path::new(path));
        assert!(check("reports").is_ok());
        assert!(check("../reports").is_err());
        assert!(check("missing").is_err());
        std::os::unix::fs::symlink(dir.path(), root.join("reports/escape")).unwrap();
        assert!(check("reports").is_err());
    }
}
