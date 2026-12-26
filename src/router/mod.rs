//! 会话路由(方案第 1 节 `router`;迁移来源:acp-mux `router.rs`、`session.rs`、`snapshot.rs`)。
//!
//! 负责:
//! - 会话登记表(SQLite `sessions`)和会话信息(R-API-6);
//! - 会话流:给每个事件编 seq、写快照、推给订阅者;重放和历史分页(R-REC-1、R-API-4);
//! - **所有 prompt 的唯一入口** [`Router::prompt`]:记录用户消息及来源(R-AUTH-7)、
//!   会话忙时排队(排队发送),再交给 `host`;
//! - 轮次状态;
//! - 待处理项登记表([`attention`]):先到者生效、推送“已处理(由谁)”(R-API-5、R-AUTH-8);
//! - 推送总线 [`Push`]:网关的每个连接订阅它,按自己的订阅集过滤。
//!
//! 不负责:任何编排判断。待处理项被应答后该发生什么(放行工具、批准计划、执行合并)
//! 由 `orchestrator` 处理,这里只管登记、去重和广播。
//!
//! 与 acp-mux 的差异:那里一个 3.9k 行的单线程事件循环同时管 agent 的 RPC、客户端和会话;
//! 这里 agent 侧的 RPC 已经被引擎适配器吸收,router 只剩会话和订阅,迁移时按上面的职责
//! 拆成 `mod.rs`(登记、prompt 队列)、`snapshot.rs`、`attention.rs` 三个文件即可。

pub mod attention;
pub mod delivery;
mod diagnostics;
pub mod snapshot;

use crate::error::{Error, Result};
use crate::event::{
    CompletionReason, EventPayload, Prompt, PromptBlock, SessionEvent, Settings, Source, StopReason,
};
use crate::host::{Host, SessionRole};
use crate::ids::{AssignmentId, InstanceId, MemberId, SessionId, TaskId, TeamId};
use crate::store::Store;
use crate::store::seq_of;
use attention::AttentionItem;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use tokio::sync::broadcast;

/// 一次投递的最终用量。费用来自适配器，Token 用量独立折算。
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct TurnUsage {
    pub tokens: Option<crate::event::TokenUsage>,
    pub cost_usd: Option<f64>,
}

/// 会话信息(R-API-6)。`sessions/list`、`sessions/get`、`sessions/changed` 都用它。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub cycle: Option<u32>,
    pub id: SessionId,
    pub team: TeamId,
    pub member: MemberId,
    pub status: SessionStatus,
    #[serde(default)]
    pub input_blocked: Option<String>,
    pub reopen_blocked: bool,
    pub mode_reason: Option<String>,
    pub task: Option<TaskId>,
    /// 轮次绑定或当前活动分派。
    pub assignment: Option<AssignmentId>,
    pub role: SessionRole,
    /// 所属任务的驱动方;直接对话为 None。字符串取值见 `orchestrator::task::Driver`。
    pub driver: Option<String>,
    /// 会话级接管(R-AUTH-6)。
    pub taken_over: bool,
    pub title: String,
    pub cwd: std::path::PathBuf,
    pub settings: crate::event::Settings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<crate::engine::Capabilities>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_modes: Option<Vec<String>>,
    pub created_at: String,
    pub updated_at: String,
    /// 当前活动:最近工具调用标题,或“思考中”“输出中”。
    pub activity: Option<String>,
    pub turn: TurnState,
    /// 最新 seq,即 `session:<id>` 资源的当前游标。
    pub last_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Active,
    Dormant,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    Idle,
    Running,
    /// 运行中且有权限请求或提问在等回答。
    WaitingForInput,
}

/// 新建会话登记所需的字段。进程由调用方另行通过 `host` 启动。
#[derive(Debug, Clone)]
pub struct NewSession {
    pub team: TeamId,
    pub instance: InstanceId,
    pub role: SessionRole,
    pub task: Option<TaskId>,
    pub engine: String,
    pub cwd: std::path::PathBuf,
    pub title: Option<String>,
}

/// 服务端推给客户端的通知。网关把它映射成 banzi 协议的通知方法(`api::methods`)。
#[derive(Debug, Clone)]
pub enum Push {
    /// `sessions/event`,资源 `session:<id>`。
    SessionEvent(Arc<SessionEvent>),
    /// `sessions/changed`:新建、关闭、改名、接管状态变化。
    SessionsChanged(Arc<SessionInfo>),
    /// `sessions/turn_state`。
    TurnState {
        session: SessionId,
        state: TurnState,
        stop_reason: Option<crate::event::StopReason>,
        error: Option<String>,
    },
    /// `attention/added`,资源 `attention`。
    AttentionAdded(Arc<AttentionItem>),
    /// `attention/resolved`(含由谁、何时、选了什么)。
    AttentionResolved(Arc<AttentionItem>),
    /// `tasks/updated`,资源 `task:<id>`;`seq` 是业务事件表的游标。
    TaskUpdated { task: TaskId, seq: i64 },
    /// `board/updated`,资源 `board`;发送方负责限速到最多每秒一次。
    BoardUpdated { seq: i64 },
    /// 配置快照已经发布,所有已认证用户连接都可刷新配置工作区。
    ConfigChanged(Arc<crate::config::watch::ReloadOutcome>),
}

/// 一页历史(`sessions/history`)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryPage {
    pub entries: Vec<SessionEvent>,
    /// 还有更早的条目时,下一页从这个 seq 之前取。
    pub before: Option<u64>,
}

/// 仅在真正投递时构造动态参考区。队列和原始消息始终保留用户确认过的内容。
#[async_trait::async_trait]
pub(crate) trait DeliveryContext: Send + Sync {
    async fn prepare(&self, info: &SessionInfo, prompt: &Prompt) -> Result<crate::memory::Recall>;
}

pub struct Router {
    #[allow(dead_code)]
    store: Store,
    #[allow(dead_code)]
    host: Arc<Host>,
    pushes: broadcast::Sender<Push>,
    pub attention: attention::Attention,
    operations: Mutex<HashMap<SessionId, Arc<tokio::sync::Mutex<()>>>>,
    pub(crate) delivery_context: std::sync::OnceLock<std::sync::Weak<dyn DeliveryContext>>,
    pub(crate) delivery_recorder: std::sync::OnceLock<delivery::RecordDelivery>,
    stopping: std::sync::atomic::AtomicBool,
    diagnostics: diagnostics::Turns,
}

impl Router {
    pub fn new(store: Store, host: Arc<Host>) -> Self {
        let (pushes, _) = broadcast::channel(1024);
        Self {
            attention: attention::Attention::new(store.clone(), pushes.clone()),
            store,
            host,
            pushes,
            operations: Mutex::new(HashMap::new()),
            delivery_recorder: Default::default(),
            delivery_context: Default::default(),
            diagnostics: Default::default(),
            stopping: std::sync::atomic::AtomicBool::new(false),
        }
    }
    pub fn begin_shutdown(&self) {
        self.stopping
            .store(true, std::sync::atomic::Ordering::Release);
    }
    pub fn is_stopping(&self) -> bool {
        self.stopping.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn subscribe(&self) -> broadcast::Receiver<Push> {
        self.pushes.subscribe()
    }
    pub fn push(&self, push: Push) {
        if matches!(&push,Push::SessionsChanged(info) if info.role==SessionRole::MemoryCurator) {
            return;
        }
        if let Push::SessionEvent(event) = &push
            && tracing::enabled!(tracing::Level::INFO)
        {
            self.diagnostics.observe(event);
        }
        let _ = self.pushes.send(push);
    }
    pub(crate) fn operation(&self, id: &SessionId) -> Arc<tokio::sync::Mutex<()>> {
        self.operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(id.clone())
            .or_default()
            .clone()
    }
    pub fn create_session(&self, new: NewSession) -> Result<SessionInfo> {
        let id = {
            let conn = self.store.conn();
            let now = chrono::Utc::now().to_rfc3339();
            conn.execute("INSERT INTO sessions(team,member,instance,role,task_id,engine,cwd,title,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?9)",params![new.team.as_str(),new.instance.member.as_str(),new.instance.index,serde_json::to_value(new.role)?.as_str(),new.task.as_ref().and_then(|t|seq_of(t.as_str())),new.engine,new.cwd.to_string_lossy(),new.title.unwrap_or_else(||new.instance.member.to_string()),now])?;
            SessionId::from_seq(conn.last_insert_rowid())
        };
        self.get_session(&id)
    }
    /// 实例启动后再广播，确保客户端读到实际启动的设置和能力。
    pub async fn launch(&self, request: crate::host::LaunchRequest) -> Result<()> {
        let id = request.session.clone();
        let started = std::time::Instant::now();
        tracing::info!(event="engine.launch",session_id=%id,team=%request.team,member=%request.instance.member,task_id=request.task.as_ref().map(TaskId::as_str));
        let result = self.host.launch(request).await;
        tracing::info!(event="engine.launch_result",session_id=%id,ok=result.is_ok(),error_code=result.as_ref().err().map(Error::code),elapsed_ms=started.elapsed().as_millis() as u64);
        result?;
        self.push(Push::SessionsChanged(Arc::new(self.get_session(&id)?)));
        Ok(())
    }
    pub(crate) fn generation(&self, session: &SessionId) -> Result<i64> {
        Ok(self.store.conn().query_row(
            "SELECT generation FROM sessions WHERE id=?",
            [seq_of(session.as_str())],
            |r| r.get(0),
        )?)
    }
    pub(crate) fn is_current_generation(&self, session: &SessionId, generation: i64) -> bool {
        self.store
            .conn()
            .query_row(
                "SELECT generation=?2 AND closed_at IS NULL AND NOT user_closed AND (task_id IS NULL OR cycle=(SELECT cycle FROM tasks WHERE id=task_id)) FROM sessions WHERE id=?1",
                params![seq_of(session.as_str()), generation],
                |row| row.get(0),
            )
            .unwrap_or(false)
    }
    pub fn get_session(&self, id: &SessionId) -> Result<SessionInfo> {
        let seq = crate::ids::parse_seq(id.as_str(), SessionId::PREFIX)?;
        self.query_sessions(None, None, Some(seq), None, None)?
            .into_iter()
            .next()
            .ok_or_else(|| Error::NotFound(format!("会话 {id}")))
    }
    /// 投递者持有会话操作锁直到注入凭据入库，或失败轮次结束。
    /// 工具只在取快照时等候，后续读取、写稿和回传均不占用此锁。
    pub(crate) async fn session_after_delivery(&self, id: &SessionId) -> Result<SessionInfo> {
        let operation = self.operation(id);
        let _guard = operation.lock().await;
        self.get_session(id)
    }
    fn query_sessions(
        &self,
        team: Option<&TeamId>,
        task: Option<&TaskId>,
        id: Option<i64>,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Result<Vec<SessionInfo>> {
        let task = task
            .map(|t| crate::ids::parse_seq(t.as_str(), TaskId::PREFIX))
            .transpose()?;
        let conn = self.store.conn();
        let mut stmt = conn.prepare(
            "SELECT s.id,s.team,s.member,CASE WHEN s.role='direct' AND s.task_id IS NULL THEN s.user_closed ELSE s.closed_at IS NOT NULL END,s.task_id,s.role,s.taken_over,s.title,
                    s.created_at,s.updated_at,s.activity,s.turn,s.last_seq,t.driver,
                    (SELECT assignment_id FROM session_binding WHERE id=s.id),
                    s.cwd,s.settings,(s.turn<>'idle'
                        OR s.role='member'),s.mode_reason,
                    (s.role='member' AND s.cycle=t.cycle AND t.ended_at IS NULL AND s.user_closed=0 AND s.generation>0),
                    (s.role IN ('member','superagent') AND (t.ended_at IS NOT NULL OR s.cycle<>t.cycle)),
                    EXISTS(SELECT 1 FROM assignments a JOIN current_interruptions i ON i.assignment_id=a.id WHERE a.session_id=s.id),s.cycle,
                    EXISTS(SELECT 1 FROM busy_hook_sessions h WHERE h.id=s.id)
             FROM sessions s LEFT JOIN tasks t ON t.id=s.task_id
             WHERE (?1 IS NULL OR s.team=?1) AND (?2 IS NULL OR s.task_id=?2)
               AND (?6 OR s.role<>'memory_curator') AND s.id BETWEEN ?3 AND ?4 ORDER BY s.id DESC LIMIT ?5",
        )?;
        let mut rows = stmt.query(params![
            team.map(TeamId::as_str),
            task,
            id.unwrap_or(1),
            id.unwrap_or_else(|| before.map_or(i64::MAX, |seq| seq.saturating_sub(1))),
            limit.map_or(-1, i64::from),
            id.is_some(),
        ])?;
        let mut sessions = Vec::new();
        while let Some(row) = rows.next()? {
            let id = SessionId::from_seq(row.get(0)?);
            let dormant = row.get::<_, bool>(19)? && !self.host.is_running(&id);
            let (capabilities, permission_modes) = self
                .host
                .running_settings(&id)
                .map(|(caps, modes)| (Some(caps), modes))
                .unwrap_or_default();
            sessions.push(SessionInfo {
                cycle: row.get(22)?,
                capabilities,
                permission_modes,
                id,
                team: TeamId::from(row.get::<_, String>(1)?),
                member: MemberId::from(row.get::<_, String>(2)?),
                input_blocked: if row.get::<_, bool>(20)? {
                    Some("任务已结束，仅可查看历史".into())
                } else if row.get::<_, bool>(21)? {
                    Some("执行已中断，请从任务操作恢复".into())
                } else if row.get::<_, bool>(23)? {
                    Some("分派正在准备、检查或收尾，请等待钩子执行结束".into())
                } else if !dormant && row.get::<_, bool>(3)? {
                    Some("会话已关闭".into())
                } else {
                    None
                },
                status: if dormant {
                    SessionStatus::Dormant
                } else if row.get::<_, bool>(3)? || row.get::<_, bool>(20)? {
                    SessionStatus::Closed
                } else {
                    SessionStatus::Active
                },
                reopen_blocked: row.get(17)?,
                mode_reason: row.get(18)?,
                task: row.get::<_, Option<i64>>(4)?.map(TaskId::from_seq),
                role: serde_json::from_value(serde_json::Value::String(row.get(5)?))?,
                taken_over: row.get(6)?,
                title: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
                created_at: row.get(8)?,
                updated_at: row.get(9)?,
                activity: row.get(10)?,
                turn: serde_json::from_value(serde_json::Value::String(row.get(11)?))?,
                last_seq: u64::try_from(row.get::<_, i64>(12)?)
                    .map_err(|_| Error::InvalidState("会话游标不能为负数".into()))?,
                driver: row.get(13)?,
                assignment: row.get::<_, Option<i64>>(14)?.map(AssignmentId::from_seq),
                cwd: std::path::PathBuf::from(row.get::<_, String>(15)?),
                settings: serde_json::from_str(&row.get::<_, String>(16)?)?,
            });
        }
        Ok(sessions)
    }
    pub fn session_page(
        &self,
        team: Option<&TeamId>,
        task: Option<&TaskId>,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<SessionInfo>> {
        self.query_sessions(team, task, None, before, Some(limit))
    }
    pub fn list_sessions(
        &self,
        team: Option<&TeamId>,
        task: Option<&TaskId>,
    ) -> Result<Vec<SessionInfo>> {
        let mut sessions = self.query_sessions(team, task, None, None, None)?;
        sessions.reverse();
        Ok(sessions)
    }
    pub fn rename_session(&self, id: &SessionId, title: &str) -> Result<SessionInfo> {
        if self.get_session(id)?.status == SessionStatus::Closed {
            return Err(Error::InvalidState("该会话已关闭".into()));
        }
        self.store.conn().execute(
            "UPDATE sessions SET title=?1,updated_at=?2 WHERE id=?3",
            params![title, chrono::Utc::now().to_rfc3339(), seq_of(id.as_str())],
        )?;
        let info = self.get_session(id)?;
        self.push(Push::SessionsChanged(Arc::new(info.clone())));
        Ok(info)
    }
    pub fn set_engine_session_id(&self, id: &SessionId, engine_id: &str) -> Result<()> {
        if self.store.conn().execute(
            "UPDATE sessions SET engine_session_id=?1 WHERE id=?2",
            params![engine_id, seq_of(id.as_str())],
        )? == 0
        {
            return Err(Error::NotFound(id.to_string()));
        }
        Ok(())
    }
    pub fn publish(
        &self,
        session: &SessionId,
        source: Source,
        assignment: Option<&AssignmentId>,
        payload: EventPayload,
    ) -> Result<()> {
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        let event = Self::append_event(&tx, session, source, assignment, payload)?;
        tx.commit()?;
        self.push(Push::SessionEvent(Arc::new(event)));
        Ok(())
    }
    pub(crate) fn append_event(
        tx: &rusqlite::Connection,
        session: &SessionId,
        source: Source,
        assignment: Option<&AssignmentId>,
        mut payload: EventPayload,
    ) -> Result<SessionEvent> {
        if let EventPayload::UsageUpdated { turn, total } = &mut payload {
            for stats in turn.iter_mut().chain(total) {
                stats.reference_cost_usd = Some(stats.tokens().reference_cost_usd);
            }
        }
        // 真实提议可用本轮已交付的全文作基线，参考事件只能来自 daemon。
        if matches!(payload, EventPayload::MemoryReference(_)) && source != Source::System {
            return Err(Error::Denied("记忆参考只能由系统记录".into()));
        }
        let (seq,boundary,turn_id,member_assignment):(i64,bool,Option<String>,Option<i64>)=tx.query_row(
            "SELECT last_seq,merge_boundary,turn_id,(SELECT assignment_id FROM session_binding WHERE id=s.id) FROM sessions s WHERE s.id=?",
            [seq_of(session.as_str())],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        let event = SessionEvent {
            session: session.clone(),
            seq: (seq + 1) as u64,
            ts: chrono::Utc::now(),
            source,
            assignment: if matches!(
                &payload,
                EventPayload::DeliveryStateChanged(_) | EventPayload::AttentionRef { .. }
            ) {
                assignment.cloned()
            } else {
                assignment
                    .cloned()
                    .or_else(|| member_assignment.map(AssignmentId::from_seq))
            },
            turn_id,
            event: payload,
        };
        tx.execute(
            "INSERT INTO session_events(session_id,seq,event) VALUES(?1,?2,?3)",
            params![
                seq_of(session.as_str()),
                event.seq as i64,
                serde_json::to_string(&event)?
            ],
        )?;
        snapshot::persist(tx, &event, boundary)?;
        let activity = match &event.event {
            EventPayload::AssistantDelta { .. } => Some("输出中".into()),
            EventPayload::ThoughtDelta { .. } => Some("思考中".into()),
            EventPayload::ToolCallStarted { title, .. } => Some(title.clone()),
            EventPayload::DelegateEnvelopeUpdated {
                kind,
                status: crate::event::DelegationStatus::AwaitingDispatch,
                ..
            } => Some(format!("等待委派 {}", kind.as_deref().unwrap_or("协助"))),
            _ => None,
        };
        if let EventPayload::SettingsChanged(changes) = &event.event {
            tx.execute(
                "UPDATE sessions SET settings=json_patch(settings,?) WHERE id=?",
                params![serde_json::to_string(changes)?, seq_of(session.as_str())],
            )?;
        }
        tx.execute("UPDATE sessions SET last_seq=?1,updated_at=?2,merge_boundary=0,activity=COALESCE(?3,activity) WHERE id=?4",params![event.seq as i64,event.ts.to_rfc3339(),activity,seq_of(session.as_str())])?;
        Ok(event)
    }
    pub fn history(
        &self,
        session: &SessionId,
        before: Option<u64>,
        limit: usize,
    ) -> Result<HistoryPage> {
        self.get_session(session)?;
        let limit = limit.clamp(1, 500);
        let mut entries = snapshot::read_entries(&self.store, session, before, limit + 1)?;
        let more = entries.len() > limit;
        if more {
            entries.remove(0);
        }
        let before = if more {
            entries.first().map(|e| e.seq)
        } else {
            None
        };
        Ok(HistoryPage { entries, before })
    }
    pub fn events_after(&self, session: &SessionId, cursor: u64) -> Result<Vec<SessionEvent>> {
        let info = self.get_session(session)?;
        if cursor > info.last_seq {
            return Err(Error::InvalidParams("游标超过会话末尾".into()));
        }
        let conn = self.store.conn();
        let mut stmt = conn.prepare(
            "SELECT event FROM session_events WHERE session_id=?1 AND seq>?2 ORDER BY seq",
        )?;
        stmt.query_map(params![seq_of(session.as_str()), cursor as i64], |r| {
            r.get::<_, String>(0)
        })?
        .map(|v| Ok(serde_json::from_str(&v?)?))
        .collect()
    }
    /// 手动任务的 superagent 会丢弃系统提示并返回成功，避免接管与自动入队之间的竞态。
    pub async fn prompt(&self, session: &SessionId, prompt: Prompt) -> Result<()> {
        self.prompt_recorded(session, prompt, |_, _| Ok(()))
            .await
            .map(|_| ())
    }

    /// 只登记需要预加载的首条消息。不能在排队记录里提前固化技能正文。
    pub(crate) async fn prompt_with_skills(
        &self,
        session: &SessionId,
        prompt: Prompt,
    ) -> Result<()> {
        self.prompt_recorded(session, prompt, |conn, delivery| {
            conn.execute(
                "UPDATE session_prompts SET preload_skills=1 WHERE id=?",
                [delivery],
            )?;
            Ok(())
        })
        .await
        .map(|_| ())
    }

    /// 投递 ID 与调用方的幂等记录一起提交，发送失败或响应丢失时也不会产生第二次投递。
    pub(crate) async fn prompt_recorded(
        &self,
        session: &SessionId,
        prompt: Prompt,
        record: impl FnOnce(&rusqlite::Connection, i64) -> Result<()>,
    ) -> Result<i64> {
        tracing::info!(event="prompt.received",session_id=%session,source=?prompt.source);
        let op = self.operation(session);
        let _guard = op.lock().await;
        if self.get_session(session)?.status == SessionStatus::Closed {
            return Err(Error::InvalidState("该会话已关闭".into()));
        }
        if !self.host.is_running(session) {
            return Err(Error::NotFound(format!("会话 {session} 的实例未运行")));
        }
        self.host.check_authority(session)?;
        let delivery = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let inserted=tx.execute(
            "INSERT INTO session_prompts(session_id,prompt,generation,assignment_id)
             SELECT s.id,?2,s.generation,(SELECT max(id) FROM assignments WHERE session_id=s.id AND state IN ('running','waiting','blocked')) FROM sessions s LEFT JOIN tasks t ON t.id=s.task_id
             WHERE s.id=?1 AND s.closed_at IS NULL AND NOT s.user_closed
             AND (s.task_id IS NULL OR s.cycle=t.cycle AND t.ended_at IS NULL)
             AND (?3 OR NOT EXISTS(SELECT 1 FROM busy_hook_sessions h WHERE h.id=s.id))
             AND (s.assignment_scoped=0 OR EXISTS (SELECT 1 FROM assignments a
                  WHERE a.session_id=s.id AND a.state IN ('running','waiting','blocked')))
             AND NOT (s.role='superagent' AND t.driver='me' AND ?3)
             AND NOT (?3 AND EXISTS(SELECT 1 FROM roles_awaiting_input r WHERE r.task_id=s.task_id AND r.cycle=s.cycle AND r.member=s.member))",
            params![
                seq_of(session.as_str()),
                serde_json::to_string(&prompt)?,
                prompt.source == Source::System
            ],
        )?;
            if inserted == 0 {
                if prompt.source == Source::System {
                    return Ok(0);
                }
                return Err(Error::InvalidState("会话已结束，请核对当前任务".into()));
            }
            let delivery = tx.last_insert_rowid();
            record(&tx, delivery)?;
            self.commit_deliveries(tx)?;
            delivery
        };
        self.deliver_next(session).await?;
        Ok(delivery)
    }
    pub(crate) async fn dispatch_queued(&self, session: &SessionId) -> Result<()> {
        let operation = self.operation(session);
        let _guard = operation.lock().await;
        self.deliver_next(session).await
    }
    async fn deliver_next(&self, session: &SessionId) -> Result<()> {
        if self.is_stopping() {
            return Ok(());
        }
        let (prompt, generation, id, preload) = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let state: String = tx.query_row(
                "SELECT turn FROM sessions WHERE id=?1",
                [seq_of(session.as_str())],
                |r| r.get(0),
            )?;
            if state != "idle" {
                return Ok(());
            }
            let next: Option<(i64, String,i64,bool)> = tx
                .query_row(
                    "SELECT id,coalesce(batch_prompt,prompt),generation,preload_skills FROM session_prompts WHERE session_id=?1 AND state='queued' AND generation=(SELECT generation FROM sessions WHERE id=?1) AND (json_extract(coalesce(batch_prompt,prompt),'$.source')<>'system' OR NOT EXISTS(SELECT 1 FROM board_held_sessions WHERE id=?1)) ORDER BY id LIMIT 1",
                    [seq_of(session.as_str())],
                    |r| Ok((r.get(0)?, r.get(1)?,r.get(2)?,r.get(3)?)),
                )
                .optional()?;
            let Some((id, json, generation, preload)) = next else {
                return Ok(());
            };
            self.host.check_authority(session)?;
            let prompt: Prompt = serde_json::from_str(&json)?;
            let settings: String = tx.query_row(
                "SELECT settings FROM sessions WHERE id=?",
                [seq_of(session.as_str())],
                |row| row.get(0),
            )?;
            tx.execute("UPDATE session_prompts SET state='in_flight',turn_id=?1 WHERE (id=?2 OR batch_id=?2) AND state='queued'",
                params![format!("t_{id}"),id])?;
            tx.execute(
                "UPDATE sessions SET turn='running',merge_boundary=1,turn_id=?,turn_source=? WHERE id=?",
                params![format!("t_{id}"), serde_json::to_value(prompt.source)?.as_str(), seq_of(session.as_str())],
            )?;
            let mut text = String::new();
            let mut attachments = Vec::new();
            for block in &prompt.content {
                match block {
                    PromptBlock::Text { text: part } => text.push_str(part),
                    PromptBlock::Attachment(attachment) => attachments.push(attachment.clone()),
                }
            }
            let input = Self::append_event(
                &tx,
                session,
                prompt.source,
                None,
                EventPayload::UserMessage { text, attachments },
            )?;
            let start = Self::append_event(
                &tx,
                session,
                Source::System,
                None,
                EventPayload::TurnStarted(serde_json::from_str(&settings)?),
            )?;
            self.commit_with_pushes(
                tx,
                vec![
                    Push::TurnState {
                        session: session.clone(),
                        state: TurnState::Running,
                        stop_reason: None,
                        error: None,
                    },
                    Push::SessionEvent(Arc::new(input)),
                    Push::SessionEvent(Arc::new(start)),
                ],
            )?;
            (prompt, generation, id, preload)
        };
        let started = std::time::Instant::now();
        let mut prompt = prompt;
        let info = self.get_session(session)?;
        let mut references = vec![];
        let mut dynamic = String::new();
        if let Some(provider) = self
            .delivery_context
            .get()
            .and_then(std::sync::Weak::upgrade)
        {
            match provider.prepare(&info, &prompt).await {
                Ok(recall) => {
                    references = recall.events;
                    dynamic = recall.text;
                }
                Err(error) if info.role == SessionRole::MemoryCurator => {
                    self.finish_turn(
                        session,
                        None,
                        StopReason::Error,
                        Some(error.to_string()),
                        TurnUsage::default(),
                    )?;
                    return Err(error);
                }
                Err(_) => tracing::warn!(event="memory.omitted",session_id=%session),
            }
        }
        if info.role == SessionRole::Member && info.assignment.is_none() {
            prompt.content.insert(0,PromptBlock::Text{text:"【任务内用户对话】当前没有分派，在原工作树按权限处理并直接回复用户，不要上报、委派或沿用旧卡临时授权。\n".into()});
        }
        let result = self
            .host
            .prompt_at(session, generation, prompt, preload, dynamic)
            .await;
        tracing::info!(event="prompt.submitted", session_id=%session, generation, turn_id=%format_args!("t_{id}"),delivery_id=%format_args!("dl_{id}"),ok=result.is_ok(),elapsed_ms=started.elapsed().as_millis() as u64);
        if let Err(error) = result {
            if self.is_current_generation(session, generation) {
                self.finish_turn(
                    session,
                    None,
                    StopReason::Error,
                    Some(error.to_string()),
                    TurnUsage::default(),
                )?;
            }
            return Err(error);
        }
        if !references.is_empty() && self.is_current_generation(session, generation) {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let mut pushes = Vec::with_capacity(references.len());
            for mut reference in references {
                reference.delivery_id = Some(format!("dl_{id}"));
                let event = Self::append_event(
                    &tx,
                    session,
                    Source::System,
                    info.assignment.as_ref(),
                    EventPayload::MemoryReference(reference),
                )?;
                pushes.push(Push::SessionEvent(Arc::new(event)));
            }
            self.commit_with_pushes(tx, pushes)?;
        }
        Ok(())
    }
    pub async fn set_config(&self, session: &SessionId, changes: Settings) -> Result<()> {
        let operation = self.operation(session);
        let _guard = operation.lock().await;
        if (changes.model.is_some() || changes.thinking.is_some())
            && self.turn_state(session) != TurnState::Idle
        {
            return Err(Error::InvalidState("请等待当前轮次结束再切换设置".into()));
        }
        let blank_thinking = changes
            .thinking
            .as_ref()
            .and_then(|value| value.as_ref())
            .is_some_and(|value| value.trim().is_empty());
        if [&changes.model, &changes.mode]
            .into_iter()
            .flatten()
            .any(|value| value.trim().is_empty())
            || blank_thinking
        {
            return Err(Error::InvalidParams("会话设置不能为空".into()));
        }
        let confirmed = self.host.set_config(session, &changes).await?;
        let actual_mode = if changes.mode.is_some() {
            self.host.effective_mode(session).await?
        } else {
            None
        };
        let set_model = changes.model.is_some();
        let set_thinking = changes.thinking.is_some();
        let thinking_adjusted_by_model = set_model && confirmed.thinking.is_some();
        let effective = Settings {
            model: confirmed.model.or(changes.model),
            mode: actual_mode
                .as_ref()
                .map(|(name, _)| name.clone())
                .or(confirmed.mode)
                .or(changes.mode),
            thinking: confirmed.thinking.or(changes.thinking),
        };
        let event = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let id = seq_of(session.as_str());
            let saved: String = tx.query_row(
                "SELECT setting_overrides FROM sessions WHERE id=?",
                [id],
                |row| row.get(0),
            )?;
            let previous: Settings = serde_json::from_str(&saved)?;
            // 引擎连带调整的字段仅在用户已覆盖它时持久化，其他字段继续继承配置。
            let overrides = Settings {
                model: effective
                    .model
                    .clone()
                    .filter(|_| set_model || previous.model.is_some()),
                thinking: effective.thinking.clone().filter(|_| {
                    set_thinking || previous.thinking.is_some() || thinking_adjusted_by_model
                }),
                mode: None,
            };
            let mut setting_overrides: serde_json::Value = serde_json::from_str(&saved)?;
            let object = setting_overrides
                .as_object_mut()
                .ok_or_else(|| Error::Config("会话设置覆盖不是 JSON 对象".into()))?;
            if let Some(model) = overrides.model {
                object.insert("model".into(), serde_json::Value::String(model));
            }
            if let Some(thinking) = overrides.thinking {
                object.insert("thinking".into(), serde_json::to_value(thinking)?);
            }
            tx.execute(
                "UPDATE sessions SET setting_overrides=? WHERE id=?",
                params![serde_json::to_string(&setting_overrides)?, id],
            )?;
            if let Some((_, reason)) = &actual_mode {
                tx.execute(
                    "UPDATE sessions SET mode_reason=? WHERE id=?",
                    params![reason, id],
                )?;
            }
            let event = Self::append_event(
                &tx,
                session,
                Source::System,
                None,
                EventPayload::SettingsChanged(effective),
            )?;
            tx.commit()?;
            event
        };
        self.push(Push::SessionEvent(Arc::new(event)));
        if actual_mode.is_some() {
            self.push(Push::SessionsChanged(Arc::new(self.get_session(session)?)));
        }
        Ok(())
    }
    pub async fn cancel(&self, session: &SessionId) -> Result<()> {
        let op = self.operation(session);
        let _guard = op.lock().await;
        self.get_session(session)?;
        {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            tx.execute(
            "UPDATE session_prompts SET state='fenced',reason='会话取消或关闭' WHERE session_id=?1 AND state IN ('pending','queued')",
            [seq_of(session.as_str())],
        )?;
            self.commit_deliveries(tx)?;
        }
        if self.turn_state(session) != TurnState::Idle {
            self.host.cancel(session).await?;
        }
        Ok(())
    }
    pub(crate) fn active_turn(&self, session: &SessionId) -> Result<Option<String>> {
        Ok(self.store.conn().query_row(
            "SELECT turn_id FROM sessions WHERE id=?",
            [seq_of(session.as_str())],
            |row| row.get(0),
        )?)
    }
    pub async fn on_turn_ended(
        &self,
        session: &SessionId,
        reason: StopReason,
        error: Option<String>,
    ) -> Result<()> {
        if let Some(turn) = self.active_turn(session)? {
            let usage = self.turn_usage(session, &turn, None)?;
            self.end_observed_turn(session, &turn, reason, error, usage)
                .await?;
        }
        Ok(())
    }
    /// 仅结算相同轮次的最后一份快照，不能把整个引擎会话的累计量记入单轮。
    pub(crate) fn turn_usage(
        &self,
        session: &SessionId,
        turn: &str,
        final_cost: Option<f64>,
    ) -> Result<TurnUsage> {
        let stats = snapshot::turn_usage(&self.store.conn(), session, turn)?;
        let valid = |cost: &f64| cost.is_finite() && *cost >= 0.0;
        Ok(TurnUsage {
            tokens: stats.as_ref().map(crate::event::UsageStats::tokens),
            cost_usd: final_cost
                .filter(valid)
                .or_else(|| stats.and_then(|s| s.cost_usd).filter(valid)),
        })
    }

    pub(crate) async fn end_observed_turn(
        &self,
        session: &SessionId,
        turn: &str,
        reason: StopReason,
        error: Option<String>,
        usage: TurnUsage,
    ) -> Result<()> {
        let op = self.operation(session);
        let _guard = op.lock().await;
        if self.finish_turn(session, Some(turn), reason, error, usage)? {
            self.deliver_next(session).await?;
        }
        Ok(())
    }
    fn finish_turn(
        &self,
        session: &SessionId,
        expected: Option<&str>,
        reason: StopReason,
        error: Option<String>,
        usage: TurnUsage,
    ) -> Result<bool> {
        let completion = match reason {
            StopReason::EndTurn if error.is_some() => CompletionReason::Error,
            StopReason::EndTurn => CompletionReason::Completed,
            StopReason::Cancelled => CompletionReason::Interrupted,
            StopReason::Timeout => CompletionReason::Timeout,
            StopReason::MaxTurns => CompletionReason::MaxTurns,
            StopReason::Error => CompletionReason::Error,
        };
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        if let Some(turn) = expected {
            let current: Option<String> = tx.query_row(
                "SELECT turn_id FROM sessions WHERE id=?",
                [seq_of(session.as_str())],
                |row| row.get(0),
            )?;
            if current.as_deref() != Some(turn) {
                return Ok(false);
            }
        }
        let event = Self::append_event(
            &tx,
            session,
            Source::System,
            None,
            snapshot::completion(&tx, session, completion, error.clone(), usage)?,
        )?;
        let confirmed = reason == StopReason::EndTurn && error.is_none();
        tx.execute(
            "UPDATE session_prompts SET state=?2,reason=?3 WHERE session_id=?1 AND state='in_flight'
             AND (generation,turn_id)=(SELECT generation,turn_id FROM sessions WHERE id=?1)",
            params![seq_of(session.as_str()),if confirmed { "acknowledged" } else { "uncertain" },
                error.as_deref().or((!confirmed).then_some("轮次未正常结束"))],
        )?;
        tx.execute("UPDATE sessions SET turn='idle',turn_id=NULL,turn_source=NULL,merge_boundary=1,activity=NULL,stop_reason=?,turn_error=? WHERE id=?",params![serde_json::to_value(reason)?.as_str(),error,seq_of(session.as_str())])?;
        self.commit_with_pushes(tx, vec![Push::SessionEvent(Arc::new(event))])?;
        self.push(Push::TurnState {
            session: session.clone(),
            state: TurnState::Idle,
            stop_reason: Some(reason),
            error,
        });
        Ok(true)
    }
    pub fn set_turn(&self, session: &SessionId, state: TurnState) -> Result<()> {
        self.store.conn().execute("UPDATE sessions SET turn=?1,merge_boundary=CASE WHEN ?1='idle' THEN 1 ELSE merge_boundary END,activity=CASE WHEN ?1='idle' THEN NULL ELSE activity END WHERE id=?2",params![serde_json::to_value(state)?.as_str(),seq_of(session.as_str())])?;
        self.push(Push::TurnState {
            session: session.clone(),
            state,
            stop_reason: None,
            error: None,
        });
        Ok(())
    }
    pub fn turn_state(&self, session: &SessionId) -> TurnState {
        self.get_session(session)
            .map(|s| s.turn)
            .unwrap_or(TurnState::Idle)
    }
    pub fn close_session(&self, session: &SessionId) -> Result<()> {
        if self.turn_state(session) != TurnState::Idle {
            self.finish_turn(
                session,
                None,
                StopReason::Error,
                Some("引擎进程已退出".into()),
                TurnUsage::default(),
            )?;
        }
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute("UPDATE sessions SET closed_at=coalesce(closed_at,?1),mcp_token_hash=NULL,turn='idle',turn_source=NULL,merge_boundary=1,activity=NULL WHERE id=?2",params![chrono::Utc::now().to_rfc3339(),seq_of(session.as_str())])?;
        tx.execute(
            "UPDATE session_prompts SET state='fenced',reason='会话取消或关闭' WHERE session_id=?1 AND state IN ('pending','queued')",
            [seq_of(session.as_str())],
        )?;
        tx.execute(
            "UPDATE session_prompts SET retry_allowed=0 WHERE session_id=? AND retry_allowed",
            [seq_of(session.as_str())],
        )?;
        tx.execute("UPDATE session_prompts SET state='uncertain',reason='实例已关闭，投递结果待核查' WHERE session_id=? AND state='in_flight'", [seq_of(session.as_str())])?;
        self.commit_deliveries(tx)?;
        drop(conn);
        let info = self.get_session(session)?;
        self.push(Push::SessionsChanged(Arc::new(info)));
        Ok(())
    }
    pub(crate) fn seal_session(
        &self,
        session: &SessionId,
        validate: impl FnOnce(&rusqlite::Connection) -> Result<()>,
    ) -> Result<()> {
        self.seal_session_with(session, |tx, _| validate(tx))
    }

    pub(crate) fn seal_session_with(
        &self,
        session: &SessionId,
        validate: impl FnOnce(&rusqlite::Connection, &mut Vec<Push>) -> Result<()>,
    ) -> Result<()> {
        let id = crate::ids::parse_seq(session.as_str(), SessionId::PREFIX)?;
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        let mut pushes = Vec::new();
        validate(&tx, &mut pushes)?;
        let active = tx.query_row(
            "SELECT turn<>'idle' FROM sessions WHERE id=?",
            [id],
            |row| row.get::<_, bool>(0),
        )?;
        if active {
            let event = Self::append_event(
                &tx,
                session,
                Source::System,
                None,
                snapshot::completion(
                    &tx,
                    session,
                    CompletionReason::Interrupted,
                    None,
                    TurnUsage::default(),
                )?,
            )?;
            pushes.push(Push::SessionEvent(Arc::new(event)));
        }
        tx.execute(
            "UPDATE sessions SET user_closed=1, closed_at=coalesce(closed_at,?2), updated_at=?2,
             generation=generation+CASE WHEN user_closed=0 THEN 1 ELSE 0 END, mcp_token_hash=NULL,
             turn='idle',turn_id=NULL,turn_source=NULL,merge_boundary=1,activity=NULL WHERE id=?1",
            params![id, chrono::Utc::now().to_rfc3339()],
        )?;
        tx.execute(
            "UPDATE session_prompts SET state='fenced',reason='用户关闭了会话'
             WHERE session_id=? AND state IN ('pending','queued','in_flight')",
            [id],
        )?;
        self.commit_with_pushes(tx, pushes)?;
        drop(conn);
        // 此时封存已经提交，推送读取失败不能让调用者误以为旧会话仍可操作。
        match self.get_session(session) {
            Ok(info) => self.push(Push::SessionsChanged(Arc::new(info))),
            Err(error) => {
                tracing::error!(event="session.notify_failed",session_id=%session,error_code=error.code())
            }
        }
        Ok(())
    }

    pub fn set_taken_over(&self, session: &SessionId, taken_over: bool) -> Result<SessionInfo> {
        if self.get_session(session)?.status == SessionStatus::Closed {
            return Err(Error::InvalidState("该会话已关闭".into()));
        }
        self.store.conn().execute(
            "UPDATE sessions SET taken_over=?1 WHERE id=?2",
            params![taken_over, seq_of(session.as_str())],
        )?;
        let info = self.get_session(session)?;
        self.push(Push::SessionsChanged(Arc::new(info.clone())));
        Ok(info)
    }
}
