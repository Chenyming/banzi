//! 任务卡、成员占用和排队边界。
use super::db::{decode, id};
use super::*;
use crate::error::Error;
use crate::store::events::EventKind;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

/// 在同一个数据库快照中读取卡片、暂停范围与时间记录。
pub(super) fn read_plan(conn: &Connection, task: i64) -> Result<BoardPlan> {
    let mut plan = conn
        .query_row(
            "SELECT revision,hold,reason,paused FROM task_boards WHERE task_id=?",
            [task],
            |r| {
                Ok(BoardPlan {
                    revision: r.get(0)?,
                    paused: r.get(3)?,
                    hold: r.get(1)?,
                    reason: r.get(2)?,
                    ..Default::default()
                })
            },
        )
        .optional()?
        .unwrap_or_default();
    let mut stmt=conn.prepare("SELECT spec,version,assignment_id,issue,basis,current,curation_state,curation_session,cycle FROM board_cards WHERE task_id=? ORDER BY rowid")?;
    let mut rows = stmt.query([task])?;
    while let Some(row) = rows.next()? {
        let card = PublishedCard {
            cycle: row.get(8)?,
            card: decode(row.get(0)?)?,
            version: row.get(1)?,
            assignment: row.get::<_, Option<i64>>(2)?.map(AssignmentId::from_seq),
            issue: row.get(3)?,
            basis: row.get(4)?,
            curation_state: row.get(6)?,
            curation_session: row.get::<_, Option<i64>>(7)?.map(SessionId::from_seq),
        };
        if row.get::<_, bool>(5)? {
            plan.published.push(card);
        } else {
            plan.history.push(card);
        }
    }
    plan.controls=conn.prepare("SELECT card,paused,released,brief,criteria,changed_at FROM card_controls WHERE task_id=?")?
        .query_map([task],|r| Ok(CardControl{card:r.get(0)?,paused:r.get(1)?,released:r.get(2)?,brief:r.get(3)?,done_criteria:r.get(4)?,changed_at:r.get(5)?}))?.collect::<rusqlite::Result<_>>()?;
    plan.phases = conn
        .prepare("SELECT card,state,at FROM card_phases WHERE task_id=? ORDER BY rowid")?
        .query_map([task], |r| {
            Ok(CardPhase {
                card: r.get(0)?,
                state: r.get(1)?,
                at: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    plan.preparing=conn.prepare("SELECT c.card FROM board_cards c JOIN assignments a ON a.id=c.assignment_id WHERE c.task_id=? AND c.current AND a.preparing AND a.state='queued'")?.query_map([task],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?;
    plan.edit_blocked = edit_blocked(conn, task)?;
    Ok(plan)
}

pub(super) fn edit_blocked(conn: &Connection, task: i64) -> Result<Option<String>> {
    let (ended, held, merging): (bool, bool, bool) = conn.query_row(
        "SELECT ended_at IS NOT NULL,(NOT recovery_pending AND EXISTS(SELECT 1 FROM task_boards WHERE task_id=?1 AND hold IS NOT NULL)),COALESCE((SELECT merging FROM task_boards WHERE task_id=?1),0) FROM tasks WHERE id=?1",
        [task], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    if ended {
        return Ok(Some("需求已结束".into()));
    }
    if merging {
        return Ok(Some("旧版工作树操作未结束，请先核对原现场".into()));
    }
    Ok(held.then(|| "任务暂不可派发".into()))
}

pub(super) fn may_start(conn: &Connection, task: i64, assignment: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM board_cards c JOIN tasks t ON t.id=c.task_id
          JOIN task_boards b ON b.task_id=t.id
          JOIN assignments a ON a.id=c.assignment_id
          LEFT JOIN card_controls f ON f.task_id=c.task_id AND f.card=c.card
          WHERE (a.state<>'queued' OR a.preparing OR (NOT coalesce(f.paused,0) AND (NOT b.paused OR f.released))) AND c.task_id=? AND c.assignment_id=?
          AND a.cycle=t.cycle AND c.current=1 AND c.user_published=1 AND b.hold IS NULL AND t.state='running'
          AND t.recovery_pending=0 AND NOT EXISTS(SELECT 1 FROM current_interruptions WHERE task_id=t.id))",
        params![task, assignment], |row| row.get(0),
    )?)
}

impl Orchestrator {
    pub(super) fn has_current_interruption(&self, task: &TaskId) -> Result<bool> {
        Ok(self.store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM current_interruptions WHERE task_id=?)",
            [id(task.as_str(), "t_")?],
            |r| r.get(0),
        )?)
    }

    pub(super) fn task_overview(&self, task: &TaskId) -> Result<String> {
        let goal: String = self.store.conn().query_row(
            "SELECT prompt FROM tasks WHERE id=?",
            [id(task.as_str(), "t_")?],
            |r| r.get(0),
        )?;
        let mut overview = format!("任务总目标：{goal}");
        for item in self.requirements(task)? {
            overview.push_str(&format!(
                "\n第 {} 次工作补充需求：{}",
                item.cycle, item.text
            ));
            if let Some(criteria) = item.done_criteria {
                overview.push_str(&format!("\n验收标准：{criteria}"));
            }
        }
        let info = self.task_info(task)?;
        overview.push_str(&format!("\n当前为第 {} 次工作。", info.cycle));
        if let Some(last) = self
            .completions(task)?
            .iter()
            .rev()
            .find(|item| item.cycle < info.cycle)
            && let Some(summary) = &last.summary
        {
            overview.push_str(&format!("\n上次结论（历史参考）：{summary}"));
        }
        Ok(overview)
    }

    pub(super) fn board_plan(&self, task: &TaskId) -> Result<BoardPlan> {
        read_plan(&self.store.conn(), id(task.as_str(), "t_")?)
    }

    pub async fn update_card_brief(&self, caller: Caller, p: UpdateCardBrief) -> Result<()> {
        Self::require_me(&caller)?;
        let assignment = self.assignment_info(&p.assignment)?;
        let card = self
            .store
            .conn()
            .query_row(
                "SELECT card FROM board_cards WHERE assignment_id=? AND current",
                [id(p.assignment.as_str(), "a_")?],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .ok_or_else(|| Error::InvalidState("任务卡已撤下".into()))?;
        self.control_card(
            caller,
            ControlCard {
                task: assignment.task,
                revision: p.revision,
                card: Some(card),
                action: BoardAction::Edit,
                member: None,
                brief: Some(p.brief),
                done_criteria: p.done_criteria,
            },
        )
        .await
    }
}

/// 分派与卡片在同一事务登记。待分派委派直接从信封表展示。
pub(super) fn record_assignment_card(
    tx: &Connection,
    task: i64,
    assignment: i64,
    p: &AssignParams,
    basis: &str,
) -> Result<(String, i64)> {
    let key = p
        .request
        .as_ref()
        .map_or_else(|| format!("a_{assignment}"), ToString::to_string);
    let version = tx.query_row(
        "UPDATE task_boards SET revision=revision+1 WHERE task_id=? RETURNING revision",
        [task],
        |row| row.get(0),
    )?;
    let card = BoardCard {
        key: key.clone(),
        brief: p.brief.clone(),
        done_criteria: p.done_criteria.clone().unwrap_or_default(),
        max_turns: p.max_turns,
        continue_of: p.continue_of.as_ref().map(ToString::to_string),
        member: Some(p.member.clone()),
        request_id: p.request.clone(),
    };
    tx.execute(
        "INSERT INTO board_cards(task_id,card,version,spec,user_published,basis,assignment_id) VALUES(?,?,?,?,1,?,?)",
        params![task,key,version,serde_json::to_string(&card)?,basis,assignment],
    )?;
    Ok((key, version))
}

/// 在业务事务里只追加真正改变的阶段。审批起止另取待办的创建和应答时间。
pub(super) fn record_phases(tx: &Connection, task: i64) -> Result<()> {
    tx.execute("WITH cards(card,state) AS (
        SELECT c.card,CASE WHEN a.preparing AND a.state='queued' THEN 'preparing' ELSE coalesce(a.state,c.curation_state) END FROM board_cards c LEFT JOIN assignments a ON a.id=c.assignment_id WHERE c.task_id=?1 AND c.current
        UNION ALL SELECT 'c_'||id,CASE WHEN state='pending' THEN 'awaiting_dispatch' ELSE state END FROM delegations WHERE task_id=?1 AND assignment_id IS NULL
    ), phases AS (
        SELECT c.card, CASE WHEN c.state IN ('queued','awaiting_dispatch') AND
            (f.paused OR (b.paused AND NOT coalesce(f.released,0))) THEN 'paused' ELSE c.state END AS phase
        FROM cards c JOIN task_boards b ON b.task_id=?1 LEFT JOIN card_controls f ON f.task_id=?1 AND f.card=c.card
    ) INSERT INTO card_phases(task_id,card,state,at)
      SELECT ?1,card,phase,?2 FROM phases p WHERE phase IS NOT NULL AND phase IS NOT
          (SELECT state FROM card_phases h WHERE h.task_id=?1 AND h.card=p.card ORDER BY h.rowid DESC LIMIT 1)",
        params![task,chrono::Utc::now().to_rfc3339()])?;
    Ok(())
}

fn pause_flags(action: BoardAction, board_paused: bool, old: (bool, bool)) -> (bool, bool) {
    match action {
        BoardAction::Pause | BoardAction::EditPaused => (true, false),
        BoardAction::Resume => (false, board_paused),
        BoardAction::Edit => old,
    }
}

impl Orchestrator {
    pub async fn control_card(&self, caller: Caller, mut p: ControlCard) -> Result<()> {
        Self::require_me(&caller)?;
        let notice = {
            let _schedule = self.scheduling.lock().await;
            let _launch = self.launching.lock().await;
            let task = self.task_info(&p.task)?;
            let seq = id(task.id.as_str(), "t_")?;
            let config = self.config.current();
            let team = config.team(&task.team)?;
            let editing = matches!(p.action, BoardAction::Edit | BoardAction::EditPaused);
            if editing
                && (p.card.is_none() || p.brief.as_deref().is_none_or(|v| v.trim().is_empty()))
            {
                return Err(Error::InvalidParams("请选择任务卡并填写说明".into()));
            }
            if !editing && (p.brief.is_some() || p.done_criteria.is_some() || p.member.is_some()) {
                return Err(Error::InvalidParams("暂停和继续不能同时修改任务卡".into()));
            }
            if let Some(member) = &p.member {
                config.global.agent_for(team, member.as_str())?;
            }
            p.brief = p.brief.map(|v| v.trim().to_string());
            p.done_criteria = p.done_criteria.filter(|v| !v.trim().is_empty());
            let change = self.event(&caller, &task, None, EventKind::BoardChanged, json!(p));
            self.mutate_events(change, |tx, event, following| {
                let plan = read_plan(tx, seq)?;
                if plan.revision != p.revision
                    || task.state.is_terminal()
                    || plan.edit_blocked.is_some()
                {
                    return Err(Error::InvalidState(
                        "看板已更新或暂不可修改，请重新核对".into(),
                    ));
                }
                tx.execute(
                    "UPDATE task_boards SET revision=revision+1 WHERE task_id=?",
                    [seq],
                )?;
                let Some(key) = p.card.as_deref() else {
                    set_board_pause(tx, seq, p.action == BoardAction::Pause)?;
                    return Ok(None);
                };
                let mut notice = None;
                if let Some(card) = plan.published.iter().find(|c| c.card.key == key) {
                    update_queued(tx, seq, team, card, &p, event)?;
                } else {
                    let req = delegation::request_on(tx, &crate::ids::DelegationId::from(key))?;
                    if req.task != task.id
                        || req.state != DelegationState::Pending
                        || req.assignment.is_some()
                    {
                        return Err(Error::InvalidState("委派已变更".into()));
                    }
                    if p.action == BoardAction::Resume {
                        return Err(Error::InvalidParams("请先选择执行者".into()));
                    }
                    if let Some(member) = &p.member {
                        if !task.state.accepts_assignments() && !task.recovery_pending {
                            return Err(Error::InvalidState("任务当前不接受分派".into()));
                        }
                        let mut args =
                            delegation::suggested_assignment(tx, team, &req, member.as_str())?;
                        args.brief = p.brief.clone().unwrap_or_default();
                        args.done_criteria = p.done_criteria.clone();
                        let mut created = self.event(
                            &caller,
                            &task,
                            None,
                            EventKind::AssignmentCreated,
                            json!({"params":args}),
                        );
                        assign_flow::bind_card(tx, seq, &args, &mut created, "explicit")?;
                        following.push(created);
                        notice = Some(req.id);
                    }
                }
                save_control(tx, seq, &plan, key, &p)?;
                Ok(notice)
            })?
        };
        if let Some(req) = notice {
            self.close_delegation_notice(&caller, &req, "assigned")?;
        }
        self.schedule().await
    }
}

fn set_board_pause(tx: &Connection, task: i64, paused: bool) -> Result<()> {
    tx.execute(
        "UPDATE task_boards SET paused=? WHERE task_id=?",
        params![paused, task],
    )?;
    if !paused {
        tx.execute(
            "UPDATE card_controls SET released=0 WHERE task_id=?",
            [task],
        )?;
    }
    Ok(())
}

fn save_control(
    tx: &Connection,
    task: i64,
    plan: &BoardPlan,
    key: &str,
    p: &ControlCard,
) -> Result<()> {
    let old = plan
        .controls
        .iter()
        .find(|f| f.card == key)
        .map(|f| (f.paused, f.released))
        .unwrap_or_default();
    let (paused, released) = pause_flags(p.action, plan.paused, old);
    tx.execute(
        "INSERT INTO card_controls(task_id,card,paused,released,brief,criteria,changed_at)
        VALUES(?,?,?,?,?,?,?) ON CONFLICT(task_id,card) DO UPDATE SET
        paused=excluded.paused,released=excluded.released,brief=coalesce(excluded.brief,brief),
        criteria=CASE WHEN excluded.brief IS NULL THEN criteria ELSE excluded.criteria END,
        changed_at=excluded.changed_at",
        params![
            task,
            key,
            paused,
            released,
            p.brief,
            p.done_criteria,
            chrono::Utc::now().to_rfc3339()
        ],
    )?;
    Ok(())
}

fn update_queued(
    tx: &Connection,
    task: i64,
    team: &crate::config::TeamConfig,
    card: &PublishedCard,
    p: &ControlCard,
    event: &mut crate::store::events::BusinessEvent,
) -> Result<()> {
    let aid = card
        .assignment
        .as_ref()
        .ok_or_else(|| Error::Denied("整理卡不支持此操作".into()))?;
    let a = id(aid.as_str(), "a_")?;
    let raw = tx
        .query_row(
            "SELECT params FROM assignments WHERE id=? AND state='queued' AND NOT preparing
         AND started_at IS NULL AND session_id IS NULL",
            [a],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .ok_or_else(|| Error::InvalidState("任务卡已启动或已结束".into()))?;
    event.assignment = Some(aid.clone());
    let Some(brief) = &p.brief else { return Ok(()) };
    let mut args: AssignParams = decode(raw)?;
    event.data["previous"] = json!(args);
    let changed = p.member.as_ref().is_some_and(|m| m != &args.member);
    if let Some(member) = &p.member {
        if args.continue_of.is_some() && changed {
            return Err(Error::Denied("续接卡必须由原执行者继续".into()));
        }
        if team
            .member(member.as_str())
            .is_none_or(|m| m.role.is_some())
        {
            return Err(Error::Denied("请选择普通任务成员".into()));
        }
        assign_flow::check_template(tx, task, team, member)?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM breakers WHERE target=?)",
            [format!("member:{}/{}", team.name, member)],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::Denied("成员已熔断".into()));
        }
        if let Some(req) = &args.request {
            wait_graph::check(tx, &delegation::request_on(tx, req)?, member)?;
        }
        args.member = member.clone();
    }
    args.brief = brief.clone();
    args.done_criteria = p.done_criteria.clone();
    let mut spec = card.card.clone();
    spec.brief = args.brief.clone();
    spec.done_criteria = args.done_criteria.clone().unwrap_or_default();
    spec.member = Some(args.member.clone());
    tx.execute(
        "UPDATE assignments SET params=?,member=?,wait_reason=NULL,
        dispatch_method=CASE WHEN ? THEN 'explicit' ELSE dispatch_method END WHERE id=?",
        params![
            serde_json::to_string(&args)?,
            args.member.as_str(),
            changed,
            a
        ],
    )?;
    tx.execute(
        "UPDATE board_cards SET spec=? WHERE assignment_id=? AND current",
        params![serde_json::to_string(&spec)?, a],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn card_override_only_lasts_for_one_board_pause() {
        assert_eq!(
            pause_flags(BoardAction::Resume, true, (true, false)),
            (false, true)
        );
        assert_eq!(
            pause_flags(BoardAction::Resume, false, (true, false)),
            (false, false)
        );
        assert_eq!(
            pause_flags(BoardAction::EditPaused, true, (false, true)),
            (true, false)
        );
        assert_eq!(
            pause_flags(BoardAction::Edit, true, (true, false)),
            (true, false)
        );
    }
}
