//! 项目主工作树下由用户管理的程序。PATH 仅用于本次程序及其子进程。
use super::{access, managed};
use crate::{Error, Result, config::TeamConfig, ids::TeamId, paths::Dirs};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rustix::fs::{self as at, Mode, OFlags};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

const MAX_BODY: u64 = 1 << 20;
const MAX_FILES: usize = 2000;

fn denied(path: &Path) -> Error {
    Error::Denied(format!(
        "项目工具路径无效，禁止越界、链接、Git 管理目录和特殊文件 {}",
        path.display()
    ))
}

fn relative(path: &str) -> Result<&Path> {
    if path.contains('\\')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|s| matches!(s, "" | "." | "..") || s.eq_ignore_ascii_case(".git"))
    {
        return Err(denied(Path::new(path)));
    }
    Ok(Path::new(path))
}

fn scan(dirs: &Dirs, id: &TeamId, mut visit: impl FnMut(&str, &fs::Metadata)) -> Result<PathBuf> {
    let root = access::owned_dir(dirs, &dirs.tools(id), false)?;
    let mut todo = vec![root.clone()];
    while let Some(dir) = todo.pop() {
        if !access::safe_path(&dir) {
            return Err(denied(&dir));
        }
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = path
                .strip_prefix(&root)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(|| denied(&path))?;
            relative(name)?;
            let meta = entry.metadata()?;
            if meta.is_dir() {
                todo.push(path)
            } else if meta.is_file() && meta.nlink() == 1 {
                visit(name, &meta);
            } else {
                return Err(denied(&path));
            }
        }
    }
    Ok(root)
}

pub fn checked_root(dirs: &Dirs, id: &TeamId) -> Result<PathBuf> {
    scan(dirs, id, |_, _| {})
}

fn search_path() -> Vec<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .filter(|p| p.is_absolute())
        .collect()
}

fn executable(meta: &fs::Metadata) -> bool {
    meta.is_file() && meta.mode() & 0o111 != 0
}

fn lookup(paths: &[PathBuf], name: &str) -> Option<PathBuf> {
    paths
        .iter()
        .map(|p| p.join(name))
        .find(|p| p.metadata().is_ok_and(|m| executable(&m)))
}

fn open_regular(path: &Path, project: bool) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || project && meta.nlink() != 1 {
        return Err(denied(path));
    }
    Ok(file)
}

fn digest(file: &mut File, mode: Option<bool>) -> Result<String> {
    let mut hash = Sha256::new();
    if let Some(exec) = mode {
        hash.update([u8::from(exec)])
    }
    std::io::copy(file, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub struct Entry {
    pub path: PathBuf,
    pub sha256: String,
    pub tools: PathBuf,
    pub search: String,
}

/// 使用绝对入口启动。命中项目同名文件但不能执行时不再回落。
pub fn resolve(dirs: &Dirs, team: &TeamConfig, program: &str) -> Result<Entry> {
    managed::verify_main(dirs, team)?;
    let tools = checked_root(dirs, &team.name.as_str().into())?;
    let paths = search_path();
    let declared = Path::new(program);
    let path = if declared.is_absolute() {
        if !access::safe_path(declared) {
            return Err(denied(declared));
        }
        declared.to_path_buf()
    } else {
        if program.contains('/') {
            return Err(denied(declared));
        }
        let local = tools.join(relative(program)?);
        match local.symlink_metadata() {
            Ok(_) => local,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => lookup(&paths, program)
                .ok_or_else(|| Error::NotFound(format!("未找到程序 {program}")))?,
            Err(e) => return Err(e.into()),
        }
    };
    let actual = path.canonicalize()?;
    let project = actual.starts_with(&tools);
    if (path.starts_with(&tools) || project) && path != actual || !access::safe_path(&actual) {
        return Err(denied(&path));
    }
    let mut file = open_regular(&actual, project)?;
    if !executable(&file.metadata()?) {
        return Err(Error::InvalidState(format!(
            "程序不可执行 {}",
            path.display()
        )));
    }
    let sha256 = digest(&mut file, None)?;
    let search = std::env::join_paths(std::iter::once(&tools).chain(paths.iter()))
        .ok()
        .and_then(|s| s.into_string().ok())
        .ok_or_else(|| Error::Config("工具 PATH 不是有效路径列表".into()))?;
    Ok(Entry {
        path,
        sha256,
        tools,
        search,
    })
}

pub fn list(dirs: &Dirs, id: &TeamId) -> Result<Value> {
    let paths = search_path();
    let mut files = vec![];
    let mut truncated = false;
    let root = scan(dirs, id, |name, meta| {
        if files.len() == MAX_FILES {
            truncated = true;
            return;
        }
        let shadows = !name.contains('/') && lookup(&paths, name).is_some();
        files.push(
            json!({"path":name,"size":meta.len(),"executable":executable(meta),"shadows":shadows}),
        );
    })?;
    files.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(json!({"path":root,"files":files,"truncated":truncated}))
}

/// 先固定目录描述符，再做内容核对、写入和删除。目录项替换不能让操作跟到其他目录。
fn parent_at<'a>(dirs: &Dirs, path: &'a Path) -> Result<(File, &'a OsStr)> {
    let data = dirs.data.canonicalize()?;
    let relative = path
        .parent()
        .and_then(|p| p.strip_prefix(&data).ok())
        .ok_or_else(|| denied(path))?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
    let mut dir = File::from(at::open(&data, flags, Mode::empty()).map_err(io::Error::from)?);
    for component in relative.components() {
        let std::path::Component::Normal(part) = component else {
            return Err(denied(path));
        };
        dir = File::from(at::openat(&dir, part, flags, Mode::empty()).map_err(io::Error::from)?);
    }
    Ok((dir, path.file_name().ok_or_else(|| denied(path))?))
}

fn file_at(dir: &File, name: &OsStr) -> io::Result<File> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = File::from(at::openat(dir, name, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::Error::other("工具目录只允许普通单链接文件"));
    }
    Ok(file)
}

pub fn read(dirs: &Dirs, id: &TeamId, name: &str) -> Result<Value> {
    let root = checked_root(dirs, id)?;
    let path = root.join(relative(name)?);
    let (dir, leaf) = parent_at(dirs, &path)?;
    let mut file = file_at(&dir, leaf)?;
    let meta = file.metadata()?;
    let exec = executable(&meta);
    let mut out = json!({"path":name,"size":meta.len(),"executable":exec});
    if meta.len() <= MAX_BODY {
        let mut bytes = Vec::new();
        file.take(MAX_BODY + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != meta.len() {
            return Err(conflict());
        }
        let mut hash = Sha256::new();
        hash.update([u8::from(exec)]);
        hash.update(&bytes);
        out["revision"] = json!(format!("{:x}", hash.finalize()));
        if !bytes.contains(&0)
            && let Ok(text) = String::from_utf8(bytes)
        {
            out["text"] = json!(text)
        }
    } else {
        out["revision"] = json!(digest(&mut file, Some(exec))?);
    }
    Ok(out)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteTool {
    pub team: TeamId,
    pub path: String,
    pub previous: String,
    pub text: Option<String>,
    pub base64: Option<String>,
    pub executable: Option<bool>,
    #[serde(default)]
    pub remove: bool,
}

fn conflict() -> Error {
    Error::conflict(
        "tool_changed",
        "工具文件内容或执行权限已变化，请重新打开后核对",
    )
}

fn current(dir: &File, name: &OsStr, previous: &str) -> Result<Option<File>> {
    match file_at(dir, name) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if previous.is_empty() {
                Ok(None)
            } else {
                Err(conflict())
            }
        }
        Err(e) => Err(e.into()),
        Ok(_) if previous.is_empty() => Err(conflict()),
        Ok(mut file) => {
            let exec = executable(&file.metadata()?);
            if digest(&mut file, Some(exec))? != previous {
                return Err(conflict());
            }
            Ok(Some(file))
        }
    }
}

pub fn write(dirs: &Dirs, req: WriteTool) -> Result<Value> {
    let root = checked_root(dirs, &req.team)?;
    let path = root.join(relative(&req.path)?);
    let parent = path.parent().ok_or_else(|| denied(&path))?;
    let invalid =
        || Error::InvalidParams("请提供文本、Base64 文件或权限，删除时不能附带内容或权限".into());
    let data = match (req.text, req.base64, req.remove) {
        (None, None, true) if req.executable.is_none() && !req.previous.is_empty() => None,
        (None, None, false) if req.executable.is_some() && !req.previous.is_empty() => None,
        (Some(text), None, false) => Some(text.into_bytes()),
        (None, Some(encoded), false) => Some(STANDARD.decode(encoded).map_err(|_| invalid())?),
        _ => return Err(invalid()),
    };
    if data
        .as_ref()
        .is_some_and(|bytes| bytes.len() as u64 > MAX_BODY)
    {
        return Err(Error::LimitExceeded(
            "工具文件超过 1 MiB，请在本机直接管理".into(),
        ));
    }
    let dirs_created = access::PendingDirs::create(dirs, &root, parent)?;
    let (dir, leaf) = parent_at(dirs, &path)?;
    let old = current(&dir, leaf, &req.previous)?;
    let original = old.as_ref().map(File::metadata).transpose()?;
    let mode = original.as_ref().map_or(0o644, |m| m.mode() & 0o777);
    let mode = match req.executable {
        Some(true) if mode & 0o111 == 0 => mode | 0o100 | ((mode & 0o444) >> 2),
        Some(false) => mode & !0o111,
        Some(true) | None => mode,
    };
    let check = || -> io::Result<()> {
        if let Some(before) = &original {
            let new = current(&dir, leaf, &req.previous)
                .ok()
                .flatten()
                .ok_or(io::ErrorKind::AlreadyExists)?
                .metadata()?;
            if (before.dev(), before.ino(), before.mode()) != (new.dev(), new.ino(), new.mode()) {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
        }
        Ok(())
    };
    if let Some(data) = data {
        crate::paths::publish_at(
            &dir,
            leaf,
            &data,
            Some(fs::Permissions::from_mode(mode)),
            old.is_some(),
            check,
        )
        .map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                conflict()
            } else {
                e.into()
            }
        })?;
    } else {
        check().map_err(|_| conflict())?;
        if req.remove {
            at::unlinkat(&dir, leaf, at::AtFlags::empty()).map_err(io::Error::from)?;
        } else {
            old.ok_or_else(conflict)?
                .set_permissions(fs::Permissions::from_mode(mode))?;
        }
    }
    dirs_created.keep();
    Ok(json!({"path":req.path,"removed":req.remove}))
}
