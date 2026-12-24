//! 带队人的只读入口。受限的任务子树独立于客户端的浏览范围。
use super::*;
use crate::{
    Error,
    workspace::{access, files, shared, worktree},
};
use serde_json::Value;
use std::path::Path;

impl Orchestrator {
    pub fn inspect_workspace(
        &self,
        caller: Caller,
        query: WorkspaceQuery,
        read: bool,
    ) -> Result<Value> {
        let Caller::Superagent { task, session } = &caller else {
            return Err(Error::Denied("此工具仅供本任务带队人只读检查材料".into()));
        };
        let info = self.task_info(task)?;
        self.authorize_task_lookup(&caller, &info)?;
        if info.state.is_terminal()
            || !self.host.is_running(session)
            || self.router.get_session(session)?.cycle != Some(info.cycle)
        {
            return Err(Error::Denied("只允许当前会话读取任务材料".into()));
        }
        let relative = Path::new(&query.path);
        if !query.path.is_empty() && query.path != "." {
            shared::relative_path(relative)?;
        }
        let deny = || Error::Denied("仅可读取任务入口、成员私有目录、共享目录及公共资料".into());
        let task_root = worktree::task_root(&self.dirs, &info.team, task)?;
        let (root, path, top) = match query.scope {
            WorkspaceScope::Public => {
                let base = access::owned_dir(&self.dirs, &self.dirs.public(&info.team), false)?;
                let path = base.join(relative);
                (base, path, false)
            }
            WorkspaceScope::Task => {
                let path = task_root.join(relative);
                if path == task_root {
                    (task_root, path, true)
                } else if relative == Path::new("AGENTS.md") && path.symlink_metadata()?.is_file() {
                    (task_root, path, false)
                } else if relative.starts_with("shared") || relative.starts_with("homes") {
                    let sub = relative.iter().next().ok_or_else(deny)?;
                    let base = access::owned_dir(&self.dirs, &task_root.join(sub), false)?;
                    (base, path, false)
                } else {
                    return Err(deny());
                }
            }
        };
        if read {
            files::read(&root, &path, query.offset, query.limit)
        } else {
            files::browse(&root, &path, |p| {
                !top || !p.is_symlink()
                    && matches!(
                        p.file_name().and_then(|n| n.to_str()),
                        Some("AGENTS.md" | "homes" | "shared")
                    )
            })
        }
    }
}
