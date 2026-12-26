//! `banzi acp`:ACP 投影(方案 11.3;R-API-8;需求设计 3.2;迁移来源:acp-mux `attach.rs`)。
//!
//! 编辑器一侧是标准 ACP v1 agent(stdio);内部用 banzi 协议连 daemon 的本机 socket
//! (`api::client`)。只投影会话子集;不针对任何特定编辑器设计。
//!
//! # 映射
//!
//! | ACP(编辑器 → 桥接) | banzi 协议 |
//! |---|---|
//! | `initialize` | `hello`;不声明需要 `fs/*`、`terminal/*` 客户端能力 |
//! | `session/new` | 无 `--task`:`--member` 给了成员则 `sessions/create`(直接对话);只给 `--team` 则 `tasks/create`(driver = collab),返回它的 superagent 会话。有 `--task`:`tasks/assign`(等于我做一次分派,R-TASK-15)。**都忽略编辑器传来的 cwd** |
//! | `session/load` | `sessions/get` + `sessions/history` 重放 + `subscribe session:<id>` |
//! | `session/list` | `sessions/list`,限定在桥接参数的范围内(项目组 / 任务 / 成员) |
//! | `session/prompt` | `sessions/prompt`;等到 `sessions/turn_state` 变为 idle 后返回 `stopReason` |
//! | `session/cancel` | `sessions/cancel` |
//! | `session/set_mode` | `sessions/set_mode` |
//!
//! | banzi 协议(daemon → 桥接) | ACP |
//! |---|---|
//! | `sessions/event` | `session/update` 投影为编辑器事件,`source`、`assignment` 放进 `_meta` |
//! | `attention/added`(本会话的权限请求) | `session/request_permission`;编辑器的选择 → `attention/answer` |
//! | `attention/added`(本会话的提问) | 支持表单时发 elicitation，否则用下一条文本回答 |
//! | `attention/resolved`(别的端先处理了) | 丢弃本地待答映射;编辑器没有通用的撤销弹窗方法 |
//! | 任务的分派变化(`tasks/updated`) | 支持 subagents 的编辑器接收成员会话关联、消息与轮次状态 |
//!
//! ACP 不投影看板、编排操作、工作树提交、成果发布、接管和记忆。成员会话标题带成员名前缀。
//!
//! # 其他
//!
//! - 握手时校验 banzi 协议版本,不匹配直接向编辑器报错。
//! - daemon 没运行时报错退出,不代为启动(启动和托管方式由用户选择)。
//! - 断线后 60 秒内重连并用持久事件游标续传;超时才退出并报错(R-REC0-7)。
//! - 编辑器协议类型只在本模块使用。
//! - ACP v2:用到的编辑器只支持 v2 时在本模块做,daemon 不变。

use crate::api::client::Client;
use crate::api::methods as m;
use crate::error::{Error, Result};
use crate::event::{
    Attachment, AttachmentKind, EventPayload, PlanStatus, PromptBlock, SessionEvent, ToolKind,
    ToolStatus,
};
use crate::paths::Dirs;
use agent_client_protocol_schema::v1 as acp;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use tokio::io::{AsyncWriteExt, BufReader};

#[derive(Debug, Clone, clap::Args)]
pub struct AcpArgs {
    #[arg(long)]
    pub team: String,
    #[arg(long)]
    pub member: Option<String>,
    #[arg(long, requires = "member")]
    pub task: Option<String>,
}

struct PendingPrompt {
    id: Value,
    meta: serde_json::Map<String, Value>,
}

impl PendingPrompt {
    fn finish(self, stop: &str) -> Value {
        let mut result = json!({"stopReason":stop});
        if !self.meta.is_empty() {
            result["_meta"] = Value::Object(self.meta);
        }
        response(self.id, result)
    }
}

struct Bridge {
    client: Client,
    args: AcpArgs,
    attached: HashSet<String>,
    prompts: HashMap<String, PendingPrompt>,
    permissions: HashMap<String, String>,
    questions: HashMap<String, String>,
    cursors: HashMap<String, u64>,
    next: u64,
    subagents: bool,
    form_questions: bool,
    // 任务 → 已加载的驱动会话，成员会话 → 其 ACP 父会话。
    parents: HashMap<String, String>,
    children: HashMap<String, String>,
    elicitations: HashMap<String, String>,
    initialized: bool,
}
async fn emit(frame: Value) -> Result<()> {
    let mut stdout = tokio::io::stdout();
    let mut bytes = serde_json::to_vec(&frame)?;
    bytes.push(b'\n');
    stdout.write_all(&bytes).await?;
    stdout.flush().await?;
    Ok(())
}
fn response(id: Value, result: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
fn failure(id: Value, error: &Error) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":error.code(),"message":error.to_string()}})
}
impl Bridge {
    async fn call(&mut self, method: &str, p: Value) -> Result<Value> {
        self.client.call(method, &p).await
    }
    async fn check_session(&mut self, session: &str) -> Result<Value> {
        let info = self
            .call(m::SESSIONS_GET, json!({"session":session}))
            .await?;
        if info["team"] != self.args.team
            || self.args.task.as_ref().is_some_and(|t| info["task"] != *t)
            || self
                .args
                .member
                .as_ref()
                .is_some_and(|m| info["member"] != *m)
        {
            return Err(Error::Denied("会话不在此 ACP 桥接的范围内".into()));
        }
        Ok(info)
    }
    async fn attach(&mut self, session: &str, history: bool) -> Result<()> {
        let info = self.check_session(session).await?;
        self.attach_stream(session, history).await?;
        if self.subagents
            && self.args.member.is_none()
            && info["role"] == "superagent"
            && let Some(task) = info["task"].as_str()
        {
            self.parents.insert(task.into(), session.into());
            let sessions = self
                .client
                .list_all(m::SESSIONS_LIST, json!({"team":self.args.team,"task":task}))
                .await?;
            for child in sessions.iter().filter(|c| c["role"] == "member") {
                self.announce_child(session, child).await?;
            }
        }
        self.sync_attention().await
    }
    async fn announce_child(&mut self, parent: &str, info: &Value) -> Result<()> {
        let child = string(info, "id")?;
        let state = match info["turn"].as_str() {
            Some("running") => "running",
            Some("waiting_for_input") => "requires_action",
            _ => "idle",
        };
        let update = json!({"sessionUpdate":"subagent_update","sessionId":child,"title":info["title"],"description":info["member"],"state":{"state":state}});
        emit(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":parent,"update":update}})).await?;
        if self.children.insert(child.clone(), parent.into()).is_none() {
            self.attach_stream(&child, true).await?;
        }
        Ok(())
    }
    async fn attach_stream(&mut self, session: &str, history: bool) -> Result<()> {
        if history {
            let mut before = Value::Null;
            let mut pages = vec![];
            loop {
                let page = self
                    .call(
                        m::SESSIONS_HISTORY,
                        json!({"session":session,"before":before,"limit":500}),
                    )
                    .await?;
                if let Some(entries) = page["entries"].as_array() {
                    pages.push(entries.clone());
                }
                before = page["before"].clone();
                if before.is_null() {
                    break;
                }
            }
            for entries in pages.into_iter().rev() {
                for event in entries {
                    self.session_event(event).await?;
                }
            }
        }
        let cursor = self.cursors.get(session).copied().unwrap_or(0);
        self.call(
            m::SUBSCRIBE,
            json!({"resource":format!("session:{session}"),"cursor":cursor}),
        )
        .await?;
        self.attached.insert(session.into());
        Ok(())
    }
    async fn sync_attention(&mut self) -> Result<()> {
        let items = self.call(m::ATTENTION_LIST, json!({})).await?;
        let items = items
            .as_array()
            .ok_or_else(|| Error::InvalidState("待处理项列表格式无效".into()))?;
        let open: HashSet<_> = items.iter().filter_map(|p| p["id"].as_str()).collect();
        self.elicitations.retain(|_, id| open.contains(id.as_str()));
        self.permissions.retain(|_, id| open.contains(id.as_str()));
        self.questions.retain(|_, id| open.contains(id.as_str()));
        for item in items {
            self.notification(json!({"method":m::N_ATTENTION_ADDED,"params":item}))
                .await?;
        }
        Ok(())
    }
    async fn request(
        &mut self,
        method: &str,
        p: Value,
        id: Option<Value>,
    ) -> Result<Option<Value>> {
        if method != "initialize" && !self.initialized {
            return Err(Error::InvalidState("请先 initialize".into()));
        }
        if matches!(
            method,
            "session/cancel" | "session/set_mode" | "session/prompt"
        ) && p["sessionId"]
            .as_str()
            .is_some_and(|id| self.children.contains_key(id))
        {
            return Err(Error::Denied("该子会话仅供观察".into()));
        }
        match method {
            "initialize" => {
                if p["protocolVersion"].as_u64().is_none() {
                    return Err(Error::InvalidParams("缺少 protocolVersion".into()));
                }
                self.subagents = p
                    .pointer("/clientCapabilities/subagents")
                    .is_some_and(Value::is_object);
                self.form_questions = p
                    .pointer("/clientCapabilities/elicitation/form")
                    .is_some_and(Value::is_object);
                self.initialized = true;
                Ok(Some(
                    json!({"protocolVersion":1,"agentInfo":{"name":"banzi","version":env!("CARGO_PKG_VERSION")},"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true},"sessionCapabilities":{"list":{}}}}),
                ))
            }
            "authenticate" => Ok(Some(json!({}))),
            "session/new" => {
                let session = if let Some(member) = self.args.member.clone() {
                    if let Some(task) = self.args.task.clone() {
                        let tree = self.call(m::TASKS_GET, json!({"task":task})).await?;
                        let assigned=self.call(m::TASKS_ASSIGN,json!({"task":task,"expected_cycle":tree["task"]["cycle"],"member":member,"brief":"等待我在会话中补充分派说明。"})).await?;
                        let aid = assigned["assignment"]
                            .as_str()
                            .ok_or_else(|| Error::InvalidState("未返回分派 ID".into()))?;
                        let tree = self.call(m::TASKS_GET, json!({"task":task})).await?;
                        tree["assignments"]
                            .as_array()
                            .and_then(|v| v.iter().find(|a| a["id"] == aid))
                            .and_then(|a| a["session"].as_str())
                            .map(str::to_owned)
                            .ok_or_else(|| {
                                Error::InvalidState(
                                    "分派已排队,请从任务列表待启动后加载会话".into(),
                                )
                            })?
                    } else {
                        self.call(
                            m::SESSIONS_CREATE,
                            json!({"team":self.args.team,"member":member}),
                        )
                        .await?["id"]
                            .as_str()
                            .ok_or_else(|| Error::InvalidState("缺少会话 ID".into()))?
                            .to_owned()
                    }
                } else {
                    let task=self.call(m::TASKS_CREATE,json!({"team":self.args.team,"prompt":"新建协作会话,等待我的进一步说明。","driver":"collab"})).await?;
                    task["superagent_session"]
                        .as_str()
                        .ok_or_else(|| {
                            Error::InvalidState("任务已排队,请待 superagent 启动后加载会话".into())
                        })?
                        .to_owned()
                };
                self.attach(&session, true).await?;
                Ok(Some(json!({"sessionId":session})))
            }
            "session/load" => {
                let session = string(&p, "sessionId")?;
                self.attach(&session, true).await?;
                Ok(Some(json!({})))
            }
            "session/list" => {
                let list = self
                    .client
                    .list_all(
                        m::SESSIONS_LIST,
                        json!({"team":self.args.team,"task":self.args.task}),
                    )
                    .await?;
                let sessions:Vec<_>=list.iter().filter(|s|self.args.member.as_ref().is_none_or(|m|s["member"]==*m)).map(|s|json!({"sessionId":s["id"],"cwd":s["cwd"],"title":format!("{}: {}",s["member"].as_str().unwrap_or_default(),s["title"].as_str().unwrap_or_default()),"updatedAt":s["updated_at"]})).collect();
                Ok(Some(json!({"sessions":sessions})))
            }
            "session/prompt" => {
                let session = string(&p, "sessionId")?;
                self.check_session(&session).await?;
                if self.prompts.contains_key(&session) {
                    return Err(Error::InvalidState("上一条 prompt 尚未完成".into()));
                }
                if !self.attached.contains(&session) {
                    self.attach(&session, false).await?;
                }
                if let Some(attention) = self.questions.remove(&session) {
                    let text = p["prompt"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|b| b["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("\n");
                    self.call(m::ATTENTION_ANSWER, json!({"id":attention,"text":text}))
                        .await?;
                } else {
                    self.call(
                        m::SESSIONS_PROMPT,
                        json!({"session":session,"content":acp_content_to_prompt_blocks(p["prompt"].clone())?}),
                    )
                    .await?;
                }
                if let Some(id) = id {
                    self.prompts.insert(
                        session,
                        PendingPrompt {
                            id,
                            meta: Default::default(),
                        },
                    );
                }
                Ok(None)
            }
            "session/cancel" => {
                let session = string(&p, "sessionId")?;
                self.check_session(&session).await?;
                self.call(m::SESSIONS_CANCEL, json!({"session":session}))
                    .await?;
                Ok(Some(json!({})))
            }
            "session/set_mode" => {
                let session = string(&p, "sessionId")?;
                self.check_session(&session).await?;
                self.call(
                    m::SESSIONS_SET_MODE,
                    json!({"session":session,"mode":p["modeId"]}),
                )
                .await?;
                Ok(Some(json!({})))
            }
            _ => Err(Error::MethodNotFound(method.into())),
        }
    }
    async fn session_event(&mut self, event: Value) -> Result<()> {
        let session = event["session"]
            .as_str()
            .ok_or_else(|| Error::InvalidState("会话事件缺少 ID".into()))?;
        let seq = event["seq"].as_u64().unwrap_or(0);
        if self.cursors.get(session).is_some_and(|c| seq <= *c) {
            return Ok(());
        }
        let envelope: SessionEvent = serde_json::from_value(event.clone())?;
        if let Some(prompt) = self.prompts.get_mut(session) {
            match &envelope.event {
                EventPayload::TurnStarted(_) => prompt.meta.clear(),
                EventPayload::UsageUpdated {
                    turn: Some(usage), ..
                } => {
                    prompt.meta.insert("turn".into(), json!(usage));
                }
                EventPayload::TurnCompleted {
                    usage,
                    session_usage,
                    cost_usd,
                    session_cost_usd,
                    ..
                } => {
                    if let Some(usage) = usage {
                        prompt.meta.insert("usage".into(), json!(usage));
                    }
                    if let Some(total) = session_usage {
                        prompt.meta.insert("session_usage".into(), json!(total));
                    }
                    if let Some(cost) = cost_usd {
                        prompt.meta.insert("cost_usd".into(), json!(cost));
                    }
                    if let Some(sum) = session_cost_usd {
                        prompt.meta.insert("session_cost_usd".into(), json!(sum));
                    }
                }
                _ => {}
            }
        }
        for update in project_event_to_acp_v1(&envelope) {
            emit(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":update}})).await?;
        }
        self.cursors.insert(session.into(), seq);
        Ok(())
    }
    async fn notification(&mut self, frame: Value) -> Result<()> {
        let p = &frame["params"];
        match frame["method"].as_str().unwrap_or_default() {
            m::N_SESSIONS_CHANGED if self.subagents && p["role"] == "member" => {
                if let Some(parent) = p["task"]
                    .as_str()
                    .and_then(|t| self.parents.get(t))
                    .cloned()
                {
                    self.announce_child(&parent, p).await?;
                }
            }
            m::N_SESSIONS_EVENT
                if p["session"]
                    .as_str()
                    .is_some_and(|s| self.attached.contains(s)) =>
            {
                self.session_event(p.clone()).await?
            }
            m::N_SESSIONS_TURN_STATE => {
                if let Some(parent) = p["session"].as_str().and_then(|id| self.children.get(id)) {
                    let state = match p["state"].as_str() {
                        Some("running") => "running",
                        Some("waiting_for_input") => "requires_action",
                        _ => "idle",
                    };
                    emit(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":parent,"update":{"sessionUpdate":"subagent_update","sessionId":p["session"],"state":{"state":state}}}})).await?;
                }
                if p["state"] != "idle" {
                    return Ok(());
                }
                if let Some(prompt) = p["session"].as_str().and_then(|s| self.prompts.remove(s)) {
                    let reply = match (p["stop_reason"].as_str(), p["error"].as_str()) {
                        (Some("cancelled"), _) => prompt.finish("cancelled"),
                        (_, Some(error)) if !error.is_empty() => {
                            failure(prompt.id, &Error::InvalidState(error.into()))
                        }
                        (Some("error"), _) => {
                            failure(prompt.id, &Error::InvalidState("引擎报告轮次失败".into()))
                        }
                        (Some("timeout"), _) => {
                            failure(prompt.id, &Error::InvalidState("引擎报告轮次超时".into()))
                        }
                        (Some("max_turns"), _) => prompt.finish("max_turn_requests"),
                        _ => prompt.finish("end_turn"),
                    };
                    emit(reply).await?;
                }
            }
            m::N_ATTENTION_ADDED => {
                let Some(session) = p["session"].as_str().filter(|s| self.attached.contains(*s))
                else {
                    return Ok(());
                };
                let attention = string(p, "id")?;
                if self.permissions.values().any(|id| id == &attention)
                    || self.elicitations.values().any(|id| id == &attention)
                    || self.questions.values().any(|id| id == &attention)
                {
                    return Ok(());
                }
                if p["kind"] == "permission" {
                    self.next += 1;
                    let id = format!("permission:{}", self.next);
                    self.permissions.insert(id.clone(), attention);
                    emit(json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{"sessionId":session,"toolCall":{"toolCallId":p["payload"]["tool_call_id"].as_str().unwrap_or("permission"),"title":p["title"],"rawInput":p["payload"]},"options":[{"optionId":"allow","name":"允许","kind":"allow_once"},{"optionId":"deny","name":"拒绝","kind":"reject_once"}]}})).await?;
                } else if p["kind"] == "question" && self.form_questions {
                    self.next += 1;
                    let id = format!("question:{}", self.next);
                    self.elicitations.insert(id.clone(), attention);
                    let mut field = json!({"type":"string","title":"回答"});
                    let choices: Vec<_> = p["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v["id"].as_str())
                        .collect();
                    if !choices.is_empty() {
                        field["enum"] = json!(choices);
                    }
                    emit(json!({"jsonrpc":"2.0","id":id,"method":"elicitation/create","params":{"mode":"form","sessionId":session,"message":p["title"],"requestedSchema":{"type":"object","properties":{"answer":field},"required":["answer"]}}})).await?;
                } else if p["kind"] == "question" {
                    self.questions.insert(session.into(), attention);
                    if let Some(prompt) = self.prompts.remove(session) {
                        emit(prompt.finish("end_turn")).await?;
                    }
                    emit(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":format!("{}\n请直接回复你的答案。",p["payload"]["question"].as_str().unwrap_or(p["title"].as_str().unwrap_or("请回答问题")))}}}})).await?;
                }
            }
            m::N_ATTENTION_RESOLVED => {
                if let Some(id) = p["id"].as_str() {
                    self.elicitations.retain(|_, v| v != id);
                    self.permissions.retain(|_, v| v != id);
                    self.questions.retain(|_, v| v != id);
                }
            }
            _ => {}
        }
        Ok(())
    }
}
fn acp_content_to_prompt_blocks(value: Value) -> Result<Vec<PromptBlock>> {
    let blocks: Vec<acp::ContentBlock> =
        serde_json::from_value(value).map_err(|e| Error::InvalidParams(e.to_string()))?;
    blocks
        .into_iter()
        .map(|b| {
            Ok(match b {
                acp::ContentBlock::Text(t) => PromptBlock::Text { text: t.text },
                acp::ContentBlock::Image(i) => PromptBlock::Attachment(Attachment {
                    kind: AttachmentKind::Image,
                    name: i.uri.unwrap_or_else(|| "图片".into()),
                    path: Some(format!("data:{};base64,{}", i.mime_type, i.data)),
                    mime_type: Some(i.mime_type),
                }),
                acp::ContentBlock::ResourceLink(r) => PromptBlock::Attachment(Attachment {
                    kind: AttachmentKind::File,
                    name: r.name,
                    path: Some(r.uri),
                    mime_type: r.mime_type,
                }),
                _ => return Err(Error::InvalidParams("不支持该 ACP 输入块".into())),
            })
        })
        .collect()
}

fn acp_kind(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Read => "read",
        ToolKind::Edit => "edit",
        ToolKind::Search => "search",
        ToolKind::Command => "execute",
        ToolKind::NetworkRead => "fetch",
        _ => "other",
    }
}
fn message_chunk(kind: &str, text: &str) -> Value {
    json!({"sessionUpdate":kind,"content":{"type":"text","text":text}})
}

fn attachment_content(a: &Attachment) -> Value {
    if let Some(path) = &a.path {
        if a.kind == AttachmentKind::Image
            && let Some((mime, data)) = path
                .strip_prefix("data:")
                .and_then(|s| s.split_once(";base64,"))
        {
            return json!({"type":"image","mimeType":mime,"data":data});
        }
        return json!({"type":"resource_link","uri":path,"name":a.name,"mimeType":a.mime_type});
    }
    json!({"type":"text","text":a.name})
}

fn project_tool_update(
    call_id: &str,
    status: ToolStatus,
    progress: &crate::event::ToolProgress,
) -> Vec<Value> {
    let status = match status {
        ToolStatus::Running => "in_progress",
        ToolStatus::Completed => "completed",
        ToolStatus::Declined | ToolStatus::Failed | ToolStatus::Cancelled => "failed",
    };
    let mut out = Vec::new();
    if let Some(origin) = &progress.origin {
        let title = progress.title.as_ref().unwrap_or(&origin.name);
        out.push(json!({"sessionUpdate":"tool_call","toolCallId":call_id,"title":title,"kind":acp_kind(origin.kind),"rawInput":origin.input,"status":"in_progress"}));
    }
    let mut update = json!({"sessionUpdate":"tool_call_update","toolCallId":call_id,"status":status,"rawOutput":progress});
    if let Some(title) = &progress.title {
        update["title"] = json!(title);
    }
    let mut content = Vec::new();
    for text in [
        progress.output_delta.as_ref(),
        progress.result_summary.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        content.push(json!({"type":"content","content":{"type":"text","text":text}}));
    }
    // ACP 的 diff 需要完整新文件。补丁以文本展示，原路径和结构保留在 rawOutput。
    for diff in &progress.diff {
        let text = format!(
            "{}\n{}",
            diff.path,
            diff.patch.as_deref().unwrap_or_default()
        );
        content.push(json!({"type":"content","content":{"type":"text","text":text}}));
    }
    if !content.is_empty() {
        update["content"] = json!(content);
    }
    out.push(update);
    out
}

fn project_event_to_acp_v1(envelope: &SessionEvent) -> Vec<Value> {
    use EventPayload::*;
    let mut out = Vec::new();
    match &envelope.event {
        UserMessage { text, attachments } => {
            if !text.is_empty() || attachments.is_empty() {
                out.push(message_chunk("user_message_chunk", text));
            }
            out.extend(attachments.iter().map(
                |a| json!({"sessionUpdate":"user_message_chunk","content":attachment_content(a)}),
            ));
        }
        AssistantDelta { text } => out.push(message_chunk("agent_message_chunk", text)),
        ThoughtDelta { text } => out.push(message_chunk("agent_thought_chunk", text)),
        ToolCallStarted {
            call_id,
            title,
            kind,
            input,
            ..
        } => {
            out.push(json!({"sessionUpdate":"tool_call","toolCallId":call_id,"title":title,"kind":acp_kind(*kind),"status":"in_progress","rawInput":input}));
        }
        ToolCallUpdated {
            call_id,
            status,
            progress,
        } => out = project_tool_update(call_id, *status, progress),
        PlanUpdated { entries } => {
            let plan:Vec<_>=entries.iter().map(|entry|{
                let status=match entry.status {
                    PlanStatus::Completed=>"completed",
                    PlanStatus::InProgress=>"in_progress",
                    PlanStatus::Blocked|PlanStatus::Pending=>"pending",
                };
                json!({"content":entry.title,"priority":"medium","status":status,"_meta":{"id":entry.id,"banzi_status":entry.status}})
            }).collect();
            out.push(json!({"sessionUpdate":"plan","entries":plan}));
        }
        SettingsChanged(settings) => {
            if let Some(mode) = &settings.mode {
                out.push(json!({"sessionUpdate":"current_mode_update","currentModeId":mode}));
            }
        }
        UsageUpdated { turn, total } => {
            if let Some((used, size)) = turn.iter().chain(total).find_map(|u| {
                u.context_used
                    .zip(u.context_window.filter(|size| *size > 0))
            }) {
                let mut update = json!({"sessionUpdate":"usage_update","used":used,"size":size,"_meta":{"turn":turn,"total":total}});
                if let Some(cost) = total.as_ref().and_then(|u| u.cost_usd) {
                    update["cost"] = json!({"amount":cost,"currency":"USD"});
                }
                out.push(update);
            } else if turn.is_some() || total.is_some() {
                let text = [("本轮", turn), ("引擎累计", total)]
                    .into_iter()
                    .filter_map(|(label, stats)| {
                        let stats = stats.as_ref()?;
                        let fee = format!("，折算 ${}", stats.tokens().reference_cost_usd);
                        Some(format!(
                            "{label}输入 {}、输出 {} Token{fee}",
                            stats.input_tokens, stats.output_tokens
                        ))
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let mut update = message_chunk("agent_message_chunk", &text);
                update["_meta"] = json!({"turn":turn,"total":total});
                out.push(update);
            }
        }
        AssignmentBrief {
            assignment_id,
            brief,
            ..
        } => out.push(message_chunk(
            "agent_message_chunk",
            &format!("分派 {assignment_id} · {brief}"),
        )),
        MemberReport {
            assignment_id,
            summary,
            ..
        } => out.push(message_chunk(
            "agent_message_chunk",
            &format!("成员上报 {assignment_id} · {summary}"),
        )),
        DeliveryStateChanged(d) => out.push(message_chunk(
            "agent_message_chunk",
            &format!("投递 {} · {}", d.delivery_id, d.state),
        )),
        DelegateEnvelopeUpdated {
            request_id,
            kind,
            status,
            summary,
            ..
        } => {
            let text = format!(
                "委派请求 {request_id} · {} · {status:?} {}",
                kind.as_deref().unwrap_or("协助"),
                summary.as_deref().unwrap_or_default()
            );
            out.push(message_chunk("agent_message_chunk", &text));
        }
        MemoryReference(_)
        | AttentionRef { .. }
        | TurnStarted(_)
        | TurnCompleted { .. }
        | Unknown => {}
    }
    for update in &mut out {
        if !update["_meta"].is_object() {
            update["_meta"] = json!({});
        }
        update["_meta"]["banzi_source"] = json!(envelope.source);
        update["_meta"]["source"] = json!(envelope.source);
        update["_meta"]["assignment"] = json!(envelope.assignment);
    }
    out
}
fn string(value: &Value, key: &str) -> Result<String> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::InvalidParams(format!("缺少 {key}")))
}

async fn reconnect(socket: &std::path::Path, deadline: tokio::time::Instant) -> Result<Client> {
    // 期限必须包含 hello 握手:仅检查重试间隔会被已接收但不应答的 socket 挂住。
    tokio::time::timeout_at(deadline, async {
        loop {
            if let Ok(client) = Client::connect(socket, "banzi-acp", None).await {
                return client;
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    })
    .await
    .map_err(|_| Error::InvalidState("daemon 重连超时".into()))
}

pub async fn run(dirs: &Dirs, args: AcpArgs) -> Result<()> {
    let socket = crate::config::Config::local_socket(dirs);
    let client = Client::connect(&socket, "banzi-acp", None).await?;
    let mut bridge = Bridge {
        client,
        args,
        attached: HashSet::new(),
        prompts: HashMap::new(),
        permissions: HashMap::new(),
        questions: HashMap::new(),
        cursors: HashMap::new(),
        next: 0,
        subagents: false,
        form_questions: false,
        parents: HashMap::new(),
        children: HashMap::new(),
        elicitations: HashMap::new(),
        initialized: false,
    };
    bridge
        .call(m::SUBSCRIBE, json!({"resource":"attention"}))
        .await?;
    let mut stdin = crate::wire::Lines::new(BufReader::new(tokio::io::stdin()));
    loop {
        tokio::select! {
            line=stdin.next_line()=>{
                let Some(line)=line? else{return Ok(());};
                let frame:Value=match serde_json::from_str(&line){Ok(v)=>v,Err(e)=>{emit(failure(Value::Null,&Error::InvalidParams(e.to_string()))).await?;continue;}};
                if let Some(method)=frame["method"].as_str(){
                    let id=frame.get("id").cloned();let result=bridge.request(method,frame["params"].clone(),id.clone()).await;
                    if let Some(id)=id {match result{Ok(Some(result))=>emit(response(id,result)).await?,Ok(None)=>{},Err(e)=>emit(failure(id,&e)).await?,}}
                }else if let Some(id)=frame["id"].as_str().and_then(|id|bridge.elicitations.remove(id)){
                    let answer=frame.pointer("/result/content/answer").and_then(Value::as_str);
                    if frame.pointer("/result/action")==Some(&json!("accept")) && let Some(text)=answer.filter(|t|!t.trim().is_empty()) {
                        if let Err(error)=bridge.call(m::ATTENTION_ANSWER,json!({"id":id,"text":text})).await{tracing::debug!(%error,"问题应答未生效");}
                    } else {
                        // 客户端取消表单后保留待处理项，允许通过下一条文本消息回答。
                        let items=bridge.call(m::ATTENTION_LIST,json!({})).await?;
                        if let Some(item)=items.as_array().into_iter().flatten().find(|i|i["id"]==id)
                            && let Some(session)=item["session"].as_str(){
                            bridge.questions.insert(session.into(),id);
                            if let Some(prompt)=bridge.prompts.remove(session){emit(prompt.finish("end_turn")).await?;}
                            emit(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":item["title"]}}}})).await?;
                        }
                    }
                }else if let Some(id)=frame["id"].as_str().and_then(|id|bridge.permissions.remove(id)) {
                    let option=if frame.pointer("/result/outcome/optionId")==Some(&json!("allow")){"allow"}else{"deny"};
                    if let Err(error)=bridge.call(m::ATTENTION_ANSWER,json!({"id":id,"option":option})).await {tracing::debug!(%error,"权限应答可能已由其他端处理");}
                }
            }
            frame=bridge.client.next_frame()=>{
                match frame {Ok(frame)=>bridge.notification(frame).await?,Err(_error)=>{
                    // 不能等重连成功才结束请求:daemon 也可能一直离线。
                    for (_,prompt) in bridge.prompts.drain(){emit(failure(prompt.id,&Error::InvalidState("daemon 连接中断,消息送达状态未知;重连后请核对记录再继续".into()))).await?;}
                    let deadline=tokio::time::Instant::now()+std::time::Duration::from_secs(60);
                    bridge.client=reconnect(&socket,deadline).await?;
                    tokio::time::timeout_at(deadline, async {
                        bridge.call(m::SUBSCRIBE,json!({"resource":"attention"})).await?;
                        for session in bridge.attached.clone(){bridge.attach(&session,false).await?;}
                        Ok::<_,Error>(())
                    }).await.map_err(|_|Error::InvalidState("daemon 重连后的会话恢复超时".into()))??;
                }}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn projected_tool_history_and_prompt_attachments_follow_acp_v1() {
        let inputs = json!([{"type":"text","text":"检查"},{"type":"image","data":"YWJj","mimeType":"image/png"},{"type":"resource_link","name":"示例","uri":"file:///a"}]);
        let blocks = acp_content_to_prompt_blocks(inputs).unwrap();
        assert!(
            matches!(&blocks[1],PromptBlock::Attachment(a) if a.path.as_deref()==Some("data:image/png;base64,YWJj"))
        );
        let envelope:SessionEvent=serde_json::from_value(json!({"session":"s_1","seq":3,"source":"agent","ts":"2026-11-30T00:00:00Z","event":{"type":"tool_call_updated","call_id":"x","status":"completed","output_delta":"ok","origin":{"kind":"command","name":"shell"}}})).unwrap();
        let updates = project_event_to_acp_v1(&envelope);
        assert_eq!(updates.len(), 2);
        for update in updates {
            assert_eq!(update["_meta"]["banzi_source"], "agent");
            serde_json::from_value::<acp::SessionUpdate>(update).unwrap();
        }
    }

    #[test]
    fn usage_projection_preserves_totals_without_fabricating_a_window() {
        let project = |usage: Value| {
            let envelope = serde_json::from_value(json!({"session":"s_1","seq":3,
                "source":"agent","ts":"2026-11-30T00:00:00Z","event":usage}))
            .unwrap();
            let mut updates = project_event_to_acp_v1(&envelope);
            assert_eq!(updates.len(), 1);
            let update = updates.pop().unwrap();
            serde_json::from_value::<acp::SessionUpdate>(update.clone()).unwrap();
            update
        };
        let mut total =
            json!({"input_tokens":60,"output_tokens":4,"context_window":512,"cost_usd":0.0002});
        let message = project(json!({"type":"usage_updated","total":total,
            "turn":{"input_tokens":12,"output_tokens":2,"context_used":14}}));
        assert_eq!(message["sessionUpdate"], "agent_message_chunk");
        let text = message["content"]["text"].as_str().unwrap();
        assert!(
            text.contains("本轮输入 12")
                && text.contains("引擎累计输入 60")
                && text.contains("折算 $0.00008")
        );
        total["context_used"] = json!(45);
        let update = project(json!({"type":"usage_updated","total":total}));
        assert_eq!(update["sessionUpdate"], "usage_update");
        assert_eq!(update["used"], 45);
        assert_eq!(update["size"], 512);
        assert_eq!(update["cost"], json!({"amount":0.0002,"currency":"USD"}));
    }

    #[tokio::test]
    async fn reconnect_deadline_includes_silent_hello() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("silent.sock");
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(100);
        let (result, accepted) = tokio::join!(reconnect(&socket, deadline), listener.accept());
        // accept 成功但不回答 hello,验证超时发生在握手内而非连接失败分支。
        assert!(accepted.is_ok());
        assert!(
            matches!(result, Err(Error::InvalidState(message)) if message.contains("重连超时"))
        );
    }

    #[tokio::test]
    async fn reconnect_deadline_includes_offline_retry_sleep() {
        let dir = tempfile::tempdir().unwrap();
        let deadline = tokio::time::Instant::now() + Duration::from_millis(50);
        let result = reconnect(&dir.path().join("offline.sock"), deadline).await;
        assert!(
            matches!(result, Err(Error::InvalidState(message)) if message.contains("重连超时"))
        );
    }
}
