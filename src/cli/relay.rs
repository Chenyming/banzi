//! `banzi mcp`:MCP 转接程序(方案 4.2)。**只给做不到内带投递的引擎用**
//! (`engine::Capabilities::banzi_tools == Relay`):由 agent 进程按 MCP 配置启动,每个会话一个。
//! 它只承载“agent 调 banzi 的工具”;权限请求、提问、取消等控制不经过这里(R-ENG-9)。
//!
//! 只转发,不解析:stdin 的每一帧包成 `mcp/message` 发给 daemon,daemon 的应答帧原样写回
//! stdout。工具的逻辑都在 daemon 的 `tools::ToolService` 里。
//!
//! 与 daemon 断开时退出,agent 表现为工具调用失败。已发送调用的效果可能未知,
//! 不自动重连或重放;恢复后由我核对结果并明确恢复会话(方案第 9 节)。

use super::client::Client;
use crate::api::methods;
use crate::api::types::McpIdentity;
use crate::error::Result;
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio::io::{AsyncWriteExt as _, BufReader};

#[derive(Debug, Clone, clap::Args)]
pub struct McpArgs {
    /// banzi 会话 ID。
    #[arg(long)]
    pub session: String,
    /// 该会话的凭据(系统签发,只用于区分会话)。
    #[arg(long)]
    pub token: String,
    /// daemon 的本机 socket。
    #[arg(long)]
    pub socket: PathBuf,
}

pub async fn run(args: McpArgs) -> Result<()> {
    let mut client = Client::connect(
        &args.socket,
        "banzi-mcp",
        Some(McpIdentity {
            session: args.session.as_str().into(),
            token: args.token,
        }),
    )
    .await?;

    let mut stdin = crate::wire::Lines::new(BufReader::new(tokio::io::stdin()));
    let mut stdout = tokio::io::stdout();
    let mut next_id = 1_000u64;
    let mut pending = std::collections::HashMap::new();
    loop {
        tokio::select! {
            line = stdin.next_line() => {
                let Some(line) = line? else { return Ok(()) };
                let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
                next_id += 1;
                if let Some(id)=message.get("id"){pending.insert(next_id,id.clone());}
                client.send(&json!({
                    "jsonrpc": "2.0",
                    "id": next_id,
                    "method": methods::MCP_MESSAGE,
                    "params": { "message": message },
                })).await?;
            }
            frame = client.next_frame() => {
                // daemon 的应答:result.message 是要交还给 agent 的 MCP 帧(通知没有应答,为 null)。
                let frame = frame?;
                let original = frame["id"].as_u64().and_then(|id|pending.remove(&id));
                let message = if let (Some(error),Some(id)) = (frame.get("error"),original) { json!({"jsonrpc":"2.0","id":id,"error":error}) }
                    else { frame.pointer("/result/message").cloned().unwrap_or(Value::Null) };
                if message.is_null() { continue; }
                let mut bytes = serde_json::to_vec(&message)?;
                bytes.push(b'\n');
                stdout.write_all(&bytes).await?;
                stdout.flush().await?;
            }
        }
    }
}
