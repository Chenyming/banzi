//! Antigravity CLI (`agy`) headless 进程与 stdio NDJSON 传输层。

use super::*;
use crate::event::RawDir;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{Notify, oneshot};

pub(super) struct Link {
    sender: Mutex<Option<mpsc::UnboundedSender<Value>>>,
    events: mpsc::UnboundedSender<EngineEvent>,
    pub exited: AtomicBool,
    pub exit: Notify,
}

impl Link {
    pub fn send(&self, value: Value) -> Result<()> {
        self.sender
            .lock()
            .map_err(|_| Error::InvalidState("agy 写队列锁损坏".into()))?
            .as_ref()
            .ok_or_else(|| Error::InvalidState("agy 会话已关闭".into()))?
            .send(value)
            .map_err(|_| Error::InvalidState("agy 写队列已关闭".into()))
    }

    pub fn close(&self) {
        if let Ok(mut guard) = self.sender.lock() {
            guard.take();
        }
    }
}

pub(super) async fn spawn(
    command: &str,
    args: &[String],
    spec: &SessionSpec,
    events: mpsc::UnboundedSender<EngineEvent>,
) -> Result<(Arc<Link>, u32, oneshot::Sender<()>)> {
    let mut process = tokio::process::Command::new(command);
    process
        .args(args)
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);

    let stderr_log = spec
        .stderr_log
        .as_deref()
        .map(super::super::log::RotatingLog::open)
        .transpose()?;
    process.stderr(if stderr_log.is_some() {
        std::process::Stdio::piped()
    } else {
        std::process::Stdio::null()
    });

    #[cfg(target_os = "linux")]
    unsafe {
        process.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = process.spawn()?;
    let stderr = stderr_log
        .zip(child.stderr.take())
        .map(|(log, reader)| log.collect(reader));
    let pid = child
        .id()
        .ok_or_else(|| Error::InvalidState("agy 未提供 PID".into()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::InvalidState("缺少 agy stdin".into()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::InvalidState("缺少 agy stdout".into()))?;

    let (sender, mut receiver) = mpsc::unbounded_channel::<Value>();
    let link = Arc::new(Link {
        sender: Mutex::new(Some(sender)),
        events: events.clone(),
        exited: AtomicBool::new(false),
        exit: Notify::new(),
    });

    let out_events = events.clone();
    let writer = tokio::spawn(async move {
        while let Some(value) = receiver.recv().await {
            let mut text = value.to_string();
            let _ = out_events.send(EngineEvent::Raw {
                dir: RawDir::Out,
                message: text.clone(),
            });
            text.push('\n');
            if stdin.write_all(text.as_bytes()).await.is_err() {
                break;
            }
            if stdin.flush().await.is_err() {
                break;
            }
        }
        let _ = stdin.shutdown().await;
    });

    let reader_link = link.clone();
    let reader = tokio::spawn(async move {
        let mut lines = crate::wire::Lines::new(BufReader::new(stdout));
        let mut translator = translate::Translator::default();
        loop {
            let line = match lines.next_line().await {
                Ok(Some(line)) => line,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "agy 协议输入读取失败,结束进程组");
                    unsafe {
                        libc::kill(-(pid as i32), libc::SIGKILL);
                    }
                    break;
                }
            };
            let Ok(frame) = serde_json::from_str::<Value>(&line) else {
                tracing::warn!("agy 输出了无效 JSON");
                continue;
            };
            let _ = reader_link.events.send(EngineEvent::Raw {
                dir: RawDir::In,
                message: line,
            });
            match translator.frame(&frame) {
                Ok(translated) => {
                    for event in translated {
                        let _ = reader_link.events.send(event);
                    }
                }
                Err(error) => tracing::error!(%error, "agy 事件翻译失败"),
            }
        }
        reader_link.close();
    });

    let (stop, stopped) = oneshot::channel();
    let supervisor = link.clone();
    tokio::spawn(async move {
        let status = tokio::select! {
            status = child.wait() => status,
            _ = stopped => {
                supervisor.close();
                // 给 agy 优雅关闭 stdin 并退出的机会,超时后结束整个进程组。
                match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
                    Ok(status) => status,
                    Err(_) => {
                        unsafe {
                            libc::kill(-(pid as i32), libc::SIGKILL);
                        }
                        child.wait().await
                    }
                }
            }
        };
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
        let _ = reader.await;
        if let Some(stderr) = stderr {
            let _ = stderr.await;
        }
        writer.abort();
        let _ = supervisor.events.send(EngineEvent::Exited {
            code: status.ok().and_then(|s| s.code()),
        });
        supervisor.exited.store(true, Ordering::Release);
        supervisor.exit.notify_waiters();
    });

    Ok((link, pid, stop))
}
