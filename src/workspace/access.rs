//! 受管目录的归属和授权。只检查 banzi 自己能够验证的路径，不假设引擎提供文件系统沙箱。
use crate::config::{Access, MemberConfig, TeamConfig};
use crate::engine::AddDir;
use crate::ids::{MemberId, TaskId, TeamId};
use crate::paths::{Dirs, canonicalize_planned_dir, expand_tilde};
use crate::{Error, Result};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

fn denied(path: &Path) -> Error {
    Error::Denied(format!(
        "路径不属于允许的工作区或包含 Git 管理数据：{}",
        path.display()
    ))
}

/// 允许数据根本身由用户选择；根以下的每级目录都必须是实际目录。
pub fn owned_dir(dirs: &Dirs, path: &Path, create: bool) -> Result<PathBuf> {
    let data = dirs.data.canonicalize()?;
    let relative = path
        .strip_prefix(&dirs.data)
        .or_else(|_| path.strip_prefix(&data))
        .map_err(|_| denied(path))?;
    walk_dirs(data, relative, create, |_, _| {})
}

fn walk_dirs(
    mut current: PathBuf,
    relative: &Path,
    create: bool,
    mut created: impl FnMut(&Path, &std::fs::Metadata),
) -> Result<PathBuf> {
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return Err(denied(relative));
        };
        current.push(name);
        let new = create
            && match std::fs::create_dir(&current) {
                Ok(()) => true,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                Err(e) => return Err(e.into()),
            };
        let meta = current
            .symlink_metadata()
            .ok()
            .filter(|m| m.is_dir())
            .ok_or_else(|| {
                Error::InvalidState(format!(
                    "工作区目录缺失或被替换，请核对原目录 {}",
                    current.display()
                ))
            })?;
        if new {
            created(&current, &meta);
        }
    }
    Ok(current)
}

/// 发布文件落盘前，只有本次确实创建的子目录才可回收。已有的公共区根绝不重建。
#[must_use]
pub(crate) struct PendingDirs(Vec<(PathBuf, u64, u64)>);

impl PendingDirs {
    pub(crate) fn create(dirs: &Dirs, root: &Path, parent: &Path) -> Result<Self> {
        let root = owned_dir(dirs, root, false)?;
        let relative = parent.strip_prefix(&root).map_err(|_| denied(parent))?;
        let mut pending = Self(Vec::new());
        walk_dirs(root, relative, true, |path, meta| {
            pending.0.push((path.to_owned(), meta.dev(), meta.ino()));
        })?;
        Ok(pending)
    }

    pub(crate) fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for PendingDirs {
    fn drop(&mut self) {
        for (path, dev, ino) in self.0.iter().rev() {
            // 祖先被改指或目录被替换时保留现场。remove_dir 只删除仍为空的目录。
            if path
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && m.dev() == *dev && m.ino() == *ino)
                && path.canonicalize().is_ok_and(|p| p == *path)
                && let Err(error) = std::fs::remove_dir(path)
                && !matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
                )
            {
                tracing::warn!(%error, "未能回收发布时新建的空目录");
            }
        }
    }
}

pub fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

/// 除显式的 .git 以外，裸库、分离的 gitdir 也不能成为可读目录。
pub fn safe_path(path: &Path) -> bool {
    !path.components().any(|part| {
        matches!(part, Component::ParentDir) || part.as_os_str().eq_ignore_ascii_case(".git")
    }) && !path.ancestors().any(|dir| {
        dir.join("HEAD").is_file()
            && (dir.join("objects").is_dir() || dir.join("commondir").is_file())
    })
}

/// 同时核对声明路径和最终目标。不能通过一个允许根中的链接跳到另一个根。
pub fn inside(root: &Path, path: &Path) -> Result<PathBuf> {
    if !path.starts_with(root) || !safe_path(path) {
        return Err(denied(path));
    }
    let target = path.canonicalize()?;
    if !target.starts_with(root) || !safe_path(&target) {
        return Err(denied(path));
    }
    Ok(target)
}

pub fn check_public(dirs: &Dirs, team: &TeamId) -> Result<PathBuf> {
    let root = owned_dir(dirs, &dirs.public(team), false)?;
    check_tree(&root)?;
    Ok(root)
}

/// 会话授权、共享目录命令入队及启动前均按同一规则检查当前目录树。
pub(crate) fn check_shared(dirs: &Dirs, team: &TeamId, task: &TaskId) -> Result<PathBuf> {
    let root = owned_dir(dirs, &dirs.shared(team, task), false)?;
    check_tree(&root)?;
    Ok(root)
}

/// 原生附加目录不能排除子树，公开前须核对整个目录。内部链接的目标会在遍历真实目录时检查。
pub(crate) fn check_tree(root: &Path) -> Result<()> {
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        if !safe_path(&dir) {
            return Err(denied(&dir));
        }
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if entry.file_name().eq_ignore_ascii_case(".git") {
                return Err(denied(&entry.path()));
            }
            if ty.is_symlink() {
                inside(root, &entry.path())?;
            } else if ty.is_dir() {
                pending.push(entry.path());
            } else if !ty.is_file() || entry.metadata()?.nlink() != 1 {
                return Err(denied(&entry.path()));
            }
        }
    }
    Ok(())
}

fn grant(dirs: &mut Vec<AddDir>, path: PathBuf, writable: bool) -> Result<()> {
    for dir in &mut *dirs {
        if dir.path == path {
            dir.writable &= writable;
            return Ok(());
        }
        if overlaps(&path, &dir.path) && dir.writable != writable {
            return Err(Error::Config(format!(
                "目录授权冲突：{} 与 {}",
                path.display(),
                dir.path.display()
            )));
        }
    }
    dirs.push(AddDir { path, writable });
    Ok(())
}

pub fn external_dirs(dirs: &Dirs, team: &TeamConfig, member: &MemberConfig) -> Result<Vec<AddDir>> {
    let mut result = Vec::new();
    let grants = member.external_access(team);
    if grants.is_empty() {
        return Ok(result);
    }
    let declared_data = std::path::absolute(&dirs.data)?;
    let declared_config = std::path::absolute(&dirs.config)?;
    let data = dirs.data.canonicalize()?;
    let config = canonicalize_planned_dir(&declared_config)?;
    for (name, access) in grants {
        let root = team
            .roots
            .get(&name)
            .ok_or_else(|| Error::Config(format!("未登记外部目录 {name}")))?;
        let declared = std::path::absolute(expand_tilde(&root.path))?;
        let path = declared.canonicalize()?;
        if !path.is_dir()
            || !safe_path(&declared)
            || !safe_path(&path)
            || overlaps(&path, &data)
            || overlaps(&declared, &declared_data)
            || overlaps(&path, &config)
            || overlaps(&declared, &declared_config)
        {
            return Err(denied(&declared));
        }
        grant(
            &mut result,
            path,
            access == Access::Write && root.max_access == Access::Write,
        )?;
    }
    // 同一路径若有多个名称，合并权限后再次检查父子关系。
    for (i, a) in result.iter().enumerate() {
        if result[..i]
            .iter()
            .any(|b| overlaps(&a.path, &b.path) && a.writable != b.writable)
        {
            return Err(Error::Config("外部目录的父子授权冲突".into()));
        }
    }
    Ok(result)
}

/// 技能清单、预加载正文和原生附加目录共用此检查，避免只在下发目录时发现越界。
pub(crate) fn skill_version(base: &Path) -> Result<Option<PathBuf>> {
    let current = base.join("current");
    let version = match std::fs::read_link(&current) {
        Ok(name) => name,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if !base.symlink_metadata()?.is_dir()
        || version.components().count() != 1
        || !version.to_str().is_some_and(|v| v.starts_with("version-"))
        || !base.join(&version).symlink_metadata()?.is_dir()
    {
        return Err(denied(&current));
    }
    Ok(Some(version))
}

/// 技能同步将 current 原子切换到同级 version-*。只承认此指针，不接受任意目录链接。
pub(crate) fn skill_dir(
    dirs: &Dirs,
    team: &TeamId,
    member: &MemberId,
    path: &Path,
) -> Result<PathBuf> {
    let base = owned_dir(dirs, &dirs.member_skills(team, member), false)?;
    let current = base.join("current");
    let name = path.file_name().ok_or_else(|| denied(path))?;
    if path.parent() != Some(current.as_path()) {
        return Err(denied(path));
    }
    let version = skill_version(&base)?.ok_or_else(|| denied(&current))?;
    let actual = owned_dir(dirs, &base.join(version).join(name), false)?;
    check_tree(&actual)?;
    Ok(actual)
}

pub fn session_dirs(
    dirs: &Dirs,
    team: &TeamConfig,
    member: &MemberConfig,
    task: Option<&TaskId>,
    skills: &[AddDir],
) -> Result<Vec<AddDir>> {
    let id = TeamId::from(team.name.as_str());
    let mut result = Vec::new();
    if let Some(task) = task {
        grant(&mut result, check_shared(dirs, &id, task)?, true)?;
    }
    grant(&mut result, check_public(dirs, &id)?, false)?;
    result.extend(external_dirs(dirs, team, member)?);
    for skill in skills {
        let path = skill_dir(dirs, &id, &MemberId::from(member.id.as_str()), &skill.path)?;
        let authorised = member
            .preload
            .iter()
            .any(|name| path.file_name().and_then(|s| s.to_str()) == name.rsplit('/').next());
        if !authorised || skill.writable {
            return Err(denied(&path));
        }
        grant(&mut result, path, false)?;
    }
    Ok(result)
}

/// 文件动作按原始 cwd 和真实祖先同时核对。可以引用 ../../shared/，不能通过链接越出授权根。
pub fn path_granted(cwd: &Path, grants: &[AddDir], input: &Path, write: bool) -> bool {
    let absolute = cwd.join(input);
    let mut declared = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::ParentDir => {
                if !declared.pop() {
                    return false;
                }
            }
            Component::CurDir => {}
            _ => declared.push(part.as_os_str()),
        }
    }
    if !safe_path(&declared) {
        return false;
    }
    let mut ancestor = absolute.as_path();
    loop {
        match ancestor.symlink_metadata() {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if !matches!(
                    ancestor.components().next_back(),
                    Some(Component::Normal(_))
                ) {
                    return false;
                }
                let Some(parent) = ancestor.parent() else {
                    return false;
                };
                ancestor = parent;
            }
            Err(_) => return false,
        }
    }
    let Ok(real) = ancestor.canonicalize() else {
        return false;
    };
    if !safe_path(&real) || real.metadata().is_ok_and(|m| m.is_file() && m.nlink() != 1) {
        return false;
    }
    let within = |base: &Path| declared.starts_with(base) && real.starts_with(base);
    within(cwd)
        || grants
            .iter()
            .any(|dir| (!write || dir.writable) && within(&dir.path))
}

/// 新直接对话只使用普通空目录；对旧会话只承认原先登记的工作树位置。
pub fn direct_dir(dirs: &Dirs, team: &TeamId, path: &Path) -> Result<PathBuf> {
    let cwd = owned_dir(dirs, path, false)?;
    let base = owned_dir(dirs, &dirs.team(team), false)?;
    let relative = cwd.strip_prefix(&base).map_err(|_| denied(path))?;
    let parts = relative
        .iter()
        .map(|p| p.to_str().unwrap_or_default())
        .collect::<Vec<_>>();
    if matches!(parts.as_slice(), ["direct-workspaces",name] | ["direct-worktrees",name,"repo"] if name.starts_with("session-"))
    {
        Ok(cwd)
    } else {
        Err(denied(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_back_directories_respects_other_writers_and_partial_creation() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            data: tmp.path().canonicalize().unwrap(),
            config: tmp.path().join("config"),
        };
        let public = dirs.public(&"demo".into());
        assert!(PendingDirs::create(&dirs, &public, &public.join("a")).is_err());
        assert!(!public.exists());
        std::fs::create_dir_all(&public).unwrap();
        let nested = public.join("new/nested");
        let pending = PendingDirs::create(&dirs, &public, &nested).unwrap();
        std::fs::write(public.join("new/other"), "并发写入").unwrap();
        drop(pending);
        assert!(!nested.exists());
        assert_eq!(
            std::fs::read_to_string(public.join("new/other")).unwrap(),
            "并发写入"
        );

        let pending = PendingDirs::create(&dirs, &public, &nested).unwrap();
        std::fs::rename(&nested, public.join("moved")).unwrap();
        std::fs::create_dir(&nested).unwrap();
        drop(pending);
        assert!(nested.is_dir());
        assert!(public.join("moved").is_dir());

        // 中途创建失败时也要回收前面已建好的部分。
        assert!(PendingDirs::create(&dirs, &public, &public.join("new/tmp/../other")).is_err());
        assert!(!public.join("new/tmp").exists());
    }

    #[test]
    fn public_rejects_nested_git_and_escape_links() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            data: tmp.path().into(),
            config: tmp.path().join("config"),
        };
        let team = TeamId::from("demo");
        let root = owned_dir(&dirs, &dirs.public(&team), true).unwrap();
        std::fs::create_dir_all(root.join("docs/.git")).unwrap();
        assert!(check_public(&dirs, &team).is_err());
        std::fs::remove_dir(root.join("docs/.git")).unwrap();
        std::os::unix::fs::symlink("docs", root.join("internal")).unwrap();
        assert!(check_public(&dirs, &team).is_ok());
        std::os::unix::fs::symlink("..", root.join("outside")).unwrap();
        assert!(check_public(&dirs, &team).is_err());
        assert!(owned_dir(&dirs, &root.join("outside"), false).is_err());
    }

    #[test]
    fn native_grants_follow_the_member_and_never_include_parent_or_git() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let dirs = Dirs {
            config: base.join("config"),
            data: base.join("data"),
        };
        std::fs::create_dir(&dirs.data).unwrap();
        let team: TeamConfig = toml::from_str(
            "name='demo'\nrepo.url='./fixture'\n[[members]]\nid='dev'\nagent='dev'\n",
        )
        .unwrap();
        let dev = &team.members[0];
        let id = TeamId::from("demo");
        let task = TaskId::from("t_1");
        let cwd = owned_dir(&dirs, &dirs.task_home(&id, &task, &"dev".into()), true).unwrap();
        let shared = owned_dir(&dirs, &dirs.shared(&id, &task), true).unwrap();
        assert!(session_dirs(&dirs, &team, dev, Some(&task), &[]).is_err());
        let public = owned_dir(&dirs, &dirs.public(&id), true).unwrap();
        std::fs::write(public.join("book"), "read only").unwrap();
        let grants = session_dirs(&dirs, &team, dev, Some(&task), &[]).unwrap();
        assert_eq!(grants.len(), 2);
        assert_eq!(grants[0].path, shared);
        assert!(grants[0].writable);
        assert_eq!(grants[1].path, public);
        assert!(!grants[1].writable);
        assert!(path_granted(&cwd, &grants, Path::new("notes"), true));
        assert!(path_granted(
            &cwd,
            &grants,
            Path::new("../../shared/notes"),
            true
        ));
        assert!(path_granted(
            &cwd,
            &grants,
            Path::new("../../../../main/public/book"),
            false
        ));
        assert!(!path_granted(&cwd, &grants, &public.join("book"), true));
        for path in [
            "..",
            "../tester",
            "../../AGENTS.md",
            "../../.banzi",
            "../../.git",
            "../../../../main",
            "../../../../main/.git/objects",
        ] {
            assert!(
                !path_granted(&cwd, &grants, Path::new(path), false),
                "{path}"
            );
        }
        let direct = session_dirs(&dirs, &team, dev, None, &[]).unwrap();
        assert_eq!(direct.len(), 1);
        assert_eq!(direct[0].path, public);
        std::os::unix::fs::symlink(&public, shared.join("alias")).unwrap();
        assert!(!path_granted(
            &cwd,
            &grants,
            Path::new("../../shared/alias/book"),
            true
        ));
        assert!(session_dirs(&dirs, &team, dev, Some(&task), &[]).is_err());
    }

    #[test]
    fn external_roots_exclude_declared_and_planned_config_directories() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("project");
        let alias = base.join("alias");
        let data = base.join("data");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&data).unwrap();
        symlink(&root, &alias).unwrap();
        let team: TeamConfig = toml::from_str(&format!(
            "name='demo'\nrepo.url='./fixture'\nroots.src.path={root:?}\nroots.src.max_access='read'\n\
             [[members]]\nid='dev'\nagent='dev'\nadd_dirs.src='read'\n"
        )).unwrap();
        let grants = |config| {
            external_dirs(
                &Dirs {
                    config,
                    data: data.clone(),
                },
                &team,
                &team.members[0],
            )
        };
        assert!(grants(base.join("unrelated/not-created")).is_ok());
        assert!(grants(root.join("future/config")).is_err());
        assert!(grants(alias.join("future/config")).is_err());
        assert!(!root.join("future").exists());

        // 声明位置在授权根里，即使链接最终指向根外也要拒绝。
        let real = base.join("private");
        std::fs::create_dir(&real).unwrap();
        symlink(&real, root.join("config")).unwrap();
        assert!(grants(root.join("config")).is_err());
        symlink("does-not-exist", base.join("dangling")).unwrap();
        assert!(grants(base.join("dangling")).is_err());
    }

    #[test]
    fn aliases_take_the_read_only_intersection_and_overlaps_cannot_widen_grants() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let dirs = Dirs {
            config: base.join("config"),
            data: base.join("data"),
        };
        let source = base.join("external");
        let nested = source.join("nested");
        let alias = base.join("alias");
        for path in [&dirs.config, &dirs.data, &nested] {
            std::fs::create_dir_all(path).unwrap();
        }
        symlink(&source, &alias).unwrap();
        let mut team: TeamConfig = toml::from_str(&format!(
            r#"
            name='demo'
            repo.url='./fixture'
            [roots.code]
            path={source:?}
            max_access='write'
            [roots.docs]
            path={alias:?}
            max_access='read'
            [[members]]
            id='dev'
            agent='dev'
            add_dirs={{code='write',docs='read'}}
        "#
        ))
        .unwrap();
        let grants = external_dirs(&dirs, &team, &team.members[0]).unwrap();
        assert_eq!(grants.len(), 1);
        assert!(!grants[0].writable);
        for forbidden in [&nested, &dirs.data, &dirs.config, &base] {
            team.roots.get_mut("docs").unwrap().path = forbidden.display().to_string();
            assert!(external_dirs(&dirs, &team, &team.members[0]).is_err());
        }
        std::fs::remove_file(&alias).unwrap();
        symlink(&dirs.data, &alias).unwrap();
        team.roots.get_mut("docs").unwrap().path = alias.display().to_string();
        assert!(external_dirs(&dirs, &team, &team.members[0]).is_err());
    }
}
