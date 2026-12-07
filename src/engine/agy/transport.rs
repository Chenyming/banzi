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
    // 主动续接会话时，旧进程退出不代表 banzi 会话结束。
    pub report_exit: AtomicBool,
    pub turn_active: AtomicBool,
    pub conversation: Mutex<Option<String>>,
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
    process.args(args).current_dir(&spec.cwd).envs(&spec.env);
    let crate::engine::process::ManagedProcess {
        child,
        pid,
        mut stdin,
        stdout,
        stderr,
    } = crate::engine::process::ManagedProcess::spawn(process, spec.stderr_log.as_deref())?;
    let (sender, mut receiver) = mpsc::unbounded_channel::<Value>();
    let link = Arc::new(Link {
        sender: Mutex::new(Some(sender)),
        events: events.clone(),
        report_exit: AtomicBool::new(true),
        turn_active: AtomicBool::new(false),
        conversation: Mutex::new(spec.resume.as_ref().map(|r| r.engine_session_id.clone())),
        exited: AtomicBool::new(false),
        exit: Notify::new(),
    });

    let out_events = events.clone();
    let writer = tokio::spawn(async move {
        while let Some(value) = receiver.recv().await {
            if crate::engine::process::write_frame(&mut stdin, value, Some(&out_events))
                .await
                .is_err()
            {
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
                    crate::engine::process::kill_process_group(pid);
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
                        if let EngineEvent::EngineSessionId(id) = &event {
                            *reader_link
                                .conversation
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                Some(id.clone());
                        }
                        if matches!(event, EngineEvent::TurnEnded { .. }) {
                            reader_link.turn_active.store(false, Ordering::Release);
                        }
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
        let status = crate::engine::process::supervise(
            child,
            pid,
            async {
                let _ = stopped.await;
                supervisor.close();
            },
            Duration::from_secs(3),
        )
        .await;
        let _ = reader.await;
        if let Some(stderr) = stderr {
            let _ = stderr.await;
        }
        writer.abort();
        supervisor.exited.store(true, Ordering::SeqCst);
        if supervisor.report_exit.swap(false, Ordering::AcqRel) {
            let _ = supervisor.events.send(EngineEvent::Exited {
                code: status.ok().and_then(|s| s.code()),
            });
        }
        supervisor.exit.notify_waiters();
    });

    Ok((link, pid, stop))
}
