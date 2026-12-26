//! 网关(方案第 1 节 `gateway`;迁移来源:acp-mux `gateway.rs`、`daemon.rs` 的监听部分)。
//!
//! 两个监听口,同一套协议、同一个连接循环:
//! - 本机 Unix socket(`[gateway] socket`):CLI、`banzi acp`、`banzi mcp`;NDJSON 帧;不需要设备令牌;
//! - WebSocket(`[gateway] listen`,只监听本机,经 VPN 或 frp 访问):App;文本帧;必须带设备令牌。
//!
//! 网关只管连接:读帧 → `api::dispatch` → 写应答;同时把推送总线上该连接订阅的通知写出去。
//! 认证判断在 `hello` 里(`api::dispatch`),这里只负责 WebSocket 的全局失败限流。

mod remote;
pub(crate) mod web;

use crate::api::dispatch::{Conn, Origin, Services, dispatch, notification_for};
use crate::api::{Incoming, Outgoing};
use crate::error::{Error, Result};
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::broadcast::error::RecvError;

/// 监听本机 socket,直到任务被取消。
pub async fn serve_socket(services: Arc<Services>, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // 上次异常退出留下的 socket 文件:能连上说明已有 daemon 在运行,否则删掉重建。
    if path.exists() {
        if UnixStream::connect(path).await.is_ok() {
            return Err(Error::InvalidState(format!(
                "已有 banzi 在监听 {}",
                path.display()
            )));
        }
        std::fs::remove_file(path)?;
    }
    let listener = UnixListener::bind(path)?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    tracing::info!(event="gateway.listening",origin="Local",socket = %path.display(), "本机 socket 已监听");
    loop {
        let (stream, _) = listener.accept().await?;
        let services = services.clone();
        tokio::spawn(async move {
            if let Err(error) = serve_local(services, stream).await {
                tracing::debug!(%error, "本机连接结束");
            }
        });
    }
}

/// 一条本机连接的循环。WebSocket 连接的循环与它相同,只是帧的读写换成 WebSocket 消息,
/// 实现时把读写抽象成一对 `Stream<Item = String>` / `Sink<String>` 共用这段逻辑。
async fn serve_local(services: Arc<Services>, stream: UnixStream) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = crate::wire::Lines::new(BufReader::new(reader));
    let mut conn = Conn::new(Origin::Local);
    let mut pushes = services.router.subscribe();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));

    loop {
        let outgoing = tokio::select! {
            _=tick.tick()=>{crate::api::dispatch::replay_subscriptions(&services,&mut conn)?;None},
            line = lines.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                if line.trim().is_empty() {
                    continue;
                }
                handle_frame(&services, &mut conn, &line).await
            }
            push = pushes.recv() => match push {
                Ok(push) => {
                    if matches!(push,crate::router::Push::SessionEvent(_) | crate::router::Push::AttentionAdded(_) | crate::router::Push::AttentionResolved(_) | crate::router::Push::TaskUpdated {..} | crate::router::Push::BoardUpdated {..}) {crate::api::dispatch::replay_subscriptions(&services,&mut conn)?;None}
                    else {notification_for(&mut conn,&push)}
                },
                Err(RecvError::Lagged(skipped)) => {
                    tracing::warn!(event="gateway.lagged",origin="Local",skipped,"连接落后,从持久事件补发");
                    crate::api::dispatch::replay_subscriptions(&services,&mut conn)?;
                    None
                }
                Err(RecvError::Closed) => return Ok(()),
            },
        };
        let mut frames = Vec::new();
        if let Some(outgoing) = outgoing {
            frames.push(outgoing);
        }
        frames.extend(conn.outbox.drain(..));
        let shutdown = std::mem::take(&mut conn.shutdown_after_reply);
        let mut sent = Ok(());
        for outgoing in frames {
            let mut frame = serde_json::to_vec(&outgoing)?;
            frame.push(b'\n');
            if let Err(error) = writer.write_all(&frame).await {
                sent = Err(error);
                break;
            }
        }
        if shutdown {
            services.shutdown.notify_one();
        }
        sent?;
    }
}

/// 处理一帧:请求返回应答,通知(无 id)不返回。
///
/// 注意:骨架里请求是在连接循环里顺序处理的。banzi 协议的方法都是立即返回的
/// (权限请求不再经 `mcp/message`,它走适配器的通道),所以顺序处理不会被长时间堵住;
/// 以后如果出现耗时的方法,再改成每个请求一个任务(应答按 id 乱序返回)。
async fn handle_frame(services: &Services, conn: &mut Conn, frame: &str) -> Option<Outgoing> {
    let incoming: Incoming = match serde_json::from_str(frame) {
        Ok(incoming) => incoming,
        Err(error) => {
            return Some(Outgoing::error(
                serde_json::Value::Null,
                &Error::InvalidParams(format!("不是合法的 JSON-RPC 帧:{error}")),
            ));
        }
    };
    use crate::api::methods as m;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tracing::Instrument as _;
    static NEXT: AtomicU64 = AtomicU64::new(1);
    // 请求号由服务生成，避免把客户端任意 ID、未知方法名和参数写入诊断文件。
    let request_id = NEXT.fetch_add(1, Ordering::Relaxed);
    let operation = match incoming.method.as_str() {
        name @ (m::HELLO
        | m::SUBSCRIBE
        | m::TASKS_CREATE
        | m::TASKS_CANCEL
        | m::TASKS_RECOVER
        | m::TASKS_REVIEW_DELIVERY
        | m::TASKS_REOPEN
        | m::TASKS_ADD_REQUIREMENT
        | m::TASKS_PROMPT_MEMBER
        | m::TASKS_COMMIT_WORKTREE
        | m::TASKS_PUBLISH
        | m::TASKS_FINISH
        | m::TASKS_ASSIGN
        | m::TASKS_SEND_MESSAGE
        | m::SESSIONS_CREATE
        | m::SESSIONS_CLOSE
        | m::SESSIONS_REOPEN
        | m::SESSIONS_PROMPT
        | m::SESSIONS_CANCEL
        | m::ATTENTION_ANSWER
        | m::SKILLS_REFRESH
        | m::ROLES_RELOAD
        | m::TEAMS_WORKTREES
        | m::DAEMON_RELOAD
        | m::DAEMON_RESTART) => name,
        _ => "other",
    };
    let span = tracing::info_span!("rpc",request_id,rpc_method=operation,origin=?conn.origin);
    let result = async {
        let started = std::time::Instant::now();
        let track = operation != "other" && operation != m::SUBSCRIBE;
        if track {
            tracing::info!(event = "rpc.received");
        }
        let result = dispatch(services, conn, &incoming.method, incoming.params).await;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        if let Err(error) = &result {
            tracing::warn!(event = "rpc.failed", error_code = error.code(), elapsed_ms);
        } else if track || elapsed_ms >= 1000 {
            tracing::info!(event = "rpc.completed", elapsed_ms);
        } else {
            tracing::debug!(event = "rpc.completed", elapsed_ms);
        }
        result
    }
    .instrument(span)
    .await;
    let id = incoming.id?;
    Some(match result {
        Ok(result) => Outgoing::result(id, result),
        Err(error) => {
            if !matches!(error, Error::NotImplemented { .. }) {
                tracing::debug!(method = %incoming.method, %error, "请求失败");
            }
            Outgoing::error(id, &error)
        }
    })
}

/// 监听 WebSocket(App)。
///
/// 使用 `tokio-tungstenite`;实现见 remote 模块:
/// - 只绑定配置的本机地址；HTTP 提供内置 Web 资源和 `/health` 健康检查；
/// - 第一帧必须是 `hello`,若干秒内没有则断开;
/// - 全局失败限流:令牌校验失败累计到阈值后,一段时间内拒绝所有新连接(N-SEC-1);
/// - 设备被吊销时断开它的现有连接;
/// - 心跳(ping/pong),App 断线后自动重连并按游标续传(R-REC0-7)。
pub async fn serve_websocket(_services: Arc<Services>, _listen: &str) -> Result<()> {
    remote::serve(_services, _listen).await
}
