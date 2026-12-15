//! 首次启动时原子展开内置 Pi 运行包，随后以同一 PID 运行适配器。
use crate::{Error, Result, paths::Dirs};
use std::{
    fs,
    io::{self, Write},
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use tokio::io::{AsyncBufReadExt, BufReader};

static ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pi.tar.gz"));
const DIGEST: &str = include_str!(concat!(env!("OUT_DIR"), "/pi.sha256"));
const INSTALL_TIMEOUT: Duration = Duration::from_secs(15 * 60);

// 发布前和热缓存复用时执行相同的轻量检查，避免每次启动遍历整个依赖树。
fn validate(root: &Path) -> io::Result<()> {
    for (name, executable) in [
        ("bin/node", true),
        ("tools/rg", true),
        ("tools/fd", true),
        ("dist/index.js", false),
        ("package.json", false),
        (
            "node_modules/@earendil-works/pi-coding-agent/dist/index.js",
            false,
        ),
        ("LICENSE-node", false),
        #[cfg(target_os = "linux")]
        ("lib/ld-musl-x86_64.so.1", true),
        #[cfg(target_os = "linux")]
        ("lib/libstdc++.so.6", false),
        #[cfg(target_os = "linux")]
        ("lib/libgcc_s.so.1", false),
    ] {
        let meta = root
            .join(name)
            .symlink_metadata()
            .map_err(|e| io::Error::new(e.kind(), format!("{name} 缺失或无法读取（{e}）")))?;
        if !meta.is_file()
            || meta.len() == 0
            || meta.permissions().mode() & 0o400 == 0
            || (executable && meta.permissions().mode() & 0o100 == 0)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{name} 类型、大小或权限异常"),
            ));
        }
    }
    Ok(())
}

fn cached(runtime: &Path) -> Result<bool> {
    if !runtime.try_exists()? {
        return Ok(false);
    }
    validate(runtime).map_err(|e| {
        Error::Config(format!(
            "内置 Pi 缓存不完整（{e}）。请停止使用该版本的进程，移走 {} 后重新启动",
            runtime.display()
        ))
    })?;
    Ok(true)
}

fn install(cache: &Path, runtime: &Path) -> Result<()> {
    if cached(runtime)? {
        tracing::debug!(path = %runtime.display(), "复用内置 Pi 运行包");
        return Ok(());
    }
    fs::create_dir_all(cache)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(cache.join("install.lock"))?;
    let waiting = Instant::now();
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => {
            tracing::info!("正在等待其他进程完成内置 Pi 安装");
            lock.lock()?;
        }
        Err(fs::TryLockError::Error(e)) => return Err(e.into()),
    }
    tracing::debug!(elapsed = ?waiting.elapsed(), "取得内置 Pi 安装锁");
    if cached(runtime)? {
        tracing::info!(elapsed = ?waiting.elapsed(), "复用其他进程已发布的内置 Pi 运行包");
        return Ok(());
    }
    let installing = Instant::now();
    // 安装锁覆盖所有版本。清除上次进程意外退出时留下的半份运行包。
    let stage = cache.join(".installing");
    if stage.try_exists()? {
        tracing::info!("正在清理上次中断的内置 Pi 安装");
        fs::remove_dir_all(&stage)?;
    }
    fs::DirBuilder::new().mode(0o700).create(&stage)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(ARCHIVE));
    // 打包脚本只写普通文件。跳过固定时间戳，按实际写完的文件数报告进度。
    archive.set_preserve_mtime(false);
    tracing::info!("正在解包内置 Pi 运行包");
    let mut last = Instant::now();
    let mut files = 0usize;
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() || !entry.unpack_in(&stage)? {
            return Err(Error::Config("内置 Pi 运行包包含无效条目".into()));
        }
        files += 1;
        if last.elapsed() >= Duration::from_secs(5) {
            tracing::info!(files, elapsed = ?installing.elapsed(), "正在解包内置 Pi 运行包");
            last = Instant::now();
        }
    }
    validate(&stage).map_err(|e| Error::Config(format!("内置 Pi 发布前校验失败（{e}）")))?;
    fs::rename(stage, runtime)?;
    tracing::info!(files, elapsed = ?installing.elapsed(), "内置 Pi 运行包已校验并发布");
    Ok(())
}

pub(crate) fn prepare(dirs: &Dirs) -> Result<PathBuf> {
    let cache = std::path::absolute(dirs.pi_runtime_cache())?;
    let root = cache.join(DIGEST);
    install(&cache, &root).map_err(|error| match error {
        Error::Io(e) => Error::Config(format!("无法安装内置 Pi（{}）: {e}", root.display())),
        other => other,
    })?;
    Ok(root)
}

// 安装进程的日志已按 BANZI_LOG 格式化。逐行转发到标准错误，失败时保留具体原因。
async fn run_installer(command: &mut tokio::process::Command) -> io::Result<()> {
    let mut child = command.spawn()?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("无法读取安装进程日志"))?;
    let mut lines = BufReader::new(stderr).lines();
    let mut last = String::new();
    let started = Instant::now();
    loop {
        // 等锁、清理或写入单个大文件时，子进程可能长时间没有新计数。
        let line = tokio::select! {
            line = lines.next_line() => match line? {
                Some(line) => line,
                None => break,
            },
            _ = tokio::time::sleep(Duration::from_secs(10)) => {
                tracing::info!(elapsed = ?started.elapsed(), "内置 Pi 运行包仍在准备中");
                continue;
            }
        };
        let _ = writeln!(io::stderr(), "{line}");
        last = line;
    }
    let status = child.wait().await?;
    if !status.success() {
        return Err(io::Error::other(format!("{status} {last}")));
    }
    Ok(())
}

/// 安装有独立的等待时限。取消启动时结束安装进程，由下次调用清理残留目录。
pub(super) async fn adapter_command(
    dirs: &Dirs,
    args: &[String],
) -> Result<tokio::process::Command> {
    let data = std::path::absolute(&dirs.data)?;
    let mut command = tokio::process::Command::new(std::env::current_exe()?);
    command.arg("--data-dir").arg(&data).arg("pi");
    let cache = std::path::absolute(dirs.pi_runtime_cache())?;
    if !cached(&cache.join(DIGEST))? {
        tracing::info!(path = %cache.display(), "正在准备内置 Pi 运行包");
        let mut installer = tokio::process::Command::new(command.as_std().get_program());
        installer
            .args(command.as_std().get_args())
            .arg("--prepare")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        super::process::kill_on_parent_exit(&mut installer);
        tokio::time::timeout(INSTALL_TIMEOUT, run_installer(&mut installer))
            .await
            .map_err(|_| {
                Error::Config(format!(
                    "内置 Pi 安装超时（{} 秒）: {}",
                    INSTALL_TIMEOUT.as_secs(),
                    cache.display()
                ))
            })?
            .map_err(|error| {
                Error::Config(format!("内置 Pi 安装失败（{}）: {error}", cache.display()))
            })?;
        tracing::info!("内置 Pi 运行包已就绪，正在启动适配器");
    }
    command.args(args);
    Ok(command)
}

pub(crate) fn run(dirs: &Dirs, no_permissions: bool) -> Result<()> {
    let root = prepare(dirs)?;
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
