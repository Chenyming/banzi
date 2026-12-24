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
//! - 工具表按会话现算([`ToolService::tools`]):角色和成员配置。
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
        turn: Option<String>,
        caller: Result<Caller>,
        request: ToolCallRequest,
    ) {
        let outcome = match (request.name.as_str(), caller) {
            (catalog::REPORT, Ok(caller)) => match parse(request.arguments) {
                Ok(params) => self
                    .orchestrator
                    .report_at(caller, generation, params)
                    .await
                    .and_then(json_of),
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
            _ => {
                self.call_observed(session, &request.name, request.arguments, generation, turn)
                    .await
            }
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

    /// 同一成员跨卡复用会话。工具目录由岗位决定，具体资源访问由当前分派授权。
    pub fn tools(&self, session: &SessionId) -> Result<Vec<ToolSpec>> {
        let info = self.router.get_session(session)?;
        if info.role == crate::host::SessionRole::Direct {
            return Ok(catalog::memory_tools());
        }
        let config = self.config.current();
        let team = config.team(&info.team)?;
        Ok(catalog::tools_for(
            info.role,
            team,
            team.member(info.member.as_str()),
        ))
    }

    /// 工具名 → 编排操作。返回值序列化后作为工具结果的文本。两条投递路径都到这里。
    pub async fn call(&self, session: &SessionId, name: &str, arguments: Value) -> Result<Value> {
        self.call_observed(
            session,
            name,
            arguments,
            self.router.generation(session)?,
            self.router.active_turn(session)?,
        )
        .await
    }

    async fn call_observed(
        &self,
        session: &SessionId,
        name: &str,
        arguments: Value,
        generation: i64,
        turn: Option<String>,
    ) -> Result<Value> {
        use catalog as c;
        if !self.router.is_current_generation(session, generation)
            || self.router.get_session(session)?.status == crate::router::SessionStatus::Closed
        {
            return Err(Error::Denied("工具调用会话已失效".into()));
        }
        if !self.tools(session)?.iter().any(|tool| tool.name == name) {
            return Err(Error::Denied(format!("工具 {name} 不在当前会话工具表中")));
        }
        if matches!(name, c::SKILL_READ | c::SKILL_PROPOSE | c::SKILL_PROPOSALS) {
            let info = self.router.get_session(session)?;
            let config = self.config.current();
            let team = config.team(&info.team)?;
            let member = team.member(info.member.as_str());
            let selected_skills = if info.member == crate::ids::MemberId::superagent() {
                &team.superagent.skills
            } else {
                &member
                    .ok_or_else(|| Error::Denied("当前会话不是成员岗位".into()))?
                    .skills
            };
            if name == c::SKILL_READ {
                let skill = arguments["skill"]
                    .as_str()
                    .ok_or_else(|| Error::InvalidParams("缺少 skill".into()))?;
                if !selected_skills.iter().any(|selected| selected == skill) {
                    return Err(Error::Denied("只能读取当前岗位已暴露的 Skill".into()));
                }
                let relative = arguments["path"].as_str().unwrap_or("SKILL.md");
                let (relative, loaded) = crate::skills::read_resource(
                    &self
                        .orchestrator
                        .dirs
                        .member_skills(&info.team, &info.member),
                    skill,
                    relative,
                )?;
                return Ok(
                    json!({"skill":skill,"path":relative,"content":loaded.content,"digest":loaded.digest,"commit":loaded.commit}),
                );
            }
            if name == c::SKILL_PROPOSALS {
                let root = self
                    .orchestrator
                    .dirs
                    .skill_proposals(&info.team, &info.member);
                let mut result = Vec::new();
                if let Ok(entries) = std::fs::read_dir(root) {
                    for entry in entries {
                        let entry = entry?;
                        if entry.path().extension().is_some_and(|ext| ext == "json") {
                            match std::fs::read(entry.path())
                                .ok()
                                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                            {
                                Some(record) => result.push(record),
                                None => {
                                    tracing::warn!(path = %entry.path().display(), "跳过损坏的 Skill 提议记录")
                                }
                            }
                        }
                    }
                }
                result.sort_by(|a, b| a["created_at"].as_str().cmp(&b["created_at"].as_str()));
                return Ok(Value::Array(result));
            }
            let member = member.ok_or_else(|| Error::Denied("当前会话不是普通成员".into()))?;
            if !member.allow_skill_propose || member.role.is_some() {
                return Err(Error::Denied("当前成员未开启 Skill 提议".into()));
            }
            let kind = arguments["kind"]
                .as_str()
                .ok_or_else(|| Error::InvalidParams("缺少 kind".into()))?;
            if !matches!(kind, "create" | "update" | "delete" | "rename") {
                return Err(Error::InvalidParams("无效 Skill 提议类型".into()));
            }
            let skill = arguments["skill"]
                .as_str()
                .ok_or_else(|| Error::InvalidParams("缺少 skill".into()))?;
            let (source, old_name) = crate::skills::parse_skill_ref(skill)?;
            let selected = member.skills.iter().any(|item| item == skill);
            if kind == "create" {
                if !member.skill_sources.iter().any(|item| item == source) {
                    return Err(Error::Denied("新 Skill 目标来源未授权".into()));
                }
                if selected {
                    return Err(Error::InvalidState("Skill 已在当前岗位清单中".into()));
                }
            } else if !selected {
                return Err(Error::Denied(
                    "更新、删除和重命名只能操作已暴露 Skill".into(),
                ));
            }
            let target_name = if kind == "rename" {
                arguments["new_name"]
                    .as_str()
                    .ok_or_else(|| Error::InvalidParams("重命名缺少 new_name".into()))?
            } else {
                old_name
            };
            if !crate::skills::valid_skill_name(target_name) {
                return Err(Error::InvalidParams("无效 Skill 名称".into()));
            }
            let bundle = arguments["bundle_path"].as_str();
            let proposal_root = self
                .orchestrator
                .dirs
                .skill_proposals(&info.team, &info.member);
            std::fs::create_dir_all(&proposal_root)?;
            let mut id;
            loop {
                id = format!("p_{}", crate::store::devices::random_token()?);
                if !proposal_root.join(&id).exists()
                    && !proposal_root.join(format!("{id}.json")).exists()
                {
                    break;
                }
            }
            let skill_root = self
                .orchestrator
                .dirs
                .member_skills(&info.team, &info.member);
            let baseline = crate::skills::read_manifest(&skill_root)?
                .and_then(|manifest| {
                    manifest
                        .skills
                        .into_iter()
                        .find(|item| item.source == source && item.name == old_name)
                })
                .map(|item| json!({"commit":item.commit,"digest":item.digest}));
            if kind != "create" && baseline.is_none() {
                return Err(Error::InvalidState(
                    "当前 Skill 没有同步基线，请先同步后再提交提议".into(),
                ));
            }
            let mut bundle_digest = None;
            if kind != "delete" {
                let bundle =
                    bundle.ok_or_else(|| Error::InvalidParams("提议缺少 bundle_path".into()))?;
                let source_path = std::path::PathBuf::from(bundle);
                let source_path = if source_path.is_relative() {
                    info.cwd.join(source_path)
                } else {
                    source_path
                };
                let source_path = source_path.canonicalize().map_err(|error| {
                    Error::InvalidParams(format!("技能 bundle_path 无法读取: {error}"))
                })?;
                let workdir = info.cwd.canonicalize()?;
                if !source_path.starts_with(&workdir) {
                    return Err(Error::Denied("技能 bundle_path 不在当前工作区内".into()));
                }
                let stage = tempfile::tempdir_in(&proposal_root)?;
                let staged_bundle = stage.path().join("bundle");
                crate::skills::copy_package(&source_path, &staged_bundle, &config.global.skills)?;
                let stage_root = stage.path().to_path_buf();
                let digest = crate::skills::validate_bundle_path(
                    &staged_bundle,
                    std::slice::from_ref(&stage_root),
                    target_name,
                    &config.global.skills,
                )?;
                std::fs::rename(&staged_bundle, proposal_root.join(&id))?;
                bundle_digest = Some(digest);
            }
            let record = json!({"id":id,"kind":kind,"skill":skill,"target":format!("{source}/{target_name}"),"created_at":chrono::Utc::now().to_rfc3339(),"status":"pending","team":info.team,"member":info.member,"session":info.id,"baseline":baseline,"bundle_digest":bundle_digest});
            let record_path = proposal_root.join(format!("{id}.json"));
            let mut record_file = tempfile::NamedTempFile::new_in(&proposal_root)?;
            use std::io::Write;
            record_file.write_all(&serde_json::to_vec_pretty(&record)?)?;
            record_file.as_file().sync_all()?;
            record_file
                .persist_noclobber(record_path)
                .map_err(|error| error.error)?;
            return Ok(record);
        }
        if matches!(
            name,
            c::MEMORY_LIST
                | c::MEMORY_DESCRIBE
                | c::MEMORY_SEARCH
                | c::MEMORY_READ
                | c::MEMORY_PROPOSE
        ) {
            let info = self.router.get_session(session)?;
            let memory = self.orchestrator.session_memory(session)?;
            return match name {
                c::MEMORY_LIST => json_of(memory.list_blocks(&info.team, None, false).await?),
                c::MEMORY_DESCRIBE => {
                    let block = arguments["block"]
                        .as_str()
                        .ok_or_else(|| Error::InvalidParams("缺少 block".into()))?;
                    json_of(
                        memory
                            .list_blocks(&info.team, Some(block), false)
                            .await?
                            .pop(),
                    )
                }
                c::MEMORY_SEARCH => json_of(
                    memory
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
                        if ["block", "key", "path", "layer"]
                            .iter()
                            .any(|key| !arguments[*key].is_null())
                        {
                            return Err(Error::InvalidParams(
                                "items 与单条参数不能同时使用".into(),
                            ));
                        }
                        let items: Vec<crate::memory::ReadItem> =
                            parse(arguments["items"].clone())?;
                        return memory.agent_entries(&info.team, &items).await;
                    }
                    let path = arguments["path"]
                        .as_str()
                        .or_else(|| arguments["key"].as_str())
                        .ok_or_else(|| Error::InvalidParams("缺少 path".into()))?;
                    if let Some(block) = arguments["block"].as_str() {
                        memory.agent_entry(&info.team, block, path).await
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
                        .propose_to_block(session, parse(arguments.clone())?, parse(arguments)?)
                        .await?,
                ),
            };
        }
        let orch = &self.orchestrator;
        if name == c::TEAM_INFO {
            return json_of(orch.member_team_info(session)?);
        }
        let caller = self.caller(session)?;
        if matches!(name, c::WORKSPACE_LIST | c::WORKSPACE_READ) {
            return orch.inspect_workspace(caller, parse(arguments)?, name == c::WORKSPACE_READ);
        }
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
            c::ASSIGN_CARD => json_of(orch.dispatch_card(caller, parse(arguments)?).await?),
            c::STATUS => json_of(orch.status(caller, parse(arguments)?).await?),
            c::GET_RESULT => json_of(orch.lookup_result(caller, parse(arguments)?).await?),
            c::ASK_ME => json_of(orch.ask_me(caller, parse(arguments)?).await?),
            c::REQUEST_ACCESS => json_of(orch.request_access(caller, parse(arguments)?).await?),
            c::GET_TEAM => orch.get_team(caller).await,
            c::LIST_MEMBERS => Ok(orch.get_team(caller).await?["members"].clone()),
            // ---- 成员 ----
            c::REPORT => json_of(orch.report(caller, parse(arguments)?).await?),
            // ---- 其余:成员的命令工具(名字来自项目组配置)----
            // 是否有权调用由 orchestrator 判断;`task` 是上面填进去的,不算工具参数。
            tool => {
                let mut arguments = arguments;
                if let Some(object) = arguments.as_object_mut() {
                    object.remove("task");
                }
                json_of(
                    orch.enqueue_command(caller, tool, arguments, generation, turn)
                        .await?,
                )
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
