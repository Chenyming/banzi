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
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

/// 快照只保存文件，不能作为可迁移的 Git 仓库。所有输出均以不覆盖方式落盘。
pub fn archive_task(
    root: &Path,
    cycle: u32,
    export: bool,
    mut manifest: super::archive::Manifest,
) -> Result<std::path::PathBuf> {
    let parent = root
        .parent()
        .ok_or_else(|| Error::InvalidParams("任务目录无父目录".into()))?;
    let mode = if export { "export" } else { "archive" };
    let task = root
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Error::InvalidParams("任务目录名称无效".into()))?;
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%S%.6fZ");
    let target = parent.join(format!("{task}-c{cycle}-{mode}-{stamp}.tar.gz"));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        temp.as_file_mut(),
        flate2::Compression::default(),
    ));
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for item in std::fs::read_dir(&dir)? {
            let item = item?;
            let path = item.path();
            if item.file_name().eq_ignore_ascii_case(".git") {
                continue;
            }
            if !super::access::safe_path(&path) {
                return Err(Error::Denied("任务内有 Git 管理目录".into()));
            }
            let relative = path
                .strip_prefix(root)
                .map_err(|_| Error::Denied("档案路径越界".into()))?;
            let name = Path::new(task).join(relative);
            if export && crate::records::redact::sensitive(&relative.to_string_lossy()) {
                return Err(Error::Denied("导出文件名中含疑似凭据，请核对".into()));
            }
            let ty = item.file_type()?;
            if ty.is_dir() {
                tar.append_dir(name, &path)?;
                stack.push(path);
                continue;
            }
            if !ty.is_file() {
                return Err(Error::Denied(format!(
                    "请先核对链接或特殊文件 {}",
                    path.display()
                )));
            }
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)?;
            let metadata = file.metadata()?;
            if !metadata.is_file() || metadata.nlink() != 1 {
                return Err(Error::Denied("任务中存在特殊文件或硬链接".into()));
            }
            let mut data = Vec::new();
            file.read_to_end(&mut data)?;
            // 后续审阅仍可追加事件。仅打包与操作开始时同一清单匹配的系统记录。
            if let Some(key) = relative.to_str()
                && let Some(hash) = manifest.remove(key)
                && hash != super::archive::digest(&data)
            {
                return Err(Error::InvalidState(
                    "打包时任务档案发生变化，请重新核对".into(),
                ));
            }
            if export
                && (stream_has_secrets(&data[..])?
                    || path.extension().is_some_and(|x| x == "zst")
                        && stream_has_secrets(zstd::stream::read::Decoder::new(&data[..])?)?)
            {
                return Err(Error::Denied(format!(
                    "导出扫描发现疑似凭据：{}",
                    path.display()
                )));
            }
            let mut header = tar::Header::new_gnu();
            header.set_metadata(&metadata);
            header.set_size(data.len() as u64);
            header.set_cksum();
            tar.append_data(&mut header, name, &data[..])?;
        }
    }
    if !manifest.is_empty() {
        return Err(Error::InvalidState("打包时档案文件缺失，请核对".into()));
    }
    tar.into_inner()?.finish()?.sync_all()?;
    temp.persist_noclobber(&target).map_err(|e| e.error)?;
    Ok(target)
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
        if crate::records::redact::sensitive(&String::from_utf8_lossy(&carry)) {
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
