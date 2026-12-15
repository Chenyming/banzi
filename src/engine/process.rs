//! 适配器共用的子进程、独立进程组和有界 stdio 生命周期。
use super::log::RotatingLog;
use crate::{
    Error, Result,
    event::{EngineEvent, RawDir},
};
use std::{
    io,
    path::Path,
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::mpsc,
    task::JoinHandle,
};

pub(crate) fn kill_process_group(pid: u32) {
    if pid <= 1 || pid == std::process::id() || pid > i32::MAX as u32 {
        return;
    }
    // SAFETY: 负数只引用该子进程的独立进程组，排除了 kill(0) 和 kill(-1)。
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

#[cfg(target_os = "linux")]
pub(super) fn kill_on_parent_exit(command: &mut Command) {
    let parent = std::process::id();
    // SAFETY: fork 后只使用异步信号安全的系统调用，覆盖设置死亡信号前父进程退出的窗口。
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

pub(super) struct ManagedProcess {
    pub child: Child,
    pub pid: u32,
    pub stdin: ChildStdin,
    pub stdout: ChildStdout,
    pub stderr: Option<JoinHandle<()>>,
}

impl ManagedProcess {
    pub fn spawn(mut command: Command, log_path: Option<&Path>) -> Result<Self> {
        let log = log_path.map(RotatingLog::open).transpose()?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if log.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .kill_on_drop(true)
            .process_group(0);
        #[cfg(target_os = "linux")]
        kill_on_parent_exit(&mut command);
        let mut child = command.spawn()?;
        let pid = child
            .id()
            .ok_or_else(|| Error::InvalidState("引擎缺少 PID".into()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::InvalidState("引擎缺少 stdin".into()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::InvalidState("引擎缺少 stdout".into()))?;
        let stderr = log
            .zip(child.stderr.take())
            .map(|(log, reader)| log.collect(reader));
        Ok(Self {
            child,
            pid,
            stdin,
            stdout,
            stderr,
        })
    }
}

/// stop 完成时调用方已请求关闭 stdin；优雅退出有独立期限。
pub(super) async fn supervise(
    mut child: Child,
    pid: u32,
    stop: impl Future<Output = ()>,
    grace: Duration,
) -> io::Result<ExitStatus> {
    let result = tokio::select! {
        status=child.wait()=>status,
        _=stop=>{
            if !grace.is_zero() && let Ok(status)=tokio::time::timeout(grace,child.wait()).await {status}
            else {kill_process_group(pid); child.wait().await}
        }
    };
    kill_process_group(pid);
    result
}
pub(super) async fn write_frame(
    stdin: &mut ChildStdin,
    frame: serde_json::Value,
    events: Option<&mpsc::UnboundedSender<EngineEvent>>,
) -> io::Result<()> {
    let mut text = frame.to_string();
    if let Some(events) = events {
        let _ = events.send(EngineEvent::Raw {
            dir: RawDir::Out,
            message: text.clone(),
        });
    }
    text.push('\n');
    stdin.write_all(text.as_bytes()).await?;
    stdin.flush().await
}
