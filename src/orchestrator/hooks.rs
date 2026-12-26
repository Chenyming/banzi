//! 分派钩子由编排器触发。登记与业务状态同事务，等待进程时不占调度、启动或数据库锁。
use super::{
    assignment::{AssignmentState as AS, ToolRequestState as RS},
    commands::ExecutionResult,
    db::{id, name},
    programs::{artifacts, hook_definition},
    *,
};
use crate::{
    Error,
    config::HookTrigger as Trigger,
    ids::ToolRequestId,
    store::events::{BusinessEvent, EventKind as EK},
    workspace::command,
};
use rusqlite::{Connection, params};
use serde_json::json;
use tokio::{sync::watch, task::JoinHandle};

struct Item {
    request: ToolRequestId,
    name: String,
    definition: String,
}

pub(super) struct Batch {
    task: TaskId,
    assignment: AssignmentId,
    trigger: Trigger,
    items: Vec<Item>,
}

/// 上报失败、调用方提前退出或提交失败也必须允许下一次显式上报。
pub(super) struct DoneCheck {
    store: Store,
    aid: i64,
    pub definitions: Vec<(String, String)>,
}
impl Drop for DoneCheck {
    fn drop(&mut self) {
        if let Err(error) = self.store.conn().execute(
            "UPDATE assignments SET checking_done=0 WHERE id=? AND checking_done",
            [self.aid],
        ) {
            tracing::error!(%error,"解除完成检查占用失败");
        }
    }
}

fn expected(trigger: Trigger) -> AS {
    match trigger {
        Trigger::BeforeAssignmentStart => AS::Queued,
        Trigger::BeforeAssignmentDone => AS::Running,
        Trigger::AfterAssignmentDone => AS::Done,
        Trigger::AfterAssignmentFailed => AS::Failed,
        Trigger::AfterAssignmentCancelled => AS::Cancelled,
    }
}

pub(super) fn after(state: AS) -> Option<Trigger> {
    match state {
        AS::Done => Some(Trigger::AfterAssignmentDone),
        AS::Failed => Some(Trigger::AfterAssignmentFailed),
        AS::Cancelled => Some(Trigger::AfterAssignmentCancelled),
        _ => None,
    }
}

impl Orchestrator {
    pub(super) fn hook_definitions(
        &self,
        task: &TaskInfo,
        member: &MemberId,
        trigger: Trigger,
    ) -> Result<Vec<(String, String)>> {
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(member.as_str())
            .ok_or_else(|| Error::Config("原分派成员已移除".into()))?;
        member
            .hooks
            .iter()
            .filter_map(|name| team.hook(name))
            .filter(|h| h.trigger == trigger)
            .map(|hook| Ok((hook.name.clone(), hook_definition(team, member, hook)?)))
            .collect()
    }

    /// 只有首次绑定或明确的状态变更会调用这里。没有绑定会话的排队卡不产生终态钩子。
    pub(super) fn queue_hooks_on(
        &self,
        tx: &Connection,
        task: &TaskInfo,
        assignment: &AssignmentId,
        trigger: Trigger,
        events: &mut Vec<BusinessEvent>,
    ) -> Result<Option<Batch>> {
        let aid = id(assignment.as_str(), "a_")?;
        let (member, session): (String, Option<i64>) = tx.query_row(
            "SELECT member,session_id FROM assignments WHERE id=? AND state=?",
            params![aid, name(&expected(trigger))?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if session.is_none() {
            return Ok(None);
        }
        let definitions = match self.hook_definitions(task, &member.into(), trigger) {
            Ok(hooks) => hooks,
            // 角色失效不能阻止取消、失败或已确定的终态入库。
            Err(e) if !trigger.blocking() => {
                tracing::warn!(%assignment,%e,"无法读取终态钩子");
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        if definitions.is_empty() {
            return Ok(None);
        }
        let mut items = Vec::with_capacity(definitions.len());
        for (name, definition) in definitions {
            tx.execute("INSERT INTO tool_requests(task_id,assignment_id,tool,args,command,state,created_at,trigger,execution)
                VALUES(?,?,?,'{}',?,'queued',?,?,?)",
                params![id(task.id.as_str(),"t_")?,aid,name,name,chrono::Utc::now().to_rfc3339(),trigger.as_str(),definition])?;
            let seq = tx.last_insert_rowid();
            let request = ToolRequestId::from_seq(seq);
            let log = self.dirs.tool_log(&task.team, &task.id, &request);
            tx.execute(
                "UPDATE tool_requests SET log_path=? WHERE id=?",
                params![log.to_string_lossy(), seq],
            )?;
            events.push(self.event(
                &Caller::System,
                task,
                Some(assignment.clone()),
                EK::ToolRequested,
                json!({"request":request,"tool":name,"trigger":trigger}),
            ));
            items.push(Item {
                request,
                name,
                definition,
            });
        }
        Ok(Some(Batch {
            task: task.id.clone(),
            assignment: assignment.clone(),
            trigger,
            items,
        }))
    }

    pub(super) fn queue_after_on(
        &self,
        tx: &Connection,
        task: &TaskInfo,
        aid: &AssignmentId,
        state: AS,
        events: &mut Vec<BusinessEvent>,
    ) -> Result<Option<Batch>> {
        match after(state) {
            Some(trigger) => self.queue_hooks_on(tx, task, aid, trigger, events),
            None => Ok(None),
        }
    }

    pub(super) fn begin_done_check(
        &self,
        task: &TaskInfo,
        a: &AssignmentInfo,
        generation: i64,
    ) -> Result<Option<(DoneCheck, Batch)>> {
        if self
            .hook_definitions(task, &a.member, Trigger::BeforeAssignmentDone)?
            .is_empty()
        {
            return Ok(None);
        }
        let aid = id(a.id.as_str(), "a_")?;
        let batch=self.mutate_events(self.event(&Caller::System,task,Some(a.id.clone()),EK::BoardChanged,json!({"action":"checking_done"})),|tx,_,events|{
            if super::delegation::has_open_assistance_on(tx,&a.id)?{return Err(Error::InvalidState("还有未完成的委派请求".into()))}
            if tx.execute("UPDATE assignments SET checking_done=1 WHERE id=?1 AND state='running' AND NOT checking_done
                AND EXISTS(SELECT 1 FROM sessions WHERE id=assignments.session_id AND generation=?2 AND closed_at IS NULL)
                AND NOT EXISTS(SELECT 1 FROM tool_requests WHERE assignment_id=?1 AND state IN ('queued','running'))
                AND NOT EXISTS(SELECT 1 FROM delegations WHERE assignment_id=?1 AND state<>'assigned')",
                params![aid,generation])?!=1{
                return Err(Error::InvalidState("分派已变化或仍有未完成的命令和检查".into()));
            }
            self.queue_hooks_on(tx,task,&a.id,Trigger::BeforeAssignmentDone,events)?
                .ok_or_else(||Error::InvalidState("完成检查配置已变化，请重新上报".into()))
        })?;
        let definitions = batch
            .items
            .iter()
            .map(|i| (i.name.clone(), i.definition.clone()))
            .collect();
        Ok(Some((
            DoneCheck {
                store: self.store.clone(),
                aid,
                definitions,
            },
            batch,
        )))
    }

    pub(super) fn member_hooks_busy(
        &self,
        task: &TaskId,
        member: &MemberId,
        except: Option<&AssignmentId>,
    ) -> Result<bool> {
        Ok(self.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM assignments a WHERE a.task_id=?1 AND a.member=?2 AND a.id<>?3
            AND ((a.state='queued' AND a.preparing) OR a.checking_done OR EXISTS(
            SELECT 1 FROM tool_requests r WHERE r.assignment_id=a.id AND r.trigger IS NOT NULL AND r.state IN ('queued','running'))))",
            params![id(task.as_str(),"t_")?,member.as_str(),except.map(|a|id(a.as_str(),"a_")).transpose()?.unwrap_or(0)],|r|r.get(0))?)
    }

    pub(super) fn dispatch_hooks(&self, batch: Option<Batch>) -> Result<()> {
        if let Some(batch) = batch {
            self.spawn_hooks(batch)?;
        }
        Ok(())
    }

    pub(super) fn spawn_hooks(&self, batch: Batch) -> Result<JoinHandle<Result<Vec<String>>>> {
        let this = self
            .self_ref
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| Error::InvalidState("编排器尚未装配".into()))?;
        let key = (batch.assignment.clone(), batch.trigger);
        let mut rt = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if rt.hook_workers.contains_key(&key) {
            return Err(Error::InvalidState("该阶段钩子仍在执行".into()));
        }
        let (cancel, mut stop) = watch::channel(rt.commands_stopping);
        rt.hook_workers.insert(key.clone(), cancel);
        Ok(tokio::spawn(async move {
            let result = this.run_hooks(&batch, &mut stop).await;
            let stopping = {
                let mut rt = this
                    .runtime
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                rt.hook_workers.remove(&key);
                rt.commands_stopping
            };
            drop(stop);
            if !stopping && batch.trigger != Trigger::BeforeAssignmentDone {
                if let Err(error) = &result {
                    tracing::warn!(assignment=%batch.assignment,%error,"分派钩子未成功")
                }
                if let Err(error) = this.schedule().await {
                    tracing::error!(%error,"钩子结束后调度失败")
                }
            }
            result
        }))
    }

    /// 等待取消确认时只等待进程退出。后面的调度可能需要调用方持有的锁。
    pub(super) async fn stop_hooks(&self, assignment: Option<&AssignmentId>) -> Result<()> {
        let senders = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .hook_workers
            .iter()
            .filter(|((aid, trigger), _)| assignment.is_none_or(|a| a == aid && trigger.blocking()))
            .map(|(_, sender)| sender.clone())
            .collect::<Vec<_>>();
        for sender in &senders {
            let _ = sender.send(true);
        }
        for sender in senders {
            sender.closed().await;
        }
        Ok(())
    }

    async fn run_hooks(
        &self,
        batch: &Batch,
        stop: &mut watch::Receiver<bool>,
    ) -> Result<Vec<String>> {
        let task = self.task_info(&batch.task)?;
        let mut delivered = vec![];
        let mut failed = None;
        for item in &batch.items {
            let mut running = false;
            let cancelled = || ExecutionResult::cancelled();
            let outcome = if *stop.borrow() || failed.is_some() && batch.trigger.blocking() {
                cancelled()
            } else {
                let run = async {
                    let a = self.assignment_info(&batch.assignment)?;
                    if a.state != expected(batch.trigger) {
                        return Err(Error::InvalidState("分派已变化".into()));
                    }
                    let prepared = self
                        .prepare_program(
                            &task,
                            &a,
                            &item.name,
                            &json!({}),
                            Some(batch.trigger),
                            Some(&item.request),
                        )
                        .await?;
                    if prepared.definition != item.definition {
                        return Err(Error::Denied("排队期间钩子配置已变化".into()));
                    }
                    self.mutate(self.event(&Caller::System,&task,Some(a.id.clone()),EK::ToolStateChanged,
                        json!({"request":item.request,"tool":item.name,"trigger":batch.trigger,"state":"running",
                            "program":prepared.spec.program,"program_sha256":prepared.sha256,"cwd":prepared.spec.cwd})),|tx|{
                        if tx.execute("UPDATE tool_requests SET state='running',started_at=?,program=?,program_sha256=?
                                WHERE id=? AND state='queued' AND EXISTS(SELECT 1 FROM assignments WHERE id=tool_requests.assignment_id AND state=?)",
                            params![chrono::Utc::now().to_rfc3339(),prepared.spec.program.to_string_lossy(),prepared.sha256,
                              id(item.request.as_str(),"r_")?,name(&expected(batch.trigger))?])?!=1{
                            return Err(Error::InvalidState("原分派或钩子已取消".into()))
                        }
                        Ok(())
                    })?;
                    running = true;
                    self.execute_program(&task, prepared.spec).await
                };
                tokio::select! {
                    biased;
                    _=stop.changed()=>cancelled(),
                    result=run=>ExecutionResult::from_run(result),
                }
            };
            let state = outcome.state;
            let log = self.dirs.tool_log(&task.team, &task.id, &item.request);
            self.mutate(self.event(&Caller::System,&task,Some(batch.assignment.clone()),EK::ToolStateChanged,
                json!({"request":item.request,"tool":item.name,"trigger":batch.trigger,"state":state,
                    "exit_code":outcome.code,"result":outcome.data,"error":outcome.error,"log_path":log})),|tx|{
                let output=(running || state!=RS::Cancelled).then_some(outcome.output.as_str());
                if tx.execute("UPDATE tool_requests SET state=?,ended_at=?,exit_code=?,error=?,result=?,checked_output=? WHERE id=? AND state IN ('queued','running')",
                    params![name(&state)?,chrono::Utc::now().to_rfc3339(),outcome.code,outcome.error,outcome.data.as_ref().map(serde_json::Value::to_string),
                    output,id(item.request.as_str(),"r_")?])?!=1{return Err(Error::InvalidState("钩子状态已变化".into()))}
                Ok(())
            })?;
            if state != RS::Done {
                failed.get_or_insert_with(|| {
                    Error::InvalidState(format!(
                        "钩子 {} 未通过，{}",
                        item.name,
                        outcome.error.as_deref().unwrap_or("执行已取消")
                    ))
                });
            } else if let Some(result) = outcome.data {
                delivered.extend(artifacts(&result).map(str::to_owned));
            }
        }
        failed.map_or(Ok(delivered), Err)
    }
}

impl ExecutionResult {
    fn cancelled() -> Self {
        Self {
            state: RS::Cancelled,
            code: None,
            error: Some("已取消".into()),
            data: None,
            output: command::INCOMPLETE.into(),
            tail: String::new(),
        }
    }
}
