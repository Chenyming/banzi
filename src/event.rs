//! 统一事件模型(方案 2.1;R-ENG-1、R-API-3)。
//!
//! 这是 banzi 内部唯一的事件词汇,三处共用:
//! - 引擎适配器把各引擎原生的输出(Claude Code 的 stream-json 和控制消息、Codex app-server 的
//!   通知和请求,以及以后的 pi、opencode、自研 agent)翻译成 [`EngineEvent`];
//! - 会话路由把其中的 [`SessionUpdate`] 包成 [`SessionEvent`] 存快照、推给客户端(到客户端零翻译);
//! - `banzi acp` 把 [`SessionEvent::update`] 原样转成 ACP `session/update`。
//!
//! 内容层复用 `agent-client-protocol-schema` 的类型(只用数据结构,不用它的 RPC);
//! 结构层(项目组、任务、分派、待处理项)是 banzi 自己的类型,见 `api::types`。

use crate::ids::{AssignmentId, SessionId};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::sync::oneshot;

pub use acp::{SessionUpdate, StopReason};
/// ACP v1 的类型,统一从这里引用,升级 schema 版本时只改 Cargo.toml。
pub use agent_client_protocol_schema::v1 as acp;

/// 消息的发送方(R-AUTH-7)。对用户消息必填;ACP 投影时放进 `_meta`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// 我(任一客户端)。
    Me,
    /// superagent 经编排工具发给成员的消息。
    Superagent,
    /// 系统:唤醒、恢复说明、协作时对我的操作的告知。
    System,
    /// agent 自己的输出。
    Agent,
}

/// 会话流事件:banzi 协议 `sessions/event` 通知的载荷,也是快照条目的存储格式(方案 11.2)。
///
/// ```json
/// {"session":"s_42","seq":1187,"ts":"2026-11-12T10:02:03.123Z","source":"superagent",
///  "assignment":"a_7","update":{"sessionUpdate":"tool_call","toolCallId":"…"}}
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionEvent {
    pub session: SessionId,
    /// 会话内单调递增,同时是 `session:<id>` 资源的订阅游标。
    pub seq: u64,
    pub ts: DateTime<Utc>,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment: Option<AssignmentId>,
    pub update: SessionUpdate,
}

/// 发给引擎的一条 prompt。
#[derive(Debug, Clone)]
pub struct Prompt {
    pub source: Source,
    pub content: Vec<acp::ContentBlock>,
}

impl Prompt {
    pub fn text(source: Source, text: impl Into<String>) -> Self {
        Self {
            source,
            content: vec![acp::ContentBlock::from(text.into())],
        }
    }
}

/// 适配器向上游报告的事件。编排、记录、客户端代码只看到这个类型。
// `Update` 占绝大多数,装箱只会给热路径多一次分配。
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum EngineEvent {
    /// 消息块、思考块、工具调用及更新(含 diff、终端输出)、计划、用量、模式变化。
    Update(SessionUpdate),
    /// 权限请求。所有引擎都从适配器自己的通道到达(Claude Code:stdout 上的
    /// `can_use_tool` 控制请求;Codex:app-server 的审批请求),不经 MCP。
    Permission(PermissionRequest),
    /// 提问(AskUserQuestion / elicitation)。同样从适配器的通道到达。
    Question(QuestionRequest),
    /// agent 调用 banzi 提供的工具(编排、上报、命令工具),适配器内带投递时从这里上来;
    /// 做不到内带的引擎走 `banzi mcp` 转接,两条路在 `tools::ToolService` 汇合。
    ToolCall(ToolCallRequest),
    /// 一轮结束。
    TurnEnded {
        stop_reason: StopReason,
        /// 这一轮的费用(美元),引擎不报时为 None(R-LIM-5)。
        cost_usd: Option<f64>,
        /// 这一轮因为引擎自身的故障(接口报错、限流…)没有正常完成时的原因;
        /// 此时 `stop_reason` 没有意义。会话仍然可用,进程退出另有 [`EngineEvent::Exited`]。
        error: Option<String>,
    },
    /// 引擎自己的会话 ID 已知或变化(resume 用),由 host 存进 `sessions.engine_session_id`。
    EngineSessionId(String),
    /// 原始消息,适配器原生格式,原样写进 NDJSON(R-REC-2)。
    Raw { dir: RawDir, message: String },
    /// 进程退出。`code` 为 None 表示被信号结束。
    Exited { code: Option<i32> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RawDir {
    /// banzi → 引擎。
    Out,
    /// 引擎 → banzi。
    In,
}

/// 权限请求,带完整的工具输入(R-ENG-6),供默认策略匹配登记命令和越界路径。
///
/// 各引擎的工具名和输入格式都不一样(`Bash` / `shell` / `bash`…),所以由适配器归一成
/// [`ToolAction`];策略只看 `action`,`tool_name` 和 `input` 原样留着给我看、写进记录。
///
/// 回答走 `responder`:适配器在自己的读循环里等这个 oneshot,拿到决定后按引擎的格式写回
/// (Claude Code 写 `control_response`,Codex 回应审批请求),上游不用区分引擎。
/// 不发权限请求的引擎(`Capabilities::permission_requests == false`)不会产生这个事件。
#[derive(Debug)]
pub struct PermissionRequest {
    /// 归一后的动作,授权策略按它判定(`orchestrator::policy`)。
    pub action: ToolAction,
    /// 引擎的工具名,如 `Bash`、`Edit`。只用于展示和记录,上游不要按它分支。
    pub tool_name: String,
    /// 完整工具输入:命令全文、文件路径等。
    pub input: serde_json::Value,
    /// 对应会话流里的哪个工具调用(用于在会话流中插入引用事件)。
    pub tool_call_id: Option<String>,
    pub responder: oneshot::Sender<PermissionDecision>,
}

/// 引擎工具调用归一后的动作。适配器负责从各引擎的工具名和输入里取出命令全文和路径;
/// 认不出来的一律 `Other`(策略对 `Other` 默认交给我)。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolAction {
    Read {
        paths: Vec<PathBuf>,
    },
    /// grep、glob、列目录。
    Search,
    /// 新建、修改、删除、移动文件。
    Edit {
        paths: Vec<PathBuf>,
    },
    /// 执行命令,带命令全文。
    Execute {
        command: String,
    },
    /// 网络读取。
    Fetch,
    /// 调 banzi 自己的工具(有的引擎对外部工具也发权限请求):总是放行,由编排逻辑约束。
    BanziTool,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "lowercase")]
pub enum PermissionDecision {
    Allow {
        /// 修改后的工具输入;None 表示按原样执行。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        updated_input: Option<serde_json::Value>,
    },
    Deny {
        /// 给 agent 的说明。
        message: String,
    },
}

/// agent 对 banzi 工具的一次调用(适配器内带投递)。工具表来自 `engine::SessionSpec::banzi_tools`。
///
/// 和权限请求不同,它不会长时间挂起:编排工具和命令工具都是“立即返回,结果稍后以系统消息送回”。
#[derive(Debug)]
pub struct ToolCallRequest {
    /// banzi 的工具名,不带引擎加的前缀(适配器负责去掉 `mcp__banzi__` 之类的前缀)。
    pub name: String,
    pub arguments: serde_json::Value,
    pub responder: oneshot::Sender<ToolCallResult>,
}

/// 工具结果:一段给模型看的文字(通常是 JSON)。出错时 `is_error` 为真,文字是原因,
/// 这样 agent 看到的是可读的说明而不是断开的连接。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallResult {
    pub text: String,
    pub is_error: bool,
}

impl ToolCallResult {
    pub fn ok(value: &serde_json::Value) -> Self {
        let text = match value {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Null => "ok".to_owned(),
            other => other.to_string(),
        };
        Self {
            text,
            is_error: false,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            text: message.into(),
            is_error: true,
        }
    }
}

/// 成员的提问。默认交给 superagent 回答(R-AUTH-3)。
#[derive(Debug)]
pub struct QuestionRequest {
    pub question: String,
    /// 可选项;为空表示自由回答。
    pub options: Vec<String>,
    pub responder: oneshot::Sender<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 线上格式与方案 11.2 的示例一致:外层是 banzi 字段,`update` 是 ACP 的 `SessionUpdate`。
    #[test]
    fn session_event_wire_format() {
        let event = SessionEvent {
            session: SessionId::from_seq(42),
            seq: 1187,
            ts: DateTime::parse_from_rfc3339("2026-11-12T10:02:03.123Z")
                .unwrap()
                .to_utc(),
            source: Source::Me,
            assignment: None,
            update: SessionUpdate::UserMessageChunk(acp::ContentChunk::new("改名同步".into())),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["session"], "s_42");
        assert_eq!(json["source"], "me");
        assert_eq!(json["update"]["sessionUpdate"], "user_message_chunk");
        assert_eq!(json["update"]["content"]["text"], "改名同步");
        assert!(json.get("assignment").is_none());
        let back: SessionEvent = serde_json::from_value(json).unwrap();
        assert_eq!(back.seq, 1187);
    }
}
