//! 有界的只读接口。调用方先按身份选根，再逐级检查路径及链接。
use super::access;
use crate::{Error, Result};
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

fn resolve(root: &Path, path: &Path) -> Result<PathBuf> {
    let denied = || Error::Denied("文件不在允许的工作区中，或包含 Git 管理数据".into());
    let relative = path.strip_prefix(root).map_err(|_| denied())?;
    let mut current = root.to_path_buf();
    for part in relative.components() {
        let std::path::Component::Normal(name) = part else {
            return Err(denied());
        };
        current.push(name);
        if current.is_symlink() {
            access::inside(root, &current).map_err(|_| denied())?;
        }
    }
    let target = access::inside(root, path).map_err(|_| denied())?;
    let metadata = target.metadata()?;
    if !metadata.is_dir() && (!metadata.is_file() || metadata.nlink() != 1) {
        return Err(denied());
    }
    Ok(target)
}

pub fn read(root: &Path, path: &Path, offset: u64, limit: Option<usize>) -> Result<Value> {
    let path = resolve(root, path)?;
    if !path.is_file() {
        return Err(Error::InvalidParams("需要普通文件".into()));
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    if file.metadata()?.nlink() != 1 {
        return Err(Error::Denied("不能通过硬链接读取".into()));
    }
    let size = file.metadata()?.len();
    if offset > size {
        return Err(Error::InvalidParams("offset 超过文件大小".into()));
    }
    file.seek(SeekFrom::Start(offset))?;
    let limit = limit.unwrap_or(64 * 1024).clamp(4, 1024 * 1024);
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes)?;
    let more = bytes.len() == limit && offset + (bytes.len() as u64) < size;
    let invalid_text = || Error::InvalidParams("文件或所选字节段不是 UTF-8 文本".into());
    if bytes.contains(&0) {
        return Err(invalid_text());
    }
    let content = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(err) if more && err.error_len().is_none() && err.valid_up_to() > 0 => {
            // 下一段从完整字符开始，保留本次没有消费的尾部字节。
            std::str::from_utf8(&bytes[..err.valid_up_to()]).map_err(|_| invalid_text())?
        }
        Err(_) => return Err(invalid_text()),
    };
    Ok(
        json!({"path":path,"content":content,"offset":offset,"next_offset":offset+content.len() as u64,"size":size,"truncated":more}),
    )
}
pub fn browse(root: &Path, path: &Path, visible: impl Fn(&Path) -> bool) -> Result<Value> {
    let path = resolve(root, path)?;
    let (entries, truncated) = browse_entries(std::fs::read_dir(&path)?, |p| {
        visible(p) && resolve(root, p).is_ok()
    })?;
    Ok(json!({"path":path,"entries":entries,"truncated":truncated}))
}

fn browse_entries(
    listing: impl Iterator<Item = std::io::Result<std::fs::DirEntry>>,
    visible: impl Fn(&Path) -> bool,
) -> Result<(Vec<Value>, bool)> {
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in listing {
        let entry = entry?;
        if !visible(&entry.path()) {
            continue;
        }
        if entries.len() == 2000 {
            truncated = true;
            break;
        }
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let kind = metadata.file_type();
        let mut item = json!({"name":entry.file_name().to_string_lossy(),"path":entry.path(),"directory":kind.is_dir(),"symlink":kind.is_symlink()});
        if kind.is_file() {
            item["size"] = json!(metadata.len());
        }
        entries.push(item);
    }
    entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok((entries, truncated))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn browse_continues_when_an_enumerated_file_disappears() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), b"").unwrap();
        std::fs::write(dir.path().join("b"), b"text").unwrap();
        let mut listing = std::fs::read_dir(dir.path())
            .unwrap()
            .collect::<std::io::Result<Vec<_>>>()
            .unwrap();
        listing.sort_by_key(|entry| entry.file_name());
        std::fs::remove_file(dir.path().join("a")).unwrap();

        let (entries, truncated) = browse_entries(listing.into_iter().map(Ok), |_| true).unwrap();
        assert!(!truncated);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], "b");
        assert_eq!(entries[0]["size"], 4);
    }
}
