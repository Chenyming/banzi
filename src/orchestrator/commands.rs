//! 命令工具:受控入队、按实例串行执行、取消进程组、结果唤醒。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS, ToolRequestState as RS};
use super::db::{id, name};
use super::*;
use crate::error::Error;
use crate::ids::ToolRequestId;
use crate::store::events::EventKind as EK;
use crate::workspace::command::{self, CommandSpec};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::time::Duration;

impl Orchestrator {
    /// 退出阶段停止新命令并回收现有工作者;保持分派记录供下次明确恢复。
    pub async fn shutdown_commands(&self) -> Result<()> {
        {
            self.runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .commands_stopping = true;
        }
        self.cancel_worktree_setups(None, None).await;
        for session in self.router.list_sessions(None, None)? {
            self.cancel_commands(&session.id).await?;
        }
        Ok(())
    }

    /// 取消单个命令请求;不打断同实例的其他请求或成员轮次。
    pub async fn cancel_tool(
        &self,
        caller: Caller,
        params: ToolRequestRef,
    ) -> Result<ToolRequestInfo> {
        let (assignment, task, info, stopped) = {
            let mut runtime = self
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let aid: Option<i64> = self
                .store
                .conn()
                .query_row(
                    "SELECT assignment_id FROM tool_requests WHERE id=?",
                    [id(params.request.as_str(), "r_")?],
                    |r| r.get(0),
                )
                .optional()?;
            let assignment = self.assignment_info(&AssignmentId::from_seq(
                aid.ok_or_else(|| Error::NotFound(format!("工具请求 {}", params.request)))?,
            ))?;
            let task = self.task_info(&assignment.task)?;
            self.authorize_task(&caller, &task)?;
            let mut info = assignment
                .tool_requests
                .iter()
                .find(|r| r.id == params.request)
                .cloned()
                .ok_or_else(|| Error::NotFound(format!("工具请求 {}", params.request)))?;
            if info.state.is_terminal() {
                return Err(Error::InvalidState("工具请求已经结束,不能取消".into()));
            }
            if !self.change_command(
                &caller,
                &task,
                &assignment.id,
                &info.id,
                &info.tool,
                info.state,
                RS::Cancelled,
                None,
            )? {
                return Err(Error::InvalidState("工具请求状态已变化,请重新读取".into()));
            }
            let stopped = runtime
                .command_cancellations
                .remove(&info.id)
                .map(|cancel| {
                    let (ack, stopped) = tokio::sync::oneshot::channel();
                    // 接收端已经关闭说明命令 future 已结束或工作者已被整体取消。
                    let _ = cancel.send(ack);
                    stopped
                });
            info.state = RS::Cancelled;
            info.ended_at = Some(chrono::Utc::now().to_rfc3339());
            (assignment, task, info, stopped)
        };
        if let Some(stopped) = stopped {
            let _ = stopped.await;
        }
        if let Some(session) = &assignment.session {
            self.command_wake(
                session,
                &assignment.id,
                wake::Wake::ToolResult {
                    request: info.id.clone(),
                    tool: info.tool.clone(),
                    exit_code: None,
                    state: RS::Cancelled,
                    tail: "命令请求已取消。".into(),
                    log_path: info.log_path.clone().unwrap_or_default(),
                },
            )
            .await?;
        }
        self.collab_notice(&caller, &task, format!("取消工具请求 {}", info.id))
            .await?;
        Ok(self
            .assignment_info(&assignment.id)?
            .tool_requests
            .into_iter()
            .find(|r| r.id == info.id)
            .unwrap_or(info))
    }

    /// 条件更新失败时回滚事务,不留下伪造的终态事件。
    #[allow(clippy::too_many_arguments)]
    fn change_command(
        &self,
        caller: &Caller,
        task: &TaskInfo,
        assignment: &AssignmentId,
        request: &ToolRequestId,
        tool: &str,
        from: RS,
        state: RS,
        code: Option<i32>,
    ) -> Result<bool> {
        let changed = self.mutate(self.event(caller, task, Some(assignment.clone()),
            EK::ToolStateChanged, json!({"request":request,"tool":tool,"state":state,"exit_code":code})), |tx| {
            let count = tx.execute("UPDATE tool_requests SET state=?,exit_code=?,started_at=CASE WHEN ?='running' THEN ? ELSE started_at END,ended_at=CASE WHEN ? THEN ? ELSE ended_at END WHERE id=? AND state=?",
                params![name(&state)?,code,name(&state)?,chrono::Utc::now().to_rfc3339(),state.is_terminal(),chrono::Utc::now().to_rfc3339(),id(request.as_str(),"r_")?,name(&from)?])?;
            if count != 1 { return Err(Error::InvalidState("工具请求状态已变化".into())); }
            Ok(())
        });
        match changed {
            Ok(()) => Ok(true),
            Err(Error::InvalidState(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    async fn command_wake(
        &self,
        session: &SessionId,
        assignment: &AssignmentId,
        wake: wake::Wake,
    ) -> Result<()> {
        let a = self.assignment_info(assignment)?;
        if !a.state.is_terminal() {
            if a.state == AS::Waiting {
                self.change_assignment(&Caller::System, &a, AE::Woken, None)?;
            }
            self.runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .wake_queues
                .entry(session.clone())
                .or_default()
                .push(wake);
            self.flush_wakes(session).await?;
        }
        Ok(())
    }

    pub(super) async fn enqueue_command(
        &self,
        caller: Caller,
        tool: &str,
        args: Value,
    ) -> Result<ToolAccepted> {
        let Caller::Member {
            session,
            task,
            assignment,
        } = &caller
        else {
            return Err(Error::Denied("只有成员能调用命令工具".into()));
        };
        let task = self.task_info(task)?;
        let a = self.assignment_info(assignment)?;
        if task.state.is_terminal()
            || a.task != task.id
            || a.session.as_ref() != Some(session)
            || a.state != AS::Running
        {
            return Err(Error::InvalidState("当前分派不能调用命令工具".into()));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(a.member.as_str())
            .ok_or_else(|| Error::Config("成员已被删除".into()))?;
        let p = self.assignment_params(assignment)?;
        if a.mode == Some(crate::config::WriteMode::Read)
            || p.review_of.as_ref().is_some_and(|v| !v.is_empty())
            || !member.tools.iter().any(|n| n == tool)
            || p.tools
                .as_ref()
                .is_some_and(|tools| !tools.iter().any(|n| n == tool))
        {
            return Err(Error::Denied("命令工具不在分派范围内".into()));
        }
        let tool_config = team
            .tool(tool)
            .ok_or_else(|| Error::NotFound(format!("命令工具 {tool}")))?;
        let validator = jsonschema::validator_for(&tool_config.input_schema)
            .map_err(|e| Error::Config(format!("工具参数 schema 无效:{e}")))?;
        validator
            .validate(&args)
            .map_err(|e| Error::InvalidParams(format!("工具参数不符合 schema:{e}")))?;
        let values = args
            .as_object()
            .ok_or_else(|| Error::InvalidParams("工具参数必须是对象".into()))?;
        let root = team
            .roots
            .get(a.workdir.as_deref().unwrap_or_default())
            .ok_or_else(|| Error::Config("分派目录未登记".into()))?;
        let registered = root
            .commands
            .get(&tool_config.command)
            .ok_or_else(|| Error::Config("目录未登记此命令".into()))?;
        let line =
            command::render_command(registered, tool_config.args_template.as_deref(), values)?;
        let index = self
            .router
            .get_session(session)?
            .instance
            .ok_or_else(|| Error::InvalidState("会话缺少实例号".into()))?;
        let instance = crate::ids::InstanceId {
            member: a.member.clone(),
            index,
        };
        let env = crate::host::instance_env(
            &self.dirs,
            &task.team,
            team,
            Some(member),
            &instance,
            self.host.port_slot(session)?,
        );
        let target = format!("tool:{}/{}", task.team, tool);
        let cwd = self.assignment_cwd(&a)?;
        let request=self.mutate(self.event(&caller,&task,Some(a.id.clone()),EK::ToolRequested,json!({"tool":tool,"args":args,"command":line})),|tx|{
            let current=super::db::assignment_on(tx,&a.id)?;if current.state!=AS::Running{return Err(Error::InvalidState("分派已不在运行中".into()));}
            let broken:Option<String>=tx.query_row("SELECT reason FROM breakers WHERE target=?",[&target],|r|r.get(0)).optional()?;
            if let Some(reason)=broken{return Err(Error::BreakerOpen(reason));}
            let count:u32=tx.query_row("SELECT count(*) FROM tool_requests WHERE task_id=? AND tool=?",params![id(task.id.as_str(),"t_")?,tool],|r|r.get(0))?;
            if count>=tool_config.max_calls_per_task{return Err(Error::LimitExceeded(format!("工具 {tool} 已达到任务调用上限")));}
            tx.execute("INSERT INTO tool_requests(task_id,assignment_id,tool,args,command,state,created_at) VALUES(?,?,?,?,?,'queued',?)",params![id(task.id.as_str(),"t_")?,id(a.id.as_str(),"a_")?,tool,args.to_string(),line,chrono::Utc::now().to_rfc3339()])?;
            let request=ToolRequestId::from_seq(tx.last_insert_rowid());
            let spec=CommandSpec{command_line:line.clone(),cwd:cwd.clone(),env:env.clone(),log_path:self.dirs.tool_log(&task.team,&task.id,&request),tail_lines:tool_config.tail_lines,timeout:tool_config.timeout_minutes.map(|n|Duration::from_secs(n as u64*60))};
            tx.execute("UPDATE tool_requests SET execution=?,log_path=? WHERE id=?",params![serde_json::to_string(&spec)?,spec.log_path.to_string_lossy(),id(request.as_str(),"r_")?])?;
            Ok(request)
        })?;
        self.start_command_worker(session)?;
        Ok(ToolAccepted {
            request,
            state: RS::Queued,
            note: "命令已入队;结果反映命令执行时的工作目录状态,完成后以系统消息送达。".into(),
        })
    }
    fn start_command_worker(&self, session: &SessionId) -> Result<()> {
        let mut runtime = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if runtime.commands_stopping {
            self.cancel_session_requests(session)?;
            return Err(Error::InvalidState("服务正在关闭,不能启动命令".into()));
        }
        if runtime.tool_workers.contains_key(session) {
            return Ok(());
        }
        let this = self
            .self_ref
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| Error::InvalidState("编排器尚未装配".into()))?;
        let session = session.clone();
        let key = session.clone();
        let handle = tokio::spawn(async move {
            if let Err(error) = this.run_commands(&session).await {
                tracing::error!(%session,%error,"命令队列执行失败");
                this.runtime
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .tool_workers
                    .remove(&session);
            }
        });
        runtime.tool_workers.insert(key, handle.abort_handle());
        Ok(())
    }
    async fn run_commands(&self, session: &SessionId) -> Result<()> {
        loop {
            let next = {
                // 与入队/退出登记使用同一把锁,不漏掉工作者退出同时入队的请求。
                let mut runtime = self
                    .runtime
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let value:Option<(i64,i64,String,String)>=self.store.conn().query_row("SELECT r.id,r.assignment_id,r.tool,r.execution FROM tool_requests r JOIN assignments a ON a.id=r.assignment_id WHERE a.session_id=? AND r.state='queued' ORDER BY r.id LIMIT 1",[id(session.as_str(),"s_")?],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
                if value.is_none() {
                    runtime.tool_workers.remove(session);
                }
                value
            };
            let Some((seq, aid, tool, execution)) = next else {
                return Ok(());
            };
            let request = ToolRequestId::from_seq(seq);
            let a = self.assignment_info(&AssignmentId::from_seq(aid))?;
            let task = self.task_info(&a.task)?;
            if a.state.is_terminal() || task.state.is_terminal() {
                self.change_command(
                    &Caller::System,
                    &task,
                    &a.id,
                    &request,
                    &tool,
                    RS::Queued,
                    RS::Cancelled,
                    None,
                )?;
                continue;
            }
            let spec: CommandSpec = serde_json::from_str(&execution)?;
            let cancel = {
                let mut runtime = self
                    .runtime
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !self.change_command(
                    &Caller::System,
                    &task,
                    &a.id,
                    &request,
                    &tool,
                    RS::Queued,
                    RS::Running,
                    None,
                )? {
                    continue;
                }
                let (cancel, receiver) = tokio::sync::oneshot::channel();
                runtime
                    .command_cancellations
                    .insert(request.clone(), cancel);
                receiver
            };
            // select 分支开始前丢弃另一个 future,从而先回收命令进程组再确认取消。
            let result = tokio::select! {
                biased;
                cancelled = cancel => {
                    if let Ok(ack) = cancelled { let _ = ack.send(()); }
                    continue;
                }
                result = async {
                    if let Some(request) = &a.request {
                        let request = super::capabilities::request_on(&self.store.conn(), request)?;
                        self.verify_checkout_dependency(&request, &spec.cwd).await?;
                    }
                    command::run(spec).await
                } => result,
            };
            let (state, code, tail, log) = match result {
                Ok(r) => (
                    if r.timed_out {
                        RS::TimedOut
                    } else if r.exit_code == Some(0) {
                        RS::Done
                    } else {
                        RS::Failed
                    },
                    r.exit_code,
                    r.tail,
                    r.log_path.to_string_lossy().into_owned(),
                ),
                Err(e) => (
                    RS::Failed,
                    None,
                    e.to_string(),
                    self.dirs
                        .tool_log(&task.team, &task.id, &request)
                        .to_string_lossy()
                        .into_owned(),
                ),
            };
            let changed = {
                let mut runtime = self
                    .runtime
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                runtime.command_cancellations.remove(&request);
                self.change_command(
                    &Caller::System,
                    &task,
                    &a.id,
                    &request,
                    &tool,
                    RS::Running,
                    state,
                    code,
                )?
            };
            if !changed {
                continue;
            }
            if matches!(state, RS::Failed | RS::TimedOut)
                && let Some(failures) = self.record_tool_failure(&task, &tool)?
                && task.driver.auto_wake()
            {
                self.wake_driver(
                    &task,
                    wake::Wake::ToolFailing {
                        member: a.member.to_string(),
                        tool: tool.clone(),
                        failures,
                    },
                )
                .await?;
            }
            self.command_wake(
                session,
                &a.id,
                wake::Wake::ToolResult {
                    request,
                    tool,
                    exit_code: code,
                    state,
                    tail,
                    log_path: log,
                },
            )
            .await?;
        }
    }
    pub(super) async fn cancel_commands(&self, session: &SessionId) -> Result<()> {
        let worker = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .tool_workers
            .remove(session);
        if let Some(worker) = worker {
            worker.abort();
            while !worker.is_finished() {
                tokio::task::yield_now().await;
            }
        }
        self.runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .command_cancellations
            .retain(|_, sender| !sender.is_closed());
        self.cancel_session_requests(session)
    }

    fn cancel_session_requests(&self, session: &SessionId) -> Result<()> {
        let assignments = {
            let conn = self.store.conn();
            conn.prepare("SELECT DISTINCT assignment_id FROM tool_requests WHERE assignment_id IN (SELECT id FROM assignments WHERE session_id=?) AND state IN ('queued','running')")?
                .query_map([id(session.as_str(), "s_")?], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for seq in assignments {
            let a = self.assignment_info(&AssignmentId::from_seq(seq))?;
            let task = self.task_info(&a.task)?;
            for request in &a.tool_requests {
                if !request.state.is_terminal() {
                    self.change_command(
                        &Caller::System,
                        &task,
                        &a.id,
                        &request.id,
                        &request.tool,
                        request.state,
                        RS::Cancelled,
                        None,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn record_tool_failure(&self, task: &TaskInfo, tool: &str) -> Result<Option<u32>> {
        let config = self.config.current();
        let window = config.global.breakers.tool_failures;
        let since = (chrono::Utc::now() - chrono::Duration::minutes(window.window_minutes as i64))
            .to_rfc3339();
        let target = format!("tool:{}/{}", task.team, tool);
        // 计数、检查重置边界和打开熔断在同一事务,避免并发失败重复通知,
        // 或人工重置后用旧计数立刻重新打开。
        let (count, reason, seq) = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            let count:u32=tx.query_row("SELECT count(*) FROM events WHERE team=? AND kind='tool_state_changed' AND ts>=? AND json_extract(data,'$.tool')=? AND json_extract(data,'$.state') IN ('failed','timed_out') AND seq>coalesce((SELECT max(seq) FROM events WHERE kind='breaker_reset' AND json_extract(data,'$.target')=?),0)",params![task.team.as_str(),since,tool,target],|r|r.get(0))?;
            if !breaker::should_open(&window, count) {
                return Ok(None);
            }
            let reason = format!(
                "工具 {tool} 在 {} 分钟内失败 {count} 次",
                window.window_minutes
            );
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO breakers(target,reason,opened_at) VALUES(?,?,?)",
                params![target, reason, chrono::Utc::now().to_rfc3339()],
            )?;
            if inserted == 0 {
                return Ok(None);
            }
            let event = self.event(
                &Caller::System,
                task,
                None,
                EK::BreakerOpened,
                json!({"target":target,"reason":reason}),
            );
            let seq = Store::append_event_on(&tx, &event)?;
            tx.commit()?;
            (count, reason, seq)
        };
        self.router.push(crate::router::Push::TaskUpdated {
            task: task.id.clone(),
            seq,
        });
        self.router.push(crate::router::Push::BoardUpdated { seq });
        self.task_attention(
            task,
            crate::router::attention::AttentionKind::BreakerOpened,
            &reason,
            json!({"target":target}),
            &[("reset", "重置")],
        )?;
        Ok(Some(count))
    }
}
