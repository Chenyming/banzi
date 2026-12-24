//! Git 预览与提交使用临时索引。每次独占一个目录，退出清理索引及残留锁。
use crate::error::Result;
use std::path::Path;

pub(super) struct IndexFile(tempfile::TempDir);

impl IndexFile {
    pub(super) fn create(tmp: &Path) -> Result<Self> {
        Ok(Self(
            tempfile::Builder::new()
                .prefix("banzi-index-")
                .tempdir_in(tmp)?,
        ))
    }
    fn path(&self) -> std::path::PathBuf {
        self.0.path().join("index")
    }
    pub(super) fn copy_from(&self, source: &Path) -> Result<()> {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let mut input = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(source)
        {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let metadata = input.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(crate::Error::Denied("拒绝使用异常 Git 索引".into()));
        }
        let mut output = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.path())?;
        std::io::copy(&mut input, &mut output)?;
        Ok(())
    }
    pub(super) fn write_to(&self, target: &mut std::fs::File) -> Result<()> {
        std::io::copy(&mut std::fs::File::open(self.path())?, target)?;
        Ok(())
    }
    pub(super) fn env(&self) -> Vec<(String, String)> {
        vec![(
            "GIT_INDEX_FILE".into(),
            self.path().to_string_lossy().into_owned(),
        )]
    }
}
