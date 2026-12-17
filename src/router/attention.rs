//! 待处理项登记表(R-API-5;方案 11.2“待处理项”)。App 中显示为“需要我处理”。
//!
//! 权限请求、提问、合并确认、追加目录和记忆提议，统一为一种对象。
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
    /// 历史会话中的计划审批记录。
    PlanApproval,
    /// `propose_merge`(R-WS-5)。载荷:分派列表(即合并顺序)、各自的 diff 摘要。
    MergeConfirm,
    /// `request_access`:首版只是告知“需要我在配置中登记并热加载”,应答即确认已读。
    AccessRequest,
    /// 记忆提议(阶段 3)。
    MemoryProposal,
    /// 历史会话中的计划改动记录。
    PlanTampered,
    /// 任务转“等待我”:限额超出、合并停下、重启后中断等(方案 4.4)。选项按原因不同:
    /// 继续 / 提高限额后继续 / 恢复(recover)/ 取消任务。
    TaskWaiting,
    /// 驱动方为我时,分派进入终态(方案 4.5:没有 superagent 可唤醒)。应答即确认已读。
    AssignmentEnded,
    /// 由我驱动时，等待分派的委派请求。
    Delegation,
    /// 熔断(R-BRK-1、2)。选项:重置。
    BreakerOpened,
}

// 选项 ID 也是 attention/answer 回传的值。
pub use crate::event::QuestionOption as AttentionOption;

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
    #[serde(default)]
    pub reason: CloseReason,
    /// 设备名;或 `superagent`(它先回答了成员的问题)、`system`(来源会话结束,自动失效)。
    pub by: String,
    pub at: String,
    pub answer: Answer,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    #[default]
    Resolved,
    TaskEnded,
    Superseded,
    SessionEnded,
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
            A::Delegation => K::DelegationDispatch,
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

/// 处理期间原待办保持可见。请求被取消时也要释放占用。
pub(crate) struct Processing<'a> {
    owner: &'a Attention,
    id: AttentionId,
    active: bool,
}
impl Drop for Processing<'_> {
    fn drop(&mut self) {
        if self.active {
            let _ = self
                .owner
                .reopen(&self.id, "处理被中断，请核对后重试", false);
        }
    }
}
impl Processing<'_> {
    pub fn complete(&mut self) {
        self.active = false;
    }
    pub fn failed(&mut self, reason: &str, fresh: bool) -> Result<()> {
        self.owner.reopen(&self.id, reason, fresh)?;
        self.active = false;
        Ok(())
    }
}

impl Attention {
    // 保持待办 ID，按原通知流广播更新，多个客户端共享占用状态。
    pub(crate) fn update_open(
        &self,
        id: &AttentionId,
        change: impl FnOnce(&mut AttentionItem) -> Result<()>,
    ) -> Result<()> {
        let item = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let mut item = Self::read(&tx, id)?;
            if item.resolution.is_some() {
                return Err(Error::InvalidState("待办已处理".into()));
            }
            change(&mut item)?;
            tx.execute(
                "UPDATE attention SET payload=?,options=? WHERE id=?",
                params![
                    item.payload.to_string(),
                    serde_json::to_string(&item.options)?,
                    seq_of(id.as_str())
                ],
            )?;
            tx.execute(
                "INSERT INTO attention_events(kind,item) VALUES('attention/added',?)",
                [serde_json::to_string(&item)?],
            )?;
            tx.commit()?;
            item
        };
        let _ = self.pushes.send(Push::AttentionAdded(Arc::new(item)));
        Ok(())
    }
    pub(crate) fn begin(&self, id: &AttentionId, answer: &Answer) -> Result<Processing<'_>> {
        self.update_open(id, |item| {
            if item.payload["processing"] == true {
                return Err(Error::InvalidState("待办处理中".into()));
            }
            if !item
                .options
                .iter()
                .any(|o| Some(o.id.as_str()) == answer.option.as_deref())
            {
                return Err(Error::InvalidParams("无效的待处理项选项".into()));
            }
            item.payload["processing"] = true.into();
            Ok(())
        })?;
        Ok(Processing {
            owner: self,
            id: id.clone(),
            active: true,
        })
    }
    pub(crate) fn reopen(&self, id: &AttentionId, reason: &str, fresh: bool) -> Result<()> {
        self.update_open(id, |item| {
            item.payload["processing"] = false.into();
            item.payload["last_error"] = reason.into();
            if fresh && !item.options.iter().any(|o| o.id == "recover_fresh") {
                item.options.push(AttentionOption {
                    id: "recover_fresh".into(),
                    label: "新建会话继续".into(),
                    desc: Some("保留工作树和执行记录，原会话无法恢复时新建会话".into()),
                });
            }
            Ok(())
        })
    }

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
                super::diagnostics::attention(&card);
                let _ = self.pushes.send(Push::SessionEvent(Arc::new(card)));
            }
            item
        };
        let _ = self
            .pushes
            .send(Push::AttentionAdded(Arc::new(item.clone())));
        Ok(item)
    }
    pub(crate) fn read(conn: &rusqlite::Connection, id: &AttentionId) -> Result<AttentionItem> {
        let value=conn.query_row("SELECT kind,team,task_id,assignment_id,session_id,payload,options,created_at,title,resolved_at,resolved_by,answer,close_reason FROM attention WHERE id=?1",[seq_of(id.as_str())],|r|{
            Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?,r.get::<_,Option<i64>>(2)?,r.get::<_,Option<i64>>(3)?,r.get::<_,Option<i64>>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?,r.get::<_,String>(8)?,r.get::<_,Option<String>>(9)?,r.get::<_,Option<String>>(10)?,r.get::<_,Option<String>>(11)?,r.get::<_,Option<String>>(12)?))
        }).optional()?.ok_or_else(||Error::NotFound(format!("待处理项 {id}")))?;
        let resolution = if let Some(at) = value.9 {
            Some(Resolution {
                reason: serde_json::from_value(
                    value.12.unwrap_or_else(|| "resolved".into()).into(),
                )?,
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
            if !expire && item.kind != AttentionKind::Delegation {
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
            let card = Self::close_on(
                &tx,
                &mut item,
                by,
                answer,
                if expire {
                    CloseReason::SessionEnded
                } else {
                    CloseReason::Resolved
                },
            )?;
            hook(&tx, &item)?;
            tx.commit()?;
            if let Some(card) = card {
                super::diagnostics::attention(&card);
                let _ = self.pushes.send(Push::SessionEvent(Arc::new(card)));
            }
            item
        };
        let _ = self
            .pushes
            .send(Push::AttentionResolved(Arc::new(item.clone())));
        Ok(item)
    }
    pub(crate) fn close_on(
        tx: &rusqlite::Connection,
        item: &mut AttentionItem,
        by: &str,
        answer: Answer,
        reason: CloseReason,
    ) -> Result<Option<crate::event::SessionEvent>> {
        if let Some(payload) = item.payload.as_object_mut() {
            payload.remove("processing");
            payload.remove("last_error");
        }
        let at = chrono::Utc::now().to_rfc3339();
        tx.execute("UPDATE attention SET resolved_at=?1,resolved_by=?2,answer=?3,payload=?5,close_reason=?6 WHERE id=?4 AND resolved_at IS NULL",params![at,by,serde_json::to_string(&answer)?,seq_of(item.id.as_str()),item.payload.to_string(),serde_json::to_value(reason)?.as_str()])?;
        item.resolution = Some(Resolution {
            reason,
            by: by.into(),
            at,
            answer,
        });

        tx.execute(
            "INSERT INTO attention_events(kind,item) VALUES(?,?)",
            params!["attention/resolved", serde_json::to_string(&item)?],
        )?;
        let card = item.append_card(tx)?;
        Ok(card)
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
            .prepare("SELECT seq,kind,item FROM attention_events WHERE seq>? AND json_extract(item,'$.kind') NOT IN ('plan_approval','plan_tampered') ORDER BY seq")?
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
    pub(crate) fn task_approvals(&self, task: &TaskId) -> Result<Vec<AttentionItem>> {
        let conn = self.store.conn();
        let mut stmt = conn.prepare(
            "SELECT id FROM attention WHERE task_id=? AND kind='permission' ORDER BY id",
        )?;
        let ids = stmt
            .query_map([seq_of(task.as_str())], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|id| Self::read(&conn, &AttentionId::from_seq(id)))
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
