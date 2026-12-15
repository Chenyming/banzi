//! 任务卡、会话策略和排队边界。
use super::db::{decode, id};
use super::*;
use crate::error::Error;
use crate::store::events::EventKind;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;

/// 自然语言只作提示。以对象开头的格式声明按 JSON Schema 校验。
pub(super) fn result_validator(format: Option<&str>) -> Result<Option<jsonschema::Validator>> {
    let Some(format) = format.map(str::trim) else {
        return Ok(None);
    };
    if format.is_empty() {
        return Err(Error::InvalidParams("结果格式不能为空".into()));
    }
    if !format.starts_with('{') {
        return Ok(None);
    }
    let schema = serde_json::from_str(format)
        .map_err(|e| Error::InvalidParams(format!("结果格式需要合法 JSON Schema：{e}")))?;
    jsonschema::validator_for(&schema)
        .map(Some)
        .map_err(|e| Error::InvalidParams(format!("结果格式需要合法 JSON Schema：{e}")))
}

pub(super) fn read_plan(conn: &Connection, task: i64) -> Result<BoardPlan> {
    let mut plan = conn
        .query_row(
            "SELECT revision,hold,reason,session_policy FROM task_boards WHERE task_id=?",
            [task],
            |r| {
                Ok(BoardPlan {
                    revision: r.get(0)?,
                    hold: r.get(1)?,
                    reason: r.get(2)?,
                    session_policy: super::db::decode_name(r.get(3)?)?,
                    ..Default::default()
                })
            },
        )
        .optional()?
        .unwrap_or_default();
    let mut stmt=conn.prepare("SELECT spec,version,assignment_id,issue,basis,current,curation_state,curation_session FROM board_cards WHERE task_id=? ORDER BY rowid")?;
    let mut rows = stmt.query([task])?;
    while let Some(row) = rows.next()? {
        let card = PublishedCard {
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
        return Ok(Some("正在合并成员分支".into()));
    }
    Ok(held.then(|| "任务暂不可派发".into()))
}

pub(super) fn may_start(conn: &Connection, task: i64, assignment: i64) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM board_cards c JOIN tasks t ON t.id=c.task_id
          JOIN task_boards b ON b.task_id=t.id WHERE c.task_id=? AND c.assignment_id=?
          AND c.current=1 AND c.user_published=1 AND b.hold IS NULL AND t.state='running'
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
        Ok(format!("任务总目标：{goal}"))
    }

    pub(super) fn board_plan(&self, task: &TaskId) -> Result<BoardPlan> {
        read_plan(&self.store.conn(), id(task.as_str(), "t_")?)
    }

    pub async fn set_session_policy(
        &self,
        caller: Caller,
        p: SetSessionPolicy,
    ) -> Result<BoardPlan> {
        Self::require_me(&caller)?;
        let task = self.task_info(&p.task)?;
        let seq = id(p.task.as_str(), "t_")?;
        {
            let _schedule = self.scheduling.lock().await;
            let _launch = self.launching.lock().await;
            self.mutate(self.event(&caller, &task, None, EventKind::BoardChanged,
                json!({"action":"session_policy","session_policy":p.policy})), |tx| {
                let plan = read_plan(tx, seq)?;
                if plan.revision != p.revision {
                    return Err(Error::InvalidState("任务板已更新，请重新读取".into()));
                }
                if let Some(reason) = plan.edit_blocked {
                    return Err(Error::InvalidState(reason));
                }
                tx.execute("UPDATE task_boards SET session_policy=?,revision=revision+1 WHERE task_id=?",
                    params![db::name(&p.policy)?,seq])?;
                Ok(())
            })?;
        }
        self.board_plan(&p.task)
    }

    pub async fn update_card_brief(&self, caller: Caller, p: UpdateCardBrief) -> Result<()> {
        Self::require_me(&caller)?;
        if p.brief.trim().is_empty() {
            return Err(Error::InvalidParams("分派说明不能为空".into()));
        }
        let _schedule = self.scheduling.lock().await;
        let _launch = self.launching.lock().await;
        let assignment = self.assignment_info(&p.assignment)?;
        let task = self.task_info(&assignment.task)?;
        let seq = id(task.id.as_str(), "t_")?;
        let aid = id(p.assignment.as_str(), "a_")?;
        let mut params = self.assignment_params(&p.assignment)?;
        params.brief = p.brief.trim().to_owned();
        params.done_criteria = p.done_criteria.filter(|text| !text.trim().is_empty());
        self.mutate(self.event(&caller, &task, Some(p.assignment.clone()), EventKind::BoardChanged,
            json!({"action":"update_brief","brief":params.brief,"done_criteria":params.done_criteria})), |tx| {
            let mut plan = read_plan(tx, seq)?;
            if task.state.is_terminal() || plan.revision != p.revision {
                return Err(Error::InvalidState("任务卡已更新，请重新读取".into()));
            }
            let card = plan.published.iter_mut().find(|c| c.assignment.as_ref() == Some(&p.assignment))
                .ok_or_else(|| Error::InvalidState("任务卡已撤下".into()))?;
            if tx.execute("UPDATE assignments SET params=? WHERE id=? AND state='queued' AND started_at IS NULL AND session_id IS NULL",
                params![serde_json::to_string(&params)?,aid])? != 1 {
                return Err(Error::InvalidState("只能编辑尚未开始投递的排队卡片".into()));
            }
            card.card.brief.clone_from(&params.brief);
            card.card.done_criteria = params.done_criteria.clone().unwrap_or_default();
            tx.execute("UPDATE board_cards SET spec=? WHERE task_id=? AND assignment_id=? AND current=1",
                params![serde_json::to_string(&card.card)?,seq,aid])?;
            tx.execute("UPDATE task_boards SET revision=revision+1 WHERE task_id=?", [seq])?;
            Ok(())
        })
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
        result_format: p.result_format.clone(),
        source_snapshot: p.source_snapshot.clone(),
        max_turns: p.max_turns,
        max_minutes: p.max_minutes,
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
