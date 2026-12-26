//! 配置和项目规则的比较写入。目录由调用方核对并打开，后续文件操作都以它为锚点。
use rustix::fs::{self, Mode, OFlags};
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(crate) struct Original {
    pub text: String,
    meta: Metadata,
}

pub(crate) fn read(dir: &File, name: &OsStr) -> io::Result<Original> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let mut file = File::from(fs::openat(dir, name, flags, Mode::empty())?);
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(io::Error::other("配置或规则路径必须是普通单链接文件"));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(Original { text, meta })
}

pub(crate) fn parent(path: &Path) -> io::Result<(File, &OsStr)> {
    let invalid = || io::Error::other("缺少配置或规则目录");
    let dir = fs::open(
        path.parent().ok_or_else(invalid)?,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    )?;
    Ok((File::from(dir), path.file_name().ok_or_else(invalid)?))
}

/// 先写入私有临时文件。权限来自读取原文时的同一描述符，发布前再核对目录项。
pub(crate) fn publish(
    dir: &File,
    name: &OsStr,
    original: Option<&Original>,
    text: &str,
) -> io::Result<()> {
    let suffix = getrandom::u64().map_err(|_| io::Error::other("无法创建配置临时文件"))?;
    let temp = format!(".banzi-edit-{suffix:016x}");
    let flags = OFlags::WRONLY | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL;
    let mut file = File::from(fs::openat(
        dir,
        temp.as_str(),
        flags,
        Mode::RUSR | Mode::WUSR,
    )?);
    let result = (|| -> io::Result<()> {
        file.write_all(text.as_bytes())?;
        if let Some(old) = original {
            file.set_permissions(old.meta.permissions())?;
        }
        file.sync_all()?;
        if let Some(old) = original {
            let current = read(dir, name)?;
            if (old.meta.dev(), old.meta.ino(), old.meta.mode(), &old.text)
                != (
                    current.meta.dev(),
                    current.meta.ino(),
                    current.meta.mode(),
                    &current.text,
                )
            {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            fs::renameat(dir, temp.as_str(), dir, name)?;
        } else {
            // 新建只允许发布到不存在的目录项。
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            fs::renameat_with(dir, temp.as_str(), dir, name, fs::RenameFlags::NOREPLACE)?;
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                fs::linkat(dir, temp.as_str(), dir, name, fs::AtFlags::empty())?;
                fs::unlinkat(dir, temp.as_str(), fs::AtFlags::empty())?;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::unlinkat(dir, temp.as_str(), fs::AtFlags::empty());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn changed_entries_are_not_overwritten_and_temporary_files_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.toml");
        let backup = tmp.path().join("original");
        std::fs::write(&path, "原文").unwrap();
        let (dir, name) = parent(&path).unwrap();
        let original = read(&dir, name).unwrap();
        std::fs::rename(&path, &backup).unwrap();
        std::fs::write(&path, "原文").unwrap();
        assert!(publish(&dir, name, Some(&original), "新内容").is_err());
        assert!(publish(&dir, name, None, "新内容").is_err());
        std::fs::remove_file(&path).unwrap();
        symlink(&backup, &path).unwrap();
        assert!(publish(&dir, name, Some(&original), "新内容").is_err());
        assert!(path.is_symlink());
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "原文");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 2);
    }
}
