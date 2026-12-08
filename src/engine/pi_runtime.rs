//! 首次启动时原子展开内置 Pi 运行包，随后以同一 PID 运行适配器。
use crate::{Result, paths::Dirs};
use std::{
    fs,
    os::unix::{fs::DirBuilderExt, process::CommandExt},
    path::Path,
    process::Command,
};

static ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pi.tar.gz"));
const DIGEST: &str = include_str!(concat!(env!("OUT_DIR"), "/pi.sha256"));

fn install(cache: &Path, runtime: &Path) -> Result<()> {
    if runtime.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(cache)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(cache.join("install.lock"))?;
    lock.lock()?;
    if !runtime.is_dir() {
        // 安装锁覆盖所有版本。清除上次进程意外退出时留下的半份运行包。
        let stage = cache.join(".installing");
        if stage.try_exists()? {
            fs::remove_dir_all(&stage)?;
        }
        fs::DirBuilder::new().mode(0o700).create(&stage)?;
        tar::Archive::new(flate2::read::GzDecoder::new(ARCHIVE)).unpack(&stage)?;
        fs::rename(stage, runtime)?;
    }
    Ok(())
}

pub(crate) fn run(dirs: &Dirs, no_permissions: bool) -> Result<()> {
    let cache = std::path::absolute(dirs.pi_runtime_cache())?;
    let root = cache.join(DIGEST);
    install(&cache, &root)?;
    let node = root.join("bin/node");
    #[cfg(target_os = "linux")]
    let mut command = {
        let lib = root.join("lib");
        let mut loader = Command::new(lib.join("ld-musl-x86_64.so.1"));
        loader.arg("--library-path").arg(&lib).arg(node);
        loader
    };
    #[cfg(target_os = "macos")]
    let mut command = Command::new(node);
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
    let tools = std::iter::once(root.join("tools")).chain(std::env::split_paths(&path));
    command.env(
        "PATH",
        std::env::join_paths(tools)
            .map_err(|e| crate::Error::Config(format!("无法将内置 Pi 搜索工具加入 PATH: {e}")))?,
    );
    command.arg(root.join("dist/index.js"));
    if no_permissions {
        command.arg("--no-permissions");
    }
    let error = command.exec();
    Err(crate::Error::Config(format!(
        "无法启动内置 Pi（{}）: {error}",
        root.display()
    )))
}
