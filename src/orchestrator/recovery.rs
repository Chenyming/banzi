//! 崩溃恢复:不重发提示、不重跑命令,保留未知副作用供我核对。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::db::{id, name};
use super::task::{TaskEvent as TE, TaskState as TS};
use super::*;
use crate::error::{Error, Result};
use crate::router::attention::AttentionKind as AK;
use crate::store::events::EventKind as EK;
use rusqlite::params;
use serde_json::json;

pub async fn recover_on_start(orch: &Orchestrator) -> Result<usize> {
    {
        let conn = orch.store.conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute("UPDATE session_prompts SET state='uncertain',reason='daemon 重启，投递结果待核查' WHERE state='in_flight'",[])?;
        tx.execute("UPDATE session_prompts SET state='fenced',reason='原会话已结束' WHERE state IN ('pending','queued')",[])?;
        orch.router.commit_deliveries(tx)?;
    }
    orch.reconcile_local_intents().await?;
    orch.store.conn().execute("UPDATE curator_runs SET state='failed',error='daemon 重启中断整理' WHERE state IN ('starting','running')",[])?;
    let mut interrupted = 0;
    let mut automatic = Vec::new();
    for task in orch.list_task_rows(None, false)? {
        if task.state == TS::New {
            continue;
        }
        let assignments = orch.task_assignments(&task.id)?;
        let unknown: Vec<String> = {
            let conn = orch.store.conn();
            let mut stmt =
                conn.prepare("SELECT kind FROM intents WHERE json_extract(data,'$.task')=?")?;
            stmt.query_map([task.id.as_str()], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        orch.mutate(orch.event(&Caller::System,&task,None,EK::DaemonRecovered,json!({"unknown_effects":unknown,"previous_state":task.state})),|tx|{
            for a in &assignments {
                if matches!(a.state,AS::Running|AS::Waiting|AS::Blocked){
                    tx.execute("UPDATE assignments SET state='interrupted',wait_reason='daemon 重启',ended_at=? WHERE id=?",params![chrono::Utc::now().to_rfc3339(),id(a.id.as_str(),"a_")?])?;
                    Store::append_event_on(tx,&orch.event(&Caller::System,&task,Some(a.id.clone()),EK::AssignmentStateChanged,json!({"state":"interrupted","reason":"daemon 重启"})))?;
                }
            }
            let task_seq = id(task.id.as_str(), "t_")?;
            tx.execute("UPDATE assignments SET state='interrupted',wait_reason='daemon 重启' WHERE state='queued' AND id IN (SELECT assignment_id FROM capability_requests WHERE task_id=?)", [task_seq])?;
            tx.execute("UPDATE capability_requests SET state='interrupted',reason='daemon 重启',delivered=1 WHERE task_id=? AND state='pending'", [task_seq])?;
            tx.execute("UPDATE tool_requests SET state='interrupted',ended_at=? WHERE task_id=? AND state IN ('queued','running')",params![chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?])?;
            tx.execute("UPDATE tasks SET state='waiting_for_me',wait_reason='daemon 重启,等待恢复',updated_at=? WHERE id=?",params![chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?])?;
            tx.execute("DELETE FROM leases WHERE assignment_id IN (SELECT id FROM assignments WHERE task_id=?)",[id(task.id.as_str(),"t_")?])?;Ok(())
        })?;
        for request in orch.capability_requests(&task.id)? {
            if request.state.is_terminal() {
                orch.close_capability_notice(&Caller::System, &request.id, "interrupted")?;
            }
        }
        if !orch
            .router
            .attention
            .open_items()?
            .iter()
            .any(|i| i.kind == AK::TaskWaiting && i.task.as_ref() == Some(&task.id))
        {
            orch.task_attention(
                &task,
                AK::TaskWaiting,
                "任务因重启中断",
                json!({"unknown_effects":unknown}),
                &[("recover", "核对后恢复"), ("cancel", "取消")],
            )?;
        }
        let recent:i64=orch.store.conn().query_row("SELECT count(*) FROM events WHERE kind='daemon_recovered' AND task_id=? AND datetime(ts)>datetime('now','-10 minutes')",[id(task.id.as_str(),"t_")?],|r|r.get(0))?;
        if orch.config.current().global.recovery.auto_resume
            && recent < 2
            && unknown.is_empty()
            && matches!(task.state, TS::Running | TS::Planning)
        {
            automatic.push(task.id.clone());
        }
        interrupted += 1;
    }
    for session in orch.router.list_sessions(None, None)? {
        let path = match &session.task {
            Some(task) => orch.dirs.raw_session_log(&session.team, task, &session.id),
            None => orch.dirs.direct_session(&session.id).join("raw.ndjson"),
        };
        if path.is_file() {
            crate::records::raw::truncate_partial_line(&path)?;
            crate::records::raw::compress(&path)?;
        }
        orch.clear_pending(&session.id)?;
        orch.router.close_session(&session.id)?;
    }
    for task in automatic {
        if let Err(error) = orch.recover_task_flow(Caller::System, task).await {
            tracing::error!(%error,"自动恢复未完成,等待人工处理");
        }
    }
    Ok(interrupted)
}

impl Orchestrator {
    /// 只补做可核对的本地副作用;不重跑检查命令,不重发未知 prompt。
    async fn reconcile_local_intents(&self) -> Result<()> {
        let intents = self
            .store
            .conn()
            .prepare("SELECT id,kind,data FROM intents ORDER BY id")?
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (intent, kind, data) in intents {
            let data: serde_json::Value = serde_json::from_str(&data)?;
            if kind == "memory_decide" {
                let result = async {
                    let proposal = data["proposal"]
                        .as_str()
                        .ok_or_else(|| Error::InvalidState("审阅意图缺少提议".into()))?;
                    let accept = data["accept"]
                        .as_bool()
                        .ok_or_else(|| Error::InvalidState("审阅意图缺少决定".into()))?;
                    match self.memory.decision(proposal)? {
                        Some(done) if done != accept => {
                            return Err(Error::InvalidState("审阅凭据与意图冲突".into()));
                        }
                        Some(_) => {}
                        None => self.memory.decide(proposal, accept).await?,
                    }
                    self.finish_memory_decision(&Caller::System, proposal, accept, intent)
                }
                .await;
                if let Err(error) = result {
                    tracing::warn!(intent,%error,"记忆审阅恢复未完成,保留意图");
                }
                continue;
            }
            let Some(task_id) = data["task"].as_str() else {
                continue;
            };
            let task = self.task_info(&TaskId::from(task_id))?;
            let result = async {
                match kind.as_str() {
                    "task_dir" => crate::workspace::shared::create_task_dir(&self.dirs.task(&task.team,&task.id))?,
                    "launch" => {}, // orphan 清理已先完成;恢复时显式创建新进程。
                    "worktree_remove" if task.state.is_terminal() => {
                        crate::workspace::cleanup::finish_task(&self.dirs.task(&task.team,&task.id)).await?;
                    }
                    "plan_write" => {
                        let Some(content) = data["content"].as_str() else { return Ok(false); };
                        let path = self.dirs.task(&task.team,&task.id);
                        let saved = std::fs::read_to_string(path.join("records/PLAN.md.saved"))?;
                        let actual = std::fs::read_to_string(path.join("PLAN.md"))?;
                        if saved != content || actual != content { return Ok(false); }
                    }
                    "worktree_add" if data["setup_required"] == true => return Ok(false),
                    "worktree_add" => {
                        let (Some(path),Some(repo),Some(base)) = (data["path"].as_str(),data["repo"].as_str(),data["base"].as_str()) else { return Ok(false); };
                        if !std::path::Path::new(path).join(".git").exists() { return Ok(false); }
                        if let Some(branch) = data["branch"].as_str() {
                            crate::workspace::worktree::ensure(&crate::workspace::worktree::Worktree {path:path.into(),branch:branch.into(),repo:repo.into(),base:base.into()},None).await?;
                        } else {
                            crate::workspace::worktree::ensure_detached(std::path::Path::new(repo), std::path::Path::new(path), base, None).await?;
                        }
                    }
                    "merge" => {
                        use crate::workspace::git;
                        let (Some(repo),Some(base),Some(commit),Some(aid)) = (data["repo"].as_str(),data["base"].as_str(),data["branch_commit"].as_str(),data["assignment"].as_str()) else { return Ok(false); };
                        let repo = std::path::Path::new(repo);
                        let aid = AssignmentId::from(aid);
                        let assignment = self.assignment_info(&aid)?;
                        if assignment.task != task.id { return Err(Error::InvalidState("合并意图的分派归属不一致".into())); }
                        if assignment.merged { return Ok(true); }
                        let current = git::current_branch(repo).await?;
                        let clean = git::is_clean(repo).await?;
                        let included = git::run(repo, &["merge-base", "--is-ancestor", commit, "HEAD"]).await?.success;
                        let completed = current == base && clean && included && data.get("check").is_some_and(|v| v.is_null());
                        let mut reconciled = data.clone();
                        reconciled["git_observation"] = json!({"current_branch":current,"clean":clean,"included":included,"check_unknown":!completed});
                        if completed {
                            self.mutate(self.event(&Caller::System,&task,Some(aid.clone()),EK::MergeStepDone,json!({"recovered":true,"commit":commit,"check":null})), |tx| {
                                tx.execute("UPDATE assignments SET merged_at=? WHERE id=?",params![chrono::Utc::now().to_rfc3339(),id(aid.as_str(),"a_")?])?;
                                tx.execute("DELETE FROM intents WHERE id=?",[intent])?;
                                Ok(())
                            })?;
                        } else {
                            self.store.conn().execute("UPDATE intents SET data=? WHERE id=?",params![reconciled.to_string(),intent])?;
                            return Ok(false);
                        }
                    }
                    "auto_commit" if data.get("report").is_some() => {
                        let aid = AssignmentId::from(data["assignment"].as_str().ok_or_else(||Error::InvalidState("提交意图缺少分派".into()))?);
                        let a = self.assignment_info(&aid)?;
                        if a.state.is_terminal() && a.state != AS::Interrupted { return Ok(true); }
                        let report: ReportParams = serde_json::from_value(data["report"].clone())?;
                        if let Some(generation) = data["generation"].as_i64() {
                            let Some(session) = a.session.as_ref() else { return Ok(false); };
                            if data["session"].as_str() != Some(session.as_str()) ||
                                !self.router.is_current_generation(session, generation) || report.request_id != a.request {
                                return Ok(false);
                            }
                        }
                        if let Some(request) = &a.request
                            && super::capabilities::request_on(&self.store.conn(), request)?.state != CapabilityRequestState::Assigned {
                            return Ok(false);
                        }
                        let state: AS = serde_json::from_value(data["state"].clone())?;
                        if !matches!(state,AS::Done|AS::Failed) { return Ok(false); }
                        let cwd = self.assignment_cwd(&a)?;
                        crate::workspace::worktree::auto_commit(&cwd,&report.summary).await?;
                        let commit = crate::workspace::git::run_ok(&cwd,&["rev-parse","HEAD"]).await?.trim().to_owned();
                        self.mutate(self.event(&Caller::System,&task,Some(aid.clone()),EK::AssignmentReported,json!({"report":report,"state":state,"commit":commit,"recovered":true,"generation":data["generation"]})), |tx| {
                            tx.execute("UPDATE assignments SET report=?,state=?,commit_sha=?,ended_at=? WHERE id=?",params![serde_json::to_string(&report)?,name(&state)?,commit,chrono::Utc::now().to_rfc3339(),id(aid.as_str(),"a_")?])?;
                            tx.execute("DELETE FROM intents WHERE id=?",[intent])?;
                            Ok(())
                        })?;
                    }
                    _ => return Ok(false),
                }
                Ok::<bool,Error>(true)
            }.await;
            match result {
                Ok(true) => self.intent_done(intent)?,
                Ok(false) => {}
                Err(error) => tracing::warn!(intent,%kind,%error,"本地意图核对未完成,保留现场"),
            }
        }
        Ok(())
    }

    pub(super) async fn recover_task_flow(&self, caller: Caller, task: TaskId) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let launch = self.launching.lock().await;
        let task = self.task_info(&task)?;
        if task.state != TS::WaitingForMe {
            return Err(Error::InvalidState("任务不是等待恢复状态".into()));
        }
        let pending: Vec<_> = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .filter(|item| {
                item.kind == AK::TaskWaiting
                    && item.task.as_ref() == Some(&task.id)
                    && item.options.iter().any(|o| o.id == "recover")
            })
            .collect();
        // 无法确认是否送达的 prompt 由使用者核对;保留意图作为审计证据,不据此自动补发。
        let target = if task.driver.auto_wake() && task.plan_approval && !task.plan_approved {
            if self
                .router
                .attention
                .open_items()?
                .iter()
                .any(|i| i.task.as_ref() == Some(&task.id) && i.kind == AK::PlanApproval)
            {
                TS::AwaitingPlan
            } else {
                TS::Planning
            }
        } else {
            TS::Running
        };
        self.start_superagent(&task).await?;
        let assignments = self.task_assignments(&task.id)?;
        self.mutate(self.event(&caller,&task,None,EK::TaskStateChanged,json!({"state":target,"recovered":true})),|tx|{
            if tx.execute("UPDATE tasks SET state=?,wait_reason=NULL,updated_at=? WHERE id=? AND state='waiting_for_me'",params![name(&target)?,chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?])?!=1{return Err(Error::InvalidState("任务已被另一请求恢复".into()));}
            for a in &assignments {if a.state==AS::Interrupted {
                tx.execute("UPDATE assignments SET state='queued',ended_at=NULL,started_at=NULL WHERE id=?",[id(a.id.as_str(),"a_")?])?;
                Store::append_event_on(tx,&self.event(&caller,&task,Some(a.id.clone()),EK::AssignmentStateChanged,json!({"state":"queued","recovered":true})))?;
            }}Ok(())
        })?;
        self.resolve_notices(&caller, &pending, "recover")?;
        if task.driver.auto_wake() {
            self.prompt_superagent(&task.id).await?;
        }
        drop(launch);
        self.schedule().await?;
        self.task_info(&task.id)
    }
    /// daemon 每秒调用:墙钟/费用/失败上限和空闲实例回收。等待输入也计入墙钟。
    pub async fn maintain(&self) -> Result<()> {
        let config = self.config.current();
        for task in self.list_task_rows(None, false)? {
            self.check_plan_integrity(&task)?;
            let assignments = self.task_assignments(&task.id)?;
            let counters = limits::TaskCounters {
                assignments_total: assignments.len() as u32,
                assignments_failed: assignments.iter().filter(|a| a.state == AS::Failed).count()
                    as u32,
                assignments_active: assignments
                    .iter()
                    .filter(|a| super::capabilities::uses_worker(a))
                    .count() as u32,
                wakeups: task.wakeups,
                cost_usd: task.cost_usd,
            };
            if task.state == TS::Running
                && let Some(reason) = limits::task_exceeded(&config.global.limits, &counters)
            {
                self.change_task(&Caller::System, &task, TE::Suspended, Some(&reason))?;
                self.task_attention(
                    &task,
                    AK::TaskWaiting,
                    &reason,
                    json!({}),
                    &[("recover", "调整配置后恢复"), ("cancel", "取消")],
                )?;
            }
            for a in assignments {
                if a.state.is_terminal() || a.state == AS::Queued {
                    continue;
                }
                let params = self.assignment_params(&a.id)?;
                let minutes = limits::effective_assignment_limits(
                    &config.global.limits,
                    params.max_turns,
                    params.max_minutes,
                )
                .1;
                if let Some(start) = a
                    .started_at
                    .as_ref()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    && chrono::Utc::now()
                        .signed_duration_since(start)
                        .num_seconds()
                        >= minutes as i64 * 60
                {
                    self.change_assignment(
                        &Caller::System,
                        &a,
                        AE::LimitExceeded,
                        Some("墙钟时间达到上限"),
                    )?;
                    if let Some(session) = &a.session {
                        self.cancel_commands(session).await?;
                        if self.host.is_running(session) {
                            self.router.cancel(session).await?;
                        }
                    }
                    self.release_lease(&a)?;
                    self.wake_driver(
                        &task,
                        wake::Wake::AssignmentEnded {
                            assignment: a.id,
                            member: a.member.0,
                            state: name(&AS::Failed)?,
                            summary: "墙钟时间达到上限".into(),
                        },
                    )
                    .await?;
                }
            }
        }
        for instance in self.host.instances() {
            let session = self.router.get_session(&instance.session)?;
            if session.turn != crate::router::TurnState::Idle {
                continue;
            }
            let active = match (&session.task, &session.assignment) {
                (Some(t), None) => !self.task_info(t)?.state.is_terminal(),
                (_, Some(a)) => !self.assignment_info(a)?.state.is_terminal(),
                _ => false,
            };
            let idle_since = chrono::DateTime::parse_from_rfc3339(&session.updated_at)
                .map_err(|e| Error::Other(e.into()))?;
            if !active
                && (self.host.needs_restart(&instance.session).unwrap_or(true)
                    || chrono::Utc::now()
                        .signed_duration_since(idle_since)
                        .num_seconds()
                        >= config.global.limits.idle_timeout_minutes as i64 * 60)
            {
                self.host.stop(&instance.session).await?;
                self.router.close_session(&instance.session)?;
            }
        }
        self.schedule().await?;
        self.expire_curators().await?;
        self.run_curators().await?;
        self.cleanup_storage().await
    }
}

impl Orchestrator {
    /// 每小时清理已关闭的原始记录和未占用缓存;不扫描成员工作区内的同名文件。
    async fn cleanup_storage(&self) -> Result<()> {
        let mut last = self.last_cleanup.lock().await;
        if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(3600)) {
            return Ok(());
        }
        let _launch = self.launching.lock().await;
        let config = self.config.current();
        for session in self.router.list_sessions(None, None)? {
            let path = match &session.task {
                Some(task) => self.dirs.task_records(&session.team, task).join("sessions"),
                None => self.dirs.direct_session(&session.id),
            };
            crate::records::raw::purge_expired(&path, config.global.records.raw_retention_days)?;
        }
        let instances = self.host.instances();
        for (team_id, entry) in &config.teams {
            let crate::config::TeamEntry::Ok(team) = entry else {
                continue;
            };
            if let Some(limit) = team.workspace.cache_disk_limit_gb {
                let busy = instances
                    .iter()
                    .filter(|i| &i.team == team_id)
                    .map(|i| i.instance.to_string())
                    .collect::<Vec<_>>();
                crate::workspace::cleanup::evict_caches(
                    &self.dirs.team(team_id).join("cache"),
                    limit,
                    &busy,
                )?;
            }
            if self
                .list_task_rows(Some(team_id.clone()), false)?
                .is_empty()
            {
                for root in team
                    .roots
                    .values()
                    .filter(|r| r.direct_write != crate::config::DirectWrite::Off)
                {
                    crate::workspace::direct::purge(&crate::paths::expand_tilde(&root.path))
                        .await?;
                }
            }
        }
        *last = Some(std::time::Instant::now());
        Ok(())
    }

    pub(super) fn check_plan_integrity(&self, task: &TaskInfo) -> Result<()> {
        if task.state.is_terminal() || task.state == TS::New {
            return Ok(());
        }
        let dir = self.dirs.task(&task.team, &task.id);
        if crate::workspace::shared::check_plan(&dir)?
            == crate::workspace::shared::PlanStatus::Tampered
            && !self
                .router
                .attention
                .open_items()?
                .iter()
                .any(|i| i.task.as_ref() == Some(&task.id) && i.kind == AK::PlanTampered)
        {
            self.mutate(
                self.event(&Caller::System, task, None, EK::PlanFileTampered, json!({})),
                |_| Ok(()),
            )?;
            self.task_attention(
                task,
                AK::PlanTampered,
                "PLAN.md 在编排接口之外被修改",
                json!({"path":dir.join("PLAN.md")}),
                &[("keep", "保留改动"), ("restore", "恢复副本")],
            )?;
        }
        Ok(())
    }
}
