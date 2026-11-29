//! 原始消息记录:单会话顺序写入,落盘失败只停止记录,不阻塞引擎。
use crate::{
    error::{Error, Result},
    event::RawDir,
};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
enum WriteRequest {
    Line(Vec<u8>),
    Flush(tokio::sync::oneshot::Sender<std::result::Result<(), String>>),
}
pub struct RawWriter {
    path: PathBuf,
    sender: std::sync::mpsc::Sender<WriteRequest>,
    worker: tokio::task::JoinHandle<()>,
}
impl RawWriter {
    pub fn open(path: PathBuf) -> Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let archive = path.with_extension("ndjson.zst");
        if !path.exists() && archive.exists() {
            let restore = path.with_extension("ndjson.restore");
            let mut output = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&restore)?;
            let mut source = zstd::stream::read::Decoder::new(std::fs::File::open(archive)?)?;
            std::io::copy(&mut source, &mut output)?;
            output.sync_all()?;
            std::fs::rename(restore, &path)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = tokio::task::spawn_blocking(move || {
            let mut writer = std::io::BufWriter::new(file);
            let mut failed = None;
            for request in receiver {
                match request {
                    WriteRequest::Line(bytes) if failed.is_none() => {
                        if let Err(error) = writer.write_all(&bytes) {
                            tracing::error!(%error,"原始消息记录停止");
                            failed = Some(error.to_string());
                        }
                    }
                    WriteRequest::Line(_) => {}
                    WriteRequest::Flush(reply) => {
                        let result = if let Some(error) = &failed {
                            Err(error.clone())
                        } else {
                            writer
                                .flush()
                                .and_then(|_| writer.get_ref().sync_data())
                                .map_err(|e| e.to_string())
                        };
                        if let Err(error) = &result {
                            if failed.is_none() {
                                tracing::error!(%error,"原始消息记录停止");
                            }
                            failed = Some(error.clone());
                        }
                        let _ = reply.send(result);
                    }
                }
            }
            if failed.is_none() {
                let _ = writer.flush();
            }
            // BufWriter::drop 会重试剩余缓冲;失败后应保留现场,交给下次恢复截尾。
            let _ = writer.into_parts();
        });
        Ok(Self {
            path,
            sender,
            worker,
        })
    }
    pub fn append(&self, dir: RawDir, message: &str) {
        let msg = serde_json::from_str::<serde_json::Value>(message)
            .unwrap_or_else(|_| serde_json::json!(message));
        let mut bytes =
            serde_json::json!({"ts":chrono::Utc::now().to_rfc3339(),"dir":dir,"msg":msg})
                .to_string()
                .into_bytes();
        bytes.push(b'\n');
        let _ = self.sender.send(WriteRequest::Line(bytes));
    }
    pub async fn flush(&self) -> Result<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.sender
            .send(WriteRequest::Flush(sender))
            .map_err(|_| Error::Other(anyhow::anyhow!("日志写入器已退出")))?;
        receiver
            .await
            .map_err(|e| Error::Other(e.into()))?
            .map_err(|e| Error::Other(anyhow::anyhow!(e)))
    }
    pub async fn close(self) -> Result<()> {
        let flushed = self.flush().await;
        let path = self.path;
        drop(self.sender);
        self.worker.await.map_err(|e| Error::Other(e.into()))?;
        flushed?;
        tokio::task::spawn_blocking(move || compress(&path))
            .await
            .map_err(|e| Error::Other(e.into()))?
    }
}

/// 完整压缩文件落盘后才替换目标、删除原文;中途崩溃仍能从原文重建。
pub fn compress(path: &Path) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let output = path.with_extension("ndjson.zst");
    let partial = path.with_extension("ndjson.zst.partial");
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&partial)?;
    let mut encoder = zstd::stream::Encoder::new(file, 3)?;
    std::io::copy(&mut std::fs::File::open(path)?, &mut encoder)?;
    encoder.finish()?.sync_all()?;
    std::fs::rename(partial, output)?;
    if let Some(parent) = path.parent() {
        std::fs::File::open(parent)?.sync_all()?;
    }
    std::fs::remove_file(path)?;
    Ok(())
}
pub fn truncate_partial_line(path: &Path) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)?;
    let len = file.metadata()?.len();
    let mut end = len;
    let mut buffer = [0u8; 8192];
    while end > 0 {
        let start = end.saturating_sub(buffer.len() as u64);
        let count = (end - start) as usize;
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buffer[..count])?;
        if let Some(index) = buffer[..count].iter().rposition(|b| *b == b'\n') {
            file.set_len(start + index as u64 + 1)?;
            return Ok(());
        }
        end = start;
    }
    file.set_len(0)?;
    Ok(())
}
pub fn purge_expired(data_dir: &Path, retention_days: u32) -> Result<usize> {
    let cutoff = std::time::Duration::from_secs(retention_days as u64 * 86400);
    let mut count = 0;
    let mut queue = vec![data_dir.to_path_buf()];
    while let Some(path) = queue.pop() {
        if !path.exists() {
            continue;
        }
        for entry in std::fs::read_dir(path)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_symlink() {
                continue;
            }
            if ty.is_dir() {
                queue.push(entry.path());
            } else if entry.file_name().to_string_lossy().ends_with(".ndjson.zst")
                && entry
                    .metadata()?
                    .modified()?
                    .elapsed()
                    .is_ok_and(|age| age > cutoff)
            {
                std::fs::remove_file(entry.path())?;
                count += 1;
            }
        }
    }
    Ok(count)
}
