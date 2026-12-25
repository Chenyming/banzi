//! 方法分发:一张“方法名 → 调谁”的表。这里不写业务逻辑;某个方法需要超过几行的处理时,
//! 说明这段逻辑该放进 `orchestrator` 或 `router`。
//!
//! 业务方法已接到编排层;新增方法时同步接口文档和协议版本。

use super::methods as m;
use super::types::*;
use super::{Outgoing, PROTOCOL_VERSION};
use crate::config::watch::ConfigHandle;
use crate::config::{AdapterKind, EngineConfig, GlobalConfig, TeamEntry};
use crate::error::{Error, Result};
use crate::host::Host;
use crate::ids::{MemberId, SessionId, TeamId};
use crate::memory::Memory;
use crate::orchestrator::Orchestrator;
use crate::router::{Push, Router};
use crate::store::Store;
use crate::tools::ToolService;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tokio::sync::Notify;

/// daemon 里各模块的句柄;`daemon` 构造,网关的每条连接共享。
pub struct Services {
    pub config: ConfigHandle,
    pub store: Store,
    pub host: Arc<Host>,
    pub router: Arc<Router>,
    pub orchestrator: Arc<Orchestrator>,
    pub memory: Arc<Memory>,
    pub tools: Arc<ToolService>,
    /// `daemon/restart` 触发,`daemon::serve` 等它。
    pub shutdown: Arc<Notify>,
    pub drain: std::sync::atomic::AtomicBool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// 本机 socket:CLI、`banzi acp`、`banzi mcp`。能连上就是我本人,不需要设备令牌。
    Local,
    /// WebSocket:必须带设备令牌。
    Remote,
}

#[derive(Debug, Clone)]
pub enum Identity {
    Me {
        device: String,
    },
    /// `banzi mcp` 转接程序,代表一个 agent 会话;只能调 `mcp/message`。
    Agent {
        session: SessionId,
        token_hash: String,
    },
}

/// 一条连接的状态。
pub struct Conn {
    pub origin: Origin,
    pub identity: Option<Identity>,
    pub subscriptions: BTreeSet<Resource>,
    pub cursors: std::collections::BTreeMap<Resource, u64>,
    pub outbox: std::collections::VecDeque<Outgoing>,
    board_sent: Option<std::time::Instant>,
    pub shutdown_after_reply: bool,
}

impl Conn {
    pub fn new(origin: Origin) -> Self {
        Self {
            origin,
            identity: None,
            subscriptions: BTreeSet::new(),
            cursors: Default::default(),
            outbox: Default::default(),
            board_sent: None,
            shutdown_after_reply: false,
        }
    }
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T> {
    // 允许省略 params:当成空对象解析,这样全是可选字段的参数类型不用特殊处理。
    let params = if params.is_null() {
        Value::Object(Default::default())
    } else {
        params
    };
    serde_json::from_value(params).map_err(|error| Error::InvalidParams(error.to_string()))
}

fn json<T: Serialize>(value: T) -> Result<Value> {
    Ok(serde_json::to_value(value)?)
}

pub async fn dispatch(
    services: &Services,
    conn: &mut Conn,
    method: &str,
    params: Value,
) -> Result<Value> {
    // 分发器覆盖所有 RPC，异步状态按最大的处理分支分配，避免把大对象层层嵌入连接栈。
    Box::pin(dispatch_request(services, conn, method, params)).await
}

async fn dispatch_request(
    services: &Services,
    conn: &mut Conn,
    method: &str,
    params: Value,
) -> Result<Value> {
    if method == m::HELLO {
        return hello(services, conn, parse(params)?);
    }
    let device = match conn.identity.clone() {
        None => return Err(Error::Unauthorized),
        Some(Identity::Agent {
            session,
            token_hash,
        }) => {
            services.tools.verify_hash(&session, &token_hash)?;
            if method != m::MCP_MESSAGE {
                return Err(Error::Denied("agent 连接只能调用 mcp/message".into()));
            }
            let params: McpMessageParams = parse(params)?;
            let reply = services.tools.handle_mcp(&session, params.message).await;
            return json(serde_json::json!({ "message": reply }));
        }
        Some(Identity::Me { device }) => device,
    };
    let me = || Caller::Me {
        device: device.clone(),
    };
    let local_only = || match conn.origin {
        Origin::Local => Ok(()),
        Origin::Remote => Err(Error::Denied("这个方法只能在服务器本机调用".into())),
    };
    let orch = &services.orchestrator;
    let router = &services.router;

    // 先按已匹配的方法解析完整参数。通用会话操作不接受管理员实例。
    let client_session = |id: &SessionId| {
        let info = router.get_session(id)?;
        if info.role == SessionRole::MemoryCurator {
            return Err(Error::unavailable());
        }
        Ok(info)
    };
    if router.is_stopping()
        && matches!(
            method,
            m::SESSIONS_CREATE
                | m::SESSIONS_REOPEN
                | m::SESSIONS_PROMPT
                | m::TASKS_CREATE
                | m::MEMORY_INBOX_SAVE
                | m::INBOX_ARCHIVE
                | m::INBOX_DISCARD
                | m::MEMORY_REFRESH_BASELINE
                | m::MEMORY_FETCH
                | m::MEMORY_INITIALIZE
                | m::MEMORY_MERGE
                | m::MEMORY_CURATOR_SEND
                | m::MEMORY_CURATOR_NEW
                | m::MEMORY_DREAMING
                | m::MEMORY_PUSH
                | m::MEMORY_REGISTER
                | m::MEMORY_CONFIGURE
                | m::MEMORY_MOUNTS
                | m::TASKS_REOPEN
                | m::TASKS_ADD_REQUIREMENT
                | m::TASKS_PROMPT_MEMBER
                | m::TASKS_CHECK_ARCHIVE
                | m::TASKS_PUBLISH
                | m::TEAMS_COMMIT_META
                | m::TASKS_SETTINGS
                | m::TASKS_COMMIT_WORKTREE
                | m::TASKS_UPDATE_CARD_BRIEF
                | m::TASKS_CONTROL_CARD
                | m::TASKS_ASSIGN
                | m::TASKS_HAND_OVER
                | m::TASKS_RECOVER
        )
    {
        return Err(Error::InvalidState("daemon 正在退出,不再接收新轮次".into()));
    }
    match method {
        // ---- 订阅 ----
        m::SUBSCRIBE => {
            let params: SubscribeParams = parse(params)?;
            let resource = Resource::parse(&params.resource)?;
            let cursor = match &resource {
                Resource::Session(id) => client_session(id)?.last_seq,
                Resource::Curator(team, id) => {
                    orch.live_curator(team, id)?;
                    router.get_session(id)?.last_seq
                }
                Resource::Attention => router.attention.cursor()?,
                _ => services.store.last_event_seq()? as u64,
            };
            if params.cursor.is_some_and(|c| c > cursor) {
                return Err(Error::InvalidParams("游标超过当前末尾".into()));
            }
            conn.subscriptions.insert(resource.clone());
            conn.cursors
                .insert(resource.clone(), params.cursor.unwrap_or(cursor));
            replay_resource(services, conn, &resource)?;
            json(SubscribeResult { cursor })
        }
        m::UNSUBSCRIBE => {
            let params: SubscribeParams = parse(params)?;
            let resource = Resource::parse(&params.resource)?;
            conn.subscriptions.remove(&resource);
            conn.cursors.remove(&resource);
            json(Value::Null)
        }

        // ---- 项目组 ----
        m::TEAMS_LIST => json(team_summaries(services)),
        m::TEAMS_GET => {
            let params: TeamRef = parse(params)?;
            team_summaries(services)
                .into_iter()
                .find(|team| team.name == params.team)
                .ok_or_else(|| Error::NotFound(format!("项目组 {}", params.team)))
                .and_then(json)
        }
        m::TEAMS_CHECK => json(TeamsCheckResult {
            teams: team_summaries(services),
            engines: services.host.self_check().await,
        }),

        // ---- 任务 ----
        m::TASKS_SETTINGS => json(orch.set_task_settings(me(), parse(params)?)?),
        m::TASKS_CREATE => json(orch.create_task(me(), parse(params)?).await?),
        m::TASKS_LIST => {
            let params: TasksListParams = parse(params)?;
            let (limit, before) = params.page.bounds(crate::ids::TaskId::PREFIX)?;
            json(orch.task_page(params.team, params.all, before, Some(limit))?)
        }
        m::TASKS_GET | m::TASKS_STATUS => json(orch.status(me(), parse(params)?).await?),
        m::TASKS_CANCEL => {
            let params: CycleRef = parse(params)?;
            json(
                orch.cancel_task(me(), params.task, params.expected_cycle)
                    .await?,
            )
        }
        m::TASKS_TAKE_OVER => {
            let params: TaskRef = parse(params)?;
            json(orch.take_over_task(me(), params.task).await?)
        }
        m::TASKS_HAND_OVER => json(orch.hand_over_task(me(), parse(params)?).await?),
        m::TASKS_SAVE_TEMPLATE => json(orch.save_template(me(), parse(params)?).await?),
        m::TASKS_TRACE => {
            let params: TaskRef = parse(params)?;
            json(orch.trace(params.task).await?)
        }
        m::TASKS_RECOVER => {
            let params: RecoverParams = parse(params)?;
            json(
                orch.recover_task_flow(me(), params.task, params.allow_fresh)
                    .await?,
            )
        }
        m::TASKS_EXPORT | m::TASKS_ARCHIVE => {
            orch.archive_task(
                me(),
                parse::<TaskRef>(params)?.task,
                method == m::TASKS_EXPORT,
            )
            .await
        }
        m::TASKS_REOPEN => json(orch.reopen_task(me(), parse(params)?).await?),
        m::TASKS_PROMPT_MEMBER => json(orch.prompt_member(me(), parse(params)?).await?),
        m::TASKS_ADD_REQUIREMENT => json(orch.add_requirement(me(), parse(params)?)?),
        m::TASKS_CHECK_ARCHIVE => json(orch.check_archive(me(), parse::<TaskRef>(params)?.task)?),
        m::TASKS_PUBLISH_PREVIEW => orch.publish_outcome(me(), parse(params)?, false).await,
        m::TASKS_PUBLISH => orch.publish_outcome(me(), parse(params)?, true).await,

        // ---- 编排(与 MCP 工具同名同参)----
        m::TASKS_UPDATE_CARD_BRIEF => json(orch.update_card_brief(me(), parse(params)?).await?),
        m::TASKS_CONTROL_CARD => json(orch.control_card(me(), parse(params)?).await?),
        m::TASKS_ASSIGN => {
            if ["skills", "tools", "add_dirs", "workdir"]
                .iter()
                .any(|key| params.get(key).is_some())
            {
                return Err(Error::InvalidParams(
                    "技能、工具和目录由成员配置决定".into(),
                ));
            }
            json(orch.assign_card(me(), parse(params)?).await?)
        }
        m::TASKS_REVIEW_DELIVERY => json(orch.review_delivery(me(), parse(params)?).await?),
        m::TASKS_SEND_MESSAGE => json(orch.send_message(me(), parse(params)?).await?),
        m::TASKS_CANCEL_TOOL => json(orch.cancel_request(me(), parse(params)?).await?),
        m::TASKS_CANCEL_ASSIGNMENT => json(orch.cancel_assignment(me(), parse(params)?).await?),
        m::TASKS_GET_RESULT => json(orch.lookup_result(me(), parse(params)?).await?),
        m::TASKS_READ_TRANSCRIPT => json(orch.read_transcript(me(), parse(params)?).await?),
        m::TEAMS_META_CHANGES => orch.meta_changes(me(), parse(params)?).await,
        m::TEAMS_COMMIT_META => orch.commit_meta(me(), parse(params)?).await,
        m::TASKS_WORKTREE_STATUS => {
            orch.worktree_status(me(), parse::<TaskRef>(params)?.task)
                .await
        }
        m::TASKS_WORKTREE_CHANGES => orch.worktree_changes(me(), parse(params)?).await,
        m::TASKS_COMMIT_WORKTREE => orch.commit_worktree(me(), parse(params)?).await,
        m::TASKS_FINISH => json(orch.finish(me(), parse(params)?).await?),
        m::TASKS_FAIL => json(orch.fail(me(), parse(params)?).await?),

        // ---- 待处理项 ----
        m::ATTENTION_LIST => json(router.attention.open_items()?),
        m::ATTENTION_ANSWER => {
            let params: AttentionAnswerParams = parse(params)?;
            json(
                orch.answer_attention(me(), params.id, params.answer)
                    .await?,
            )
        }

        // ---- 总览 ----
        m::BOARD_GET => json(orch.board().await?),

        // ---- 会话 ----
        m::SESSIONS_LIST => {
            let params: SessionsListParams = parse(params)?;
            let (limit, before) = params.page.bounds(crate::ids::SessionId::PREFIX)?;
            json(router.session_page(params.team.as_ref(), params.task.as_ref(), before, limit)?)
        }
        m::SESSIONS_CREATE => json(orch.create_session(me(), parse(params)?).await?),
        m::SESSIONS_MODELS => {
            let p: SessionRef = parse(params)?;
            client_session(&p.session)?;
            json(orch.session_models(&p.session).await?)
        }
        m::SESSIONS_GET => {
            let params: SessionRef = parse(params)?;
            json(client_session(&params.session)?)
        }
        m::SESSIONS_HISTORY => {
            let params: SessionsHistoryParams = parse(params)?;
            client_session(&params.session)?;
            let limit = params.limit.unwrap_or(50).min(500) as usize;
            let router = services.router.clone();
            json(
                tokio::task::spawn_blocking(move || {
                    router.history(&params.session, params.before, limit)
                })
                .await
                .map_err(anyhow::Error::from)??,
            )
        }
        m::SESSIONS_PROMPT => {
            let params: SessionsPromptParams = parse(params)?;
            client_session(&params.session)?;
            json(
                orch.prompt_with_context(
                    me(),
                    params.session,
                    params.content,
                    params.allow_fresh,
                    params.expected_assignment,
                )
                .await?,
            )
        }
        m::SESSIONS_CANCEL => {
            let params: SessionRef = parse(params)?;
            client_session(&params.session)?;
            json(router.cancel(&params.session).await?)
        }
        m::SESSIONS_CLOSE | m::SESSIONS_REOPEN => {
            let params: SessionRef = parse(params)?;
            client_session(&params.session)?;
            json(
                orch.change_member_session(me(), params.session, method == m::SESSIONS_REOPEN)
                    .await?,
            )
        }
        m::SESSIONS_SET_MODEL => {
            let params: SessionsSetModelParams = parse(params)?;
            client_session(&params.session)?;
            json(
                router
                    .set_config(
                        &params.session,
                        crate::event::Settings {
                            model: Some(params.model),
                            ..Default::default()
                        },
                    )
                    .await?,
            )
        }
        m::SESSIONS_SET_MODE => {
            let params: SessionsSetModeParams = parse(params)?;
            client_session(&params.session)?;
            json(
                router
                    .set_config(
                        &params.session,
                        crate::event::Settings {
                            mode: Some(params.mode),
                            ..Default::default()
                        },
                    )
                    .await?,
            )
        }
        m::SESSIONS_SET_THINKING => {
            let params: SessionsSetThinkingParams = parse(params)?;
            client_session(&params.session)?;
            json(
                router
                    .set_config(
                        &params.session,
                        crate::event::Settings {
                            thinking: Some(Some(params.thinking)),
                            ..Default::default()
                        },
                    )
                    .await?,
            )
        }
        m::SESSIONS_RENAME => {
            let params: SessionsRenameParams = parse(params)?;
            client_session(&params.session)?;
            json(router.rename_session(&params.session, &params.title)?)
        }
        m::SESSIONS_TAKE_OVER => {
            let params: SessionRef = parse(params)?;
            client_session(&params.session)?;
            json(orch.take_over_session(me(), params.session).await?)
        }
        m::SESSIONS_HAND_BACK => {
            let params: SessionRef = parse(params)?;
            client_session(&params.session)?;
            json(orch.hand_back_session(me(), params.session).await?)
        }

        // ---- 工作区 ----
        // 限任务目录和登记路径;迁移来源:acp-mux `files.rs`(read_file 的路径解析和大小限制)。
        m::WORKSPACE_BROWSE => {
            let request: super::files::FileRequest = parse(params)?;
            super::files::browse(services, &request.path)
        }
        m::FILES_READ => super::files::read(services, parse(params)?),

        // ---- 记忆 ----
        m::PROMPTS_PREVIEW => {
            let p: TeamMemberParams = parse(params)?;
            json(orch.preview_prompt(&p.team, &p.member)?)
        }
        m::PROMPTS_GET => {
            let p: PromptFileParams = parse(params)?;
            json(orch.prompt_file(p.scope, &p.target)?)
        }
        m::PROMPTS_SAVE => {
            let p: PromptSaveParams = parse(params)?;
            let orch = services.orchestrator.clone();
            tokio::task::spawn_blocking(move || {
                orch.save_prompt(p.file.scope, &p.file.target, &p.previous, &p.content)
            })
            .await
            .map_err(anyhow::Error::from)??;
            json(())
        }
        m::SKILLS_CATALOG => {
            let p: TeamMemberParams = parse(params)?;
            json(orch.skill_catalog(&p.team, &p.member).await?)
        }
        m::SKILLS_SAVE => {
            let p: SkillSaveParams = parse(params)?;
            json(orch.save_skills(&p.target.team, &p.target.member, &p.previous, &p.selected)?)
        }
        m::SKILLS_SYNC => {
            let params: SkillSyncParams = parse(params)?;
            json(orch.sync_skills(me(), &params.team, params.member).await?)
        }
        m::SKILLS_PROPOSALS => {
            let params: SkillProposalsParams = parse(params)?;
            if let Some(id) = params.id {
                let (Some(team), Some(member)) = (params.team, params.member) else {
                    return Err(Error::InvalidParams(
                        "查看提议差异需要 team 和 member".into(),
                    ));
                };
                orch.skill_proposal_diff(me(), &team, &member, &id).await
            } else {
                json(orch.skill_proposals(me(), params.team.as_ref(), params.member.as_ref())?)
            }
        }
        m::SKILLS_DECIDE => {
            let params: SkillDecideParams = parse(params)?;
            json(
                orch.decide_skill(
                    me(),
                    &params.team,
                    &params.member,
                    &params.id,
                    params.accept,
                    params.reason.as_deref(),
                    params.push,
                )
                .await?,
            )
        }
        m::SKILLS_PUSH => {
            let params: SkillPushParams = parse(params)?;
            json(
                orch.push_skill(me(), &params.team, &params.member, &params.id)
                    .await?,
            )
        }
        m::MEMORY_BLOCKS => orch.memory_blocks(parse(params)?).await,
        m::MEMORY_DESCRIBE => orch.memory_describe(parse(params)?).await,
        m::MEMORY_SEARCH | m::MEMORY_BROWSE => json(orch.memory_search(parse(params)?).await?),
        m::MEMORY_READ => orch.memory_read(parse(params)?).await,
        m::MEMORY_HISTORY => orch.memory_history(parse(params)?).await,
        m::MEMORY_FETCH => orch.memory_fetch(me(), parse(params)?).await,
        m::MEMORY_INITIALIZE_PREVIEW => orch.memory_initialize_preview(me(), parse(params)?).await,
        m::MEMORY_INITIALIZE => orch.memory_initialize(me(), parse(params)?).await,
        m::MEMORY_MERGE_PREVIEW => orch.memory_merge_preview(me(), parse(params)?).await,
        m::MEMORY_MERGE => orch.memory_merge(me(), parse(params)?).await,
        m::MEMORY_PUSH_PREVIEW => orch.memory_push_preview(me(), parse(params)?).await,
        m::MEMORY_PUSH => orch.memory_push(me(), parse(params)?).await,
        m::MEMORY_MOUNTS => json(orch.memory_mounts(me(), parse(params)?).await?),
        m::MEMORY_BRANCHES => json(orch.memory_branches(me(), parse(params)?).await?),
        m::MEMORY_REGISTER => json(orch.memory_register(me(), parse(params)?).await?),
        m::MEMORY_REVIEWS => json(orch.memory_reviews(parse(params)?)?),
        m::MEMORY_CONFIGURE => orch.memory_configure(me(), parse(params)?).await,
        m::INBOX_LIST => orch.memory_list_drafts(parse(params)?),
        m::INBOX_READ => orch.memory_draft(parse(params)?).await,
        m::MEMORY_INBOX_SAVE => orch.memory_save(me(), parse(params)?).await,
        m::MEMORY_INBOX_DIFF => orch.memory_diff(parse(params)?).await,
        m::MEMORY_REFRESH_BASELINE => orch.memory_refresh(me(), parse(params)?).await,
        m::MEMORY_INBOX_PREVIEW => orch.memory_preview(me(), parse(params)?).await,
        m::INBOX_ARCHIVE => orch.memory_archive(me(), parse(params)?).await,
        m::INBOX_DISCARD => orch.memory_discard(me(), parse(params)?),
        m::MEMORY_RECONCILE => orch.reconcile_memory(&parse::<TeamRef>(params)?.team).await,
        m::MEMORY_CURATOR_GET => orch.curator_get(&parse::<TeamRef>(params)?.team).await,
        m::MEMORY_CURATOR_PREVIEW => orch.curator_preview(me(), parse(params)?).await,
        m::MEMORY_CURATOR_SEND | m::MEMORY_DREAMING => {
            orch.curator_send(me(), parse(params)?, method == m::MEMORY_DREAMING)
                .await
        }
        m::MEMORY_CURATOR_NEW | m::MEMORY_CURATOR_CLOSE => {
            orch.curator_change(me(), parse(params)?, method == m::MEMORY_CURATOR_NEW)
                .await
        }
        m::MEMORY_CURATOR_STOP => orch.curator_stop(me(), parse(params)?).await,

        // ---- 熔断 ----
        m::BREAKERS_LIST => json(orch.breakers().await?),
        m::BREAKERS_RESET => {
            let params: BreakersResetParams = parse(params)?;
            json(orch.reset_breaker(me(), params.target).await?)
        }

        // ---- 设备(本机)----
        m::DEVICES_ADD => {
            local_only()?;
            let params: DevicesAddParams = parse(params)?;
            let (token, link) = orch.add_device(me(), &params.name, params.url.as_deref())?;
            json(DevicesAddResult {
                name: params.name,
                token,
                link,
            })
        }
        m::DEVICES_LIST => {
            local_only()?;
            json(services.store.list_devices()?)
        }
        m::DEVICES_REVOKE => {
            local_only()?;
            let params: DevicesAddParams = parse(params)?;
            json(services.store.revoke_device(&params.name)?)
        }

        // ---- 服务管理(本机)----
        m::DAEMON_RELOAD => {
            let orch = services.orchestrator.clone();
            let result = tokio::task::spawn_blocking(move || orch.reload_config())
                .await
                .map_err(anyhow::Error::from)??;
            if result.ok {
                services.orchestrator.initialize_memory().await;
            }
            json(result)
        }
        m::CONFIG_INDEX => {
            let dirs = services.config.dirs();
            let value = tokio::task::spawn_blocking(move || {
                serde_json::to_value(crate::config::editor::index(&dirs)?)
                    .map_err(crate::Error::from)
            })
            .await
            .map_err(anyhow::Error::from)??;
            Ok(value)
        }
        m::CONFIG_SCHEMA => Ok(crate::config::editor::schema()),
        m::CONFIG_READ => {
            let params: ConfigFileParams = parse(params)?;
            let dirs = services.config.dirs();
            tokio::task::spawn_blocking(move || crate::config::editor::read(&dirs, &params.file))
                .await
                .map_err(anyhow::Error::from)?
        }
        m::CONFIG_RENDER => {
            let params: ConfigRenderParams = parse(params)?;
            Ok(crate::config::editor::render(&params.text, params.changes)?)
        }
        m::CONFIG_SAVE => {
            let params: ConfigSaveParams = parse(params)?;
            let dirs = services.config.dirs();
            tokio::task::spawn_blocking(move || {
                crate::config::editor::save_rendered(
                    &dirs,
                    &params.file,
                    params.previous.as_deref(),
                    &params.text,
                    params.changes,
                )
            })
            .await
            .map_err(anyhow::Error::from)?
        }
        m::CONFIG_CHECK => {
            let dirs = services.config.dirs();
            tokio::task::spawn_blocking(move || Ok(crate::config::editor::check(&dirs)))
                .await
                .map_err(anyhow::Error::from)?
        }
        m::CONFIG_MODELS => {
            let params: ConfigModelsParams = parse(params)?;
            let name = params.engine_name.trim().to_owned();
            if name.is_empty() {
                return Err(Error::InvalidParams(
                    "请先保存 config.toml 后再查询模型".into(),
                ));
            }
            let dirs = services.config.dirs();
            let read_dirs = dirs.clone();
            let requested_auth_home = params.auth_home;
            let name_for_error = name.clone();
            let (engine, auth_home, discovery_options) = tokio::task::spawn_blocking(move || {
                let _config_lock = crate::config::editor::lock(&read_dirs)?;
                let global: GlobalConfig = crate::config::read_toml(&read_dirs.global_config())?;
                global.validate()?;
                let engine = global.engines.get(&name).ok_or_else(|| {
                    Error::InvalidParams(format!(
                        "未找到已保存的引擎 {name_for_error}，请先保存 config.toml"
                    ))
                })?;
                let auth_home =
                    saved_model_auth_home(&global, &name, engine, requested_auth_home.as_deref())?;
                let discovery_options = global.model_discovery_options(&name);
                Ok::<_, Error>((engine.clone(), auth_home, discovery_options))
            })
            .await
            .map_err(anyhow::Error::from)??;
            let result = tokio::time::timeout(std::time::Duration::from_secs(30), async {
                let mut supported = false;
                let mut models = BTreeMap::new();
                for options in discovery_options {
                    let (available, entries) = crate::engine::query_models(
                        &engine,
                        Some(&dirs),
                        auth_home.clone(),
                        options,
                    )
                    .await?;
                    supported |= available;
                    for model in entries {
                        models.entry(model.id.clone()).or_insert(model);
                    }
                }
                Ok::<_, Error>((supported, models.into_values().collect::<Vec<_>>()))
            })
            .await
            .map_err(|_| Error::InvalidState("模型查询超时，适配器已停止等待".into()))??;
            Ok(serde_json::json!({"supported": result.0, "models": result.1}))
        }
        m::DAEMON_RESTART => {
            local_only()?;
            let params: DaemonRestartParams = parse(params)?;
            services
                .drain
                .store(params.drain, std::sync::atomic::Ordering::Release);
            router.begin_shutdown();
            conn.shutdown_after_reply = true;
            json(Value::Null)
        }

        m::MCP_MESSAGE => Err(Error::Denied("mcp/message 只给 banzi mcp 转接程序".into())),
        other => Err(Error::MethodNotFound(other.to_owned())),
    }
}

fn saved_model_auth_home(
    global: &GlobalConfig,
    engine_name: &str,
    engine: &EngineConfig,
    requested: Option<&str>,
) -> Result<Option<std::path::PathBuf>> {
    let mut allowed = Vec::new();
    match engine.adapter {
        AdapterKind::CodexAppServer => {
            allowed.push(crate::paths::expand_tilde(&global.auth.codex_home));
        }
        AdapterKind::ClaudeHeadless => {
            allowed.push(crate::paths::expand_tilde(&global.auth.claude_home));
        }
        AdapterKind::Pi => {
            for agent in global
                .agents
                .values()
                .filter(|agent| agent.engine == engine_name)
            {
                if let Some(path) = agent.options.get("auth_home").and_then(Value::as_str) {
                    allowed.push(crate::paths::expand_tilde(path));
                }
            }
        }
        AdapterKind::AgyHeadless | AdapterKind::External | AdapterKind::Fake => {}
    }
    allowed.sort();
    allowed.dedup();
    let requested = requested.map(str::trim).filter(|value| !value.is_empty());
    match requested {
        None => Ok(allowed.first().cloned()),
        Some(value) => {
            let path = crate::paths::expand_tilde(value);
            if allowed.iter().any(|candidate| candidate == &path) {
                Ok(Some(path))
            } else {
                Err(Error::InvalidParams(
                    "auth_home 必须来自已保存配置中的认证目录".into(),
                ))
            }
        }
    }
}

fn hello(services: &Services, conn: &mut Conn, params: HelloParams) -> Result<Value> {
    if params.protocol != PROTOCOL_VERSION {
        return Err(Error::VersionMismatch {
            client: params.protocol,
            server: PROTOCOL_VERSION,
        });
    }
    let identity = match (conn.origin, params.mcp, params.token) {
        (Origin::Local, Some(mcp), _) => {
            services.tools.verify(&mcp.session, &mcp.token)?;
            Identity::Agent {
                token_hash: crate::store::devices::token_hash(&mcp.token),
                session: mcp.session,
            }
        }
        (Origin::Local, None, _) => Identity::Me {
            device: "local".into(),
        },
        (Origin::Remote, _, Some(token)) => match services.store.verify_device(&token)? {
            Some(device) => Identity::Me { device },
            None => return Err(Error::Unauthorized),
        },
        (Origin::Remote, _, None) => return Err(Error::Unauthorized),
    };
    let device = match &identity {
        Identity::Me { device } => device.clone(),
        Identity::Agent { session, .. } => format!("agent:{session}"),
    };
    conn.identity = Some(identity);
    json(HelloResult {
        server_id: services.store.server_id()?,
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: PROTOCOL_VERSION,
        device,
        // 每完成一个方法分组就加到这里(接口文档同步)。
        capabilities: [
            "teams",
            "sessions",
            "attention",
            "tasks",
            "board",
            "memory",
            "memory_blocks",
            "memory_curator",
            "memory_reference",
            "files",
            "breakers",
            "skills",
            "prompts",
        ]
        .map(str::to_owned)
        .to_vec(),
    })
}

fn team_summaries(services: &Services) -> Vec<TeamSummary> {
    let config = services.config.current();
    config
        .teams
        .iter()
        .map(|(name, entry)| match entry {
            TeamEntry::Ok(team) => TeamSummary {
                name: name.clone(),
                aliases: team.aliases.clone(),
                ok: true,
                errors: Vec::new(),
                superagent: config
                    .global
                    .superagent_agent(team)
                    .ok()
                    .map(|(name, _)| name.to_owned()),
                members: team
                    .members
                    .iter()
                    .map(|member| MemberSummary {
                        id: MemberId::from(member.id.as_str()),
                        description: config.global.description_of(member).to_owned(),
                        agent: member.agent.clone(),
                        engine: config
                            .global
                            .agents
                            .get(&member.agent)
                            .map(|agent| agent.engine.clone())
                            .unwrap_or_default(),
                        add_dirs: member.external_access(team),
                        tools: member.tools.clone(),
                        allow_delegate: member.allow_delegate,
                    })
                    .collect(),
                repo: Some(RepoSummary {
                    path: {
                        let repo = services.orchestrator.dirs.public(name);
                        repo.canonicalize().unwrap_or(repo)
                    },
                    config: team.repo.clone(),
                }),
                roots: team
                    .roots
                    .iter()
                    .map(|(name, root)| RootSummary {
                        name: name.clone(),
                        path: crate::paths::expand_tilde(&root.path),
                        max_access: root.max_access,
                    })
                    .collect(),
                templates: team.templates.iter().map(|t| t.id.clone()).collect(),
            },
            TeamEntry::Broken { errors } => TeamSummary {
                name: TeamId::from(name.as_str()),
                aliases: Vec::new(),
                ok: false,
                errors: errors.clone(),
                superagent: None,
                members: Vec::new(),
                templates: Vec::new(),
                repo: None,
                roots: Vec::new(),
            },
        })
        .collect()
}

/// 把推送总线上的一条消息转成这条连接该收到的通知;没订阅对应资源时返回 None。
/// `sessions/changed` 不需要订阅:会话列表是所有“我”的连接都关心的(沿用 acp-mux 的做法)。
pub fn notification_for(conn: &mut Conn, push: &Push) -> Option<Outgoing> {
    if !matches!(conn.identity, Some(Identity::Me { .. })) {
        return None;
    }
    if let Push::SessionEvent(event) = push {
        let resource = conn
            .subscriptions
            .iter()
            .find(|r| matches!(r,Resource::Curator(_,s) if s==&event.session))
            .cloned()
            .unwrap_or_else(|| Resource::Session(event.session.clone()));
        if !conn.subscriptions.contains(&resource) {
            return None;
        }
        let cursor = conn.cursors.entry(resource).or_default();
        if event.seq <= *cursor {
            return None;
        }
        *cursor = event.seq;
    }
    let subscribed = |resource: Resource| {
        conn.subscriptions.contains(&resource)
            || matches!(&resource,Resource::Session(id) if conn.subscriptions.iter().any(|r|matches!(r,Resource::Curator(_,s) if s==id)))
    };
    match push {
        Push::SessionEvent(event) if subscribed(Resource::Session(event.session.clone())) => Some(
            Outgoing::notification(m::N_SESSIONS_EVENT, to_json(event.as_ref())),
        ),
        Push::TurnState {
            session,
            state,
            stop_reason,
            error,
        } if subscribed(Resource::Session(session.clone())) => Some(Outgoing::notification(
            m::N_SESSIONS_TURN_STATE,
            serde_json::json!({ "session": session, "state": state, "stop_reason": stop_reason, "error":error }),
        )),
        Push::SessionsChanged(info) if info.role != SessionRole::MemoryCurator => Some(
            Outgoing::notification(m::N_SESSIONS_CHANGED, to_json(info.as_ref())),
        ),
        Push::AttentionAdded(item) if subscribed(Resource::Attention) => Some(
            Outgoing::notification(m::N_ATTENTION_ADDED, to_json(item.as_ref())),
        ),
        Push::AttentionResolved(item) if subscribed(Resource::Attention) => Some(
            Outgoing::notification(m::N_ATTENTION_RESOLVED, to_json(item.as_ref())),
        ),
        Push::TaskUpdated { task, seq } if subscribed(Resource::Task(task.clone())) => {
            Some(Outgoing::notification(
                m::N_TASKS_UPDATED,
                serde_json::json!({ "task": task, "cursor": seq }),
            ))
        }
        Push::BoardUpdated { seq } if subscribed(Resource::Board) => Some(Outgoing::notification(
            m::N_BOARD_UPDATED,
            serde_json::json!({ "cursor": seq }),
        )),
        Push::ConfigChanged(outcome) => Some(Outgoing::notification(
            m::N_CONFIG_CHANGED,
            to_json(outcome.as_ref()),
        )),
        _ => None,
    }
}

/// 这些类型的序列化不会失败(都是普通结构体);万一失败发 null,而不是断开连接。
fn to_json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// 会话补发与实时推送共用游标过滤;即使广播乱序也先从持久日志按序补齐。
pub fn replay_resource(services: &Services, conn: &mut Conn, resource: &Resource) -> Result<()> {
    let cursor = *conn.cursors.get(resource).unwrap_or(&0);
    match resource {
        Resource::Session(session) | Resource::Curator(_, session) => {
            if let Resource::Curator(team, _) = resource
                && services.orchestrator.live_curator(team, session).is_err()
            {
                conn.subscriptions.remove(resource);
                conn.cursors.remove(resource);
                return Ok(());
            }
            for event in services.router.events_after(session, cursor)? {
                if let Some(outgoing) = notification_for(conn, &Push::SessionEvent(Arc::new(event)))
                {
                    conn.outbox.push_back(outgoing);
                }
            }
        }
        Resource::Attention => {
            for (seq, method, mut item) in services.router.attention.events_after(cursor)? {
                item["cursor"] = serde_json::json!(seq);
                conn.outbox.push_back(Outgoing::notification(
                    if method == m::N_ATTENTION_ADDED {
                        m::N_ATTENTION_ADDED
                    } else {
                        m::N_ATTENTION_RESOLVED
                    },
                    item,
                ));
                conn.cursors.insert(resource.clone(), seq);
            }
        }
        Resource::Board | Resource::Task(_) => {
            if matches!(resource, Resource::Board)
                && conn
                    .board_sent
                    .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1))
            {
                return Ok(());
            }
            let seq: u64 = match resource {
                Resource::Task(task) => services.store.conn().query_row(
                    "SELECT coalesce(max(seq),0) FROM events WHERE task_id=?",
                    [crate::store::seq_of(task.as_str())],
                    |r| r.get::<_, i64>(0).map(|v| v as u64),
                )?,
                _ => services.store.last_event_seq()? as u64,
            };
            if seq > cursor {
                let (method, params) = match resource {
                    Resource::Task(task) => (
                        m::N_TASKS_UPDATED,
                        serde_json::json!({"task":task,"cursor":seq}),
                    ),
                    _ => (m::N_BOARD_UPDATED, serde_json::json!({"cursor":seq})),
                };
                conn.outbox
                    .push_back(Outgoing::notification(method, params));
                conn.cursors.insert(resource.clone(), seq);
                if matches!(resource, Resource::Board) {
                    conn.board_sent = Some(std::time::Instant::now());
                }
            }
        }
    }
    Ok(())
}
pub fn replay_subscriptions(services: &Services, conn: &mut Conn) -> Result<()> {
    for resource in conn.subscriptions.clone() {
        replay_resource(services, conn, &resource)?;
    }
    Ok(())
}
