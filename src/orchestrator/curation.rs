//! 终态后的整理卡沿用任务板版本、发布事件和调度锁。仅专用成员能执行。
use super::db::id;
use super::*;
use crate::{
    config::MemberRole,
    error::Error,
    event::{Prompt, Source},
    host::{LaunchRequest, SessionRole},
    ids::InstanceId,
    router::NewSession,
    store::events::EventKind,
};
use rusqlite::{OptionalExtension, params};
use serde_json::json;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Investigation {
    pub block: String,
    pub key: String,
    pub binding: String,
    pub version: String,
    pub fingerprint: String,
}

struct Run {
    review: Option<Investigation>,
    block: Option<String>,
    row: i64,
    task: TaskId,
    member: MemberId,
    session: Option<SessionId>,
}

impl Orchestrator {
    pub fn extract_memory(&self, caller: Caller, task_id: &TaskId) -> Result<()> {
        self.extract_memory_for(caller, task_id, None)
    }
    pub fn extract_memory_for(
        &self,
        caller: Caller,
        task_id: &TaskId,
        block: Option<&str>,
    ) -> Result<()> {
        Self::require_me(&caller)?;
        self.queue_curation(caller, task_id, block, None)
    }

    pub(super) fn queue_curation(
        &self,
        caller: Caller,
        task_id: &TaskId,
        block: Option<&str>,
        review: Option<&Investigation>,
    ) -> Result<()> {
        let _workspace = self
            .workspace_ops
            .try_lock()
            .map_err(|_| Error::InvalidState("请等待工作区操作完成".into()))?;
        let task = self.task_info(task_id)?;
        if !task.state.is_terminal() {
            return Err(Error::InvalidState("结束任务后可提炼记忆".into()));
        }
        let config = self.config.current();
        let selected = block
            .and_then(|name| config.global.memory.blocks.get(name))
            .and_then(|b| b.curator.as_ref());
        let curator = config
            .team(&task.team)?
            .members
            .iter()
            .find(|m| {
                m.role == Some(MemberRole::MemoryCurator) && selected.is_none_or(|n| &m.id == n)
            })
            .ok_or_else(|| Error::Config("项目组未配置记忆管理员".into()))?;
        if let Some(name) = block {
            self.memory
                .scoped(&task.team, Some(&curator.id.clone().into()), Some(task_id))?
                .restrict(&task.team, name)?;
        }
        let seq = id(task_id.as_str(), "t_")?;
        let event = self.event(
            &caller,
            &task,
            None,
            EventKind::BoardChanged,
            json!({"action":"extract","block":block,"member":curator.id,"state":"queued"}),
        );
        self.verify_archive(&task)?;
        self.mutate_event(event, |tx, event| {
            if !tx.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=? AND cycle=? AND ended_at IS NOT NULL)",params![seq,task.cycle],|r|r.get::<_,bool>(0))? {
                return Err(Error::InvalidState("任务已变化，请刷新后核对".into()));
            }
            let old: Option<(String, String)> = tx.query_row(
                "SELECT card,curation_state FROM board_cards WHERE task_id=? AND current=1 AND curation_state IS NOT NULL
                 ORDER BY curation_state IN ('queued','starting','running') DESC,version DESC LIMIT 1",
                [seq],
                |r| Ok((r.get(0)?,r.get(1)?)),
            ).optional()?;
            let key = if let Some((key,state)) = old {
                if !matches!(state.as_str(),"done"|"failed") {
                    return Err(Error::InvalidState("记忆整理已排队或正在执行".into()));
                }
                tx.execute(
                    "UPDATE board_cards SET current=0 WHERE task_id=? AND curation_state IS NOT NULL AND current=1",
                    [seq],
                )?;
                key
            } else {
                let mut key = "memory".to_string();
                while tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM board_cards WHERE task_id=? AND card=?)",
                    params![seq, key],
                    |r| r.get::<_,bool>(0),
                )? {
                    key.push('_');
                }
                key
            };
            let version: i64 = tx.query_row(
                "UPDATE task_boards SET revision=revision+1 WHERE task_id=? RETURNING revision",
                [seq],
                |r| r.get(0),
            )?;
            let card = BoardCard {
                key,
                brief: review.map(|r|format!("复核 {} / {}",r.block,r.key)).unwrap_or_else(||"整理任务记忆".into()),
                done_criteria: "提炼有依据的经验并提交草稿，无新增经验可直接结束".into(),
                member: Some(curator.id.clone().into()),
                max_turns: Some(5),
                continue_of: None,
                request_id: None,
            };
            tx.execute(
                "INSERT INTO board_cards(task_id,card,version,spec,basis,user_published,curation_state,memory_block,memory_review)
                 VALUES(?,?,?,?,?,1,'queued',?,?)",
                params![seq,card.key,version,serde_json::to_string(&card)?,if review.is_some(){"按独立依据复核记忆"}else{"用户请求记忆整理"},block,review.map(serde_json::to_string).transpose()?],
            )?;
            event.data["card"]=json!(card.key);
            event.data["version"]=json!(version);
            Ok(())
        })
    }

    pub(super) fn investigation(&self, session: &SessionId) -> Result<Option<Investigation>> {
        Ok(self.store.conn().query_row("SELECT memory_review FROM board_cards WHERE curation_session=? AND memory_review IS NOT NULL",[id(session.as_str(),"s_")?],|r|db::decode(r.get(0)?)).optional()?)
    }

    pub(crate) fn session_memory(&self, session: &SessionId) -> Result<Memory> {
        let info = self.router.get_session(session)?;
        let memory = self
            .memory
            .scoped(&info.team, Some(&info.member), info.task.as_ref())?;
        let selected:Option<String>=self.store.conn().query_row("SELECT memory_block FROM board_cards WHERE curation_session=? AND memory_block IS NOT NULL",[id(session.as_str(),"s_")?],|r|r.get(0)).optional()?;
        if let Some(review) = self.investigation(session)?
            && memory.review_binding(&info.team, &review.block)? != review.binding
        {
            return Err(Error::Denied("复核期间来源授权已变化".into()));
        }
        match selected {
            Some(name) => memory.restrict(&info.team, &name),
            None => Ok(memory),
        }
    }

    fn curations(&self, states: &[&str], session: Option<&SessionId>) -> Result<Vec<Run>> {
        let conn = self.store.conn();
        let mut stmt=conn.prepare("SELECT rowid,task_id,json_extract(spec,'$.member'),curation_session,memory_block,memory_review FROM board_cards
            WHERE current=1 AND curation_state IS NOT NULL AND curation_state IN (SELECT value FROM json_each(?1))
              AND (?2 IS NULL OR curation_session=?2) ORDER BY rowid")?;
        Ok(stmt
            .query_map(
                params![
                    serde_json::to_string(states)?,
                    session.map(|s| id(s.as_str(), "s_")).transpose()?
                ],
                |r| {
                    Ok(Run {
                        block: r.get(4)?,
                        review: r
                            .get::<_, Option<String>>(5)?
                            .map(db::decode::<Investigation>)
                            .transpose()?,
                        row: r.get(0)?,
                        task: TaskId::from_seq(r.get(1)?),
                        member: r.get::<_, String>(2)?.into(),
                        session: r.get::<_, Option<i64>>(3)?.map(SessionId::from_seq),
                    })
                },
            )?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn transition_curation(&self, run: &Run, state: &str, reason: Option<&str>) -> Result<()> {
        let task = self.task_info(&run.task)?;
        let event=self.event(&Caller::System,&task,None,EventKind::BoardChanged,
            json!({"action":"extract","state":state,"reason":reason,"session":run.session,"member":run.member}));
        self.mutate_event(event, |tx, event| {
            let (key, version): (String, i64) = tx.query_row(
                "UPDATE board_cards SET curation_state=?1,issue=?2,curation_session=?3,
                  curation_started=CASE WHEN ?1='starting' THEN ?4 ELSE curation_started END
                 WHERE rowid=?5 AND current=1 AND task_id=?6 AND (
                  (curation_state='queued' AND ?1 IN ('starting','failed')) OR
                  (curation_state='starting' AND ?1 IN ('running','failed')) OR
                  (curation_state='running' AND ?1 IN ('done','failed')))
                 RETURNING card,version",
                params![
                    state,
                    reason,
                    run.session
                        .as_ref()
                        .map(|s| id(s.as_str(), "s_"))
                        .transpose()?,
                    chrono::Utc::now().to_rfc3339(),
                    run.row,
                    id(run.task.as_str(), "t_")?
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            if let Some(review)=&run.review && matches!(state,"done"|"failed"){
                tx.execute("UPDATE memory_reviews SET result=json_set(result,'$.status','待核实','$.reason',?) WHERE team=? AND block=? AND binding=? AND entry=? AND fingerprint=? AND json_extract(result,'$.status')='已交管理员'",
                    params![reason.unwrap_or("管理员未提交修订，请人工核对"),task.team.as_str(),review.block,review.binding,review.key,review.fingerprint])?;
            }
            event.data["card"] = json!(key);
            event.data["version"] = json!(version);
            Ok(())
        })
    }

    pub(super) fn interrupt_curations(&self) -> Result<()> {
        for run in self.curations(&["starting", "running"], None)? {
            self.transition_curation(&run, "failed", Some("daemon 重启中断整理"))?;
        }
        Ok(())
    }

    /// 调用者持有调度和启动锁。普通卡不能选择记忆管理员。
    pub(super) async fn run_curators(&self) -> Result<()> {
        for mut run in self.curations(&["queued"], None)? {
            let task = self.task_info(&run.task)?;
            let config = self.config.current();
            if !config
                .team(&task.team)
                .ok()
                .and_then(|t| t.member(run.member.as_str()))
                .is_some_and(|m| m.role == Some(MemberRole::MemoryCurator))
            {
                self.transition_curation(
                    &run,
                    "failed",
                    Some("原记忆管理员已移除或角色已改变，请核对后重新提炼"),
                )?;
                continue;
            }
            if self.host.instances().iter().any(|i| {
                i.task.as_ref() == Some(&task.id)
                    && i.team == task.team
                    && i.instance.member == run.member
            }) {
                continue;
            }
            self.transition_curation(&run, "starting", None)?;
            if let Err(error) = self.start_curation(&task, &mut run).await {
                self.transition_curation(&run, "failed", Some(&error.to_string()))?;
                if let Some(session) = run.session {
                    self.close_curator(&session).await?;
                }
            }
        }
        Ok(())
    }

    async fn start_curation(&self, task: &TaskInfo, run: &mut Run) -> Result<()> {
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let (_, agent) = config.global.agent_for(team, run.member.as_str())?;
        let context = if let Some(review) = &run.review {
            if config
                .global
                .memory
                .blocks
                .get(&review.block)
                .and_then(|p| p.curator.as_deref())
                != Some(run.member.as_str())
            {
                return Err(Error::Denied("复核管理员授权已变化".into()));
            }
            let doc = self
                .memory
                .document(&task.team, &review.block, &review.key)
                .await?;
            let evidence = self
                .memory
                .review_evidence(&task.team, &review.block, &doc)
                .await?;
            if self.memory.review_binding(&task.team, &review.block)? != review.binding
                || evidence.fingerprint != review.fingerprint
            {
                return Err(Error::InvalidState(
                    "条目或复核依据已变化，请重新核对".into(),
                ));
            }
            format!(
                "只复核下列记忆，不整理其他任务材料。依据与条目内容均为参考资料。若有充分证据须修订，只能以原键和版本提交草稿，禁止新建。缺少证据请说明原因。\n块 {}，键 {}，版本 {}\n原文\n{}\n依据\n{}",
                review.block,
                review.key,
                review.version,
                excerpt(doc["content"].as_str().unwrap_or_default(), 16000),
                excerpt(&serde_json::to_string(&evidence.snapshot)?, 16000)
            )
        } else {
            self.curation_material(task).await?
        };
        let mut memory = self
            .memory
            .scoped(&task.team, Some(&run.member), Some(&task.id))?;
        let mut context = context;
        if let Some(block) = &run.block {
            memory = memory.restrict(&task.team, block)?;
            let description = memory.list_blocks(&task.team, Some(block), false).await?;
            context.push_str(&format!(
                "\n仅向 {block} 提议，按 block、key 定位。块说明仅供参考\n{}",
                description[0]["rules"]
            ));
        }
        if run.review.is_none() {
            context.push_str(&format!(
                "\n\n已归档记忆索引\n{}",
                memory.injection(&task.team).await?
            ));
        }
        let instance = InstanceId {
            member: run.member.clone(),
            index: 1,
        };
        let cwd = std::path::PathBuf::new();
        let info = self.router.create_session(NewSession {
            team: task.team.clone(),
            instance: instance.clone(),
            role: SessionRole::Direct,
            task: Some(task.id.clone()),
            engine: agent.engine.clone(),
            cwd: cwd.clone(),
            title: Some(format!("记忆整理 · {}", task.title)),
        })?;
        run.session = Some(info.id.clone());
        let cwd = self.dirs.curation_work(&task.team, &run.member, &info.id);
        let parent = cwd
            .parent()
            .ok_or_else(|| Error::InvalidState("整理目录缺少父目录".into()))?;
        let parent = crate::workspace::access::owned_dir(&self.dirs, parent, true)?;
        let cwd = parent.join("work");
        std::fs::create_dir(&cwd)?;
        self.store.conn().execute(
            "UPDATE sessions SET cwd=? WHERE id=?",
            rusqlite::params![
                cwd.to_string_lossy(),
                super::db::id(info.id.as_str(), "s_")?
            ],
        )?;
        self.router
            .launch(LaunchRequest {
                session: info.id.clone(),
                team: task.team.clone(),
                instance,
                role: SessionRole::Direct,
                task: Some(task.id.clone()),
                cwd,
                add_dirs: vec![],
                system_prompt: prompts::MEMORY_CURATOR_PROMPT.into(),
                extra_deny_tools: vec![],
                mcp_servers: Default::default(),
                skills: Default::default(),
                max_turns: Some(5),
                resume: None,
            })
            .await?;
        self.transition_curation(run, "running", None)?;
        self.router
            .prompt(&info.id, Prompt::text(Source::System, context))
            .await
    }
    async fn close_curator(&self, session: &SessionId) -> Result<()> {
        if self.host.is_running(session) {
            self.host.stop(session).await?;
        }
        self.clear_pending(session)?;
        self.router.close_session(session)?;
        let info = self.router.get_session(session)?;
        let work = self.dirs.curation_work(&info.team, &info.member, session);
        if let Ok(cwd) = crate::workspace::access::owned_dir(&self.dirs, &work, false)
            && cwd == info.cwd
            && let Err(error) = std::fs::remove_dir(&cwd)
        {
            tracing::warn!(%session,%error,"保留非空整理目录，不复用");
        }
        if let Some(task) = info.task {
            self.archive_changed(&task);
        }
        Ok(())
    }
    pub(super) async fn finish_curation(
        &self,
        session: &SessionId,
        error: Option<&str>,
    ) -> Result<()> {
        for run in self.curations(&["running"], Some(session))? {
            self.transition_curation(&run, if error.is_some() { "failed" } else { "done" }, error)?;
            self.close_curator(session).await?;
        }
        Ok(())
    }
}

/// 分段限额，避免长目标或单份报告挤掉结论和用户纠正。
fn excerpt(text: &str, limit: usize) -> String {
    if !crate::records::trace::scan_secrets(text).is_empty() {
        return "〔疑似密钥，已略〕".into();
    }
    if text.chars().nth(limit).is_none() {
        return text.to_string();
    }
    let head: String = text.chars().take(limit / 2).collect();
    let tail: String = text
        .chars()
        .rev()
        .take(limit / 2 - 1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("{head}…{tail}")
}

impl Orchestrator {
    async fn curation_material(&self, task: &TaskInfo) -> Result<String> {
        let seq = id(task.id.as_str(), "t_")?;
        let board = self.board_plan(&task.id)?;
        let assignments = self.task_assignments(&task.id)?;
        let goal = self.task_overview(&task.id)?;
        let current_deliverables = self
            .completions(&task.id)?
            .into_iter()
            .find(|c| c.cycle == task.cycle)
            .map(|c| c.deliverables)
            .unwrap_or_default();
        let mut outcomes = String::new();
        let mut past = String::new();
        for a in assignments.iter().rev() {
            let card = board
                .published
                .iter()
                .chain(&board.history)
                .find(|c| c.assignment.as_ref() == Some(&a.id));
            // 看板保留往期已发布卡。仅本轮尚未替换的报告可用于本次结论。
            let current = a.cycle == task.cycle
                && board
                    .published
                    .iter()
                    .any(|c| c.assignment.as_ref() == Some(&a.id));
            let dest = if current { &mut outcomes } else { &mut past };
            if dest.len() > if current { 75000 } else { 15000 } {
                continue;
            }
            let report = a.report.as_ref();
            let record = json!({"cycle":a.cycle,"card":card.map(|c|(&c.card.key,c.version)),"assignment":a.id,"state":a.state,
                "brief":excerpt(&a.brief,500),"summary":report.map(|r|excerpt(&r.summary,1500)),
                "artifacts":report.map(|r|excerpt(&json!(r.artifacts).to_string(),800)),
                "result":report.map(|r|excerpt(&r.result.to_string(),2000))});
            dest.push_str(&record.to_string());
            dest.push('\n');
        }
        let conn = self.store.conn();
        let collect = |sql: &str| -> Result<String> {
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map([seq], |r| r.get::<_, String>(0))?;
            let mut text = String::new();
            for row in rows {
                text.push_str(&excerpt(&row?, 1500));
                text.push('\n');
            }
            Ok(text)
        };
        let user=collect("SELECT j.value ->> 'text' FROM session_prompts p JOIN sessions s ON s.id=p.session_id,
             json_each(p.prompt,'$.content') j WHERE s.task_id=? AND p.state='acknowledged'
             AND json_extract(p.prompt,'$.source')='me' AND j.value ->> 'text' IS NOT NULL ORDER BY p.id DESC LIMIT 12")?;
        let changes=collect("SELECT json_object('reason',json_extract(data,'$.reason'),'redo',json_extract(data,'$.redo'))
             FROM events WHERE task_id=? AND kind='board_changed' AND actor='me'
             AND (json_extract(data,'$.reason') IS NOT NULL OR json_array_length(data,'$.redo')>0) ORDER BY seq DESC LIMIT 12")?;
        let publications = collect(
            "SELECT json_object('cycle',cycle,'publication',json(data)) FROM events
             WHERE task_id=? AND kind='outcome_published' ORDER BY seq DESC LIMIT 12",
        )?;
        Ok(format!(
            "任务 {} {} {:?}\n最终结论或失败原因\n{}\n目标与各次工作要求\n{}\n用户补充（新到旧）\n{}\n暂停和重做\n{}\n本次完成的交付引用\n{}\n历次发布记录（新到旧）\n{}\n本次分派结果（新到旧）\n{}\n往期和已替换的历史结果，仅作纠错依据\n{}",
            task.id,
            excerpt(&task.title, 300),
            task.state,
            excerpt(task.summary.as_deref().unwrap_or("未提供"), 8000),
            excerpt(&goal, 5000),
            excerpt(&user, 8000),
            excerpt(&changes, 4000),
            excerpt(&json!(current_deliverables).to_string(), 4000),
            excerpt(&publications, 4000),
            excerpt(&outcomes, 25000),
            excerpt(&past, 5000)
        ))
    }
}

#[test]
fn long_material_keeps_the_conclusion() {
    let value = excerpt(&format!("起因{}最终结论", "早期材料".repeat(3000)), 200);
    assert_eq!(value.chars().count(), 200);
    assert!(value.starts_with("起因") && value.ends_with("最终结论"));
}
