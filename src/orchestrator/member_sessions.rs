//! 普通成员的分派边界。首次绑定固定策略，恢复原分派时不重新选择会话。
use super::{AssignmentInfo, MemberId, Orchestrator, Result, SessionId, Store, TaskInfo, db::id};
use crate::config::SessionPolicy;
use crate::error::Error;
use crate::router::Push;
use crate::store::events::{Actor, BusinessEvent, EventKind};
use rusqlite::{OptionalExtension, params};
use serde_json::json;

pub(super) enum SessionPlan {
    Start,
    Reuse(SessionId),
    Wait,
}

impl Orchestrator {
    /// 手动对话与首次派卡使用同一套候选规则，排除封存和启动失败的空会话。
    pub(super) fn current_member_session(
        &self,
        task: &TaskInfo,
        member: &MemberId,
    ) -> Result<Option<(SessionId, bool)>> {
        Ok(self
            .store
            .conn()
            .query_row(
                "SELECT id,assignment_scoped FROM sessions WHERE task_id=? AND cycle=? AND member=?
               AND role='member' AND user_closed=0 AND (generation>0 OR closed_at IS NULL)
               ORDER BY id DESC LIMIT 1",
                params![id(task.id.as_str(), "t_")?, task.cycle, member.as_str()],
                |row| Ok((SessionId::from_seq(row.get(0)?), row.get(1)?)),
            )
            .optional()?)
    }

    /// 由调度器在持有 scheduling 和 launching 时调用，和用户发起的首次对话串行。
    pub(super) async fn plan_member_session(
        &self,
        task: &TaskInfo,
        assignment: &AssignmentInfo,
        policy: SessionPolicy,
    ) -> Result<SessionPlan> {
        if let Some(bound) = &assignment.session {
            return Ok(SessionPlan::Reuse(bound.clone()));
        }
        let Some((old, scoped)) = self.current_member_session(task, &assignment.member)? else {
            return Ok(SessionPlan::Start);
        };
        if policy == SessionPolicy::Persistent && !scoped {
            return Ok(SessionPlan::Reuse(old));
        }
        // 即使旧实例已经休眠也要封存，避免下一次关闭开关后又续接它。
        if self.retire_member_session(&old).await? {
            Ok(SessionPlan::Start)
        } else {
            Ok(SessionPlan::Wait)
        }
    }

    /// report_task 返回时引擎可能仍在处理工具应答。等轮次完整结算后再释放，
    /// 即使没有下一张卡也要处理。启动恢复时同样检查，保留待恢复的分派。
    pub(super) async fn release_finished_sessions(&self) -> Result<()> {
        let finished = self
            .store
            .conn()
            .prepare("SELECT id FROM releasable_member_sessions WHERE assignment_scoped=1")?
            .query_map([], |row| Ok(SessionId::from_seq(row.get(0)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for session in finished {
            self.retire_member_session(&session).await?;
        }
        Ok(())
    }

    async fn retire_member_session(&self, session: &SessionId) -> Result<bool> {
        let operation = self.router.operation(session);
        let _guard = operation.lock().await;
        let sid = id(session.as_str(), "s_")?;
        let info = self.router.get_session(session)?;
        let Some(task) = info.task else {
            return Err(Error::InvalidState("分派会话缺少所属任务".into()));
        };
        // 在封存事务内复核，不能截断仍在处理的输入、工具应答或待恢复的工作。
        let result = self.router.seal_session_with(session, |tx, pushes| {
            let scoped = tx
                .query_row(
                    "SELECT assignment_scoped FROM releasable_member_sessions WHERE id=?",
                    [sid],
                    |row| row.get::<_, bool>(0),
                )
                .optional()?
                .ok_or_else(|| Error::InvalidState("成员会话仍在使用".into()))?;
            tx.execute(
                "UPDATE session_prompts SET retry_allowed=0 WHERE session_id=? AND retry_allowed",
                [sid],
            )?;
            let mut event = BusinessEvent::new(EventKind::SessionClosed, Actor::System);
            event.team = Some(info.team);
            event.task = Some(task.clone());
            event.session = Some(session.clone());
            event.data = json!({"member":info.member, "cycle":info.cycle,
                "reason": if scoped { "assignment_finished" } else { "session_policy" }});
            let seq = Store::append_event_on(tx, &event)?;
            pushes.push(Push::TaskUpdated {
                task: task.clone(),
                seq,
            });
            pushes.push(Push::BoardUpdated { seq });
            Ok(())
        });
        match result {
            Err(Error::InvalidState(_)) => return Ok(false),
            other => other?,
        }
        // 封存会使原进程代次失效，退出回调不再有权清理此行。
        if self.host.is_running(session)
            && let Err(error) = self.host.stop(session).await
            && self.host.is_running(session)
        {
            return Err(error);
        }
        self.store
            .conn()
            .execute("DELETE FROM instances WHERE session_id=?", [sid])?;
        self.archive_changed(&task);
        Ok(true)
    }
}
