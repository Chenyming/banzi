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
    let failures: Failures = Arc::new(Mutex::new(VecDeque::new()));
    loop {
        let (stream, _) = listener.accept().await?;
        {
            let mut failures = failures.lock().expect("认证限流锁损坏");
            failures.retain(|t| t.elapsed() < Duration::from_secs(60));
            if failures.len() >= 10 {
                continue;
            }
        }
        let (services, failures) = (services.clone(), failures.clone());
        tokio::spawn(async move {
            if let Err(error) = connection(services, stream, failures).await {
                tracing::debug!(%error,"远程连接结束");
            }
        });
    }
}
async fn connection(
    services: Arc<Services>,
    stream: tokio::net::TcpStream,
    failures: Failures,
) -> Result<()> {
    let mut stream = stream;
    let mut header = [0u8; 4096];
    let size = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let count = stream.peek(&mut header).await?;
            if count == 0 || header[..count].contains(&b'\n') {
                return Ok::<_, std::io::Error>(count);
            }
            if count == header.len() {
                return Err(std::io::Error::other("HTTP 请求行过长"));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .map_err(|_| Error::InvalidState("HTTP 请求超时".into()))??;
    if header[..size].starts_with(b"GET /health ") {
        use tokio::io::AsyncReadExt;
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                if request.len() >= 8192 {
                    return Err(std::io::Error::other("HTTP 请求头过长"));
                }
                request.push(stream.read_u8().await?);
            }
            Ok::<(), std::io::Error>(())
        })
        .await
        .map_err(|_| Error::InvalidState("健康检查请求超时".into()))??;
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await?;
        return Ok(());
    }
    let socket = tokio::time::timeout(
        Duration::from_secs(5),
        tokio_tungstenite::accept_async_with_config(
            stream,
            Some(
                tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
                    .max_message_size(Some(crate::wire::MAX_FRAME_BYTES))
                    .max_frame_size(Some(crate::wire::MAX_FRAME_BYTES)),
            ),
        ),
    )
    .await
    .map_err(|_| Error::InvalidState("WebSocket 握手超时".into()))?
    .map_err(|e| Error::Other(e.into()))?;
    let (mut writer, mut reader) = socket.split();
    let mut conn = Conn::new(Origin::Remote);
    let mut pushes = services.router.subscribe();
    let first = tokio::time::timeout(Duration::from_secs(5), reader.next())
        .await
        .map_err(|_| Error::Unauthorized)?;
    let Some(Ok(Message::Text(frame))) = first else {
        return Err(Error::Unauthorized);
    };
    let hello: Incoming = serde_json::from_str(&frame)?;
    if hello.method != crate::api::methods::HELLO {
        return Err(Error::Unauthorized);
    }
    if let Some(outgoing) = handle_frame(&services, &mut conn, &frame).await {
        writer
            .send(Message::Text(serde_json::to_string(&outgoing)?.into()))
            .await
            .map_err(|e| Error::Other(e.into()))?;
    }
    if conn.identity.is_none() {
        failures
            .lock()
            .expect("认证限流锁损坏")
            .push_back(Instant::now());
        return Err(Error::Unauthorized);
    }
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
          Err(RecvError::Lagged(_))=>{crate::api::dispatch::replay_subscriptions(&services,&mut conn)?;None},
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
