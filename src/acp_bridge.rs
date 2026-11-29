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
//! | `sessions/event` | `session/update`:`update` 原样转发,`source`、`assignment` 放进 `_meta` |
//! | `attention/added`(本会话的权限请求) | `session/request_permission`;编辑器的选择 → `attention/answer` |
//! | `attention/added`(本会话的提问) | 作为文本消息,下一条 prompt 当作回答;不声明 elicitation |
//! | `attention/resolved`(别的端先处理了) | 丢弃本地待答映射;编辑器没有通用的撤销弹窗方法 |
//! | 任务的分派变化(`tasks/updated`) | 目前靠 superagent 会话里编排工具的 `tool_call_update`,未声明 subagents |
//!
//! 不投影:看板、编排操作、合并确认、接管、记忆。成员会话标题带成员名前缀。
//!
//! # 其他
//!
//! - 握手时校验 banzi 协议版本,不匹配直接向编辑器报错。
//! - daemon 没运行时报错退出,不代为启动(启动和托管方式由用户选择)。
//! - 断线后 60 秒内重连并用持久事件游标续传;超时才退出并报错(R-REC0-7)。
//! - ACP 的类型用 `agent-client-protocol-schema`(与事件模型同一个 crate);
//!   是否引入 `agent-client-protocol` crate 的 agent 侧运行时由实现者决定,
//!   它与 tokio 的配合方式要先确认。
//! - ACP v2:用到的编辑器只支持 v2 时在本模块做,daemon 不变。

use crate::api::client::Client;
use crate::api::methods as m;
use crate::error::{Error, Result};
use crate::paths::Dirs;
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

struct Bridge {
    client: Client,
    args: AcpArgs,
    attached: HashSet<String>,
    prompts: HashMap<String, Value>,
    permissions: HashMap<String, String>,
    questions: HashMap<String, String>,
    cursors: HashMap<String, u64>,
    next: u64,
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
        self.check_session(session).await?;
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
        let cursor = self.cursors.get(session).copied();
        self.call(
            m::SUBSCRIBE,
            json!({"resource":format!("session:{session}"),"cursor":cursor}),
        )
        .await?;
        self.attached.insert(session.into());
        self.sync_attention().await?;
        Ok(())
    }
    async fn sync_attention(&mut self) -> Result<()> {
        let items = self.call(m::ATTENTION_LIST, json!({})).await?;
        let items = items
            .as_array()
            .ok_or_else(|| Error::InvalidState("待处理项列表格式无效".into()))?;
        let open: HashSet<_> = items.iter().filter_map(|p| p["id"].as_str()).collect();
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
        match method {
            "initialize" => {
                if p["protocolVersion"].as_u64().is_none() {
                    return Err(Error::InvalidParams("缺少 protocolVersion".into()));
                }
                self.initialized = true;
                Ok(Some(
                    json!({"protocolVersion":1,"agentInfo":{"name":"banzi","version":env!("CARGO_PKG_VERSION")},"agentCapabilities":{"loadSession":true,"promptCapabilities":{"image":true},"sessionCapabilities":{"list":{}}}}),
                ))
            }
            "authenticate" => Ok(Some(json!({}))),
            "session/new" => {
                let session = if let Some(member) = self.args.member.clone() {
                    if let Some(task) = self.args.task.clone() {
                        let assigned=self.call(m::TASKS_ASSIGN,json!({"task":task,"member":member,"brief":"等待我在会话中补充分派说明。"})).await?;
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
                    .call(
                        m::SESSIONS_LIST,
                        json!({"team":self.args.team,"task":self.args.task}),
                    )
                    .await?;
                let sessions:Vec<_>=list.as_array().into_iter().flatten().filter(|s|self.args.member.as_ref().is_none_or(|m|s["member"]==*m)).map(|s|json!({"sessionId":s["id"],"cwd":s["cwd"],"title":format!("{}: {}",s["member"].as_str().unwrap_or_default(),s["title"].as_str().unwrap_or_default()),"updatedAt":s["updated_at"]})).collect();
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
                        json!({"session":session,"content":p["prompt"]}),
                    )
                    .await?;
                }
                if let Some(id) = id {
                    self.prompts.insert(session, id);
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
        let mut update = event["update"].clone();
        if !update["_meta"].is_object() {
            update["_meta"] = json!({});
        }
        update["_meta"]["source"] = event["source"].clone();
        update["_meta"]["assignment"] = event["assignment"].clone();
        emit(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":update}})).await?;
        self.cursors.insert(session.into(), seq);
        Ok(())
    }
    async fn notification(&mut self, frame: Value) -> Result<()> {
        let p = &frame["params"];
        match frame["method"].as_str().unwrap_or_default() {
            m::N_SESSIONS_EVENT
                if p["session"]
                    .as_str()
                    .is_some_and(|s| self.attached.contains(s)) =>
            {
                self.session_event(p.clone()).await?
            }
            m::N_SESSIONS_TURN_STATE if p["state"] == "idle" => {
                if let Some(id) = p["session"].as_str().and_then(|s| self.prompts.remove(s)) {
                    if let Some(error) = p["error"].as_str() {
                        emit(failure(id, &Error::InvalidState(error.into()))).await?;
                    } else {
                        emit(response(
                            id,
                            json!({"stopReason":p["stop_reason"].as_str().unwrap_or("end_turn")}),
                        ))
                        .await?;
                    }
                }
            }
            m::N_ATTENTION_ADDED => {
                let Some(session) = p["session"].as_str().filter(|s| self.attached.contains(*s))
                else {
                    return Ok(());
                };
                let attention = string(p, "id")?;
                if self.permissions.values().any(|id| id == &attention)
                    || self.questions.values().any(|id| id == &attention)
                {
                    return Ok(());
                }
                if p["kind"] == "permission" {
                    self.next += 1;
                    let id = format!("permission:{}", self.next);
                    self.permissions.insert(id.clone(), attention);
                    emit(json!({"jsonrpc":"2.0","id":id,"method":"session/request_permission","params":{"sessionId":session,"toolCall":{"toolCallId":p["payload"]["tool_call_id"].as_str().unwrap_or("permission"),"title":p["title"],"rawInput":p["payload"]},"options":[{"optionId":"allow","name":"允许","kind":"allow_once"},{"optionId":"deny","name":"拒绝","kind":"reject_once"}]}})).await?;
                } else if p["kind"] == "question" {
                    self.questions.insert(session.into(), attention);
                    if let Some(id) = self.prompts.remove(session) {
                        emit(response(id, json!({"stopReason":"end_turn"}))).await?;
                    }
                    emit(json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":session,"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":format!("{}\n请直接回复你的答案。",p["payload"]["question"].as_str().unwrap_or(p["title"].as_str().unwrap_or("请回答问题")))}}}})).await?;
                }
            }
            m::N_ATTENTION_RESOLVED => {
                if let Some(id) = p["id"].as_str() {
                    self.permissions.retain(|_, v| v != id);
                    self.questions.retain(|_, v| v != id);
                }
            }
            _ => {}
        }
        Ok(())
    }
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
    let config = crate::config::Config::load(dirs, false)?;
    let socket = crate::paths::expand_tilde(&config.global.gateway.socket);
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
                }else if let Some(id)=frame["id"].as_str().and_then(|id|bridge.permissions.remove(id)) {
                    let option=if frame.pointer("/result/outcome/optionId")==Some(&json!("allow")){"allow"}else{"deny"};
                    if let Err(error)=bridge.call(m::ATTENTION_ANSWER,json!({"id":id,"option":option})).await {tracing::debug!(%error,"权限应答可能已由其他端处理");}
                }
            }
            frame=bridge.client.next_frame()=>{
                match frame {Ok(frame)=>bridge.notification(frame).await?,Err(_error)=>{
                    // 不能等重连成功才结束请求:daemon 也可能一直离线。
                    for (_,id) in bridge.prompts.drain(){emit(failure(id,&Error::InvalidState("daemon 连接中断,消息送达状态未知;重连后请核对记录再继续".into()))).await?;}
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
