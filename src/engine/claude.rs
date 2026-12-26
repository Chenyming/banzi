//! Claude Code 适配器:官方 headless 模式(R-ENG-2;方案 2.1)。
//!
//! ```text
//! claude -p --input-format stream-json --output-format stream-json --verbose
//!        --append-system-prompt … --allowedTools … --disallowedTools … --add-dir …
//!        --mcp-config <json> --model … --effort … --max-turns … --permission-mode …
//!        --permission-prompt-tool stdio [--resume <id> [--fork-session]]
//! 环境变量:CLAUDE_CONFIG_DIR=<成员运行目录>
//! ```
//!
//! # 一条通道:stdin / stdout
//!
//! 对 Claude Code 的控制全部走这对管道(R-ENG-9),不经 MCP 转发。除了普通的 stream-json
//! 消息(user / assistant / result…),管道上还有**控制消息**,这是 Agent SDK 自己用的那套:
//!
//! | 方向 | 消息 | 用途 | 对应 |
//! |---|---|---|---|
//! | banzi → claude | `control_request` `initialize` | 握手:登记内带的 MCP 服务、hooks | `start` |
//! | banzi → claude | `control_request` `interrupt` | 取消当前一轮 | `EngineSession::cancel` |
//! | banzi → claude | `control_request` `set_model` | 换模型 | `EngineSession::set_model` |
//! | banzi → claude | `control_request` `set_permission_mode` | 换权限模式 | `EngineSession::set_mode` |
//! | banzi → claude | 待实测(`apply_flag_settings` 或 `set_max_thinking_tokens`) | 换思考深度 | `EngineSession::set_thinking` |
//! | claude → banzi | `control_request` `can_use_tool` | 权限请求(带 `tool_name`、`input`、`tool_use_id`、`permission_suggestions`、`blocked_path`) | `EngineEvent::Permission` |
//! | claude → banzi | `control_request` `can_use_tool`,工具为 AskUserQuestion | 提问 | `EngineEvent::Question` |
//! | claude → banzi | `control_request` `mcp_message` | 内带 MCP 服务的一帧(banzi 工具的列出和调用) | `mcp_frame` → `EngineEvent::ToolCall` |
//! | 双向 | `control_response` | 对上面各请求的应答,按 `request_id` 对应 | — |
//!
//! `--permission-prompt-tool stdio` 让权限请求走控制消息;banzi 工具登记为 `type: "sdk"` 的
//! MCP 服务,帧走 `mcp_message`,所以**不启动任何转接进程**,调用方身份就是这个进程本身。
//!
//! 这些名字在 claude 2.1.309 的可执行文件里核对过存在,但控制消息没有作为线上格式单独成文
//! (成文的是 SDK 的 `canUseTool` 和自定义工具),所以:
//!
//! **开工前先做实测(方案第 13 节),结论回填到那张表。** 与本文件直接相关的项:
//! 1. 控制消息的实际格式:`initialize` 的字段、`can_use_tool` 的请求和应答(允许 / 拒绝 /
//!    修改后输入)、`interrupt`、`set_model`、`set_permission_mode` —— 首要项。
//!    走不通时的退路是 Node 边车调 Agent SDK(R-ENG-8),边车对 banzi 说的就是本模块的
//!    `SessionSpec` / `EngineEvent`,上游不变。
//! 2. 内带 MCP 服务:`--mcp-config` 里 `type: "sdk"` 的写法、`initialize` 里怎么登记、
//!    `mcp_message` 的应答格式、工具表变化后 `notifications/tools/list_changed` 是否生效。
//!    走不通时把 [`Capabilities::banzi_tools`] 改成 `Relay`,其余不变。
//! 3. stdin 上多轮 user 消息的格式;AskUserQuestion 的答案怎么带回(`updatedInput`?)。
//! 4. `--disallowedTools` 对 Bash、Edit、Write、Task 是否生效(superagent 用)。
//! 5. `--add-dir` 的读写语义;`--resume` 在进程被结束后能否接着工作;用量和费用的位置;
//!    TodoWrite → `EventPayload::PlanUpdated`;管道断开后进程是否退出。
//!
//! 翻译规则(一行输出 → `EngineEvent`)写成纯函数 `translate(line) -> Vec<EngineEvent>`,
//! 用录制的真实输出做契约测试(`tests/fixtures/claude/<版本>/*.ndjson`),升级引擎前跑一遍。

use super::{
    ActionKind, Capabilities, EngineAdapter, EngineHealth, EngineSession, HomeSpec,
    MCP_SERVER_NAME, SessionSpec, ToolDelivery,
};
use crate::config::{AdapterKind, EngineConfig};
use crate::error::{Result, nyi};
use crate::event::{EngineEvent, PermissionDecision};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::sync::mpsc;

/// `--permission-prompt-tool` 的取值:权限请求走 stdout 上的控制消息,而不是某个 MCP 工具。
const PERMISSION_VIA_CONTROL: &str = "stdio";

pub(super) struct ClaudeHeadless {
    command: String,
    /// 配置里固定的版本(如 `2.1.x`),自检时比对。
    #[allow(dead_code)]
    version: Option<String>,
}

impl ClaudeHeadless {
    pub(super) fn new(config: &EngineConfig) -> Self {
        Self {
            command: config.command.clone().unwrap_or_else(|| "claude".into()),
            version: config.version.clone(),
        }
    }
}

/// `SessionSpec` → 命令行参数。纯函数,便于测试;参数名以实测结论为准。
pub(super) fn build_args(spec: &SessionSpec) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--permission-prompt-tool",
        PERMISSION_VIA_CONTROL,
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect();

    let mut push = |flag: &str, value: String| {
        args.push(flag.to_string());
        args.push(value);
    };
    if let Some(prompt) = &spec.system_prompt {
        push("--append-system-prompt", prompt.clone());
    }
    if !spec.allow_tools.is_empty() {
        push("--allowedTools", spec.allow_tools.join(","));
    }
    // 合并角色禁用的工具和按位置禁用的动作。
    let mut deny_tools = spec.deny_tools.clone();
    for tool in spec
        .deny_actions
        .iter()
        .flat_map(|action| tools_for_action(*action))
    {
        if !deny_tools.iter().any(|denied| denied == tool) {
            deny_tools.push((*tool).to_owned());
        }
    }
    if !deny_tools.is_empty() {
        push("--disallowedTools", deny_tools.join(","));
    }
    for dir in &spec.add_dirs {
        // TODO(1): `--add-dir` 不区分只读 / 可写(待实测);只读约束靠成员运行目录 settings 里的权限规则。
        push("--add-dir", dir.path.display().to_string());
    }
    let stdio_server = |server: &super::McpServerSpec| json!({ "command": server.command, "args": server.args, "env": server.env });
    let mut servers: serde_json::Map<String, Value> = spec
        .mcp_servers
        .iter()
        .map(|(name, server)| (name.clone(), stdio_server(server)))
        .collect();
    // 原生技能由 prepare_home 链接进运行目录。
    // banzi 工具:默认内带(帧走控制消息);只有实测走不通改用转接时 `relay` 才有值。
    servers.insert(
        MCP_SERVER_NAME.to_owned(),
        match &spec.banzi_tools.relay {
            None => json!({ "type": "sdk", "name": MCP_SERVER_NAME }),
            Some(relay) => stdio_server(relay),
        },
    );
    push("--mcp-config", json!({ "mcpServers": servers }).to_string());
    if let Some(model) = &spec.model {
        push("--model", model.clone());
    }
    if let Some(thinking) = &spec.thinking {
        push("--effort", thinking.clone());
    }
    // TODO(1): `spec.options` 里认识哪些键(实测后定,例如思考内容的显示方式);
    // 不认识的键在自检时报出来,不要悄悄忽略。
    if let Some(max_turns) = spec.max_turns {
        push("--max-turns", max_turns.to_string());
    }
    if let Some(mode) = &spec.permission_mode {
        push("--permission-mode", mode.clone());
    }
    if let Some(resume) = &spec.resume {
        push("--resume", resume.engine_session_id.clone());
        if resume.fork {
            args.push("--fork-session".to_string());
        }
    }
    args
}

/// 动作 → Claude Code 的工具名(`SessionSpec::deny_actions` 用)。实测时核对工具名单是否完整。
fn tools_for_action(action: ActionKind) -> &'static [&'static str] {
    match action {
        ActionKind::Read => &["Read", "Grep", "Glob", "WebFetch", "WebSearch"],
        ActionKind::Edit => &["Edit", "Write", "NotebookEdit"],
        ActionKind::Execute => &["Bash"],
        ActionKind::Delegate => &["Task"],
    }
}

/// 权限决定 → 写回 stdin 的 `control_response`。纯函数;字段以实测为准(上面第 1 项)。
/// 允许时必须带工具输入:没有修改就把原输入带回去。
#[allow(dead_code)] // 读循环实现后使用
pub(super) fn permission_response(
    request_id: &str,
    original_input: &Value,
    decision: PermissionDecision,
) -> Value {
    let response = match decision {
        PermissionDecision::Allow { updated_input } => json!({
            "behavior": "allow",
            "updatedInput": updated_input.unwrap_or_else(|| original_input.clone()),
        }),
        PermissionDecision::Deny { message } => json!({ "behavior": "deny", "message": message }),
    };
    json!({
        "type": "control_response",
        "response": { "subtype": "success", "request_id": request_id, "response": response },
    })
}

#[async_trait]
impl EngineAdapter for ClaudeHeadless {
    fn kind(&self) -> AdapterKind {
        AdapterKind::ClaudeHeadless
    }

    async fn capabilities(&self) -> Result<Capabilities> {
        // 预留能力仅供适配器开发，未通过自检前不向角色预览作静态声明。
        Ok(Capabilities {
            permission_requests: true,
            questions: true,
            cancel: true,
            set_model: true,
            set_mode: true,
            set_thinking: false,
            resume: true,
            fork: true,
            external_mcp: true,
            native_skills: true,
            banzi_tools: ToolDelivery::InBand,
            live_tool_update: true,
            reports_cost: true,
            list_models: false,
        })
    }

    async fn self_check(&self) -> EngineHealth {
        // TODO(1): 运行 `<command> --version` 比对固定版本;试跑一次带全部关键参数的
        // 空会话,确认参数被接受(R-ENG-5)。
        EngineHealth {
            ok: false,
            version: None,
            problems: vec![format!("{}:适配器尚未实现(阶段 1)", self.command)],
        }
    }

    fn prepare_home(&self, _spec: &HomeSpec) -> Result<()> {
        // TODO(1): 生成 settings.json(权限规则、hooks)、凭据符号链接、关闭原生记忆、
        // 原生技能目录只放 `skill_dirs` 的链接(方案 6.1、6.3;实测项:多进程共享刷新令牌)。
        nyi("1", "R-ENG-2 Claude Code 成员运行目录生成")
    }

    async fn start(
        &self,
        spec: SessionSpec,
        _events: mpsc::UnboundedSender<EngineEvent>,
    ) -> Result<Box<dyn EngineSession>> {
        let _args = build_args(&spec);
        // TODO(1):
        // 1. tokio::process::Command:cwd、env(含 CLAUDE_CONFIG_DIR=spec.home)、stdin/stdout 管道、
        //    stderr 重定向到 spec.stderr_log;Linux 上 pre_exec 设 PR_SET_PDEATHSIG。
        // 2. 写 `initialize` 控制请求(登记内带的 banzi MCP 服务),等它的应答。
        // 3. 读任务:逐行读 stdout → Raw{In},然后分三类:
        //    - 普通消息 → translate() → events;
        //    - `control_request`:`can_use_tool` → Permission / Question 事件,另起任务等
        //      responder,拿到决定后用 permission_response() 写回(读循环不能被它挂住);
        //      `mcp_message` → mcp_frame::handle(帧, 当前工具表):Reply 直接写回,
        //      Call → ToolCall 事件,等 responder 后用 mcp_frame::call_reply 写回;
        //    - `control_response`:按 request_id 唤醒在等的 cancel / set_model / set_mode。
        //    EOF 后发 Exited;没回答完的权限请求随 responder 被丢弃而结束。
        // 4. 返回的会话对象持有 stdin(读任务也要写,所以包一层 Arc<Mutex<…>> 或用写队列):
        //    prompt 写 user 消息,cancel / set_model / set_mode 写控制请求,都发 Raw{Out}。
        //    set_tools 换掉工具表并经 mcp_message 发 mcp_frame::list_changed()。
        // 5. 从 init 事件里取会话 ID,发 EngineSessionId。
        nyi("1", "R-ENG-2 Claude Code headless 适配器")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_adapter_does_not_advertise_unverified_preview_capabilities() {
        let engine = ClaudeHeadless {
            command: "claude".into(),
            version: None,
        };
        assert!(engine.declared_capabilities().is_none());
    }
    use crate::engine::Resume;

    /// 取出 `--mcp-config` 的值并解析(不依赖 JSON 键的顺序)。
    fn mcp_config(spec: &SessionSpec) -> Value {
        let args = build_args(spec);
        let index = args.iter().position(|arg| arg == "--mcp-config").unwrap();
        serde_json::from_str(&args[index + 1]).unwrap()
    }

    #[test]
    fn args_cover_the_design_table() {
        let spec = SessionSpec {
            // superagent 位置:系统按位置禁写、禁执行、禁起子 agent。
            deny_actions: vec![ActionKind::Edit, ActionKind::Execute, ActionKind::Delegate],
            deny_tools: vec!["WebSearch".into()],
            model: Some("haiku".into()),
            thinking: Some("high".into()),
            max_turns: Some(50),
            resume: Some(Resume {
                engine_session_id: "abc".into(),
                fork: false,
            }),
            ..Default::default()
        };
        // banzi 工具内带,不启动转接进程。
        assert_eq!(
            mcp_config(&spec)["mcpServers"]["banzi"],
            json!({ "type": "sdk", "name": "banzi" })
        );
        let args = build_args(&spec).join(" ");
        assert!(args.contains("--permission-prompt-tool stdio"));
        assert!(args.contains("--disallowedTools WebSearch,Edit,Write,NotebookEdit,Bash,Task"));
        assert!(args.contains("--effort high"));
        assert!(args.contains("--max-turns 50"));
        assert!(args.contains("--resume abc"));
        assert!(!args.contains("--fork-session"));
    }

    #[test]
    fn relay_is_used_only_when_given() {
        let mut spec = SessionSpec::default();
        spec.banzi_tools.relay = Some(crate::engine::McpServerSpec {
            command: "/usr/bin/banzi".into(),
            args: vec!["mcp".into()],
            env: Default::default(),
        });
        let banzi = &mcp_config(&spec)["mcpServers"]["banzi"];
        assert_eq!(banzi["command"], "/usr/bin/banzi");
        assert!(banzi.get("type").is_none());
    }

    #[test]
    fn allow_echoes_the_original_input_unless_modified() {
        let input = json!({ "command": "cargo test" });
        let allow = permission_response(
            "req_1",
            &input,
            PermissionDecision::Allow {
                updated_input: None,
            },
        );
        assert_eq!(allow["type"], "control_response");
        assert_eq!(allow["response"]["request_id"], "req_1");
        assert_eq!(allow["response"]["response"]["behavior"], "allow");
        assert_eq!(allow["response"]["response"]["updatedInput"], input);

        let deny = permission_response(
            "req_2",
            &input,
            PermissionDecision::Deny {
                message: "未登记的命令".into(),
            },
        );
        assert_eq!(deny["response"]["response"]["behavior"], "deny");
        assert_eq!(deny["response"]["response"]["message"], "未登记的命令");
    }
}
