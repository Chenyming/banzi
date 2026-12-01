//! 本机 socket 上的 banzi 协议客户端。CLI、`banzi acp`、`banzi mcp` 共用。

use crate::api::types::{ClientInfo, HelloParams, HelloResult, McpIdentity};
use crate::api::{PROTOCOL_VERSION, methods};
use crate::error::{Error, Result, RpcError};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::path::Path;
use tokio::io::{AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

pub struct Client {
    lines: crate::wire::Lines<BufReader<OwnedReadHalf>>,
    writer: OwnedWriteHalf,
    next_id: u64,
    notifications: std::collections::VecDeque<Value>,
    pub server: HelloResult,
}

impl Client {
    /// 连接并握手。`mcp` 只有转接程序传。
    pub async fn connect(socket: &Path, name: &str, mcp: Option<McpIdentity>) -> Result<Self> {
        let stream = UnixStream::connect(socket).await.map_err(|error| {
            Error::Other(anyhow::anyhow!(
                "连不上 banzi daemon({}):{error}。先运行 `banzi serve`",
                socket.display()
            ))
        })?;
        let (reader, writer) = stream.into_split();
        let mut client = Self {
            lines: crate::wire::Lines::new(BufReader::new(reader)),
            writer,
            next_id: 1,
            notifications: Default::default(),
            server: HelloResult {
                server_id: String::new(),
                version: String::new(),
                protocol: 0,
                device: String::new(),
                capabilities: Vec::new(),
            },
        };
        client.server = client
            .call(
                methods::HELLO,
                &HelloParams {
                    protocol: PROTOCOL_VERSION,
                    client: ClientInfo {
                        name: name.to_owned(),
                        version: env!("CARGO_PKG_VERSION").to_owned(),
                    },
                    token: None,
                    mcp,
                },
            )
            .await?;
        Ok(client)
    }

    /// 发一个请求并等它的应答。期间收到的通知交给 `on_notification`(默认丢弃)。
    pub async fn call<P: Serialize, R: DeserializeOwned>(
        &mut self,
        method: &str,
        params: &P,
    ) -> Result<R> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        loop {
            let frame = self.read_wire().await?;
            if frame.get("id").and_then(Value::as_u64) != Some(id) {
                self.notifications.push_back(frame);
                continue;
            }
            if let Some(error) = frame.get("error") {
                let error: RpcError = serde_json::from_value(error.clone())?;
                return Err(Error::Other(anyhow::anyhow!("{}", error.message)));
            }
            let result = frame.get("result").cloned().unwrap_or(Value::Null);
            return Ok(serde_json::from_value(result)?);
        }
    }

    /// CLI 完整列表与 ACP 子会话发现共用同一套翻页规则。
    pub async fn list_all(&mut self, method: &str, mut params: Value) -> Result<Vec<Value>> {
        let limit = crate::api::types::DEFAULT_LIST_LIMIT;
        params["limit"] = json!(limit);
        let mut items = Vec::new();
        loop {
            let page: Vec<Value> = self.call(method, &params).await?;
            let full = page.len() == limit as usize;
            items.extend(page);
            if !full {
                return Ok(items);
            }
            let cursor = items
                .last()
                .and_then(|item| item["id"].as_str())
                .ok_or_else(|| Error::InvalidState("列表页缺少末项 ID".into()))?;
            params["before"] = json!(cursor);
        }
    }

    pub async fn send(&mut self, frame: &Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(frame)?;
        bytes.push(b'\n');
        self.writer.write_all(&bytes).await?;
        Ok(())
    }

    /// 读下一帧(应答或通知)。`status --watch`、桥接、转接程序直接用它。
    pub async fn next_frame(&mut self) -> Result<Value> {
        if let Some(frame) = self.notifications.pop_front() {
            return Ok(frame);
        }
        self.read_wire().await
    }
    async fn read_wire(&mut self) -> Result<Value> {
        match self.lines.next_line().await? {
            Some(line) => Ok(serde_json::from_str(&line)?),
            None => Err(Error::Other(anyhow::anyhow!(
                "与 banzi daemon 的连接已断开"
            ))),
        }
    }
}
