//! 客户端可读范围按已登记的工作区逐项确定。禁止将整个数据目录作为浏览根。
use super::dispatch::Services;
use crate::{
    Error, Result,
    ids::TaskId,
    workspace::{access, files},
};
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
pub(super) struct FileRequest {
    pub path: String,
    #[serde(default)]
    pub offset: u64,
    pub limit: Option<usize>,
}
fn allowed(services: &Services, path: &str) -> Result<(PathBuf, PathBuf)> {
    let path = Path::new(path);
    let deny = || Error::Denied("路径不在允许浏览的工作区中".into());
    if !path.is_absolute() || !access::safe_path(path) {
        return Err(deny());
    }
    let dirs = &services.orchestrator.dirs;
    let data = dirs.data.canonicalize()?;
    let config_dir = dirs.config.canonicalize()?;
    let config = services.config.current();
    let candidate = |declared: &Path, root: PathBuf| {
        let rel = path
            .strip_prefix(declared)
            .or_else(|_| path.strip_prefix(&root))
            .ok()?;
        let target = root.join(rel);
        Some((root, target))
    };
    for (id, entry) in &config.teams {
        let crate::config::TeamEntry::Ok(team) = entry else {
            continue;
        };
        for root in team.roots.values() {
            let declared = crate::paths::expand_tilde(&root.path);
            if let Ok(root) = declared.canonicalize()
                && root.is_dir()
                && access::safe_path(&declared)
                && access::safe_path(&root)
                && !access::overlaps(&root, &data)
                && !access::overlaps(&root, &config_dir)
                && !access::overlaps(&declared, &dirs.data)
                && !access::overlaps(&declared, &dirs.config)
                && let Some(pair) = candidate(&declared, root)
            {
                return Ok(pair);
            }
        }
        let public = dirs.public(id);
        if let Ok(root) = access::owned_dir(dirs, &public, false)
            && let Some(pair) = candidate(&public, root)
        {
            return Ok(pair);
        }
        let team_dir = dirs.team(id);
        let Ok(root) = access::owned_dir(dirs, &team_dir, false) else {
            continue;
        };
        let Some((_, requested)) = candidate(&team_dir, root.clone()) else {
            continue;
        };
        if let Ok(relative)=requested.strip_prefix(root.join("tasks"))
            && let Some(name)=relative.iter().next().and_then(|name|name.to_str())
            && let Ok(n)=crate::ids::parse_seq(name,TaskId::PREFIX)
            && services.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=? AND team=? AND workspace_mode='independent')",rusqlite::params![n,id.as_str()],|r|r.get::<_,bool>(0))? {
            let task=TaskId::from_seq(n);
            let base=access::owned_dir(dirs,&dirs.task(id,&task),false).map_err(|_|deny())?;
            if requested.starts_with(&base) {return Ok((base,requested));}
        }
        if requested.starts_with(root.join("direct-workspaces"))
            || requested.starts_with(root.join("direct-worktrees"))
        {
            let conn = services.store.conn();
            let mut stmt=conn.prepare("SELECT DISTINCT cwd FROM sessions WHERE team=? AND task_id IS NULL AND role='direct'")?;
            for path in stmt.query_map([id.as_str()], |r| r.get::<_, String>(0))? {
                if let Ok(dir) = access::direct_dir(dirs, id, Path::new(&path?))
                    && requested.starts_with(&dir)
                {
                    return Ok((dir, requested));
                }
            }
        }
    }
    Err(deny())
}

pub(super) fn read(services: &Services, request: FileRequest) -> Result<Value> {
    let (root, path) = allowed(services, &request.path)?;
    files::read(&root, &path, request.offset, request.limit)
}

pub(super) fn browse(services: &Services, path: &str) -> Result<Value> {
    let (root, path) = allowed(services, path)?;
    files::browse(&root, &path, |_| true)
}
