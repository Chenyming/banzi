//! 任务轮次。重开只改变调度状态，旧会话、工作文件和历史交付均不重放。
use super::{db::id, task::TaskEvent, *};
use crate::{Error, store::events::EventKind, workspace::worktree};
use rusqlite::{Connection, params};
use serde_json::json;

impl TaskInfo {
    pub(super) fn check_cycle(&self, expected: u32) -> Result<()> {
        if self.cycle != expected {
            return Err(Error::InvalidState(format!(
                "任务已是第 {} 次工作，请刷新后核对",
                self.cycle
            )));
        }
        Ok(())
    }
}

fn quota(used: u32, limit: u32) -> Quota {
    Quota {
        used,
        limit,
        remaining: limit.saturating_sub(used),
    }
}

/// 必须和状态更新在同一个事务内再查一次。已关闭会话的 uncertain 只供核查。
fn blocker(conn: &Connection, task: &TaskInfo) -> Result<Option<String>> {
    if task.workspace_mode != "independent" {
        return Ok(Some("旧版成员工作树需要先核对并迁移".into()));
    }
    let tid = id(task.id.as_str(), "t_")?;
    let reason = conn.query_row("SELECT CASE
        WHEN EXISTS(SELECT 1 FROM board_cards WHERE task_id=?1 AND curation_state IN ('queued','starting','running'))
          THEN '记忆整理或来源复核仍在进行'
        WHEN EXISTS(SELECT 1 FROM task_boards WHERE task_id=?1 AND (merging OR hold IS NOT NULL))
          THEN '任务看板仍有待处理操作'
        WHEN EXISTS(SELECT 1 FROM assignments WHERE task_id=?1 AND state IN ('queued','running','waiting','blocked'))
          OR EXISTS(SELECT 1 FROM delegation_status WHERE task_id=?1 AND status IN ('pending','assigned'))
          OR EXISTS(SELECT 1 FROM tool_requests WHERE task_id=?1 AND state IN ('queued','running'))
          OR EXISTS(SELECT 1 FROM sessions WHERE task_id=?1 AND closed_at IS NULL)
          OR EXISTS(SELECT 1 FROM session_prompts p JOIN sessions s ON s.id=p.session_id
                    WHERE s.task_id=?1 AND p.state IN ('queued','pending','in_flight'))
          THEN '上一次工作仍在收尾，请稍后核对'
        WHEN EXISTS(SELECT 1 FROM intents WHERE json_extract(data,'$.task')=?2)
          THEN '有未完成的工作区操作，请先核对'
        WHEN NOT EXISTS(SELECT 1 FROM task_completions c JOIN tasks t ON t.id=c.task_id
           WHERE c.task_id=?1 AND c.cycle=t.cycle AND c.ended_at=t.ended_at AND c.summary IS t.summary AND c.event_seq IS NOT NULL)
          THEN '上次完成记录缺失或不一致'
        WHEN NOT EXISTS(SELECT 1 FROM task_archives WHERE task_id=?1 AND NOT writing AND error IS NULL AND NOT pending AND revision=saved)
          THEN '任务档案待核对'
        END", params![tid,task.id.as_str()],|r|r.get(0))?;
    Ok(reason)
}

impl Orchestrator {
    pub(super) fn requirements(&self, task: &TaskId) -> Result<Vec<Requirement>> {
        requirements_on(&self.store.conn(), id(task.as_str(), "t_")?)
    }
    pub(super) fn completions(&self, task: &TaskId) -> Result<Vec<Completion>> {
        completions_on(&self.store.conn(), id(task.as_str(), "t_")?)
    }
    pub(super) fn reopen_preview(&self, task: &TaskInfo) -> Result<ReopenPreview> {
        let config = self.config.current();
        let tid = id(task.id.as_str(), "t_")?;
        let conn = self.store.conn();
        let mut tools = std::collections::BTreeMap::new();
        let mut blocked = blocker(&conn, task)?;
        match config.team(&task.team) {
            Ok(team) => {
                for tool in &team.tools {
                    let used = conn.query_row(
                        "SELECT count(*) FROM tool_requests WHERE task_id=? AND tool=?",
                        params![tid, tool.name],
                        |r| r.get(0),
                    )?;
                    tools.insert(tool.name.clone(), quota(used, tool.max_calls_per_task));
                }
            }
            Err(error) => blocked = Some(error.to_string()),
        }
        let uncertain=conn.query_row("SELECT count(*) FROM session_prompts p JOIN sessions s ON s.id=p.session_id WHERE s.task_id=? AND p.state='uncertain'",[tid],|r|r.get(0))?;
        drop(conn);
        if task.workspace_mode == "independent"
            && let Err(error) = worktree::task_root(&self.dirs, &task.team, &task.id)
        {
            blocked = Some(format!("原工作树缺失或归属异常，{error}"));
        }
        Ok(ReopenPreview {
            cards: quota(task.card_count, task.max_cards),
            tools,
            uncertain,
            blocked,
        })
    }

    pub async fn reopen_task(&self, caller: Caller, p: ReopenTask) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        let _schedule = self.scheduling.lock().await;
        let _launch = self.launching.lock().await;
        let task = self.task_info(&p.task)?;
        task.check_cycle(p.expected_cycle)?;
        let next = task::transition(task.state, TaskEvent::Reopened)?;
        let config = self.config.current();
        let members = archive::roster(&config, config.team(&task.team)?);
        if let Some(reason) = blocker(&self.store.conn(), &task)? {
            return Err(Error::InvalidState(reason));
        }
        worktree::verify_task(&self.dirs, &task.team, &task.id).await?;
        self.verify_archive(&task)?;
        let tid = id(task.id.as_str(), "t_")?;
        let cycle = task
            .cycle
            .checked_add(1)
            .ok_or_else(|| Error::LimitExceeded("工作序号已满".into()))?;
        let now = chrono::Utc::now().to_rfc3339();
        self.mutate(
            self.event(
                &caller,
                &task,
                None,
                EventKind::TaskStateChanged,
                json!({
                    "action":"reopen","from":task.state,"state":next,"previous_cycle":task.cycle,
                    "cycle":cycle,"reason":p.reason,"members":members
                }),
            ),
            |tx| {
                let current = db::task_on(tx, &self.dirs, &p.task)?;
                current.check_cycle(p.expected_cycle)?;
                if let Some(reason) = blocker(tx, &current)? {
                    return Err(Error::InvalidState(reason));
                }
                if tx.execute(
                    "UPDATE tasks SET state='running',cycle=?,cycle_started_at=?,updated_at=?,
                summary=NULL,ended_at=NULL,wait_reason=NULL,recovery_pending=0
                WHERE id=? AND state='done' AND cycle=?",
                    params![cycle, now, now, tid, p.expected_cycle],
                )? != 1
                {
                    return Err(Error::InvalidState("任务已变化，请重新核对".into()));
                }
                if tx.execute(
                    "UPDATE task_boards SET revision=revision+1 WHERE task_id=? AND NOT merging",
                    [tid],
                )? != 1
                {
                    return Err(Error::InvalidState("看板状态已变化".into()));
                }
                fence_history(tx, tid)?;
                Ok(())
            },
        )?;
        self.task_info(&p.task)
    }

    pub fn add_requirement(&self, caller: Caller, p: AddRequirement) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let task = self.task_info(&p.task)?;
        task.check_cycle(p.expected_cycle)?;
        if p.text.trim().is_empty() {
            return Err(Error::InvalidParams("补充需求不能为空".into()));
        }
        let tid = id(task.id.as_str(), "t_")?;
        self.mutate(self.event(&caller,&task,None,EventKind::RequirementAdded,
            json!({"cycle":task.cycle,"text":p.text,"done_criteria":p.done_criteria})),|tx| {
            let now=chrono::Utc::now().to_rfc3339();
            if tx.execute("UPDATE tasks SET updated_at=? WHERE id=? AND cycle=? AND state='running' AND NOT recovery_pending",
                params![now,tid,p.expected_cycle])?!=1 {
                return Err(Error::InvalidState("任务已变化，无法保存补充需求".into()));
            }
            tx.execute("INSERT INTO task_requirements(task_id,cycle,text,done_criteria,created_at) VALUES(?,?,?,?,?)",
                params![tid,p.expected_cycle,p.text,p.done_criteria,now])?;
            Ok(())
        })?;
        self.task_info(&task.id)
    }
}

pub(super) fn requirements_on(conn: &Connection, tid: i64) -> Result<Vec<Requirement>> {
    Ok(conn.prepare("SELECT cycle,text,done_criteria,created_at FROM task_requirements WHERE task_id=? ORDER BY id")?
        .query_map([tid], |r|Ok(Requirement{cycle:r.get(0)?,text:r.get(1)?,done_criteria:r.get(2)?,created_at:r.get(3)?}))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn completions_on(conn: &Connection, tid: i64) -> Result<Vec<Completion>> {
    Ok(conn.prepare("SELECT cycle,started_at,ended_at,summary,event_seq,deliverables FROM task_completions WHERE task_id=? ORDER BY cycle")?
        .query_map([tid], |r|Ok(Completion{cycle:r.get(0)?,started_at:r.get(1)?,ended_at:r.get(2)?,summary:r.get(3)?,event_seq:r.get(4)?,deliverables:db::decode(r.get(5)?)?}))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn fence_history(conn: &Connection, tid: i64) -> Result<()> {
    conn.execute(
        "UPDATE session_prompts SET retry_allowed=0 WHERE retry_allowed AND session_id IN
        (SELECT id FROM sessions WHERE task_id=?)",
        [tid],
    )?;
    conn.execute(
        "UPDATE attention SET deferred=0 WHERE task_id=? AND deferred",
        [tid],
    )?;
    Ok(())
}

pub(super) fn record_completion(conn: &Connection, task: &TaskId, event_seq: i64) -> Result<()> {
    let tid = id(task.as_str(), "t_")?;
    let count=conn.execute("INSERT INTO task_completions(task_id,cycle,started_at,ended_at,summary,event_seq,deliverables)
        SELECT id,cycle,cycle_started_at,ended_at,summary,?2,
        (SELECT json_group_array(f.value) FROM assignments a,json_each(a.report,'$.artifacts') f
            WHERE a.task_id=t.id AND a.cycle=t.cycle) FROM tasks t WHERE id=?1 AND state='done'",
        params![tid,event_seq])?;
    if count != 1 {
        return Err(Error::InvalidState("无法保存本轮完成记录".into()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::task::TaskState;
    use super::*;
    #[test]
    fn used_can_exceed_reloaded_limit() {
        assert_eq!(quota(20, 16).remaining, 0);
        assert_eq!(quota(20, 20).remaining, 0);
        assert_eq!(quota(20, 25).remaining, 5);
    }
    #[test]
    fn only_done_can_reopen() {
        for state in [
            TaskState::New,
            TaskState::Running,
            TaskState::WaitingForMe,
            TaskState::Failed,
            TaskState::Cancelled,
            TaskState::Done,
        ] {
            assert_eq!(
                task::transition(state, TaskEvent::Reopened).is_ok(),
                state == TaskState::Done
            );
        }
    }
}
