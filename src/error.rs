//! 全系统共用的错误类型。每个变体对应一个 banzi 协议的 JSON-RPC 错误码,
//! MCP 工具调用失败时也用同一段文字返回给 agent,所以消息要写成 agent 和我都能看懂的话。

use serde::{Deserialize, Serialize};

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// 骨架占位:功能属于某个阶段、尚未实现。填充完成后不应再有调用点。
    #[error("尚未实现({phase}):{what}")]
    NotImplemented {
        phase: &'static str,
        what: &'static str,
    },

    #[error("协议版本不匹配:客户端 {client},服务端 {server}")]
    VersionMismatch { client: u32, server: u32 },
    #[error("未认证或设备令牌无效")]
    Unauthorized,
    #[error("未知方法:{0}")]
    MethodNotFound(String),
    #[error("参数无效:{0}")]
    InvalidParams(String),
    #[error("找不到:{0}")]
    NotFound(String),

    /// 状态机不允许的操作,例如计划未批准时 assign(R-TASK-2)、有未终态分派时 finish(R-TASK-6)。
    #[error("当前状态不允许:{0}")]
    InvalidState(String),
    #[error("角色仍在使用，请先处理阻塞项：{}", .0.join("、"))]
    RoleBlockers(Vec<String>),
    #[error("{0}")]
    FreshSessionRequired(String),
    #[error("{message}")]
    Conflict {
        reason: &'static str,
        message: String,
    },
    #[error("记忆条目超过 256 KiB，请在来源拆分后读取")]
    EntryTooLarge,
    /// 调用方无权做这件事,例如任务现在由我驱动时 superagent 调用编排工具(R-TASK-14)、成员调用编排工具(R-LIM-6)。
    #[error("不允许:{0}")]
    Denied(String),
    /// 限额超出(R-LIM-*)。
    #[error("超出限额:{0}")]
    LimitExceeded(String),
    /// 熔断中(R-BRK-*)。
    #[error("暂时不可用(熔断中):{0}")]
    BreakerOpen(String),
    /// 配置错误;出错的项目组标红,不影响其他项目组(R-TEAM-4)。
    #[error("配置错误:{0}")]
    Config(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl Error {
    pub fn conflict(reason: &'static str, message: impl Into<String>) -> Self {
        Self::Conflict {
            reason,
            message: message.into(),
        }
    }

    pub fn unavailable() -> Self {
        Self::NotFound("记忆不可用".into())
    }

    /// JSON-RPC 错误码。-327xx 为 JSON-RPC 保留段,-320xx 为 banzi 自己的业务错误。
    /// 这张表是接口文档(docs/api/)的一部分,改动要同步提升协议版本。
    pub fn code(&self) -> i32 {
        match self {
            Error::MethodNotFound(_) => -32601,
            Error::InvalidParams(_) | Error::Json(_) => -32602,
            Error::Io(_) | Error::Sqlite(_) | Error::Other(_) => -32603,
            Error::VersionMismatch { .. } => -32001,
            Error::Unauthorized => -32002,
            Error::NotFound(_) => -32003,
            Error::InvalidState(_)
            | Error::RoleBlockers(_)
            | Error::Conflict { .. }
            | Error::FreshSessionRequired(_) => -32004,
            Error::Denied(_) => -32005,
            Error::EntryTooLarge | Error::LimitExceeded(_) => -32006,
            Error::BreakerOpen(_) => -32007,
            Error::Config(_) => -32008,
            Error::NotImplemented { .. } => -32099,
        }
    }

    pub fn to_rpc(&self) -> RpcError {
        let data = match self {
            Error::RoleBlockers(blockers) => Some(serde_json::json!({"blockers":blockers})),
            Error::Conflict { reason, .. } => Some(serde_json::json!({"reason":reason})),
            Error::EntryTooLarge => Some(serde_json::json!({"reason":"too_large"})),
            Error::FreshSessionRequired(_) => Some(serde_json::json!({"fresh_required":true})),
            Error::VersionMismatch { client, server } => {
                Some(serde_json::json!({ "client": client, "server": server }))
            }
            _ => None,
        };
        RpcError {
            code: self.code(),
            message: self.to_string(),
            data,
        }
    }
}

/// JSON-RPC 2.0 的 error 对象。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

/// 骨架占位的统一写法:`return nyi("2a", "R-WS-5 合并");`。
/// `grep -rn 'nyi("' src/` 就是待填充清单,第一个参数是阶段(1 / 2a / 2b / 3 / 后)。
pub fn nyi<T>(phase: &'static str, what: &'static str) -> Result<T> {
    Err(Error::NotImplemented { phase, what })
}
