//! 给 agent 的 banzi 工具(方案 4.2;方案第 1 节 `tools`)。
//!
//! 这里是“agent 主动调 banzi”的唯一实现:编排工具(superagent)、上报和命令工具(成员)。
//! 和 `api::dispatch` 一样只做分发:工具名 → `orchestrator` 的同名操作;唯一的转换是按会话
//! 填入 `task`(以及成员的 `assignment`),构造 `Caller`。
//!
//! **不在这里的东西:** 权限请求、提问、取消、换模型。那些是 banzi 对 agent 的控制,
//! 全部走适配器自己的通道(R-ENG-9),见 `engine`。
//!
//! # 两条投递路径,一份实现
//!
//! ```text
//! 内带(默认;Claude Code、fake、自研 agent)
//!   agent ──适配器的通道──▶ EngineEvent::ToolCall ──host──▶ daemon ──▶ ToolService::on_tool_call
//!
//! 转接(只给接受不了内带工具的引擎,`Capabilities::banzi_tools == Relay`)
//!   agent ──stdio──▶ `banzi mcp --session s_7 --token …`(cli::relay)
//!                        │ 本机 socket:hello(mcp 身份)+ mcp/message
//!                        ▼
//!                  ToolService::handle_mcp
//!
//! 两条路都落到 ToolService::call(会话, 工具名, 参数)──▶ orchestrator
//! ```
//!
//! - 内带:调用方身份由通道确定(事件来自哪个会话的适配器),没有凭据,没有额外进程。
//! - 转接:系统为会话签发一个凭据,写进该会话的 MCP 配置。凭据对 agent 进程可见,
//!   这不是防护边界,只用于区分会话(方案 4.2)。转接程序只转发帧,不解析。
//! - 工具表按会话现算([`ToolService::tools`]):角色、成员配置和审查关系。
//!   host 在启动会话和分派开始时来取([`host::ToolProvider`])。

pub mod catalog;

use crate::config::watch::ConfigHandle;
use crate::engine::{McpServerSpec, ToolSpec, mcp_frame};
use crate::error::{Error, Result};
use crate::event::{ToolCallRequest, ToolCallResult};
use crate::host::ToolProvider;
use crate::ids::SessionId;
use crate::orchestrator::Orchestrator;
use crate::orchestrator::ops::Caller;
use crate::router::Router;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;

pub struct ToolService {
    #[allow(dead_code)]
    config: ConfigHandle,
    #[allow(dead_code)]
    router: Arc<Router>,
    orchestrator: Arc<Orchestrator>,
    /// daemon 的本机 socket,转接配置要用。
    socket: String,
}

impl ToolService {
    pub fn new(
        config: ConfigHandle,
        router: Arc<Router>,
        orchestrator: Arc<Orchestrator>,
        socket: String,
    ) -> Self {
        Self {
            config,
            router,
            orchestrator,
            socket,
        }
    }

    // ---- 内带投递 ----

    /// 适配器送上来的一次工具调用:执行并把结果交还给适配器。
    /// 出错也要回答(`is_error`),否则 agent 那边的调用会一直挂着。
    pub(crate) async fn on_tool_call(
        &self,
        session: &SessionId,
        generation: i64,
        caller: Result<Caller>,
        request: ToolCallRequest,
    ) {
        let outcome = match (request.name.as_str(), caller) {
            (catalog::REPORT, Ok(caller)) => match parse(request.arguments) {
                Ok(params) => self
                    .orchestrator
                    .report_at(caller, generation, params)
                    .await
                    .map(|_| Value::Null),
                Err(error) => Err(error),
            },
            (catalog::REQUEST_DELEGATE, Ok(caller)) => match parse(request.arguments) {
                Ok(params) => self
                    .orchestrator
                    .request_delegate_at(caller, generation, params)
                    .await
                    .map(|request| json!({"request_id": request.id})),
                Err(error) => Err(error),
            },
            (catalog::REPORT | catalog::REQUEST_DELEGATE, Err(error)) => Err(error),
            _ if !self.router.is_current_generation(session, generation) => {
                Err(Error::Denied("会话代次已失效".into()))
            }
            _ => self.call(session, &request.name, request.arguments).await,
        };
        let result = match outcome {
            Ok(value) => ToolCallResult::ok(&value),
            Err(error) => ToolCallResult::error(error.to_string()),
        };
        let _ = request.responder.send(result);
    }

    // ---- 转接投递 ----

    /// 为会话签发凭据(随机串),哈希存进 `sessions.mcp_token_hash`,返回明文。
    /// 会话结束后失效。只有转接投递的会话需要。
    pub fn issue_token(&self, _session: &SessionId) -> Result<String> {
        self.router.get_session(_session)?;
        let token = crate::store::devices::random_token()?;
        let changed = self.orchestrator.store.conn().execute(
            "UPDATE sessions SET mcp_token_hash=?1 WHERE id=?2 AND closed_at IS NULL",
            rusqlite::params![
                crate::store::devices::token_hash(&token),
                crate::store::seq_of(_session.as_str())
            ],
        )?;
        if changed == 0 {
            return Err(Error::InvalidState("会话已关闭".into()));
        }
        Ok(token)
    }

    /// 握手时校验转接程序带来的凭据。
    pub fn verify(&self, _session: &SessionId, _token: &str) -> Result<()> {
        self.verify_hash(_session, &crate::store::devices::token_hash(_token))
    }
    pub(crate) fn verify_hash(&self, _session: &SessionId, expected: &str) -> Result<()> {
        use rusqlite::OptionalExtension;
        let hash: Option<Option<String>> = self
            .orchestrator
            .store
            .conn()
            .query_row(
                "SELECT mcp_token_hash FROM sessions WHERE id=?1 AND closed_at IS NULL",
                [crate::store::seq_of(_session.as_str())],
                |r| r.get(0),
            )
            .optional()?;
        if hash.flatten().is_some_and(|hash| hash == expected) {
            Ok(())
        } else {
            Err(Error::Unauthorized)
        }
    }

    /// 转接程序的启动配置:就是本可执行文件的 `mcp` 子命令。
    pub fn relay_spec(session: &SessionId, token: &str, socket: &str) -> Result<McpServerSpec> {
        let exe = std::env::current_exe()?;
        Ok(McpServerSpec {
            command: exe.display().to_string(),
            args: vec![
                "mcp".into(),
                "--session".into(),
                session.to_string(),
                "--token".into(),
                token.to_owned(),
                "--socket".into(),
                socket.to_owned(),
            ],
            env: Default::default(),
        })
    }

    /// 处理转接程序送来的一帧 MCP JSON-RPC。请求返回应答帧,通知返回 None。不会失败:
    /// 错误都变成 JSON-RPC error 或工具结果里的 `isError`。
    pub async fn handle_mcp(&self, session: &SessionId, message: Value) -> Option<Value> {
        // 工具表取不到时按空表处理:`tools/list` 返回空,`tools/call` 在 call 里报错。
        let tools = self.tools(session).unwrap_or_default();
        match mcp_frame::handle(&message, &tools) {
            mcp_frame::Frame::Reply(reply) => Some(reply),
            mcp_frame::Frame::Ignore => None,
            mcp_frame::Frame::Call {
                id,
                name,
                arguments,
            } => {
                let result = match self.call(session, &name, arguments).await {
                    Ok(value) => ToolCallResult::ok(&value),
                    Err(error) => ToolCallResult::error(error.to_string()),
                };
                Some(mcp_frame::call_reply(&id, &result))
            }
        }
    }

    // ---- 共用 ----

    /// 会话 → 调用方身份。从 `sessions` 和 `assignments` 表查:角色、任务、当前分派。
    pub(crate) fn caller(&self, _session: &SessionId) -> Result<Caller> {
        let info = self.router.get_session(_session)?;
        match (info.role, info.task, info.assignment) {
            (crate::host::SessionRole::Superagent, Some(task), _) => Ok(Caller::Superagent {
                session: _session.clone(),
                task,
            }),
            (crate::host::SessionRole::Member, Some(task), Some(assignment)) => {
                Ok(Caller::Member {
                    session: _session.clone(),
                    task,
                    assignment,
                })
            }
            _ => Err(Error::Denied("直接对话没有 banzi 工具身份".into())),
        }
    }

    /// 该会话可见的工具(`catalog::tools_for`):需要会话的角色、成员配置、
    /// 是否审查类分派。
    pub fn tools(&self, _session: &SessionId) -> Result<Vec<ToolSpec>> {
        let info = self.router.get_session(_session)?;
        if info.role == crate::host::SessionRole::Direct {
            return Ok(catalog::memory_tools());
        }
        let config = self.config.current();
        let team = config.team(&info.team)?;
        let params = info
            .assignment
            .as_ref()
            .map(|id| {
                let store = &self.orchestrator.store;
                let text: String = store.conn().query_row(
                    "SELECT params FROM assignments WHERE id=?",
                    [crate::store::seq_of(id.as_str())],
                    |r| r.get(0),
                )?;
                serde_json::from_str::<crate::orchestrator::ops::AssignParams>(&text)
                    .map_err(Error::from)
            })
            .transpose()?;
        let tools = catalog::tools_for(
            info.role,
            team,
            team.member(info.member.as_str()),
            params
                .as_ref()
                .is_some_and(|p| p.review_of.as_ref().is_some_and(|v| !v.is_empty())),
            params.as_ref().is_some_and(|p| p.request.is_some()),
        );
        Ok(tools)
    }

    /// 工具名 → 编排操作。返回值序列化后作为工具结果的文本。两条投递路径都到这里。
    pub async fn call(&self, session: &SessionId, name: &str, arguments: Value) -> Result<Value> {
        use catalog as c;
        if !self.tools(session)?.iter().any(|tool| tool.name == name) {
            return Err(Error::Denied(format!("工具 {name} 不在当前会话工具表中")));
        }
        if matches!(name, c::MEMORY_SEARCH | c::MEMORY_READ | c::MEMORY_PROPOSE) {
            let info = self.router.get_session(session)?;
            return match name {
                c::MEMORY_SEARCH => json_of(
                    self.orchestrator
                        .memory
                        .search_blocks(
                            &info.team,
                            arguments["query"]
                                .as_str()
                                .ok_or_else(|| Error::InvalidParams("缺少 query".into()))?,
                            arguments["block"].as_str(),
                            &parse::<Option<Vec<String>>>(arguments["tags"].clone())?
                                .unwrap_or_default(),
                        )
                        .await?,
                ),
                c::MEMORY_READ => {
                    if !arguments["items"].is_null() {
                        if ["block", "path", "layer"]
                            .iter()
                            .any(|key| !arguments[*key].is_null())
                        {
                            return Err(Error::InvalidParams(
                                "items 与单条参数不能同时使用".into(),
                            ));
                        }
                        let items: Vec<crate::memory::ReadItem> =
                            parse(arguments["items"].clone())?;
                        return json_of(
                            self.orchestrator
                                .memory
                                .read_many(&info.team, &items)
                                .await?,
                        );
                    }
                    let path = arguments["path"]
                        .as_str()
                        .ok_or_else(|| Error::InvalidParams("缺少 path".into()))?;
                    let memory = &self.orchestrator.memory;
                    if let Some(block) = arguments["block"].as_str() {
                        json_of(memory.read_block(&info.team, block, path).await?)
                    } else {
                        json_of(
                            memory
                                .read(&info.team, parse(arguments["layer"].clone())?, path)
                                .await?,
                        )
                    }
                }
                _ => json_of(
                    self.orchestrator
                        .propose_memory(session, parse(arguments)?)
                        .await?,
                ),
            };
        }
        if name == c::DISPATCH_CHOICE {
            return json_of(
                self.orchestrator
                    .dispatch_choice(session, parse(arguments)?)?,
            );
        }
        let caller = self.caller(session)?;
        let orch = &self.orchestrator;
        if name == c::REQUEST_DELEGATE {
            let request = orch.request_delegate(caller, parse(arguments)?).await?;
            return Ok(serde_json::json!({"request_id":request.id}));
        }
        // 按会话填入 task;入口层保证进入 orchestrator 时 task 为 Some(见 ops.rs 开头的说明)。
        let with_task = |mut arguments: Value| -> Value {
            let task = match &caller {
                Caller::Superagent { task, .. } | Caller::Member { task, .. } => Some(task.clone()),
                _ => None,
            };
            if let (Some(object), Some(task)) = (arguments.as_object_mut(), task) {
                object.insert("task".into(), json!(task));
            }
            arguments
        };
        let arguments = with_task(arguments);
        let caller = caller.clone();
        match name {
            // ---- superagent ----
            c::VALIDATE_BOARD => json_of(orch.validate_board(caller, parse(arguments)?)?),
            c::EDIT_BOARD => json_of(orch.edit_board(caller, parse(arguments)?).await?),
            c::STATUS => json_of(orch.status(caller, parse(arguments)?).await?),
            c::GET_RESULT => json_of(orch.lookup_result(caller, parse(arguments)?).await?),
            c::SEND_MESSAGE => json_of(orch.send_message(caller, parse(arguments)?).await?),
            c::ASK_ME => json_of(orch.ask_me(caller, parse(arguments)?).await?),
            c::CANCEL_TOOL => json_of(orch.cancel_request(caller, parse(arguments)?).await?),
            c::CANCEL => json_of(orch.cancel_assignment(caller, parse(arguments)?).await?),
            c::REQUEST_ACCESS => json_of(orch.request_access(caller, parse(arguments)?).await?),
            c::DIFF => json_of(orch.diff(caller, parse(arguments)?).await?),
            c::PROPOSE_MERGE => json_of(orch.merge(caller, parse(arguments)?).await?),
            c::FINISH_TASK => json_of(orch.finish(caller, parse(arguments)?).await?),
            c::FAIL_TASK => json_of(orch.fail(caller, parse(arguments)?).await?),
            c::GET_TEAM => orch.get_team(caller).await,
            c::LIST_MEMBERS => Ok(orch.get_team(caller).await?["members"].clone()),
            // ---- 成员 ----
            c::PROPOSE_CARD => json_of(orch.propose_card(caller, parse(arguments)?)?),
            c::REPORT => json_of(orch.report(caller, parse(arguments)?).await?),
            c::TEAM_INFO => json_of(orch.team_info(caller).await?),
            // ---- 其余:成员的命令工具(名字来自项目组配置)----
            // 是否有权调用由 orchestrator 判断;`task` 是上面填进去的,不算工具参数。
            tool => {
                let mut arguments = arguments;
                if let Some(object) = arguments.as_object_mut() {
                    object.remove("task");
                }
                json_of(orch.call_tool(caller, tool, arguments).await?)
            }
        }
    }
}

impl ToolProvider for ToolService {
    fn tools(&self, session: &SessionId) -> Result<Vec<ToolSpec>> {
        ToolService::tools(self, session)
    }

    fn relay(&self, session: &SessionId) -> Result<McpServerSpec> {
        let token = self.issue_token(session)?;
        Self::relay_spec(session, &token, &self.socket)
    }
}

fn parse<T: DeserializeOwned>(arguments: Value) -> Result<T> {
    serde_json::from_value(arguments).map_err(|error| Error::InvalidParams(error.to_string()))
}

fn json_of<T: serde::Serialize>(value: T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}
