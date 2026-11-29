//! banzi 协议(方案 11.2;R-API-1…9):JSON-RPC 2.0,App 走 WebSocket,CLI / 桥接走本机 socket,
//! 方法完全相同。本模块只做**协议解析和分发**,不含业务判断:每个方法解出参数后调
//! `orchestrator` / `router` / `config` 的对应函数。
//!
//! - 会话流事件的内容层复用 ACP `SessionUpdate`(`event::SessionEvent`);
//!   结构层(项目组、任务树、待处理项、总览)是 banzi 自己的类型。
//! - banzi 自己的字段一律 snake_case;ACP 类型内部保持它原有的 camelCase,不改写。
//! - 握手校验协议版本,不匹配直接报错并返回双方版本;不做兼容(R-API-2)。
//! - **接口文档在 `docs/api/`,与本模块同步维护;任何线上格式的变化都要提升 [`PROTOCOL_VERSION`]。**
//!
//! 帧格式:本机 socket 上一行一个 JSON(NDJSON);WebSocket 上一个文本帧一个 JSON。

pub mod dispatch;
pub mod methods;
pub mod types;

use crate::error::RpcError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// banzi 协议版本。系统和 App 一起升级,握手时必须相等。
pub const PROTOCOL_VERSION: u32 = 6;

/// 收到的一帧:请求(有 id)或通知(无 id)。
#[derive(Debug, Clone, Deserialize)]
pub struct Incoming {
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

/// 发出的一帧。
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum Outgoing {
    Response {
        jsonrpc: &'static str,
        id: Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<RpcError>,
    },
    Notification {
        jsonrpc: &'static str,
        method: &'static str,
        params: Value,
    },
}

impl Outgoing {
    pub fn result(id: Value, result: Value) -> Self {
        Outgoing::Response {
            jsonrpc: "2.0",
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn error(id: Value, error: &crate::Error) -> Self {
        Outgoing::Response {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(error.to_rpc()),
        }
    }

    pub fn notification(method: &'static str, params: Value) -> Self {
        Outgoing::Notification {
            jsonrpc: "2.0",
            method,
            params,
        }
    }
}

mod files;

pub mod client;
