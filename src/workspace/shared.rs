//! 任务目录和任务共享文件(方案 5.2;R-WS-1、R-WS-6)。

use crate::error::Result;
use std::path::Path;

/// 创建任务目录骨架:`worktrees/`、`scratch/`、`records/{sessions,tools}/`、空的 `PLAN.md`。
pub fn create_task_dir(task_dir: &Path) -> Result<()> {
    for sub in ["worktrees", "scratch", "records/sessions", "records/tools"] {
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

/// `report` 附带的产出文件必须在任务目录下,文件名以成员名开头(R-TASK-7)。
pub fn validate_artifact(task_dir: &Path, member: &str, artifact: &Path) -> Result<()> {
    let name = artifact
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if artifact.parent() != Some(task_dir) || !name.starts_with(&format!("{member}.")) {
        return Err(crate::Error::InvalidParams(format!(
            "产出文件必须直接放在任务目录下,文件名以 `{member}.` 开头:{}",
            artifact.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn artifact_must_be_prefixed_with_member_name() {
        let dir = Path::new("/d/tasks/t_1");
        assert!(validate_artifact(dir, "reviewer", &dir.join("reviewer.findings.md")).is_ok());
        assert!(validate_artifact(dir, "reviewer", &dir.join("findings.md")).is_err());
        assert!(validate_artifact(dir, "reviewer", Path::new("/etc/reviewer.x")).is_err());
    }
}
