//! daemon 的装配和启动(`banzi serve`;迁移来源:acp-mux `daemon.rs`)。
//!
//! 这里是唯一知道“所有模块怎么连起来”的地方:按分层从下往上构造,再把引擎事件的去向接好。
//! 模块之间不互相构造,只通过这里注入的句柄调用。

mod log;

use crate::api::dispatch::Services;
use crate::config::watch::ConfigHandle;
use crate::error::Result;
use crate::event::{EngineEvent, Source};
use crate::host::{Host, SessionSink};
use crate::ids::SessionId;
use crate::memory::Memory;
use crate::notify::Notifier;
use crate::orchestrator::{Orchestrator, recovery};
use crate::paths::{Dirs, expand_tilde};
use crate::router::Router;
use crate::store::Store;
use crate::tools::ToolService;
use std::sync::Arc;
use tokio::sync::Notify;

/// 构造全部模块。测试也用它(传临时目录和 fake 引擎的配置),不经过 `serve`。
pub fn build(dirs: Dirs, config: ConfigHandle, store: Store) -> Arc<Services> {
    let global = config.current().global.clone();
    let host = Arc::new(Host::new(dirs.clone(), config.clone()));
    host.set_store(store.clone());
    let router = Arc::new(Router::new(store.clone(), host.clone()));
    let memory =
        Arc::new(Memory::configured(dirs.clone(), config.clone()).with_task_records(store.clone()));
    let orchestrator = Arc::new(Orchestrator::new(
        dirs,
        config.clone(),
        store.clone(),
        host.clone(),
        router.clone(),
        memory.clone(),
        Notifier::new(&global.notify),
    ));
    config.check_initial(|candidate| orchestrator.validate_live_roles(candidate));
    let _ = orchestrator.self_ref.set(Arc::downgrade(&orchestrator));
    let provider: Arc<dyn crate::router::DeliveryContext> = orchestrator.clone();
    let _ = router.delivery_context.set(Arc::downgrade(&provider));
    let tools = Arc::new(ToolService::new(
        config.clone(),
        router.clone(),
        orchestrator.clone(),
        expand_tilde(&global.gateway.socket).display().to_string(),
    ));
    host.set_tools(tools.clone());
    host.set_sink(Arc::new(EventWiring {
        router: router.clone(),
        orchestrator: orchestrator.clone(),
        tools: tools.clone(),
        queues: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
    }));
    Arc::new(Services {
        config,
        store,
        host,
        router,
        orchestrator,
        memory,
        tools,
        shutdown: Arc::new(Notify::new()),
        drain: std::sync::atomic::AtomicBool::new(false),
    })
}

type SessionEventQueues = std::collections::HashMap<
    (SessionId, i64),
    tokio::sync::mpsc::UnboundedSender<(EngineEvent, Option<String>)>,
>;

/// 引擎事件的去向(`host::SessionSink`)。同一会话的事件必须按到达顺序处理,
/// 所以实现时每个会话一个顺序队列(或在 host 的事件泵里直接 await),不能每个事件各起一个任务。
struct EventWiring {
    router: Arc<Router>,
    orchestrator: Arc<Orchestrator>,
    tools: Arc<ToolService>,
    queues: Arc<std::sync::Mutex<SessionEventQueues>>,
}

impl SessionSink for EventWiring {
    fn flush_session<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            while self
                .queues
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .any(|(s, _)| s == session)
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
    }
    fn flush(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            loop {
                if self
                    .queues
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty()
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
    }

    fn on_event(&self, session: &SessionId, generation: i64, event: EngineEvent) {
        let mut queues = self
            .queues
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = queues.entry((session.clone(), generation));
        let sender = entry.or_insert_with(|| {
            let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
            let (router, orchestrator, tools, session) = (
                self.router.clone(),
                self.orchestrator.clone(),
                self.tools.clone(),
                session.clone(),
            );
            let queues = self.queues.clone();
            tokio::spawn(async move {
                let mut last_caller = tools.caller(&session).ok();
                let mut raw: Option<crate::records::raw::RawWriter> = None;
                let role = router.get_session(&session).ok().map(|s| s.role);
                let mut raw_disabled = matches!(role, None | Some(crate::host::SessionRole::MemoryCurator));
                while let Some((event, turn)) = receiver.recv().await {
                    let exited = matches!(event, EngineEvent::Exited { .. });
                    if let EngineEvent::Exited { code } = &event {
                        tracing::info!(event="engine.exited",session_id=%session,generation,exit_code=*code);
                    }
                    if !router.is_current_generation(&session, generation) {
                        if let EngineEvent::ToolCall(request) = event {
                            let caller = last_caller
                                .clone()
                                .ok_or_else(|| crate::Error::Denied("原会话身份已失效".into()));
                            tools
                                .on_tool_call(&session, generation, turn, caller, request)
                                .await;
                        }
                        if exited {
                            break;
                        }
                        continue;
                    }
                    if matches!(event, EngineEvent::ToolCall(_)) {
                        last_caller = tools.caller(&session).ok();
                    }
                    if matches!(event, EngineEvent::TurnEnded { .. })
                        && let Some(raw) = &raw
                        && let Err(error) = raw.flush().await
                    {
                        tracing::warn!(%session,%error,"原始日志落盘失败");
                        if !raw_disabled {
                            raw_disabled = true;
                            orchestrator
                                .notifier
                                .send(crate::notify::Notice::RecordingFailed {
                                    session: session.clone(),
                                    reason: error.to_string(),
                                });
                        }
                    }
                    let result = match event {
                        EngineEvent::Event(update) => {
                            router.publish(&session, Source::Agent, None, update)
                        }
                        EngineEvent::EngineSessionId(id) => {
                            router.set_engine_session_id(&session, &id)
                        }
                        EngineEvent::Raw { dir, message } => {
                            if raw_disabled {
                                continue;
                            }
                            let message = if role == Some(crate::host::SessionRole::Superagent) {
                                message
                            } else if let Some(frame) = crate::records::redact::diagnostic_frame(&message) {
                                frame
                            } else {
                                continue;
                            };
                            if raw.is_none() {
                                let info = router.get_session(&session);
                                let path = info.map(|s| match s.task {
                                    Some(task) => {
                                        orchestrator.dirs.raw_session_log(&s.team, &task, &session)
                                    }
                                    None => orchestrator
                                        .dirs
                                        .direct_session(&session)
                                        .join("raw.ndjson"),
                                });
                                match path.and_then(crate::records::raw::RawWriter::open) {
                                    Ok(writer) => raw = Some(writer),
                                    Err(error) => {
                                        raw_disabled = true;
                                        tracing::warn!(%session,%error,"不能打开原始日志");
                                        orchestrator.notifier.send(
                                            crate::notify::Notice::RecordingFailed {
                                                session: session.clone(),
                                                reason: error.to_string(),
                                            },
                                        );
                                    }
                                }
                            }
                            if !raw_disabled && let Some(raw) = &raw {
                                raw.append(dir, &message);
                            }
                            Ok(())
                        }
                        EngineEvent::ToolCall(request) => {
                            let (tools, session) = (tools.clone(), session.clone());
                            let caller = last_caller.clone().ok_or_else(|| {
                                crate::Error::Denied("当前会话无成员工具身份".into())
                            });
                            tokio::spawn(async move {
                                tools
                                    .on_tool_call(&session, generation, turn, caller, request)
                                    .await;
                            });
                            Ok(())
                        }
                        other => {
                            orchestrator
                                .handle_session_event(&session, other, turn)
                                .await
                        }
                    };
                    if let Err(error) = result {
                        tracing::error!(%session,%error,"处理会话事件失败");
                    }
                    if exited {
                        break;
                    }
                }
                if let Some(raw) = raw.take()
                    && let Err(error) = raw.close().await
                {
                    tracing::warn!(%session,%error,"原始日志归档失败");
                    if !raw_disabled {
                        orchestrator
                            .notifier
                            .send(crate::notify::Notice::RecordingFailed {
                                session: session.clone(),
                                reason: error.to_string(),
                            });
                    }
                }
                queues
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&(session, generation));
            });
            sender
        });
        // 在收到工具或结束事件时固定轮次，避免积压的旧请求借用下一次投递。
        let turn = if matches!(
            event,
            EngineEvent::TurnEnded { .. } | EngineEvent::ToolCall(_)
        ) {
            self.router.active_turn(session).unwrap_or_else(|error| {
                tracing::warn!(%session,%error,"读取轮次失败");
                None
            })
        } else {
            None
        };
        let _ = sender.send((event, turn));
    }
}

/// `banzi serve`:加载配置 → 打开存储 → 装配 → 恢复 → 监听。
pub async fn serve(dirs: Dirs) -> Result<()> {
    std::fs::create_dir_all(&dirs.data)?;
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
    let mut lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(dirs.daemon_lock())?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(crate::Error::InvalidState(
            "同一数据目录已有 daemon 运行".into(),
        ));
    }
    // 只有取得单实例锁的进程能轮转日志。退出时先排空日志，再释放锁。
    let _log = log::init(&dirs.daemon_log());
    let started = std::time::Instant::now();
    tracing::info!(
        event = "daemon.start",
        pid = std::process::id(),
        version = env!("CARGO_PKG_VERSION"),
        protocol = crate::api::PROTOCOL_VERSION
    );
    let result = serve_locked(dirs, &mut lock).await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    match &result {
        Ok(()) => tracing::info!(event = "daemon.stop", elapsed_ms),
        Err(error) => tracing::error!(
            event = "daemon.failed",
            elapsed_ms,
            error_code = error.code()
        ),
    }
    result
}

async fn serve_locked(dirs: Dirs, lock: &mut std::fs::File) -> Result<()> {
    tracing::info!(event = "daemon.startup", stage = "config");
    let loaded = crate::workspace::managed::load(&dirs)?;
    tracing::info!(event = "daemon.startup", stage = "storage");
    let config = ConfigHandle::fixed(dirs.clone(), loaded);
    let store = Store::open(&dirs.sqlite())?;
    let services = build(dirs, config.clone(), store);

    // 安装和自检仍在监听前完成。提前接收退出信号，让取消自检时能一并结束子进程。
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    tracing::info!(event = "daemon.startup", stage = "self_check");
    let checks = tokio::select! {
        _ = terminate.recv() => return Ok(()),
        _ = interrupt.recv() => return Ok(()),
        checks = services.host.self_check() => checks,
    };
    for (engine, health) in checks {
        if !health.ok {
            tracing::warn!(%engine, problems = ?health.problems, "引擎自检未通过(该引擎标红,不影响其他引擎)");
        }
    }

    // 恢复步骤在开始接受连接之前完成(方案第 9 节)。
    tracing::info!(event = "daemon.startup", stage = "recovery");
    services.host.cleanup_orphans().await?;
    let interrupted = recovery::recover_on_start(&services.orchestrator).await?;
    tracing::info!(event = "daemon.recovery", recovered = interrupted);
    if interrupted > 0 {
        services
            .orchestrator
            .notifier
            .send(crate::notify::Notice::Recovered {
                interrupted_tasks: interrupted,
            });
    }

    // 先准备本地内置块，确保首个连接不会看到尚未创建的收件箱和空挂载。
    services.orchestrator.initialize_memory().await;
    let global = config.current().global.clone();
    let socket = std::path::absolute(expand_tilde(&global.gateway.socket))?;
    lock.set_len(0)?;
    std::io::Write::write_all(lock, socket.as_os_str().as_encoded_bytes())?;
    let mut socket_task = tokio::spawn({
        let services = services.clone();
        let socket = socket.clone();
        async move { crate::gateway::serve_socket(services, &socket).await }
    });
    let mut websocket_task = tokio::spawn({
        let services = services.clone();
        async move { crate::gateway::serve_websocket(services, &global.gateway.listen).await }
    });
    let maintenance = tokio::spawn({
        let services = services.clone();
        async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
            loop {
                interval.tick().await;
                if let Err(error) = services.orchestrator.maintain().await {
                    tracing::error!(%error,"周期维护失败");
                }
            }
        }
    });
    let result = tokio::select! {
        result=&mut socket_task=>result.map_err(|e|crate::Error::Other(e.into())).and_then(|r|r),
        result=&mut websocket_task=>result.map_err(|e|crate::Error::Other(e.into())).and_then(|r|r),
        _=services.shutdown.notified()=>Ok(()),
        _=interrupt.recv()=>Ok(()),
        _=terminate.recv()=>Ok(()),
    };
    services.router.begin_shutdown();
    if services.drain.load(std::sync::atomic::Ordering::Acquire) {
        loop {
            if services
                .host
                .instances()
                .iter()
                .all(|i| services.router.turn_state(&i.session) == crate::router::TurnState::Idle)
            {
                break;
            }
            tokio::select! { _=tokio::time::sleep(std::time::Duration::from_millis(100))=>{}, _=interrupt.recv()=>break, _=terminate.recv()=>break }
        }
    }
    socket_task.abort();
    websocket_task.abort();
    maintenance.abort();
    services.orchestrator.shutdown_commands().await?;
    for instance in services.host.instances() {
        if let Err(error) = services.host.stop(&instance.session).await {
            tracing::error!(%error,"关闭实例失败");
        }
    }
    if tokio::time::timeout(
        std::time::Duration::from_secs(10),
        services.host.flush_events(),
    )
    .await
    .is_err()
    {
        tracing::error!("退出时事件落盘超时");
    }
    services.orchestrator.retire_curators_on_start().await?;
    services.orchestrator.flush_archives()?;
    services
        .store
        .conn()
        .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
    let _ = std::fs::remove_file(&socket);
    lock.set_len(0)?;
    result
}
