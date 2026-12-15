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
        tx.execute("UPDATE task_boards SET merging=0 WHERE merging<>0", [])?;
        orch.router.commit_deliveries(tx)?;
    }
    // 兼容数据库升级前已结束任务遗留的业务待办。
    {
        let conn = orch.store.conn();
        let tx = conn.unchecked_transaction()?;
        let ended = tx.prepare("SELECT DISTINCT t.id FROM tasks t JOIN attention n ON n.task_id=t.id WHERE t.ended_at IS NOT NULL AND n.resolved_at IS NULL AND n.kind NOT IN ('memory_proposal','breaker_opened')")?
            .query_map([], |row| row.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        let mut pushes = Vec::new();
        for seq in ended {
            pushes.extend(Orchestrator::close_inactive_notices(
                &tx,
                &TaskId::from_seq(seq),
            )?);
        }
        orch.router.commit_with_pushes(tx, pushes)?;
    }
    for item in orch.router.attention.open_items()? {
        if item.payload["processing"] == true {
            orch.router
                .attention
                .reopen(&item.id, "处理因重启中断，请核对后继续", false)?;
        }
    }
    orch.reconcile_local_intents().await?;
    orch.interrupt_curations()?;
    let mut interrupted = 0;
    for task in orch.list_task_rows(None, false)? {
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
            tx.execute("UPDATE capability_requests SET state='interrupted',reason='daemon 重启',delivered=1 WHERE task_id=? AND state='pending' AND NOT EXISTS(SELECT 1 FROM current_interruptions WHERE assignment_id=capability_requests.requester_id)", [task_seq])?;
            tx.execute("UPDATE tool_requests SET state='interrupted',ended_at=? WHERE task_id=? AND state IN ('queued','running')",params![chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?])?;
            tx.execute("UPDATE tasks SET recovery_pending=1,state='waiting_for_me',wait_reason='daemon 重启,等待恢复',updated_at=? WHERE id=?",params![chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?])?;
            tx.execute("UPDATE task_boards SET hold='interrupted',reason='等待确认中断执行',revision=revision+1 WHERE task_id=?1 AND hold IS NULL AND EXISTS(SELECT 1 FROM current_interruptions WHERE task_id=?1)",[task_seq])?;
            tx.execute("DELETE FROM leases WHERE assignment_id IN (SELECT id FROM assignments WHERE task_id=?)",[id(task.id.as_str(),"t_")?])?;Ok(())
        })?;
        for request in orch.capability_requests(&task.id)? {
            if request.state.is_terminal() {
                orch.close_capability_notice(&Caller::System, &request.id, "interrupted")?;
            }
        }
        if !orch.router.attention.open_items()?.iter().any(|i| {
            i.kind == AK::TaskWaiting
                && i.task.as_ref() == Some(&task.id)
                && i.options.iter().any(|o| o.id == "recover")
        }) {
            orch.task_attention(
                &task,
                AK::TaskWaiting,
                "任务因重启中断",
                json!({"unknown_effects":unknown}),
                &[("recover", "核对后恢复"), ("cancel", "取消")],
            )?;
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
    Ok(interrupted)
}

impl Orchestrator {
    /// 运行中归档失败和启动恢复共用同一套核对。冲突保留意图，读取端据此隔离。
    pub(super) async fn reconcile_review_intent(
        &self,
        intent: i64,
        data: &serde_json::Value,
    ) -> Result<()> {
        let proposal = data["proposal"]
            .as_str()
            .ok_or_else(|| Error::InvalidState("审阅意图缺少提议".into()))?;
        let accept = data["accept"]
            .as_bool()
            .ok_or_else(|| Error::InvalidState("审阅意图缺少决定".into()))?;
        match self.memory.decision_receipt(proposal)? {
            Some(receipt) if receipt.accept != accept => {
                // 旧版本归档失败后仍可能生成丢弃凭据，草稿已删，只能从凭据定位文件。
                if accept {
                    let target = self.memory.review_target(&receipt.proposal)?;
                    self.store.conn().execute(
                        "UPDATE intents SET data=json_set(data,'$.target',?1) WHERE id=?2",
                        params![target.to_string_lossy(), intent],
                    )?;
                    if self.memory.discard_verified(&receipt.proposal).await? {
                        return self.intent_done(intent);
                    }
                }
                return Err(Error::InvalidState(
                    "审阅凭据与意图冲突，请核对正文和索引".into(),
                ));
            }
            Some(_) => {}
            None => {
                let mut draft = self
                    .memory
                    .proposals(None)
                    .await?
                    .into_iter()
                    .find(|p| p.id == proposal)
                    .ok_or_else(|| Error::NotFound(format!("草稿 {proposal}")))?;
                self.store.conn().execute(
                    "UPDATE intents SET data=json_set(data,'$.target',?1) WHERE id=?2",
                    params![self.memory.review_target(&draft)?.to_string_lossy(), intent],
                )?;
                let result = if accept {
                    self.memory.reconcile_review(&draft).await
                } else {
                    Ok(false)
                };
                if !matches!(result, Ok(true)) {
                    let conflict = result.is_err();
                    let reason = match result {
                        Err(error) => format!("审核中断，{error}"),
                        _ => "归档未完成，请重新审核草稿".to_owned(),
                    };
                    self.memory.refresh_review_diff(&mut draft)?;
                    let attention = &self.router.attention;
                    if let Some(old) = attention
                        .open_items()?
                        .into_iter()
                        .find(|i| i.kind == AK::MemoryProposal && i.payload["id"] == proposal)
                    {
                        attention.update_open(&old.id, |item| {
                            let processing = item.payload["processing"] == true;
                            item.payload = json!(&draft);
                            if processing {
                                item.payload["processing"] = json!(true);
                            }
                            item.payload["reason"] = json!(reason);
                            Ok(())
                        })?;
                    } else {
                        let mut payload = json!(&draft);
                        payload["reason"] = json!(reason);
                        self.add_attention(crate::router::attention::NewAttention {
                            kind: AK::MemoryProposal,
                            team: draft.team,
                            task: draft.task,
                            assignment: draft.assignment,
                            session: None,
                            title: "记忆草稿待重新审核".into(),
                            payload,
                            options: [("accept", "接受"), ("reject", "丢弃")]
                                .into_iter()
                                .map(|(id, label)| crate::router::attention::AttentionOption {
                                    id: id.into(),
                                    label: label.into(),
                                    desc: None,
                                })
                                .collect(),
                        })?;
                    }
                    if conflict {
                        return Err(Error::InvalidState(
                            "归档存在冲突，已隔离该条目，请核对正文、索引和暂存区后重新审核".into(),
                        ));
                    }
                    return self.intent_done(intent);
                }
            }
        }
        self.finish_memory_decision(&Caller::System, proposal, accept, intent)
    }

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
                let result = self.reconcile_review_intent(intent, &data).await;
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
                    // 旧版自动清理意图已废弃。即使已终态也不得自动移除工作树。
                    "worktree_remove" => {}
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
                        let last:Option<String>=self.store.conn().query_row("SELECT max(source_commit) FROM branch_merges WHERE task_id=? AND branch=?",params![id(task.id.as_str(),"t_")?,assignment.branch],|r|r.get(0))?;
                        if let Some(last)=last && (last==commit || git::run(repo,&["merge-base","--is-ancestor",commit,&last]).await?.success) {
                            return Ok(true);
                        }
                        let current = git::current_branch(repo).await?;
                        let clean = git::is_clean(repo).await?;
                        let included = git::run(repo, &["merge-base", "--is-ancestor", commit, "HEAD"]).await?.success;
                        let completed = current == base && clean && included && data.get("check").is_some_and(|v| v.is_null());
                        let mut reconciled = data.clone();
                        reconciled["git_observation"] = json!({"current_branch":current,"clean":clean,"included":included,"check_unknown":!completed});
                        if completed {
                            self.mutate(self.event(&Caller::System,&task,Some(aid.clone()),EK::MergeStepDone,json!({"recovered":true,"commit":commit,"source_commit":commit,"member":assignment.member,"check":null})), |tx| {
                                super::merge_flow::mark_branch_merged(tx,&aid,commit)?;
                                tx.execute("DELETE FROM intents WHERE id=?",[intent])?;
                                Ok(())
                            })?;
                        } else {
                            self.store.conn().execute("UPDATE intents SET data=? WHERE id=?",params![reconciled.to_string(),intent])?;
                            return Ok(false);
                        }
                    }
                    "worktree_commit" => return self.check_manual_commit(&task,intent,&data).await,
                    "auto_commit" if data.get("report").is_some() => return self.check_commit(&task,intent,&data,false).await,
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

    pub async fn recover_task_flow(
        &self,
        caller: Caller,
        task: TaskId,
        allow_fresh: bool,
    ) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let scheduling = self.scheduling.lock().await;
        let launch = self.launching.lock().await;
        let task = self.task_info(&task)?;
        let board = self.board_plan(&task.id)?;
        let interrupted = board.hold.as_deref() == Some("interrupted");
        if !task.recovery_available {
            return Err(Error::InvalidState(
                if task.state == TS::WaitingForMe {
                    "请先处理待回答的问题或合并确认"
                } else {
                    "任务不是等待恢复状态"
                }
                .into(),
            ));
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
        let seq = id(task.id.as_str(), "t_")?;
        let assignments = self.task_assignments(&task.id)?;
        if let Some(reason) = self.task_limit_reason(&task, &assignments) {
            return Err(Error::LimitExceeded(format!("{reason}，请调整限额后恢复")));
        }
        let interrupted_ids: Vec<_> = assignments
            .iter()
            .filter(|a| {
                decision::recoverable(
                    board
                        .published
                        .iter()
                        .any(|c| c.assignment.as_ref() == Some(&a.id)),
                    a.state,
                )
            })
            .collect();
        if !allow_fresh {
            for a in &interrupted_ids {
                if let Some(old) = &a.session
                    && self
                        .host
                        .resume_candidate(&task.team, a.member.as_str(), Some(old), old)
                        .await?
                        .is_none()
                {
                    return Err(Error::FreshSessionRequired(format!(
                        "{} 无法恢复原会话，请核对工作树后选择允许新会话",
                        a.member
                    )));
                }
            }
        }
        // 未启动的需求仍走通常的并发名额检查。
        let target = if task.superagent_session.is_none() {
            TS::New
        } else {
            TS::Running
        };
        if target == TS::Running {
            self.start_lead(&task, allow_fresh).await?;
        }
        let target=self.mutate_event(self.event(&caller,&task,None,EK::TaskStateChanged,json!({"state":target,"recovered":true,"allow_fresh":allow_fresh})),|tx,event|{
            let reason=db::pending_decision(tx,seq)?;
            let target=if reason.is_some(){TS::WaitingForMe}else{target};
            event.data["state"]=json!(target);
            event.data["reason"]=json!(reason);
            let revision:i64=tx.query_row("SELECT revision FROM task_boards WHERE task_id=?",[seq],|r|r.get(0))?;
            if revision!=board.revision {return Err(Error::InvalidState("恢复期间任务板已更新".into()));}
            if tx.execute("UPDATE tasks SET recovery_pending=0,state=?,wait_reason=?,updated_at=? WHERE id=? AND state=?",params![name(&target)?,reason,chrono::Utc::now().to_rfc3339(),seq,name(&task.state)?])?!=1{return Err(Error::InvalidState("任务状态已变化".into()));}
            if interrupted {
                tx.execute("UPDATE task_boards SET hold=NULL,reason=NULL,revision=revision+1 WHERE task_id=? AND hold='interrupted'",[seq])?;
            }
            for a in &interrupted_ids {
                let changed=tx.execute("UPDATE assignments SET state='queued',ended_at=NULL,started_at=NULL,allow_fresh=?,wait_reason=NULL WHERE id=? AND state='interrupted' AND EXISTS(SELECT 1 FROM board_cards WHERE current=1 AND assignment_id=assignments.id)",params![allow_fresh,id(a.id.as_str(),"a_")?])?;
                if changed!=1{return Err(Error::InvalidState("中断分派已经变化".into()));}
                Store::append_event_on(tx,&self.event(&caller,&task,Some(a.id.clone()),EK::AssignmentStateChanged,json!({"state":"queued","recovered":true})))?;
            }
            Ok(target)
        })?;

        if target == TS::Running
            && task.driver.auto_wake()
            && self.board_plan(&task.id)?.hold.is_none()
            && let Err(error) = self.prompt_superagent(&task.id).await
        {
            let current = self.task_info(&task.id)?;
            if current.state == TS::Running {
                self.change_task(
                    &caller,
                    &current,
                    TE::Suspended,
                    Some("恢复提示未完成，请核对投递记录"),
                )?;
            }
            return Err(error);
        }
        drop(launch);
        drop(scheduling);
        self.schedule().await?;
        self.resolve_notices(&caller, &pending, "recover")?;
        self.task_info(&task.id)
    }
    fn task_limit_reason(&self, task: &TaskInfo, assignments: &[AssignmentInfo]) -> Option<String> {
        let counters = limits::TaskCounters {
            assignments_total: assignments.len() as u32,
            assignments_failed: assignments.iter().filter(|a| a.state == AS::Failed).count() as u32,
            assignments_active: assignments
                .iter()
                .filter(|a| super::capabilities::uses_worker(a))
                .count() as u32,
            wakeups: task.wakeups,
            cost_usd: task.cost_usd,
        };
        limits::task_exceeded(&self.config.current().global.limits, &counters)
    }

    /// daemon 每秒调用:墙钟/费用/失败上限和空闲实例回收。等待输入也计入墙钟。
    pub async fn maintain(&self) -> Result<()> {
        let config = self.config.current();
        for task in self.list_task_rows(None, false)? {
            let assignments = self.task_assignments(&task.id)?;
            if task.state == TS::Running
                && let Some(reason) = self.task_limit_reason(&task, &assignments)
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
                (Some(_), None) if session.role == crate::host::SessionRole::Direct => true,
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
}
