//! WebSocket 认证、心跳与全局失败限流,业务分发与本机连接共用。
use super::*;
use futures_util::{SinkExt, StreamExt};
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::Message;

type Failures = Arc<Mutex<VecDeque<Instant>>>;
pub(super) async fn serve(services: Arc<Services>, listen: &str) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(listen).await?;
    if !listener.local_addr()?.ip().is_loopback() {
        return Err(Error::Config(
            "WebSocket 只允许监听回环地址(N-SEC-1),请经 VPN/frp 转发".into(),
        ));
    }
    tracing::info!(
        event = "gateway.listening",
        origin = "Remote",
        "Web 服务已监听"
    );
    let slots = Arc::new(tokio::sync::Semaphore::new(32));
    let failures: Failures = Arc::new(Mutex::new(VecDeque::new()));
    loop {
        let (stream, _) = listener.accept().await?;
        {
            let mut failures = failures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            failures.retain(|t| t.elapsed() < Duration::from_secs(60));
            if failures.len() >= 10 {
                continue;
            }
        }
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue;
        };
        let (services, failures) = (services.clone(), failures.clone());
        tokio::spawn(async move {
            let connection = match accept(&services, stream).await {
                Ok(connection) => connection,
                Err(_) => {
                    failures
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push_back(Instant::now());
                    return;
                }
            };
            drop(permit);
            if let Some((socket, conn)) = connection
                && let Err(error) = serve_authenticated(services, socket, conn).await
            {
                tracing::debug!(%error,"远程连接结束");
            }
        });
    }
}
type Transport = tokio::io::Join<
    tokio::io::Chain<std::io::Cursor<Vec<u8>>, tokio::net::tcp::OwnedReadHalf>,
    tokio::net::tcp::OwnedWriteHalf,
>;
type Socket = tokio_tungstenite::WebSocketStream<Transport>;

async fn accept(
    services: &Services,
    mut stream: tokio::net::TcpStream,
) -> Result<Option<(Socket, Conn)>> {
    use tokio::io::AsyncReadExt;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    let mut header = [0u8; 8192];
    let mut size = 0;
    loop {
        if size == header.len() {
            return Err(Error::InvalidParams("HTTP 请求头过长".into()));
        }
        let n = tokio::time::timeout_at(deadline, stream.read(&mut header[size..]))
            .await
            .map_err(|_| Error::InvalidParams("HTTP 请求头读取超时".into()))??;
        if n == 0 && size == 0 {
            // 浏览器可以在发送请求前关闭预连接。
            return Ok(None);
        }
        if n == 0 {
            return Err(Error::InvalidParams("HTTP 请求头不完整".into()));
        }
        let from = size.saturating_sub(3);
        size += n;
        if header[from..size].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    if let Some(response) = super::web::response(&header[..size])? {
        // 浏览器离开页面或下载超时都不计入设备认证失败次数。
        if let Ok(Err(error)) = tokio::time::timeout_at(deadline, response.send(&mut stream)).await
        {
            tracing::debug!(%error, "HTTP 应答中断");
        }
        return Ok(None);
    }
    let (read, write) = stream.into_split();
    let transport = tokio::io::join(
        std::io::Cursor::new(header[..size].to_vec()).chain(read),
        write,
    );
    tokio::time::timeout_at(deadline, authenticate(services, transport))
        .await
        .map_err(|_| Error::Unauthorized)?
        .map(Some)
}

async fn authenticate(services: &Services, transport: Transport) -> Result<(Socket, Conn)> {
    let mut socket = tokio_tungstenite::accept_async_with_config(
        transport,
        Some(
            tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
                .max_message_size(Some(crate::wire::MAX_FRAME_BYTES))
                .max_frame_size(Some(crate::wire::MAX_FRAME_BYTES)),
        ),
    )
    .await
    .map_err(|e| Error::Other(e.into()))?;
    let Some(Ok(Message::Text(frame))) = socket.next().await else {
        return Err(Error::Unauthorized);
    };
    let hello: Incoming = serde_json::from_str(&frame)?;
    if hello.method != crate::api::methods::HELLO {
        return Err(Error::Unauthorized);
    }
    let mut conn = Conn::new(Origin::Remote);
    if let Some(response) = handle_frame(services, &mut conn, &frame).await {
        socket
            .send(Message::Text(serde_json::to_string(&response)?.into()))
            .await
            .map_err(|e| Error::Other(e.into()))?;
    }
    if conn.identity.is_none() {
        return Err(Error::Unauthorized);
    }
    Ok((socket, conn))
}

async fn serve_authenticated(
    services: Arc<Services>,
    socket: Socket,
    mut conn: Conn,
) -> Result<()> {
    let (mut writer, mut reader) = socket.split();
    let mut pushes = services.router.subscribe();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    let mut seen = Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        let outgoing = tokio::select! {
         _=tick.tick()=>{crate::api::dispatch::replay_subscriptions(&services,&mut conn)?;None},
         frame=reader.next()=>{seen=Instant::now();match frame{
          Some(Ok(Message::Text(frame)))=>{
           // 每个请求前检查吊销,不是仅等下一次心跳。
           ensure_active(&services,&conn)?;
           handle_frame(&services,&mut conn,&frame).await
          },
          Some(Ok(Message::Ping(bytes)))=>{writer.send(Message::Pong(bytes)).await.map_err(|e|Error::Other(e.into()))?;None},
          Some(Ok(Message::Pong(_)))=>None,
          Some(Ok(Message::Close(_)))|None=>return Ok(()),
          Some(Err(error))=>return Err(Error::Other(error.into())),
          _=>return Err(Error::InvalidParams("仅接受 JSON 文本帧".into())),
         }},
         push=pushes.recv()=>match push{
          Ok(push)=>{ensure_active(&services,&conn)?;if matches!(push,crate::router::Push::SessionEvent(_) | crate::router::Push::AttentionAdded(_) | crate::router::Push::AttentionResolved(_) | crate::router::Push::TaskUpdated {..} | crate::router::Push::BoardUpdated {..}){crate::api::dispatch::replay_subscriptions(&services,&mut conn)?;None}else{notification_for(&mut conn,&push)}},
          Err(RecvError::Lagged(skipped))=>{tracing::warn!(event="gateway.lagged",origin="Remote",skipped);crate::api::dispatch::replay_subscriptions(&services,&mut conn)?;None},
          Err(RecvError::Closed)=>return Ok(()),
         },
         _=heartbeat.tick()=>{
          if seen.elapsed()>Duration::from_secs(45){return Err(Error::InvalidState("心跳超时".into()));}
          ensure_active(&services,&conn)?;
          writer.send(Message::Ping(Vec::new().into())).await.map_err(|e|Error::Other(e.into()))?;None
         }
        };
        let mut frames = Vec::new();
        if let Some(frame) = outgoing {
            frames.push(frame);
        }
        frames.extend(conn.outbox.drain(..));
        for frame in frames {
            writer
                .send(Message::Text(serde_json::to_string(&frame)?.into()))
                .await
                .map_err(|e| Error::Other(e.into()))?;
        }
    }
}
fn ensure_active(services: &Services, conn: &Conn) -> Result<()> {
    if let Some(crate::api::dispatch::Identity::Me { device }) = &conn.identity
        && services
            .store
            .list_devices()?
            .iter()
            .any(|d| &d.name == device && !d.revoked)
    {
        return Ok(());
    }
    Err(Error::Unauthorized)
}
