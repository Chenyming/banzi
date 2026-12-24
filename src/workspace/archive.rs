//! 档案只接收已经检查过的内容。先比对旧版本，再原子替换快照或追加完整行。
use super::access;
use crate::{Error, Result, paths::Dirs};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub type Files = BTreeMap<String, Vec<u8>>;
pub type Manifest = BTreeMap<String, String>;

pub fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
pub fn manifest(files: &Files) -> Manifest {
    files
        .iter()
        .map(|(name, bytes)| (name.clone(), digest(bytes)))
        .collect()
}

fn path(dirs: &Dirs, root: &Path, name: &str) -> Result<PathBuf> {
    super::shared::relative_path(Path::new(name))?;
    let path = root.join(name);
    if let Some(parent) = path.parent() {
        access::owned_dir(dirs, parent, false)?;
    }
    if let Ok(meta) = path.symlink_metadata()
        && (!meta.is_file() || meta.nlink() != 1)
    {
        return Err(Error::Denied(format!("系统档案不是独立的普通文件：{name}")));
    }
    Ok(path)
}

fn mismatch(name: &str) -> Error {
    Error::InvalidState(format!(
        "档案 {name} 内容、末行或游标不一致，已保留现场，请核对"
    ))
}

pub fn verify(dirs: &Dirs, root: &Path, previous: &Manifest) -> Result<()> {
    for name in ["AGENTS.md", ".banzi/task.json", ".banzi/events.ndjson"] {
        if !previous.contains_key(name) {
            return Err(mismatch(name));
        }
    }
    for (name, hash) in previous {
        if digest(&std::fs::read(path(dirs, root, name)?)?) != *hash {
            return Err(mismatch(name));
        }
    }
    Ok(())
}

pub fn save(
    dirs: &Dirs,
    root: &Path,
    files: &Files,
    previous: &Manifest,
    interrupted: &Manifest,
    recheck: bool,
    before_write: impl FnOnce(&Manifest) -> Result<()>,
) -> Result<()> {
    let mut verified = Manifest::new();
    let mut changes = Vec::new();
    for name in previous.keys() {
        if !files.contains_key(name) {
            return Err(mismatch(name));
        }
    }
    for (name, bytes) in files {
        let path = path(dirs, root, name)?;
        let old = match std::fs::read(&path) {
            Ok(data) => Some(data),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        let same = old.as_deref() == Some(bytes.as_slice());
        let hash = old.as_deref().map(digest);
        let known = previous.get(name) == hash.as_ref()
            || recheck && interrupted.get(name) == hash.as_ref();
        let append = name.ends_with(".ndjson");
        let prior = old.as_deref().unwrap_or_default();
        // 补写只能从完整、与权威事件逐字相同的前缀开始。残行始终留给用户核对。
        if append && ((!prior.is_empty() && !prior.ends_with(b"\n")) || !bytes.starts_with(prior))
            || !known && !(recheck && (same || append || old.is_none()))
        {
            return Err(mismatch(name));
        }
        if let Some(hash) = &hash {
            verified.insert(name.to_owned(), hash.clone());
        }
        if !same {
            changes.push((name, path, bytes, append, prior.len(), hash));
        }
    }
    before_write(&verified)?;
    for (name, path, bytes, append, start, hash) in changes {
        if append {
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)?;
            let meta = file.metadata()?;
            if meta.len() != start as u64 || meta.nlink() != 1 {
                return Err(mismatch(&path.to_string_lossy()));
            }
            file.write_all(&bytes[start..])?;
            file.sync_all()?;
        } else {
            let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(root))?;
            temp.write_all(bytes)?;
            temp.as_file().sync_all()?;
            if let Some(expected) = hash {
                if digest(&std::fs::read(&path)?) != expected {
                    return Err(mismatch(name));
                }
                temp.persist(&path).map_err(|e| e.error)?;
            } else {
                temp.persist_noclobber(&path).map_err(|e| e.error)?;
            }
        }
    }
    Ok(())
}
