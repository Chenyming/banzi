//! 驱动方唤醒、限额与轮次结算。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::capabilities::WAITING_FOR_CAPABILITY;
use super::db::id;
use super::task::{Driver, TaskEvent as TE, TaskState as TS};
use super::*;
use crate::event::Source;
use crate::host::SessionRole;
use crate::router::TurnState;
use crate::router::attention::AttentionKind as AK;
use crate::store::events::EventKind as EK;
use rusqlite::params;
use serde_json::json;

use super::task_flow::prompt;

impl Orchestrator {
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
        let task = self.task_info(&task.id)?;
        if task.state.is_terminal() {
            return Ok(());
        }
        if task.driver.auto_wake()
            && let Some(session) = &task.superagent_session
            && self.host.is_running(session)
        {
            self.runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .wake_queues
                .entry(session.clone())
                .or_default()
                .push(wake);
            self.flush_wakes(session).await?;
        } else {
            let (kind, data) = match &wake {
                wake::Wake::AssignmentBlocked { assignment, .. } => {
                    (AK::Question, json!({"assignment":assignment}))
                }
                wake::Wake::AssignmentEnded { assignment, .. } => {
                    (AK::AssignmentEnded, json!({"assignment":assignment}))
                }
                _ => (AK::TaskWaiting, json!({})),
            };
            self.task_attention(
                &task,
                kind,
                &wake.render(),
                data,
                if kind == AK::Question {
                    &[]
                } else {
                    &[("ack", "已读")]
                },
            )?;
        }
        Ok(())
    }
    pub(super) async fn flush_wakes(&self, session: &SessionId) -> Result<()> {
        if self.router.turn_state(session) != TurnState::Idle {
            return Ok(());
        }
        let wakes = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .wake_queues
            .remove(session)
            .unwrap_or_default();
        if wakes.is_empty() {
            return Ok(());
        }
        let info = self.router.get_session(session)?;
        if let Some(task_id) = &info.task {
            let task = self.task_info(task_id)?;
            self.check_plan_integrity(&task)?;
            if task.state.is_terminal()
                || info.role == SessionRole::Superagent && !task.driver.auto_wake()
            {
                return Ok(());
            }
            if info.role == SessionRole::Superagent {
                let limit = self.config.current().global.limits.default_task_max_wakeups;
                if task.wakeups >= limit {
                    if task.state == TS::Running {
                        self.change_task(
                            &Caller::System,
                            &task,
                            TE::Suspended,
                            Some("唤醒次数已达上限"),
                        )?;
                    }
                    self.task_attention(
                        &task,
                        AK::TaskWaiting,
                        "唤醒次数已达上限",
                        json!({"undelivered":wake::merge(&wakes)}),
                        &[("recover", "恢复"), ("cancel", "取消")],
                    )?;
                    return Ok(());
                }
                self.mutate(
                    self.event(
                        &Caller::System,
                        &task,
                        None,
                        EK::WakeDelivered,
                        json!({"text":wake::merge(&wakes)}),
                    ),
                    |tx| {
                        tx.execute(
                            "UPDATE tasks SET wakeups=wakeups+1 WHERE id=?",
                            [id(task.id.as_str(), "t_")?],
                        )?;
                        Ok(())
                    },
                )?;
            }
        }
        self.router
            .prompt(session, prompt(wake::merge(&wakes), Source::System))
            .await
    }
    pub(super) async fn account_turn(
        &self,
        session: &SessionId,
        cost: Option<f64>,
        error: Option<String>,
    ) -> Result<()> {
        let info = self.router.get_session(session)?;
        let Some(task_id) = info.task else {
            return Ok(());
        };
        let task = self.task_info(&task_id)?;
        if let Some(cost) = cost.filter(|n| n.is_finite() && *n >= 0.0) {
            self.mutate(
                self.event(
                    &Caller::System,
                    &task,
                    info.assignment.clone(),
                    EK::TaskStateChanged,
                    json!({"turn_cost_usd":cost}),
                ),
                |tx| {
                    tx.execute(
                        "UPDATE tasks SET cost_usd=cost_usd+? WHERE id=?",
                        params![cost, id(task.id.as_str(), "t_")?],
                    )?;
                    Ok(())
                },
            )?;
        }
        if let Some(aid) = info.assignment {
            self.store.conn().execute(
                "UPDATE assignments SET turns=turns+1 WHERE id=?",
                [id(aid.as_str(), "a_")?],
            )?;
            let a = self.assignment_info(&aid)?;
            if !a.state.is_terminal() {
                if a.state == AS::Running && a.tool_requests.iter().any(|r| !r.state.is_terminal())
                {
                    self.change_assignment(&Caller::System, &a, AE::WaitingBegan, None)?;
                    return Ok(());
                }
                if a.state == AS::Running && error.is_none() && self.has_open_capability(&aid)? {
                    self.change_assignment(
                        &Caller::System,
                        &a,
                        AE::WaitingBegan,
                        Some(WAITING_FOR_CAPABILITY),
                    )?;
                    return Ok(());
                }
                let p = self.assignment_params(&aid)?;
                let max = limits::effective_assignment_limits(
                    &self.config.current().global.limits,
                    p.max_turns,
                    p.max_minutes,
                )
                .0;
                if a.turns >= max || error.is_some() {
                    let reason = error.unwrap_or_else(|| format!("轮次达到上限 {max}"));
                    self.change_assignment(&Caller::System, &a, AE::LimitExceeded, Some(&reason))?;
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
                } else if a.state == AS::Running && a.turns == 1 {
                    self.wake_driver(&task,wake::Wake::Notice{text:format!("分派 {aid} 本轮结束但未 report done;仍为运行中,需要时用 send_message 补充说明。")}).await?;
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
            && !task.state.is_terminal()
            && task.state == TS::Running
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

impl Orchestrator {}
