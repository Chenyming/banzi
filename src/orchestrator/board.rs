//! 任务板版本、依赖校验和暂停边界。草稿与已发布卡片分别持久化。
use super::db::{decode, id};
use super::*;
use crate::error::Error;
use crate::store::events::EventKind;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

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

use super::decision::publication::{self, issue};

fn read_plan(conn: &Connection, task: i64) -> Result<BoardPlan> {
    let mut plan = conn
        .query_row(
            "SELECT revision,draft,hold,reason FROM task_boards WHERE task_id=?",
            [task],
            |r| {
                Ok(BoardPlan {
                    revision: r.get(0)?,
                    draft: decode(r.get(1)?)?,
                    hold: r.get(2)?,
                    reason: r.get(3)?,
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
    plan.drain = conn
        .prepare("SELECT assignment_id FROM board_drain WHERE task_id=? ORDER BY assignment_id")?
        .query_map([task], |r| Ok(AssignmentId::from_seq(r.get(0)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(plan)
}

pub(super) use super::decision::{may_advance, may_select, needs_intervention};
pub(super) fn may_start(conn: &Connection, task: i64, assignment: i64) -> Result<bool> {
    let (hold,draining):(Option<String>,bool)=conn.query_row(
        "SELECT (SELECT hold FROM task_boards WHERE task_id=?1), EXISTS(SELECT 1 FROM board_drain WHERE task_id=?1 AND assignment_id=?2)",
        params![task,assignment],|r|Ok((r.get(0)?,r.get(1)?)))?;
    Ok(may_advance(hold.as_deref(), draining) && conn.query_row("SELECT EXISTS(SELECT 1 FROM board_cards c JOIN tasks t ON t.id=c.task_id WHERE c.task_id=? AND c.assignment_id=? AND c.current=1 AND t.state='running' AND t.recovery_pending=0 AND NOT EXISTS(SELECT 1 FROM current_interruptions WHERE task_id=t.id))",params![task,assignment],|r|r.get::<_,bool>(0))?)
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
        let plan = self.board_plan(task)?;
        let cards=plan.published.iter().map(|p|json!({"key":p.card.key,"brief":p.card.brief,"after":p.card.after,"review_of":p.card.review_of,"continue_of":p.card.continue_of})).collect::<Vec<_>>();
        Ok(format!(
            "任务总目标：{goal}\n已发布分工：{}",
            serde_json::to_string(&cards)?
        ))
    }

    pub(super) fn board_plan(&self, task: &TaskId) -> Result<BoardPlan> {
        read_plan(&self.store.conn(), id(task.as_str(), "t_")?)
    }

    pub async fn edit_board(&self, caller: Caller, p: EditBoard) -> Result<BoardPlan> {
        if (p.cards.is_some() && !matches!(p.action, BoardAction::Save))
            || (!p.redo.is_empty()
                && !matches!(p.action, BoardAction::Publish | BoardAction::PublishOnly))
            || (p.reason.is_some() && !matches!(p.action, BoardAction::Pause))
        {
            return Err(Error::InvalidParams(
                "cards 用于保存，redo 用于发布，reason 用于暂停".into(),
            ));
        }
        let task = self.task_info(&p.task)?;
        let seq = id(p.task.as_str(), "t_")?;
        {
            // 与调度器选中分派、启动进程的整个操作互斥。
            let _schedule = self.scheduling.lock().await;
            let revision = p
                .revision
                .checked_add(1)
                .ok_or_else(|| Error::InvalidParams("版本号超出范围".into()))?;
            let data = json!({"action":p.action,"revision":revision,"redo":p.redo,"reason":p.reason,"cards":p.cards});
            let event = self.event(&caller, &task, None, EventKind::BoardChanged, data);
            self.mutate(event, |tx| {
                let current = db::task_on(tx, &self.dirs, &task.id)?;
                Self::authorize_task_on(tx, &caller, &current, false)?;
                if current.state.is_terminal() {
                    return Err(Error::InvalidState("需求已结束".into()));
                }
                let plan = read_plan(tx, seq)?;
                if plan.revision != p.revision {
                    return Err(Error::InvalidState(format!(
                        "任务板已更新，当前版本 {}",
                        plan.revision
                    )));
                }
                tx.execute(
                    "INSERT OR IGNORE INTO task_boards(task_id) VALUES(?)",
                    [seq],
                )?;
                match p.action {
                    BoardAction::Save => save_draft(tx, &caller, &p, &plan, seq)?,
                    BoardAction::Pause => {
                        Self::require_me(&caller)?;
                        set_pause_point(tx, &p, &plan, seq)?;
                    }
                    BoardAction::Publish | BoardAction::PublishOnly => {
                        if plan.hold.is_some()
                            || current.recovery_pending
                            || matches!(p.action, BoardAction::PublishOnly)
                        {
                            Self::require_me(&caller)?;
                        }
                        self.publish_cards(tx, &caller, &task, &p, &plan, seq)?;
                    }
                }
                tx.execute(
                    "UPDATE task_boards SET revision=revision+1 WHERE task_id=?",
                    [seq],
                )?;
                Ok(())
            })?;
        }
        if matches!(p.action, BoardAction::Publish | BoardAction::PublishOnly) {
            let pending = self
                .router
                .attention
                .open_items()?
                .into_iter()
                .filter(|i| {
                    i.task.as_ref() == Some(&task.id)
                        && i.kind == crate::router::attention::AttentionKind::CapabilityRequest
                })
                .collect::<Vec<_>>();
            if !pending.is_empty() {
                let requests = self.capability_requests(&task.id)?;
                let closed = pending
                    .into_iter()
                    .filter(|i| {
                        requests.iter().any(|r| {
                            i.payload["request"] == r.id.as_str()
                                && r.state != CapabilityRequestState::Pending
                        })
                    })
                    .collect::<Vec<_>>();
                self.resolve_notices(&caller, &closed, "settled")?;
            }
        }
        self.schedule().await?;
        if matches!(p.action, BoardAction::Publish)
            && !task.recovery_pending
            && self.board_plan(&task.id)?.hold.is_none()
        {
            for session in self.router.list_sessions(None, Some(&task.id))? {
                if self.host.is_running(&session.id) {
                    self.flush_wakes(&session.id).await?;
                    self.router.dispatch_queued(&session.id).await?;
                }
            }
            self.collab_notice(
                &caller,
                &task,
                "用户已发布任务板，请用 status 查看最新分工。".into(),
            )
            .await?;
        }
        self.board_plan(&task.id)
    }
}

pub(super) fn add_request_card(
    tx: &Connection,
    task: i64,
    request: &crate::ids::CapabilityRequestId,
    envelope: &DelegateParams,
) -> Result<()> {
    let Some((rev, draft)) = tx
        .query_row(
            "SELECT revision,draft FROM task_boards WHERE task_id=?",
            [task],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(());
    };
    let mut draft: Vec<BoardCard> = serde_json::from_str(&draft)?;
    let mut key = request.to_string();
    while draft.iter().any(|c| c.key == key)
        || tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM board_cards WHERE task_id=? AND card=?)",
            params![task, key],
            |r| r.get::<_, bool>(0),
        )?
    {
        key.push('_');
    }
    let card = BoardCard {
        key,
        brief: envelope.brief.clone(),
        done_criteria: envelope.done_criteria.clone(),
        result_format: envelope.result_format.clone(),
        max_turns: None,
        max_minutes: None,
        review_of: vec![],
        continue_of: None,
        member: None,
        after: vec![],
        inputs: vec![],
        request_id: Some(request.clone()),
    };
    tx.execute("INSERT INTO board_cards(task_id,card,version,spec,issue) SELECT ?1,?2,?3,?4,CASE WHEN hold='drain' THEN '收尾期间出现新的协助请求，请用户纳入暂停点或调整原任务' END FROM task_boards WHERE task_id=?1",params![task,card.key,rev+1,serde_json::to_string(&card)?])?;
    draft.push(card);
    tx.execute(
        "UPDATE task_boards SET revision=revision+1,draft=? WHERE task_id=?",
        params![serde_json::to_string(&draft)?, task],
    )?;
    Ok(())
}

impl Orchestrator {
    pub fn propose_card(&self, caller: Caller, p: CardProposal) -> Result<String> {
        let Caller::Member {
            session,
            task,
            assignment,
        } = &caller
        else {
            return Err(Error::Denied("只有执行成员可以提交后续工作".into()));
        };
        if p.brief.trim().is_empty() || p.done_criteria.trim().is_empty() {
            return Err(Error::InvalidParams("需要说明和验收条件".into()));
        }
        let task = self.task_info(task)?;
        let seq = id(task.id.as_str(), "t_")?;
        self.mutate_event(self.event(&caller,&task,Some(assignment.clone()),EventKind::BoardChanged,json!({"action":"propose","source":assignment})),|tx,event|{
            if !tx.query_row("SELECT EXISTS(SELECT 1 FROM assignments a JOIN sessions s ON s.id=a.session_id JOIN tasks t ON t.id=a.task_id WHERE a.id=? AND a.task_id=? AND s.id=? AND a.state='running' AND s.closed_at IS NULL AND t.state='running')",
                params![id(assignment.as_str(),"a_")?,seq,id(session.as_str(),"s_")?],|r|r.get::<_,bool>(0))?{return Err(Error::InvalidState("当前分派已结束".into()));}
            let mut plan=read_plan(tx,seq)?;
            let mut key=format!("{}-{}",assignment,plan.revision+1);
            while plan.draft.iter().any(|c|c.key==key){key.push('_');}
            let card=BoardCard{key:key.clone(),brief:p.brief,done_criteria:p.done_criteria,result_format:None,max_turns:None,max_minutes:None,continue_of:None,review_of:vec![],member:None,after:vec![],inputs:vec![],request_id:None};
            event.data["card"]=json!(card);
            plan.draft.push(card);
            tx.execute("INSERT INTO task_boards(task_id,revision,draft) VALUES(?,1,?) ON CONFLICT(task_id) DO UPDATE SET draft=excluded.draft,revision=revision+1",params![seq,serde_json::to_string(&plan.draft)?])?;
            Ok(key)
        })
    }
}

/// 用户的单项分派也是一次发布。沿用原分派的完整参数及幂等记录。
pub(super) fn prepare_user_card(
    tx: &Connection,
    task: i64,
    p: &AssignParams,
) -> Result<(String, i64)> {
    let mut plan = read_plan(tx, task)?;
    let pending = p.request.as_ref().and_then(|req| {
        plan.published
            .iter()
            .find(|c| c.card.request_id.as_ref() == Some(req))
    });
    let key = match pending {
        Some(old) => old.card.key.clone(),
        None => {
            let mut key = format!("direct-{}", plan.revision + 1);
            while plan.draft.iter().any(|c| c.key == key)
                || plan
                    .published
                    .iter()
                    .chain(&plan.history)
                    .any(|c| c.card.key == key)
            {
                key.push('_');
            }
            key
        }
    };
    if plan
        .draft
        .iter()
        .any(|c| c.key == key && Some(c) != pending.map(|it| &it.card))
    {
        return Err(Error::InvalidState(
            "目标卡片有草稿修改，请先发布任务板".into(),
        ));
    }
    let resolve = |a: &AssignmentId| -> Result<String> {
        if let Some(c) = plan
            .published
            .iter()
            .find(|c| c.assignment.as_ref() == Some(a))
        {
            return Ok(c.card.key.clone());
        }
        if let Some(old) = plan
            .history
            .iter()
            .find(|c| c.assignment.as_ref() == Some(a))
            && let Some(new) = plan.published.iter().find(|c| c.card.key == old.card.key)
        {
            return Err(Error::InvalidParams(format!(
                "引用 {a} 已过期，卡片 {} 当前版本 {}，分派 {}",
                new.card.key,
                new.version,
                new.assignment.as_ref().map_or("待分派", |a| a.as_str())
            )));
        }
        Err(Error::InvalidParams(format!("{a} 不在当前发布的任务板中")))
    };
    let mut after = p.after.iter().map(resolve).collect::<Result<Vec<_>>>()?;
    let mut inputs = Vec::new();
    for input in &p.inputs {
        let key = resolve(&input.from_assignment)?;
        if !after.contains(&key) {
            after.push(key.clone());
        }
        inputs.push(CardInput {
            card: key,
            artifact: input.artifact.clone(),
        });
    }
    if let Some(old) = pending {
        if old.card.after.iter().any(|k| !after.contains(k))
            || old.card.inputs.iter().any(|i| !inputs.contains(i))
        {
            return Err(Error::InvalidParams(
                "指定执行成员必须保留已发布的前置关系和输入".into(),
            ));
        }
        tx.execute("UPDATE board_cards SET current=0 WHERE task_id=? AND card=? AND current=1 AND assignment_id IS NULL",params![task,key])?;
    }
    let card = BoardCard {
        key: key.clone(),
        brief: p.brief.clone(),
        done_criteria: p
            .done_criteria
            .clone()
            .or_else(|| pending.map(|c| c.card.done_criteria.clone()))
            .unwrap_or_else(|| p.brief.clone()),
        result_format: p.result_format.clone(),
        max_turns: p.max_turns,
        max_minutes: p.max_minutes,
        review_of: p
            .review_of
            .iter()
            .flatten()
            .map(resolve)
            .collect::<Result<_>>()?,
        continue_of: p.continue_of.as_ref().map(resolve).transpose()?,
        member: Some(p.member.clone()),
        after,
        inputs,
        request_id: p.request.clone(),
    };
    let mut scope = plan
        .published
        .iter()
        .filter(|old| old.card.key != key)
        .map(|old| old.card.clone())
        .collect::<Vec<_>>();
    scope.push(card.clone());
    if let Some(e) = publication::validate(&scope, u32::MAX, u32::MAX).first() {
        return Err(Error::InvalidParams(format!("{} {}", e.field, e.message)));
    }
    if let Some(old) = plan.draft.iter_mut().find(|c| c.key == key) {
        *old = card.clone();
    } else {
        plan.draft.push(card.clone());
    }
    tx.execute("INSERT INTO board_cards(task_id,card,version,spec,user_published,basis) VALUES(?,?,?,?,1,'用户指定')",params![task,key,plan.revision+1,serde_json::to_string(&card)?])?;
    tx.execute(
        "UPDATE task_boards SET revision=revision+1,draft=? WHERE task_id=?",
        params![serde_json::to_string(&plan.draft)?, task],
    )?;
    Ok((key, plan.revision + 1))
}

fn save_draft(
    tx: &Connection,
    caller: &Caller,
    p: &EditBoard,
    plan: &BoardPlan,
    seq: i64,
) -> Result<()> {
    let cards = p
        .cards
        .as_ref()
        .ok_or_else(|| Error::InvalidParams("需要完整草稿 cards".into()))?;
    if !matches!(caller, Caller::Me { .. })
        && cards.iter().any(|c| {
            let previous = plan.draft.iter().find(|old| old.key == c.key);
            c.member.as_ref() != previous.and_then(|old| old.member.as_ref())
        })
    {
        return Err(Error::Denied("只有用户可以指定成员".into()));
    }
    tx.execute(
        "UPDATE task_boards SET draft=? WHERE task_id=?",
        params![serde_json::to_string(cards)?, seq],
    )?;
    Ok(())
}

fn set_pause_point(tx: &Connection, p: &EditBoard, plan: &BoardPlan, seq: i64) -> Result<()> {
    if plan.hold.as_deref() == Some("interrupted") {
        // 中断期间不能把暂停改为允许部分启动的收尾状态。
        return Ok(());
    }
    if plan.hold.as_deref() == Some("failed") {
        return Err(Error::InvalidState("先处理失败的分派".into()));
    }
    tx.execute(
        "UPDATE task_boards SET hold='drain',manual_hold='drain',reason=?1,manual_reason=?1 WHERE task_id=?2",
        params![p.reason.as_deref().unwrap_or("等待用户重排"), seq],
    )?;
    tx.execute("INSERT OR IGNORE INTO board_drain SELECT task_id,id FROM assignments WHERE task_id=? AND state IN ('running','waiting','blocked')",[seq])?;
    tx.execute("INSERT OR IGNORE INTO board_drain_requests SELECT task_id,id FROM capability_status WHERE task_id=? AND requester_id IN (SELECT assignment_id FROM board_drain) AND status IN ('pending','assigned')",[seq])?;
    tx.execute("INSERT OR IGNORE INTO board_drain SELECT task_id,assignment_id FROM capability_status WHERE id IN (SELECT request_id FROM board_drain_requests WHERE task_id=?) AND assignment_id IS NOT NULL",[seq])?;
    tx.execute("INSERT OR IGNORE INTO board_drain SELECT c.task_id,c.assignment_id FROM board_drain_cards d JOIN board_cards c
        ON c.task_id=d.task_id AND c.card=d.card AND c.current=1 JOIN assignments a ON a.id=c.assignment_id
        WHERE d.task_id=? AND a.state IN ('queued','running','waiting','blocked')", [seq])?;
    tx.execute("WITH RECURSIVE required(id) AS (SELECT assignment_id FROM board_drain WHERE task_id=?1 UNION SELECT CAST(substr(j.value,3) AS INTEGER) FROM required JOIN assignments a ON a.id=required.id,json_each(a.params,'$.after') j) INSERT OR IGNORE INTO board_drain SELECT ?1,a.id FROM required JOIN assignments a ON a.id=required.id WHERE a.state IN ('queued','running','waiting','blocked')",[seq])?;
    tx.execute("UPDATE board_cards SET issue=NULL,user_published=1 WHERE task_id=? AND current=1 AND assignment_id IS NULL AND card IN (SELECT card FROM board_drain_cards WHERE task_id=?)",params![seq,seq])?;
    Ok(())
}

impl Orchestrator {
    pub fn validate_board(&self, caller: Caller, p: ValidateBoard) -> Result<BoardValidation> {
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        let task = db::task_on(&tx, &self.dirs, &p.task)?;
        Self::authorize_task_on(&tx, &caller, &task, true)?;
        let plan = read_plan(&tx, id(p.task.as_str(), "t_")?)?;
        Ok(self
            .inspect_board(&tx, &task, &plan, p.revision, &p.redo)?
            .0)
    }

    fn inspect_board(
        &self,
        tx: &Connection,
        task: &TaskInfo,
        plan: &BoardPlan,
        revision: i64,
        redo: &[String],
    ) -> Result<(BoardValidation, BTreeSet<String>, BoardPlan)> {
        use sha2::{Digest, Sha256};
        let seq = id(task.id.as_str(), "t_")?;
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let template: Option<String> =
            tx.query_row("SELECT template FROM tasks WHERE id=?", [seq], |r| r.get(0))?;
        let template = template.as_deref().and_then(|name| team.template(name));
        let mut states = BTreeMap::new();
        let mut bound = BTreeMap::new();
        let mut stmt=tx.prepare("SELECT c.card,a.state,a.member FROM board_cards c JOIN assignments a ON a.id=c.assignment_id WHERE c.current=1 AND c.task_id=?")?;
        let mut rows = stmt.query([seq])?;
        while let Some(r) = rows.next()? {
            let key: String = r.get(0)?;
            states.insert(key.clone(), r.get::<_, String>(1)?);
            bound.insert(key, r.get::<_, String>(2)?);
        }
        let mut errors = Vec::new();
        let mut warnings = Vec::new();
        if task.state.is_terminal() {
            errors.push(issue("", "task", "需求已结束"));
        }
        if revision != plan.revision {
            errors.push(issue("", "revision", format!("当前版本 {}", plan.revision)));
        }
        for key in redo {
            if plan.hold.is_none() || !plan.draft.iter().any(|c| c.key == *key) {
                errors.push(issue(key, "redo", "重做卡片必须在暂停后的草稿中"));
            }
        }
        if plan.hold.as_deref()==Some("drain") && tx.query_row("SELECT EXISTS(SELECT 1 FROM assignments a JOIN board_drain d ON d.assignment_id=a.id WHERE d.task_id=? AND a.state IN ('running','waiting','queued','blocked'))",[seq],|r|r.get::<_,bool>(0))? {
            errors.push(issue("","hold","暂停点前仍有未完成分派"));
        }
        let mut effective = plan.clone();
        // 把隐式撤销也纳入同一张预检图，避免遗漏对协助卡的显式依赖。
        for old in &plan.published {
            let Some(req) = &old.card.request_id else {
                continue;
            };
            let request = capabilities::request_on(tx, req)?;
            let Some(owner) = plan
                .published
                .iter()
                .find(|p| p.assignment.as_ref() == Some(&request.requester))
            else {
                continue;
            };
            let started = states.get(&old.card.key).is_some_and(|s| s != "queued");
            if publication::orphaned_help(plan, redo, &owner.card.key, started) {
                effective
                    .draft
                    .retain(|c| c.request_id.as_ref() != Some(req));
            }
        }
        let plan = &effective;
        let mut graph = plan.draft.clone();
        let mut requests = BTreeMap::new();
        for c in &plan.draft {
            if let Some(req) = &c.request_id {
                let r = match capabilities::request_on(tx, req) {
                    Ok(r) if r.task == task.id => r,
                    Ok(_) | Err(Error::NotFound(_) | Error::InvalidParams(_)) => {
                        errors.push(issue(&c.key, "request_id", "找不到本任务的协助请求"));
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                if let Some(parent) = plan
                    .published
                    .iter()
                    .find(|old| old.assignment.as_ref() == Some(&r.requester))
                    && let Some(owner) = graph.iter_mut().find(|owner| owner.key == parent.card.key)
                {
                    owner.after.push(c.key.clone());
                }
                requests.insert(c.key.clone(), r);
            }
        }
        let limits = &config.global.limits;
        errors.extend(publication::validate(
            &graph,
            limits.default_assignment_max_turns,
            limits.default_assignment_max_minutes,
        ));
        let (impact, changed) = publication::impact(plan, &graph, &states, redo);
        let used: u32 = tx.query_row(
            "SELECT count(*) FROM assignments WHERE task_id=?",
            [seq],
            |r| r.get(0),
        )?;
        let required = plan
            .draft
            .iter()
            .filter(|c| changed.contains(&c.key) || !states.contains_key(&c.key))
            .count();
        if required > limits.default_task_max_assignments.saturating_sub(used) as usize {
            errors.push(issue("", "cards", "整批派发会超过任务分派总数上限"));
        }
        for k in changed.iter().chain(&impact.removed) {
            if let Some(state) = states.get(k) {
                if plan.hold.is_none() {
                    errors.push(issue(k, "hold", "修改已分派卡片前请设置暂停点"));
                }
                if matches!(state.as_str(), "running" | "blocked" | "waiting") {
                    errors.push(issue(k, "state", "分派尚未结束"));
                }
            }
        }
        for c in &plan.draft {
            let key = &c.key;
            if !changed.contains(key) && states.contains_key(key) {
                continue;
            }
            let request = requests.get(key);
            if let Some(r)=request && (r.assignment.is_some() || r.state.is_terminal())
                && !tx.query_row("SELECT EXISTS(SELECT 1 FROM capability_requests r JOIN assignments a ON a.id=r.requester_id WHERE r.id=? AND r.delivered=0 AND a.state IN ('running','waiting','blocked','interrupted'))",[id(r.id.as_str(),"c_")?],|r|r.get::<_,bool>(0))?{
                errors.push(issue(key,"request_id","原请求已关闭，请把后续工作建为独立卡片"));
            }
            let original = c
                .continue_of
                .as_ref()
                .filter(|k| !changed.contains(*k))
                .and_then(|k| bound.get(k));
            if let Some(member) = original
                && let Some(state) = c.continue_of.as_ref().and_then(|k| states.get(k))
            {
                match decision::continuation(
                    db::decode_name(state.clone())?,
                    c.member.as_ref().is_none_or(|m| m.as_str() == member),
                ) {
                    Err(reason) => errors.push(issue(key, "continue_of", reason)),
                    Ok(decision::Dependency::NeedsUser) => {
                        warnings.push(issue(key, "continue_of", "请先处理中断的来源卡片"))
                    }
                    _ => {}
                }
            }
            if let Some(r) = request
                && let Some(member) = &c.member
            {
                let after = graph
                    .iter()
                    .find(|v| v.key == *key)
                    .into_iter()
                    .flat_map(|v| v.after.iter().chain(&v.review_of))
                    .filter(|k| !changed.contains(*k))
                    .filter_map(|k| {
                        plan.published
                            .iter()
                            .find(|v| v.card.key == *k)?
                            .assignment
                            .clone()
                    })
                    .collect::<Vec<_>>();
                if let Err(e) = wait_graph::check(tx, &task.team, r, member, &after) {
                    errors.push(issue(key, "member", e));
                }
            }
            let candidate = team.members.iter().any(|m| {
                m.role.is_none()
                    && c.member.as_ref().is_none_or(|name| name.as_str() == m.id)
                    && original.is_none_or(|name| name == &m.id)
                    && template.is_none_or(|t| t.members.is_empty() || t.members.contains(&m.id))
                    && request.is_none_or(|r| {
                        r.capability.is_empty() || m.capabilities.contains(&r.capability)
                    })
                    && config.global.agent_for(team, &m.id).is_ok()
            });
            if !candidate {
                if c.member.is_some() || original.is_some() {
                    errors.push(issue(key, "member", "指定成员不存在或不符合要求"));
                } else {
                    warnings.push(issue(key, "member", "暂无候选成员，发布后等待人工处理"));
                }
            }
        }
        let preview = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(
                &task.id,
                task.state,
                plan.revision,
                &plan.hold,
                &states,
                &bound,
                &requests,
                redo,
                &impact
            ))?)
        );
        Ok((
            BoardValidation {
                revision: plan.revision,
                valid: errors.is_empty(),
                errors,
                warnings,
                impact,
                preview,
            },
            changed,
            effective,
        ))
    }

    fn publish_cards(
        &self,
        tx: &Connection,
        caller: &Caller,
        task: &TaskInfo,
        p: &EditBoard,
        plan: &BoardPlan,
        seq: i64,
    ) -> Result<()> {
        let (check, changed, effective) =
            self.inspect_board(tx, task, plan, p.revision, &p.redo)?;
        if p.preview
            .as_ref()
            .is_some_and(|token| token != &check.preview)
        {
            return Err(Error::InvalidState(
                "执行状态或重做选择已变化，请重新预检".into(),
            ));
        }
        if let Some(e) = check.errors.first() {
            return Err(Error::InvalidParams(format!(
                "{} {} {}",
                e.card.as_deref().unwrap_or("任务板"),
                e.field,
                e.message
            )));
        }
        let plan = &effective;
        tx.execute(
            "UPDATE task_boards SET draft=? WHERE task_id=?",
            params![serde_json::to_string(&plan.draft)?, seq],
        )?;
        for old in &plan.published {
            let unchanged =
                !changed.contains(&old.card.key) && plan.draft.iter().any(|c| c == &old.card);
            if unchanged {
                if old.assignment.is_none() {
                    tx.execute("UPDATE board_cards SET decision_session=NULL,issue=NULL WHERE task_id=? AND card=? AND current=1",params![seq,old.card.key])?;
                }
                continue;
            }
            if let Some(a) = &old.assignment {
                if plan.hold.is_none() {
                    return Err(Error::InvalidState(format!(
                        "修改已分派卡片 {} 前请设置暂停点",
                        old.card.key
                    )));
                }
                let aid = id(a.as_str(), "a_")?;
                let state: String =
                    tx.query_row("SELECT state FROM assignments WHERE id=?", [aid], |r| {
                        r.get(0)
                    })?;
                if matches!(state.as_str(), "running" | "blocked" | "waiting") {
                    return Err(Error::InvalidState(format!("{a} 尚未结束")));
                }
                // 关闭旧请求方的回送通道，保留已有执行的真实结果。
                tx.execute(
                    "UPDATE capability_requests SET delivered=1, failure_reviewed=1,
                    state=CASE WHEN state='pending' THEN 'cancelled' ELSE state END
                    WHERE requester_id=? AND delivered=0",
                    [aid],
                )?;
                if state == "queued" {
                    tx.execute(
                        "UPDATE assignments SET state='cancelled',ended_at=? WHERE id=?",
                        params![chrono::Utc::now().to_rfc3339(), aid],
                    )?;
                    Store::append_event_on(
                        tx,
                        &self.event(
                            caller,
                            task,
                            Some(a.clone()),
                            EventKind::AssignmentStateChanged,
                            json!({"state":"cancelled","reason":"用户重排"}),
                        ),
                    )?;
                }
            }
            tx.execute(
                "UPDATE board_cards SET current=0 WHERE task_id=? AND card=? AND current=1",
                params![seq, old.card.key],
            )?;
        }
        for c in &plan.draft {
            if changed.contains(&c.key) {
                if let Some(req) = &c.request_id {
                    let r = capabilities::request_on(tx, req)?;
                    if r.assignment.is_some() || r.state.is_terminal() {
                        let reopened=tx.execute("UPDATE capability_requests SET assignment_id=NULL,state='pending',failure_reviewed=0,reason=NULL,notified_driver=NULL,deadline=NULL WHERE id=? AND delivered=0 AND EXISTS(SELECT 1 FROM assignments a WHERE a.id=requester_id AND a.state IN ('running','waiting','blocked','interrupted'))",[id(req.as_str(),"c_")?])?;
                        if reopened != 1 {
                            return Err(Error::InvalidState(format!(
                                "原请求 {req} 已关闭，请把后续工作建为独立卡片"
                            )));
                        }
                    }
                }
                tx.execute(
                    "INSERT INTO board_cards(task_id,card,version,spec) VALUES(?,?,?,?)",
                    params![seq, c.key, p.revision + 1, serde_json::to_string(c)?],
                )?;
            }
        }
        // 下架中断的协助执行时允许请求方收取放弃结果，旧分派不再参与等待。
        tx.execute("UPDATE capability_requests SET state='cancelled',reason='协助已移除',failure_reviewed=1
            WHERE task_id=? AND delivered=0 AND state='assigned' AND NOT EXISTS(
                SELECT 1 FROM board_cards b WHERE b.current=1 AND b.assignment_id=capability_requests.assignment_id)
            AND EXISTS(SELECT 1 FROM assignments a WHERE a.id=capability_requests.assignment_id AND a.state IN ('cancelled','interrupted'))",[seq])?;
        if matches!(caller, Caller::Me { .. }) {
            tx.execute("UPDATE board_cards SET user_published=1 WHERE task_id=? AND current=1 AND assignment_id IS NULL",[seq])?;
        }
        if matches!(caller, Caller::Me { .. }) {
            tx.execute("UPDATE capability_requests SET failure_reviewed=1 WHERE delivered=0 AND id IN (SELECT id FROM capability_status WHERE task_id=? AND status IN ('failed','cancelled','timed_out'))",[seq])?;
        }
        tx.execute("UPDATE capability_requests SET state='cancelled',reason='用户从任务板移除请求',failure_reviewed=1 WHERE task_id=? AND state='pending' AND NOT EXISTS(SELECT 1 FROM board_cards b WHERE b.task_id=capability_requests.task_id AND b.current=1 AND json_extract(b.spec,'$.request_id')='c_'||capability_requests.id) AND EXISTS(SELECT 1 FROM board_cards b WHERE b.task_id=capability_requests.task_id AND json_extract(b.spec,'$.request_id')='c_'||capability_requests.id)",[seq])?;
        let interrupted: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM current_interruptions WHERE task_id=?)",
            [seq],
            |r| r.get(0),
        )?;
        let (hold, reason) =
            decision::publication_hold(interrupted, matches!(p.action, BoardAction::PublishOnly));
        let (manual, manual_reason) =
            decision::publication_hold(false, matches!(p.action, BoardAction::PublishOnly));
        tx.execute(
            "UPDATE task_boards SET hold=?,reason=?,manual_hold=?,manual_reason=? WHERE task_id=?",
            params![hold, reason, manual, manual_reason, seq],
        )?;
        tx.execute("DELETE FROM board_drain WHERE task_id=?", [seq])?;
        tx.execute("DELETE FROM board_drain_requests WHERE task_id=?", [seq])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_and_selection_rules() {
        assert!(may_advance(None, false));
        assert!(!may_advance(Some("drain"), false));
        assert!(may_advance(Some("drain"), true));
        assert!(!may_advance(Some("failed"), true));
        assert!(needs_intervention("failed", false));
        assert!(needs_intervention("cancelled", true));
        assert!(!needs_intervention("cancelled", false));
        assert!(!may_select(task::Driver::Me, true, false, false));
        assert!(may_select(task::Driver::Me, true, true, false));
        assert!(may_select(task::Driver::Me, true, false, true));
    }

    #[test]
    fn structured_output_and_relationships() {
        let schema = result_validator(Some(r#"{"type":"object","required":["ok"]}"#))
            .unwrap()
            .unwrap();
        assert!(!schema.is_valid(&json!({})));
        assert!(schema.is_valid(&json!({"ok":true})));
        assert!(result_validator(Some("{")).is_err());
        assert!(result_validator(Some("列举结论")).unwrap().is_none());
        let cards: Vec<BoardCard> = serde_json::from_value(json!([
            {"key":"A","brief":"实现","done_criteria":"通过","continue_of":"B"},
            {"key":"B","brief":"检查","done_criteria":"通过","review_of":["A"]}
        ]))
        .unwrap();
        assert!(!publication::validate(&cards, 10, 10).is_empty());
    }
}
