//! 进程 stderr 按字节流收集,限制单文件大小;错误不能堵住 agent 的管道。
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncRead, AsyncReadExt};

pub(super) struct RotatingLog {
    path: PathBuf,
    file: std::fs::File,
    size: u64,
    limit: u64,
}

impl RotatingLog {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = Self::file(path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path: path.into(),
            file,
            size,
            limit: 10 * 1024 * 1024,
        })
    }
    fn file(path: &Path) -> io::Result<std::fs::File> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(path)?;
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        Ok(file)
    }
    fn backup(&self, index: u32) -> PathBuf {
        let mut name = self.path.as_os_str().to_os_string();
        name.push(format!(".{index}"));
        name.into()
    }
    fn write(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            if self.size >= self.limit {
                self.file.sync_data()?;
                for index in (1..3).rev() {
                    let from = self.backup(index);
                    match std::fs::rename(from, self.backup(index + 1)) {
                        Ok(()) => {}
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e),
                    }
                }
                std::fs::rename(&self.path, self.backup(1))?;
                self.file = Self::file(&self.path)?;
                self.size = 0;
            }
            let n = bytes.len().min((self.limit - self.size) as usize);
            self.file.write_all(&bytes[..n])?;
            self.size += n as u64;
            bytes = &bytes[n..];
        }
        Ok(())
    }
    pub(super) fn collect(
        self,
        mut reader: impl AsyncRead + Unpin + Send + 'static,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut log = Some(self);
            let mut buffer = [0u8; 16 * 1024];
            loop {
                match reader.read(&mut buffer).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Some(file) = &mut log
                            && let Err(error) = file.write(&buffer[..n])
                        {
                            tracing::error!(%error,"进程日志写入失败,停止记录并继续排空 stderr");
                            log = None;
                        }
                    }
                    Err(error) => {
                        tracing::warn!(%error,"进程 stderr 读取失败");
                        break;
                    }
                }
            }
            if let Some(log) = log
                && let Err(error) = log.file.sync_data()
            {
                tracing::warn!(%error,"进程日志同步失败");
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_rotation_preserves_order_and_private_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("member.log");
        let mut log = RotatingLog::open(&path).unwrap();
        log.limit = 4;
        log.write(b"0123456789abcdefghijkl").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"kl");
        for (n, expected) in [(1, b"ghij"), (2, b"cdef"), (3, b"89ab")] {
            let file = log.backup(n);
            assert_eq!(std::fs::read(&file).unwrap(), expected);
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        }
        assert!(!log.backup(4).exists());
    }
}
