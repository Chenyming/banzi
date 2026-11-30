//! 待处理项登记表(R-API-5;方案 11.2“待处理项”)。App 中显示为“需要我处理”。
//!
//! 权限请求、提问、计划审批、合并确认、追加目录、记忆提议、PLAN.md 被改动,统一为一种对象;
//! 一个应答入口;任一端应答后对其他端推送 `attention/resolved`(先到者生效,R-AUTH-8)。
//!
//! 分工:这里只做**登记、先到者生效、广播**。应答之后的效果由 `orchestrator::Orchestrator::
//! answer_attention` 按类型分发(放行工具调用、批准计划、执行合并……)。所以外部入口
//! (api、cli)一律调 orchestrator,不直接调 [`Attention::resolve`]。

use super::Push;
use crate::error::{Error, Result};
use crate::ids::{AssignmentId, AttentionId, SessionId, TaskId, TeamId};
use crate::store::Store;
use crate::store::seq_of;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionKind {
    /// 成员的权限请求,策略判定为“交给我”。载荷:工具名、完整工具输入。
    Permission,
    /// 提问:superagent 的 `ask_me`;或驱动方为我时成员的提问 / `report blocked`。
    Question,
    /// superagent 提交的计划(R-TASK-2)。选项:批准 / 退回(可附意见)。
    PlanApproval,
    /// `propose_merge`(R-WS-5)。载荷:分派列表(即合并顺序)、各自的 diff 摘要。
    MergeConfirm,
    /// `request_access`:首版只是告知“需要我在配置中登记并热加载”,应答即确认已读。
    AccessRequest,
    /// 记忆提议(阶段 3)。
    MemoryProposal,
    /// `PLAN.md` 被驱动方以外的途径改动(R-WS-6)。选项:保留 / 恢复副本。
    PlanTampered,
    /// 任务转“等待我”:限额超出、合并停下、重启后中断等(方案 4.4)。选项按原因不同:
    /// 继续 / 提高限额后继续 / 恢复(recover)/ 取消任务。
    TaskWaiting,
    /// 驱动方为我时,分派进入终态(方案 4.5:没有 superagent 可唤醒)。应答即确认已读。
    AssignmentEnded,
    /// 由我驱动时，等待分派的能力请求。
    CapabilityRequest,
    /// 熔断(R-BRK-1、2)。选项:重置。
    BreakerOpened,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttentionOption {
    /// 应答时回传的标识,如 `allow`、`deny`、`approve`、`reject`。
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttentionItem {
    pub id: AttentionId,
    pub kind: AttentionKind,
    pub team: Option<TeamId>,
    pub task: Option<TaskId>,
    pub assignment: Option<AssignmentId>,
    /// 来源会话;权限请求同时在该会话流里插入一条引用事件便于定位。
    pub session: Option<SessionId>,
    /// 一行标题,用于总览和通知。
    pub title: String,
    /// 类型相关的载荷:完整工具输入、问题文本、合并列表、diff 摘要等。
    /// 每种类型的字段在实现时定下来并写进 docs/api/。
    pub payload: serde_json::Value,
    pub options: Vec<AttentionOption>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<Resolution>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Resolution {
    /// 设备名;或 `superagent`(它先回答了成员的问题)、`system`(来源会话结束,自动失效)。
    pub by: String,
    pub at: String,
    pub answer: Answer,
}

/// `attention/answer` 的应答内容。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Answer {
    /// 选中的 [`AttentionOption::id`]。
    pub option: Option<String>,
    /// 自由文本:问题的回答、退回计划的意见、拒绝的理由。
    pub text: Option<String>,
    /// 权限请求中修改后的工具输入。
    pub updated_input: Option<serde_json::Value>,
}

/// 新建待处理项的参数。
#[derive(Debug, Clone)]
pub struct NewAttention {
    pub kind: AttentionKind,
    pub team: Option<TeamId>,
    pub task: Option<TaskId>,
    pub assignment: Option<AssignmentId>,
    pub session: Option<SessionId>,
    pub title: String,
    pub payload: serde_json::Value,
    pub options: Vec<AttentionOption>,
}

impl AttentionItem {
    fn append_card(
        &self,
        conn: &rusqlite::Connection,
    ) -> Result<Option<crate::event::SessionEvent>> {
        use crate::event::{CardKind as K, CardResolution, CardStatus, EventPayload, Source};
        use AttentionKind as A;
        let Some(session) = &self.session else {
            return Ok(None);
        };
        let kind = match self.kind {
            A::Permission => K::Permission,
            A::Question => K::Question,
            A::PlanApproval => K::PlanApproval,
            A::MergeConfirm => K::MergeProposal,
            A::AccessRequest => K::AccessRequest,
            A::MemoryProposal => K::MemoryProposal,
            A::PlanTampered => K::PlanModified,
            A::TaskWaiting => K::TaskWaiting,
            A::AssignmentEnded => K::AssignmentEnded,
            A::CapabilityRequest => K::CapabilityDispatch,
            A::BreakerOpened => K::BreakerOpened,
        };
        let resolution = self.resolution.as_ref().map(|r| CardResolution {
            by: r.by.clone(),
            at: r.at.clone(),
            choice: r
                .answer
                .option
                .clone()
                .or_else(|| r.answer.text.clone())
                .unwrap_or_default(),
        });
        let status = if resolution.is_some() {
            CardStatus::Resolved
        } else {
            CardStatus::Pending
        };
        super::Router::append_event(
            conn,
            session,
            Source::System,
            self.assignment.as_ref(),
            EventPayload::AttentionRef {
                attention_id: self.id.to_string(),
                kind,
                summary: self.title.clone(),
                status,
                resolution,
            },
        )
        .map(Some)
    }
}
pub struct Attention {
    #[allow(dead_code)]
    store: Store,
    #[allow(dead_code)]
    pushes: broadcast::Sender<Push>,
}

impl Attention {
    pub(super) fn new(store: Store, pushes: broadcast::Sender<Push>) -> Self {
        Self { store, pushes }
    }
    pub fn add(&self, new: NewAttention) -> Result<AttentionItem> {
        self.add_with(new, |_, _| Ok(()))
    }
    pub fn add_with(
        &self,
        new: NewAttention,
        hook: impl FnOnce(&rusqlite::Connection, &AttentionItem) -> Result<()>,
    ) -> Result<AttentionItem> {
        let item = {
            let guard = self.store.conn();
            let conn = guard.unchecked_transaction()?;
            let now = chrono::Utc::now().to_rfc3339();
            conn.execute("INSERT INTO attention(kind,team,task_id,assignment_id,session_id,payload,options,created_at,title) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![serde_json::to_value(new.kind)?.as_str(),new.team.as_ref().map(|v|v.as_str()),new.task.as_ref().and_then(|v|seq_of(v.as_str())),new.assignment.as_ref().and_then(|v|seq_of(v.as_str())),new.session.as_ref().and_then(|v|seq_of(v.as_str())),new.payload.to_string(),serde_json::to_string(&new.options)?,now,new.title])?;
            let item = AttentionItem {
                id: AttentionId::from_seq(conn.last_insert_rowid()),
                kind: new.kind,
                team: new.team,
                task: new.task,
                assignment: new.assignment,
                session: new.session,
                title: new.title,
                payload: new.payload,
                options: new.options,
                created_at: now,
                resolution: None,
            };
            hook(&conn, &item)?;
            conn.execute(
                "INSERT INTO attention_events(kind,item) VALUES(?,?)",
                params!["attention/added", serde_json::to_string(&item)?],
            )?;
            let card = item.append_card(&conn)?;
            conn.commit()?;
            if let Some(card) = card {
                let _ = self.pushes.send(Push::SessionEvent(Arc::new(card)));
            }
            item
        };
        let _ = self
            .pushes
            .send(Push::AttentionAdded(Arc::new(item.clone())));
        Ok(item)
    }
    fn read(conn: &rusqlite::Connection, id: &AttentionId) -> Result<AttentionItem> {
        let value=conn.query_row("SELECT kind,team,task_id,assignment_id,session_id,payload,options,created_at,title,resolved_at,resolved_by,answer FROM attention WHERE id=?1",[seq_of(id.as_str())],|r|{
            Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<i64>>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,Option<i64>>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?,r.get::<_,String>(8)?,r.get::<_,Option<String>>(9)?,r.get::<_,Option<String>>(10)?,r.get::<_,Option<String>>(11)?))
        }).optional()?.ok_or_else(||Error::NotFound(format!("待处理项 {id}")))?;
        let resolution = if let Some(at) = value.9 {
            Some(Resolution {
                at,
                by: value.10.unwrap_or_default(),
                answer: serde_json::from_str(value.11.as_deref().unwrap_or("{}"))?,
            })
        } else {
            None
        };
        Ok(AttentionItem {
            id: id.clone(),
            kind: serde_json::from_value(value.0.into())?,
            team: value.1.map(TeamId::from),
            task: value.2.map(TaskId::from_seq),
            assignment: value.3.map(AssignmentId::from_seq),
            session: value.4.map(SessionId::from_seq),
            payload: serde_json::from_str(&value.5)?,
            options: serde_json::from_str(&value.6)?,
            created_at: value.7,
            title: value.8,
            resolution,
        })
    }
    pub fn get(&self, id: &AttentionId) -> Result<AttentionItem> {
        Self::read(&self.store.conn(), id)
    }
    pub fn resolve(&self, id: &AttentionId, by: &str, answer: Answer) -> Result<AttentionItem> {
        self.resolve_inner(id, by, answer, false, |_, _| Ok(()))
    }
    pub fn resolve_with(
        &self,
        id: &AttentionId,
        by: &str,
        answer: Answer,
        hook: impl FnOnce(&rusqlite::Connection, &AttentionItem) -> Result<()>,
    ) -> Result<AttentionItem> {
        self.resolve_inner(id, by, answer, false, hook)
    }
    fn resolve_inner(
        &self,
        id: &AttentionId,
        by: &str,
        answer: Answer,
        expire: bool,
        hook: impl FnOnce(&rusqlite::Connection, &AttentionItem) -> Result<()>,
    ) -> Result<AttentionItem> {
        let item = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let mut item = Self::read(&tx, id)?;
            if let Some(resolution) = &item.resolution {
                return Err(Error::InvalidState(format!(
                    "待处理项已由 {} 处理",
                    resolution.by
                )));
            }
            if !expire && item.kind != AttentionKind::CapabilityRequest {
                if let Some(option) = &answer.option {
                    if !item.options.iter().any(|o| &o.id == option) {
                        return Err(Error::InvalidParams("无效的待处理项选项".into()));
                    }
                } else if item.kind != AttentionKind::Question
                    || answer.text.as_ref().is_none_or(|v| v.trim().is_empty())
                {
                    return Err(Error::InvalidParams("请选择选项或填写问题答案".into()));
                }
            }
            let at = chrono::Utc::now().to_rfc3339();
            tx.execute("UPDATE attention SET resolved_at=?1,resolved_by=?2,answer=?3 WHERE id=?4 AND resolved_at IS NULL",params![at,by,serde_json::to_string(&answer)?,seq_of(id.as_str())])?;
            item.resolution = Some(Resolution {
                by: by.into(),
                at,
                answer,
            });
            hook(&tx, &item)?;
            tx.execute(
                "INSERT INTO attention_events(kind,item) VALUES(?,?)",
                params!["attention/resolved", serde_json::to_string(&item)?],
            )?;
            let card = item.append_card(&tx)?;
            tx.commit()?;
            if let Some(card) = card {
                let _ = self.pushes.send(Push::SessionEvent(Arc::new(card)));
            }
            item
        };
        let _ = self
            .pushes
            .send(Push::AttentionResolved(Arc::new(item.clone())));
        Ok(item)
    }
    pub fn cursor(&self) -> Result<u64> {
        Ok(self.store.conn().query_row(
            "SELECT coalesce(max(seq),0) FROM attention_events",
            [],
            |r| r.get::<_, i64>(0).map(|v| v as u64),
        )?)
    }
    pub fn events_after(&self, cursor: u64) -> Result<Vec<(u64, String, serde_json::Value)>> {
        let conn = self.store.conn();
        let rows = conn
            .prepare("SELECT seq,kind,item FROM attention_events WHERE seq>? ORDER BY seq")?
            .query_map([cursor as i64], |r| {
                Ok((
                    r.get::<_, i64>(0)? as u64,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows.into_iter()
            .map(|(seq, kind, item)| Ok((seq, kind, serde_json::from_str(&item)?)))
            .collect()
    }
    pub fn open_items(&self) -> Result<Vec<AttentionItem>> {
        let conn = self.store.conn();
        let mut stmt =
            conn.prepare("SELECT id FROM attention WHERE resolved_at IS NULL ORDER BY id")?;
        let ids = stmt
            .query_map([], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|id| Self::read(&conn, &AttentionId::from_seq(id)))
            .collect()
    }
    pub fn expire_for_session(&self, session: &SessionId) -> Result<()> {
        for item in self.open_items()? {
            if item.session.as_ref() == Some(session)
                && matches!(
                    item.kind,
                    AttentionKind::Permission | AttentionKind::Question
                )
            {
                match self.resolve_inner(
                    &item.id,
                    "system",
                    Answer {
                        option: None,
                        text: Some("来源轮次已结束".into()),
                        updated_input: None,
                    },
                    true,
                    |_, _| Ok(()),
                ) {
                    Ok(_) | Err(Error::InvalidState(_)) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }
}
