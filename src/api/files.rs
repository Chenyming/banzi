//! 我使用的文件读取接口,仅允许登记路径和任务目录。
use super::dispatch::Services;
use crate::error::{Error, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
#[derive(Deserialize)]
pub(super) struct FileRequest {
    pub path: String,
    #[serde(default)]
    pub offset: u64,
    pub limit: Option<usize>,
}
fn allowed(services: &Services, path: &str) -> Result<PathBuf> {
    let path = std::fs::canonicalize(path)?;
    let config = services.config.current();
    for (id, entry) in &config.teams {
        if let crate::config::TeamEntry::Ok(team) = entry {
            for root in team.roots.values() {
                if let Ok(root) = crate::paths::expand_tilde(&root.path).canonicalize()
                    && path.starts_with(root)
                {
                    return Ok(path);
                }
            }
            let tasks = services.orchestrator.dirs.team(id).join("tasks");
            if let Ok(tasks) = tasks.canonicalize()
                && path.starts_with(tasks)
            {
                return Ok(path);
            }
        }
    }
    Err(Error::Denied("路径不在登记目录或任务目录中".into()))
}
pub(super) fn read(services: &Services, request: FileRequest) -> Result<Value> {
    let path = allowed(services, &request.path)?;
    if !path.is_file() {
        return Err(Error::InvalidParams("需要普通文件".into()));
    }
    let mut file = std::fs::File::open(&path)?;
    let size = file.metadata()?.len();
    if request.offset > size {
        return Err(Error::InvalidParams("offset 超过文件大小".into()));
    }
    file.seek(SeekFrom::Start(request.offset))?;
    let limit = request.limit.unwrap_or(64 * 1024).clamp(1, 1024 * 1024);
    let mut bytes = Vec::new();
    file.take(limit as u64).read_to_end(&mut bytes)?;
    let content = std::str::from_utf8(&bytes)
        .map_err(|_| Error::InvalidParams("文件或所选字节段不是 UTF-8 文本".into()))?;
    Ok(
        json!({"path":path,"content":content,"offset":request.offset,"next_offset":request.offset+bytes.len() as u64,"size":size,"truncated":request.offset+(bytes.len() as u64)<size}),
    )
}
pub(super) fn browse(services: &Services, path: &str) -> Result<Value> {
    let path = allowed(services, path)?;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        entries.push(json!({"name":entry.file_name().to_string_lossy(),"path":entry.path(),"directory":kind.is_dir(),"symlink":kind.is_symlink()}));
        if entries.len() >= 2000 {
            return Err(Error::LimitExceeded("目录条目超过 2000".into()));
        }
    }
    entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(json!({"path":path,"entries":entries}))
}
pub(super) fn scan_export(path: &Path) -> Result<()> {
    let mut dirs = vec![path.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_symlink() {
                continue;
            }
            if ty.is_dir() {
                dirs.push(entry.path());
                continue;
            }
            let source: Box<dyn Read> = if entry.path().extension().is_some_and(|x| x == "zst") {
                Box::new(zstd::stream::read::Decoder::new(std::fs::File::open(
                    entry.path(),
                )?)?)
            } else {
                Box::new(std::fs::File::open(entry.path())?)
            };
            if stream_has_secrets(source)? {
                return Err(Error::Denied(format!(
                    "导出扫描发现疑似凭据:{}",
                    entry.path().display()
                )));
            }
        }
    }
    Ok(())
}

fn stream_has_secrets(mut source: impl Read) -> Result<bool> {
    let mut buffer = [0u8; 64 * 1024];
    let mut carry = Vec::new();
    loop {
        let count = source.read(&mut buffer)?;
        if count == 0 {
            return Ok(false);
        }
        carry.extend_from_slice(&buffer[..count]);
        if !crate::records::trace::scan_secrets(&String::from_utf8_lossy(&carry)).is_empty() {
            return Ok(true);
        }
        if carry.len() > 512 {
            carry.drain(..carry.len() - 512);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scan_crosses_chunk_boundary_and_handles_non_utf8() {
        let mut data = vec![b' '; 65530];
        data.extend_from_slice(b"-----BEGIN PRIVATE KEY-----");
        data.push(255);
        assert!(stream_has_secrets(data.as_slice()).unwrap());
        assert!(!stream_has_secrets(b"ordinary task report".as_slice()).unwrap());
    }
}
