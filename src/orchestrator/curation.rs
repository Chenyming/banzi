//! 项目组记忆管理员是独立位置。会话只在当前实例存活期间有效，不能从磁盘恢复批次。
mod dreaming;
mod preview;
use super::db::id;
use super::*;
use crate::error::Error;
use crate::event::{Prompt, PromptBlock, Source, StopReason};
use crate::host::{LaunchRequest, SessionRole};
use crate::ids::InstanceId;
use crate::memory::{Candidate, Draft, DraftRef, Recall, reference::Reference};
use crate::router::{NewSession, SessionInfo, TurnState};
use crate::workspace::access;
use preview::Plan;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::MutexGuard;

fn required_session<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<SessionId>, D::Error> {
    Option::<SessionId>::deserialize(d)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    pub team: TeamId,
    #[serde(deserialize_with = "required_session")]
    pub expected_session: Option<SessionId>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Send {
    pub team: TeamId,
    #[serde(deserialize_with = "required_session")]
    pub expected_session: Option<SessionId>,
    pub preview_token: Option<String>,
    pub request_id: Option<String>,
    #[serde(default)]
    pub content: Vec<PromptBlock>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stop {
    pub team: TeamId,
    #[serde(deserialize_with = "required_session")]
    pub expected_session: Option<SessionId>,
    pub request_id: Option<String>,
    pub expected_turn_id: Option<String>,
}

fn stale() -> Error {
    Error::conflict("preview_stale", "范围、版本或消息已变化，请重新核对")
}
fn different() -> Error {
    Error::conflict("session_changed", "管理员会话已切换，请重新打开当前会话")
}
fn busy() -> Error {
    Error::conflict("busy", "管理员正在处理上一轮，请等待结束或先停止")
}
fn turn_changed() -> Error {
    Error::conflict("turn_changed", "操作所属轮次已经变化")
}
fn digest<T: Serialize>(value: &T) -> Result<String> {
    use sha2::{Digest, Sha256};
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

#[derive(Default)]
pub(super) struct State {
    requests: HashMap<String, String>,
    active: bool,
    stopping: bool,
    operation: Option<Arc<Plan>>,
    request_id: Option<String>,
    checked: BTreeMap<Reference, (bool, bool)>,
    skipped: BTreeMap<Reference, String>,
    drafts: Vec<DraftRef>,
    suggested: Option<(String, SuggestedTask)>,
}
impl Orchestrator {
    fn curators(&self) -> MutexGuard<'_, HashMap<SessionId, State>> {
        self.curators
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    async fn curator_guard(&self, team: &TeamId) -> tokio::sync::OwnedMutexGuard<()> {
        self.memory
            .lock(format!("curator:{team}"))
            .lock_owned()
            .await
    }
    fn current_curator(&self, team: &TeamId) -> Result<Option<SessionId>> {
        let seq=self.store.conn().query_row("SELECT id FROM sessions WHERE team=? AND role='memory_curator' AND closed_at IS NULL",
            [team.as_str()],|r|r.get::<_,i64>(0)).optional()?;
        Ok(seq.map(SessionId::from_seq))
    }
    pub(crate) fn live_curator(&self, team: &TeamId, s: &SessionId) -> Result<()> {
        if self.current_curator(team)?.as_ref() != Some(s)
            || !self.host.is_running(s)
            || !self.curators().contains_key(s)
        {
            return Err(Error::unavailable());
        }
        Ok(())
    }
    fn idle_curator(&self, team: &TeamId, expected: &Option<SessionId>) -> Result<()> {
        if self.current_curator(team)? != *expected {
            return Err(different());
        }
        if let Some(s) = expected {
            self.live_curator(team, s)?;
            if self.router.turn_state(s) != TurnState::Idle
                || self.curators().get(s).is_some_and(|r| r.active)
            {
                return Err(busy());
            }
        }
        Ok(())
    }
    pub(super) fn curator_operation(&self, info: &SessionInfo) -> Result<Arc<Plan>> {
        if info.role != SessionRole::MemoryCurator || info.turn == TurnState::Idle {
            return Err(turn_changed());
        }
        self.curators()
            .get(&info.id)
            .filter(|s| s.active && !s.stopping)
            .and_then(|s| s.operation.clone())
            .ok_or_else(turn_changed)
    }

    fn curator_archive_error(&self, team: &TeamId) -> Result<Option<String>> {
        Ok(self
            .store
            .conn()
            .query_row(
                "SELECT a.error FROM conversation_archives a JOIN sessions s ON s.id=a.session_id
             WHERE s.team=? AND s.role='memory_curator' AND a.error IS NOT NULL AND a.retired=0
             ORDER BY s.id DESC LIMIT 1",
                [team.as_str()],
                |r| r.get(0),
            )
            .optional()?)
    }

    /// 用户修复原文件后可显式核对。不会启动会话、恢复上下文或重发消息。
    pub(super) async fn verify_curator_archives(&self, team: &TeamId) -> Result<()> {
        self.config.current().team(team)?;
        let _guard = self.curator_guard(team).await;
        let rows = self.store.conn().prepare(
            "SELECT s.id,s.closed_at IS NOT NULL FROM conversation_archives a JOIN sessions s ON s.id=a.session_id
             WHERE s.team=? AND s.role='memory_curator' AND a.error IS NOT NULL AND a.retired=0 ORDER BY s.id")?
            .query_map([team.as_str()], |r| Ok((SessionId::from_seq(r.get(0)?), r.get::<_,bool>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (s, closed) in rows {
            if !closed && self.router.turn_state(&s) != TurnState::Idle {
                return Err(busy());
            }
            self.archive_conversation(&s, closed)?;
        }
        Ok(())
    }

    pub async fn curator_get(&self, team: &TeamId) -> Result<Value> {
        let _guard = self.curator_guard(team).await;
        let config = self.config.current();
        let configured = config.team(team)?.memory_curator.is_some();
        let error = self.curator_archive_error(team)?;
        let mut result = json!({"configured":configured,"session":null,"turn":"idle","last_seq":0,"archive_error":error});
        if let Some(s) = self.current_curator(team)?
            && self.host.is_running(&s)
        {
            let info = self.router.get_session(&s)?;
            let turn_id = self.router.active_turn(&s)?;
            let state = self.curators();
            let Some(r) = state.get(&s) else {
                return Ok(result);
            };
            result["session"] = json!(s);
            result["turn"] = json!(if r.active {
                TurnState::Running
            } else {
                info.turn
            });
            result["turn_id"] = json!(turn_id);
            result["last_seq"] = json!(info.last_seq);
            result["request_id"] = json!(r.request_id);
            result["stopping"] = json!(r.stopping);
            if configured {
                result["progress"] = self.visible_progress(&info, r)?;
                if let Some(op) = r.operation.as_ref()
                    && op
                        .read_blocks
                        .iter()
                        .all(|b| self.visible_target(&info, op, b))
                {
                    if let Some((request_id, suggestion)) = &r.suggested {
                        result["suggestion"] = json!(suggestion);
                        result["suggestion_id"] = json!(request_id);
                    }
                    result["drafts"] = json!(r.drafts);
                }
            }
        }
        Ok(result)
    }

    async fn new_curator(&self, team: &TeamId) -> Result<SessionId> {
        if self.curator_archive_error(team)?.is_some() {
            return Err(Error::InvalidState("请先核对本组管理员档案".into()));
        }
        let config = self.config.current();
        let group = config.team(team)?;
        let (_, agent) = config.global.agent_for(group, MemberId::CURATOR)?;
        let member = MemberId::from(MemberId::CURATOR);
        let instance = InstanceId {
            member: member.clone(),
            index: 1,
        };
        let info = self.router.create_session(NewSession {
            team: team.clone(),
            instance: instance.clone(),
            role: SessionRole::MemoryCurator,
            task: None,
            engine: agent.engine.clone(),
            cwd: Default::default(),
            title: Some("记忆管理员".into()),
        })?;
        let session = info.id;
        let result: Result<()> = async {
            let cwd = self.dirs.curation_work(team, &member, &session);
            let base = cwd
                .parent()
                .and_then(|p| p.parent())
                .ok_or_else(Error::unavailable)?;
            let dir = access::owned_dir(&self.dirs, base, true)?.join(session.as_str());
            std::fs::create_dir(&dir)?;
            let cwd = dir.join("work");
            std::fs::create_dir(&cwd)?;
            self.store.conn().execute(
                "UPDATE sessions SET cwd=? WHERE id=?",
                params![cwd.to_string_lossy(), id(session.as_str(), "s_")?],
            )?;
            self.router
                .launch(LaunchRequest {
                    session: session.clone(),
                    team: team.clone(),
                    instance,
                    role: SessionRole::MemoryCurator,
                    task: None,
                    cwd,
                    add_dirs: vec![],
                    system_prompt: format!(
                        "{}\n{}",
                        prompts::MEMORY_CURATOR_PROMPT,
                        prompts::MEMORY_GUIDE
                    ),
                    extra_deny_tools: vec![],
                    mcp_servers: Default::default(),
                    skills: Default::default(),
                    max_turns: None,
                    resume: None,
                })
                .await?;
            self.curators().insert(session.clone(), State::default());
            Ok(())
        }
        .await;
        if let Err(error) = result {
            self.router.close_session(&session)?;
            self.archive_conversation(&session, true)?;
            return Err(error);
        }
        Ok(session)
    }

    pub async fn curator_change(&self, caller: Caller, p: Window, new: bool) -> Result<Value> {
        Self::require_me(&caller)?;
        let _guard = self.curator_guard(&p.team).await;
        self.config.current().team(&p.team)?;
        self.idle_curator(&p.team, &p.expected_session)?;
        if new
            && self
                .config
                .current()
                .team(&p.team)?
                .memory_curator
                .is_none()
        {
            return Err(Error::unavailable());
        }
        if let Some(s) = p.expected_session {
            self.end_curator(&s, true).await?;
        }
        let session = if new {
            Some(self.new_curator(&p.team).await?)
        } else {
            None
        };
        Ok(json!({"session":session}))
    }

    pub async fn curator_send(&self, caller: Caller, p: Send, dreaming: bool) -> Result<Value> {
        Self::require_me(&caller)?;
        let team = &p.team;
        let _guard = self.curator_guard(team).await;
        let signature = digest(&p)?;
        let token = p
            .preview_token
            .as_deref()
            .map(|t| self.memory.preview(team, "curator", t))
            .transpose()?;
        if dreaming {
            let rid = p
                .request_id
                .as_deref()
                .filter(|s| {
                    !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
                })
                .ok_or_else(|| Error::InvalidParams("Dreaming 需要 request_id".into()))?;
            if token.is_none() {
                return Err(stale());
            }
            if let Some(s) = self.current_curator(team)?
                && let Some(old) = self
                    .curators()
                    .get(&s)
                    .and_then(|r| r.requests.get(rid))
                    .cloned()
            {
                if old != signature {
                    return Err(Error::conflict(
                        "request_conflict",
                        "同一批次的确认内容不一致",
                    ));
                }
                return Ok(json!({"session":s,"accepted":true,"request_id":rid}));
            }
        } else if p.request_id.is_some() {
            return Err(Error::InvalidParams("普通消息不能带批次 ID".into()));
        }
        self.idle_curator(team, &p.expected_session)?;
        if self.curator_archive_error(team)?.is_some() {
            return Err(Error::InvalidState("请先核对本组管理员档案".into()));
        }
        let plan = self.confirm_plan(&p, dreaming, token).await?;
        let s = match p.expected_session {
            Some(s) => s,
            None => self.new_curator(team).await?,
        };
        {
            let mut states = self.curators();
            let state = states.get_mut(&s).ok_or_else(different)?;
            if state.active {
                return Err(busy());
            }
            *state = State {
                requests: std::mem::take(&mut state.requests),
                active: true,
                operation: Some(Arc::new(plan)),
                request_id: p.request_id.clone(),
                ..Default::default()
            };
        }
        let prompt = Prompt {
            source: Source::Me,
            content: p.content,
        };
        let delivery = self.router.prompt_recorded(&s, prompt, |_, _| Ok(())).await;
        let delivery = match delivery {
            Ok(n) => n,
            Err(e) => {
                self.end_curator(&s, false).await?;
                return Err(e);
            }
        };
        if let Some(rid) = p.request_id {
            self.curators()
                .get_mut(&s)
                .ok_or_else(different)?
                .requests
                .insert(rid.clone(), signature);
            Ok(json!({"session":s,"accepted":true,"request_id":rid}))
        } else {
            Ok(json!({"session":s,"delivery_id":format!("dl_{delivery}")}))
        }
    }

    pub async fn curator_stop(&self, caller: Caller, p: Stop) -> Result<Value> {
        Self::require_me(&caller)?;
        let _guard = self.curator_guard(&p.team).await;
        let s = p.expected_session.ok_or_else(different)?;
        if self.current_curator(&p.team)?.as_ref() != Some(&s) {
            return Err(different());
        }
        let turn = self.router.active_turn(&s)?.ok_or_else(turn_changed)?;
        {
            let mut states = self.curators();
            let r = states
                .get_mut(&s)
                .filter(|r| r.active)
                .ok_or_else(turn_changed)?;
            if r.request_id != p.request_id
                || if r.request_id.is_some() {
                    p.expected_turn_id.is_some()
                } else {
                    p.expected_turn_id.as_ref() != Some(&turn)
                }
            {
                return Err(turn_changed());
            }
            if r.stopping {
                return Err(busy());
            }
            r.stopping = true;
        }
        if let Err(e) = self.router.cancel(&s).await {
            if let Some(state) = self.curators().get_mut(&s) {
                state.stopping = false;
            }
            return Err(e);
        }
        Ok(json!({"session":s,"turn":self.router.turn_state(&s)}))
    }

    pub(super) async fn curator_finished(
        &self,
        info: &SessionInfo,
        reason: StopReason,
        error: Option<String>,
    ) -> Result<()> {
        let _guard = self.curator_guard(&info.team).await;
        if self.current_curator(&info.team)?.as_ref() != Some(&info.id) {
            return Ok(());
        }
        self.summarize_dreaming(info).await;
        if let Some(state) = self.curators().get_mut(&info.id) {
            state.active = false;
            state.stopping = false;
        }
        if error.is_some() || matches!(reason, StopReason::Error | StopReason::Timeout) {
            return self.end_curator(&info.id, false).await;
        }
        self.archive_conversation(&info.id, false)
    }
    pub(super) async fn curator_exited(&self, s: &SessionId) -> Result<()> {
        let info = self.router.get_session(s)?;
        let _guard = self.curator_guard(&info.team).await;
        if self.current_curator(&info.team)?.as_ref() == Some(s) {
            self.end_curator(s, false).await?;
        }
        Ok(())
    }
    pub(super) async fn reclaim_curator(&self, info: &SessionInfo) -> Result<()> {
        let _guard = self.curator_guard(&info.team).await;
        if self
            .idle_curator(&info.team, &Some(info.id.clone()))
            .is_ok()
            && self.router.get_session(&info.id)?.last_seq == info.last_seq
        {
            self.end_curator(&info.id, true).await?;
        }
        Ok(())
    }
    async fn end_curator(&self, s: &SessionId, verify_first: bool) -> Result<()> {
        let info = self.router.get_session(s)?;
        if verify_first {
            self.archive_conversation(s, false)?;
        }
        if self.host.is_running(s) {
            self.host.stop(s).await?;
        }
        self.curators().remove(s);
        self.memory.forget_previews(&info.team, "curator");
        self.clear_pending(s)?;
        self.router.close_session(s)?;
        self.archive_conversation(s, true)
    }
    pub(crate) async fn retire_curators_on_start(&self) -> Result<()> {
        let rows = {
            let conn = self.store.conn();
            conn.prepare(
                "SELECT s.id FROM sessions s JOIN conversation_archives a ON a.session_id=s.id
                WHERE s.role='memory_curator' AND a.retired=0 ORDER BY s.id",
            )?
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for seq in rows {
            let s = SessionId::from_seq(seq);
            if let Err(e) = self.end_curator(&s, false).await {
                tracing::warn!(session_id=%s,code=e.code(),"管理员档案需核对，保留唯一现场");
            }
        }
        Ok(())
    }
}
