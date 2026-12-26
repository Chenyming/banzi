//! 驱动方唤醒、限额与轮次结算。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::db::id;
use super::delegation::WAITING_FOR_ASSISTANCE;
use super::task::{Driver, TaskEvent as TE, TaskState as TS};
use super::*;
use crate::Error;
use crate::event::Source;
use crate::host::SessionRole;
use crate::router::TurnState;
use crate::router::attention::AttentionKind as AK;
use crate::store::events::EventKind as EK;
use rusqlite::params;
use serde_json::json;

use super::task_flow::prompt;

impl Orchestrator {
    pub(super) fn save_wake(
        conn: &rusqlite::Connection,
        session: &SessionId,
        wake: &wake::Wake,
    ) -> Result<()> {
        if conn.query_row("SELECT EXISTS(SELECT 1 FROM roles_awaiting_input r JOIN sessions s ON s.task_id=r.task_id AND s.cycle=r.cycle AND s.member=r.member WHERE s.id=?)",
            [id(session.as_str(),"s_")?], |row|row.get::<_,bool>(0))? {
            return Ok(());
        }
        let inserted = conn.execute("INSERT INTO session_prompts(session_id,prompt,generation,assignment_id,state)
            SELECT s.id,?2,s.generation,(SELECT max(id) FROM assignments WHERE session_id=s.id AND state IN ('running','waiting','blocked')),'pending'
            FROM sessions s WHERE s.id=?1 AND s.closed_at IS NULL",
            params![id(session.as_str(),"s_")?,serde_json::to_string(&prompt(wake.render(),Source::System))?])?;
        if inserted != 1 {
            return Err(Error::InvalidState("唤醒目标已关闭".into()));
        }
        Ok(())
    }

    /// 将重启期间已回答的提问原子转入新会话的投递账本。历史卡片没有投递目标。
    pub(super) async fn deliver_deferred_answers(&self, task: &TaskInfo) -> Result<()> {
        let seq = id(task.id.as_str(), "t_")?;
        let sessions = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let answers=tx.prepare("SELECT n.id,n.title,n.answer,CASE WHEN n.assignment_id IS NULL THEN ?2 ELSE a.session_id END
                FROM attention n JOIN tasks t ON t.id=n.task_id JOIN task_boards b ON b.task_id=t.id
                LEFT JOIN board_cards c ON c.assignment_id=n.assignment_id AND c.current=1
                LEFT JOIN assignments a ON a.id=c.assignment_id AND a.state='running'
                WHERE n.task_id=?1 AND n.deferred=1 AND t.state='running' AND t.recovery_pending=0 AND b.hold IS NULL
                AND (n.assignment_id IS NOT NULL OR t.driver<>'me') ORDER BY n.id")?
                .query_map(params![seq,task.superagent_session.as_ref().map(|s|id(s.as_str(),"s_")).transpose()?],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,Option<i64>>(3)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut sessions = Vec::new();
            for (notice, question, answer, session) in answers {
                let Some(session) = session.map(SessionId::from_seq) else {
                    continue;
                };
                if !self.host.is_running(&session) {
                    continue;
                }
                let answer: Answer = serde_json::from_str(&answer)?;
                Self::save_wake(
                    &tx,
                    &session,
                    &wake::Wake::Answer {
                        question,
                        answer: answer.text.or(answer.option).unwrap_or_default(),
                    },
                )?;
                tx.execute("UPDATE attention SET deferred=0 WHERE id=?", [notice])?;
                sessions.push(session);
            }
            if !sessions.is_empty() {
                self.router.commit_deliveries(tx)?;
            }
            sessions
        };
        for session in sessions {
            self.flush_wakes(&session).await?;
        }
        Ok(())
    }

    pub(super) fn enqueue_wake(&self, session: &SessionId, wake: &wake::Wake) -> Result<()> {
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        Self::save_wake(&tx, session, wake)?;
        self.router.commit_deliveries(tx)
    }

    pub(super) async fn collab_notice(
        &self,
        caller: &Caller,
        task: &TaskInfo,
        description: String,
    ) -> Result<()> {
        if task.driver == Driver::Collab && matches!(caller, Caller::Me { .. }) {
            self.wake_driver(task, wake::Wake::MyAction { description })
                .await?;
        }
        Ok(())
    }
    pub(super) async fn wake_driver(&self, task: &TaskInfo, wake: wake::Wake) -> Result<()> {
        let cycle = task.cycle;
        let mut task = self.task_info(&task.id)?;
        if task.cycle != cycle || task.state.is_terminal() {
            return Ok(());
        }
        if task.recovery_pending
            || self.config.current().team(&task.team).is_err()
            || self.awaiting_role_instruction(&task, &MemberId::superagent())?
        {
            return Ok(());
        }
        if task.driver.auto_wake()
            && task.superagent_session.is_none()
            && task.state == TS::Running
            && self.board_plan(&task.id)?.hold.is_none()
        {
            // 重开后首个需要通知带队人的本轮事件。重新读状态以协调并发首发。
            let _launch = self.launching.lock().await;
            task = self.task_info(&task.id)?;
            if task.cycle != cycle || task.state != TS::Running || task.recovery_pending {
                return Ok(());
            }
            if task.driver.auto_wake() && task.superagent_session.is_none() {
                task.superagent_session = Some(
                    self.start_lead(&self.config.current(), &task, false)
                        .await?,
                );
            }
        }
        if task.driver.auto_wake()
            && self.board_plan(&task.id)?.hold.is_none()
            && let Some(session) = &task.superagent_session
            && self.host.is_running(session)
        {
            self.enqueue_wake(session, &wake)?;
            self.flush_wakes(session).await?;
        } else if let wake::Wake::AssignmentBlocked { assignment, .. } = &wake {
            self.task_attention(
                &task,
                AK::Question,
                &wake.render(),
                json!({"assignment":assignment}),
                &[],
            )?;
        }
        Ok(())
    }
    pub(super) async fn flush_wakes(&self, session: &SessionId) -> Result<()> {
        let _guard = self.flushing_wakes.lock().await;
        if self.router.turn_state(session) != TurnState::Idle {
            return Ok(());
        }
        let seq = id(session.as_str(), "s_")?;
        let pending = {
            let conn = self.store.conn();
            let mut stmt = conn.prepare("SELECT p.id,json_extract(p.prompt,'$.content[0].text')
                FROM session_prompts p JOIN sessions s ON s.id=p.session_id
                WHERE p.session_id=? AND p.state='pending' AND p.generation=s.generation ORDER BY p.id")?;
            stmt.query_map([seq], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    wake::Wake::Notice { text: row.get(1)? },
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let (ids, wakes): (Vec<_>, Vec<_>) = pending.into_iter().unzip();
        if wakes.is_empty() {
            return Ok(());
        }
        let info = self.router.get_session(session)?;
        if self.config.current().team(&info.team).is_err() {
            return Ok(());
        }
        if let Some(task_id) = &info.task {
            let task = self.task_info(task_id)?;
            let allowed = match info.assignment.as_ref() {
                Some(a) => board::may_start(
                    &self.store.conn(),
                    id(task.id.as_str(), "t_")?,
                    id(a.as_str(), "a_")?,
                )?,
                None => {
                    info.role == SessionRole::Superagent
                        && task.superagent_session.as_ref() == Some(session)
                        && task.state == TS::Running
                        && self.board_plan(&task.id)?.hold.is_none()
                }
            };
            if !allowed {
                return Ok(());
            }
            if task.state.is_terminal()
                || info.role == SessionRole::Superagent && !task.driver.auto_wake()
            {
                return Ok(());
            }
            let text = wake::merge(&wakes);
            let payload = serde_json::to_string(&prompt(text.clone(), Source::System))?;
            self.mutate(self.event(&Caller::System,&task,info.assignment,EK::WakeDelivered,
                json!({"text":text,"deliveries":ids})), |tx| {
                for id in &ids {
                    if tx.execute("UPDATE session_prompts SET state='queued', batch_id=?1, batch_prompt=CASE WHEN id=?1 THEN ?2 END
                        WHERE id=?3 AND state='pending' AND generation=(SELECT generation FROM sessions WHERE id=?4)",
                        params![ids[0],payload,id,seq])? != 1 {
                        return Err(Error::InvalidState("唤醒队列已变更".into()));
                    }
                }
                if info.role == SessionRole::Superagent {
                    tx.execute("UPDATE tasks SET wakeups=wakeups+1 WHERE id=?",[id(task.id.as_str(),"t_")?])?;
                }
                Ok(())
            })?;
        }
        self.router.dispatch_queued(session).await
    }
    pub(super) async fn account_turn(
        &self,
        session: &SessionId,
        usage: crate::router::TurnUsage,
        error: Option<String>,
    ) -> Result<()> {
        let info = self.router.get_session(session)?;
        let Some(task_id) = info.task else {
            return Ok(());
        };
        let task = self.task_info(&task_id)?;
        if info.cycle != Some(task.cycle) || task.state.is_terminal() {
            return Ok(());
        }
        if usage.cost_usd.is_some() || usage.tokens.is_some() {
            let mut event = self.event(
                &Caller::System,
                &task,
                info.assignment.clone(),
                EK::TaskUsageRecorded,
                json!({"member":info.member, "turn_cost_usd":usage.cost_usd,"turn_usage":usage.tokens}),
            );
            event.session = Some(session.clone());
            self.mutate(event, |tx| {
                // 多个成员可能并发结束，须在写入事务内读取当前累计量。
                let task_id = id(task.id.as_str(), "t_")?;
                let tokens = if let Some(turn) = usage.tokens {
                    let raw: Option<String> = tx.query_row(
                        "SELECT token_usage FROM tasks WHERE id=?", [task_id], |row| row.get(0),
                    )?;
                    let prior: crate::event::TokenUsage = raw
                        .map(|s| serde_json::from_str(&s)).transpose()?.unwrap_or_default();
                    Some(serde_json::to_string(&prior.combined(turn))?)
                } else {
                    None
                };
                tx.execute(
                    "UPDATE tasks SET cost_usd=cost_usd+coalesce(?1,0), cost_reported=cost_reported OR ?1 IS NOT NULL,
                     token_usage=coalesce(?2,token_usage) WHERE id=?3",
                    params![usage.cost_usd, tokens, task_id],
                )?;
                Ok(())
            })?;
        }
        if let Some(aid) = info.assignment {
            self.store.conn().execute(
                "UPDATE assignments SET turns=turns+1 WHERE id=?",
                [id(aid.as_str(), "a_")?],
            )?;
            let a = self.assignment_info(&aid)?;
            if !a.state.is_terminal() {
                let p = self.assignment_params(&aid)?;
                let max = limits::effective_turn_limit(task.max_turns, p.max_turns);
                if a.turns >= max || error.is_some() {
                    let reason = error.unwrap_or_else(|| format!("轮次达到上限 {max}"));
                    let (_, batch) = self.transition_assignment(
                        &Caller::System,
                        &a,
                        AE::LimitExceeded,
                        Some(&reason),
                    )?;
                    self.stop_hooks(Some(&aid)).await?;
                    self.cancel_commands(&info.id).await?;
                    self.dispatch_hooks(batch)?;
                    self.wake_driver(
                        &task,
                        wake::Wake::AssignmentEnded {
                            assignment: aid,
                            member: a.member.0,
                            state: "failed".into(),
                            summary: reason,
                        },
                    )
                    .await?;
                } else if a.state == AS::Running
                    && a.tool_requests
                        .iter()
                        .any(|r| r.trigger.is_none() && !r.state.is_terminal())
                {
                    self.change_assignment(&Caller::System, &a, AE::WaitingBegan, None)?;
                    return Ok(());
                } else if a.state == AS::Running
                    && error.is_none()
                    && self.has_open_assistance(&aid)?
                {
                    self.change_assignment(
                        &Caller::System,
                        &a,
                        AE::WaitingBegan,
                        Some(WAITING_FOR_ASSISTANCE),
                    )?;
                    return Ok(());
                } else if a.state == AS::Running {
                    self.wake_driver(
                        &task,
                        wake::Wake::Notice {
                            text: format!(
                                "分派 {aid} 本轮已结束，未上报终态。请在工作台核对或补充说明。"
                            ),
                        },
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }
    pub(super) async fn interrupt_session_assignment(
        &self,
        session: &SessionId,
        code: Option<i32>,
    ) -> Result<()> {
        let info = self.router.get_session(session)?;
        let Some(task_id) = info.task else {
            return Ok(());
        };
        let task = self.task_info(&task_id)?;
        if let Some(aid) = info.assignment {
            let a = self.assignment_info(&aid)?;
            if !a.state.is_terminal() {
                let reason = format!("实例退出,退出码 {code:?}");
                self.member_failed(&task, a.member.as_str(), &reason, false)?;
                self.change_assignment(&Caller::System, &a, AE::Interrupted, Some(&reason))?;
                self.stop_hooks(Some(&aid)).await?;
                self.wake_driver(
                    &task,
                    wake::Wake::AssignmentEnded {
                        assignment: aid,
                        member: a.member.0,
                        state: "interrupted".into(),
                        summary: reason,
                    },
                )
                .await?;
            }
        } else if info.role == SessionRole::Superagent
            && task.superagent_session.as_ref() == Some(session)
            && !task.recovery_pending
            && (task.state == TS::Running
                || task.state == TS::WaitingForMe
                    && matches!(
                        task.wait_reason.as_deref(),
                        Some("等待回答" | "等待合并确认")
                    ))
        {
            self.member_failed(&task, "superagent", "superagent 意外退出", false)?;
            self.change_task(
                &Caller::System,
                &task,
                TE::Suspended,
                Some("superagent 退出"),
            )?;
            self.task_attention(
                &task,
                AK::TaskWaiting,
                "superagent 已退出",
                json!({"code":code}),
                &[("recover", "恢复"), ("cancel", "取消")],
            )?;
        }
        Ok(())
    }
}

impl Orchestrator {
    pub async fn review_delivery(&self, caller: Caller, p: ReviewDeliveryParams) -> Result<String> {
        Self::require_me(&caller)?;
        let seq = id(&p.delivery_id, "dl_")?;
        let task = id(p.task.as_str(), "t_")?;
        if p.reason.trim().is_empty() {
            return Err(Error::InvalidParams("请填写人工核查依据".into()));
        }
        let session = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let (s, state, allowed): (i64, String, bool) = tx.query_row(
                "SELECT p.session_id,p.state,p.retry_allowed AND EXISTS(SELECT 1 FROM live_task_deliveries WHERE id=p.id) FROM session_prompts p
                JOIN sessions s ON s.id=p.session_id WHERE p.id=? AND s.task_id=?",
                params![seq, task],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            match p.decision {
                DeliveryDecision::Delivered | DeliveryDecision::Undelivered => {
                    if state != "uncertain" {
                        return Err(Error::InvalidState("仅能核查结果未知的投递".into()));
                    }
                    let delivered = matches!(p.decision, DeliveryDecision::Delivered);
                    tx.execute(
                        "UPDATE session_prompts SET state=?,reason=?,retry_allowed=(? AND id IN (SELECT id FROM live_task_deliveries)) WHERE id=?",
                        params![
                            if delivered { "acknowledged" } else { "fenced" },
                            p.reason,
                            !delivered,
                            seq
                        ],
                    )?;
                    tx.execute("UPDATE delivery_history SET reviewed=1 WHERE delivery_id=? AND published=0", [seq])?;
                    self.router.commit_deliveries(tx)?;
                    drop(conn);
                    self.archive_changed(&p.task);
                    return Ok(p.delivery_id);
                }
                DeliveryDecision::Retry => {
                    if !allowed || state != "fenced" {
                        return Err(Error::InvalidState("仅能重发经核查确认未送达的投递".into()));
                    }
                    let count=tx.execute("INSERT INTO session_prompts(session_id,prompt,assignment_id,generation,state,retry_of,reason)
                        SELECT s.id,p.prompt,p.assignment_id,s.generation,'queued',p.id,?3 FROM session_prompts p
                        JOIN sessions s ON s.id=p.session_id JOIN live_task_deliveries l ON l.id=p.id
                        WHERE p.id=?1 AND s.id=?2
                        AND NOT EXISTS(SELECT 1 FROM session_prompts WHERE retry_of=p.id)",params![seq,s,p.reason])?;
                    if count == 0 {
                        return Err(Error::InvalidState("目标已失效或已有重发记录".into()));
                    }
                    let new = tx.last_insert_rowid();
                    tx.execute(
                        "UPDATE session_prompts SET retry_allowed=0 WHERE id=?",
                        [seq],
                    )?;
                    tx.execute("UPDATE delivery_history SET reviewed=1 WHERE delivery_id=? AND published=0", [new])?;
                    self.router.commit_deliveries(tx)?;
                    (SessionId::from_seq(s), new)
                }
            }
        };
        self.router.dispatch_queued(&session.0).await?;
        Ok(format!("dl_{}", session.1))
    }
}
