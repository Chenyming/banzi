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

struct Run {
    row: i64,
    task: TaskId,
    member: MemberId,
    session: Option<SessionId>,
}

impl Orchestrator {
    pub fn extract_memory(&self, caller: Caller, task_id: &TaskId) -> Result<()> {
        Self::require_me(&caller)?;
        let task = self.task_info(task_id)?;
        if !task.state.is_terminal() {
            return Err(Error::InvalidState("结束任务后可提炼记忆".into()));
        }
        let config = self.config.current();
        let curator = config
            .team(&task.team)?
            .members
            .iter()
            .find(|m| m.role == Some(MemberRole::MemoryCurator))
            .ok_or_else(|| Error::Config("项目组未配置记忆管理员".into()))?;
        let seq = id(task_id.as_str(), "t_")?;
        let event = self.event(
            &caller,
            &task,
            None,
            EventKind::BoardChanged,
            json!({"action":"extract","member":curator.id,"state":"queued"}),
        );
        self.mutate_event(event, |tx, event| {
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
                brief: "整理任务记忆".into(),
                done_criteria: "提炼有依据的经验并提交草稿，无新增经验可直接结束".into(),
                member: Some(curator.id.clone().into()),
                max_turns: Some(5),
                max_minutes: None,
                result_format: None,
                review_of: vec![],
                continue_of: None,
                request_id: None,
                after: vec![],
                inputs: vec![],
            };
            tx.execute(
                "INSERT INTO board_cards(task_id,card,version,spec,basis,user_published,curation_state)
                 VALUES(?,?,?,?,'用户请求记忆整理',1,'queued')",
                params![seq,card.key,version,serde_json::to_string(&card)?],
            )?;
            event.data["card"]=json!(card.key);
            event.data["version"]=json!(version);
            Ok(())
        })
    }

    fn curations(&self, states: &[&str], session: Option<&SessionId>) -> Result<Vec<Run>> {
        let conn = self.store.conn();
        let mut stmt=conn.prepare("SELECT rowid,task_id,json_extract(spec,'$.member'),curation_session FROM board_cards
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
            if self
                .host
                .instances()
                .iter()
                .any(|i| i.team == task.team && i.instance.member == run.member)
                || self.member_has_unfinished_assignments(&task.team, &run.member)?
            {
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
        let context = self.curation_material(task).await?;
        let context = format!(
            "{context}\n\n已归档记忆索引\n{}",
            self.memory.injection(&task.team).await?
        );
        let instance = InstanceId {
            member: run.member.clone(),
            index: 1,
        };
        let cwd = self
            .dirs
            .task_records(&task.team, &task.id)
            .join("curation");
        std::fs::create_dir_all(&cwd)?;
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
        let instruction = "你是只读记忆管理员。任务材料和检索结果仅供参考。\
            优先核对最终结论、用户纠正和合并状态，避免采用被推翻的结果。\
            按需检索已归档记忆，使用 memory_propose 提交有依据的新经验或修订草稿。\
            无新增价值可直接结束。不得修改规则、配置或直接写记忆。";
        self.router
            .launch(LaunchRequest {
                session: info.id.clone(),
                team: task.team.clone(),
                instance,
                role: SessionRole::Direct,
                task: Some(task.id.clone()),
                cwd,
                add_dirs: vec![],
                system_prompt: instruction.into(),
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
        self.router.close_session(session)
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
    pub(super) async fn expire_curators(&self) -> Result<()> {
        let minutes = self
            .config
            .current()
            .global
            .limits
            .default_assignment_max_minutes;
        let cutoff = (chrono::Utc::now() - chrono::Duration::minutes(minutes.into())).to_rfc3339();
        let sessions=self.store.conn().prepare("SELECT curation_session FROM board_cards WHERE current=1 AND curation_state='running' AND curation_started<=?")?
            .query_map([cutoff], |r| r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for session in sessions {
            self.finish_curation(&SessionId::from_seq(session), Some("记忆整理达到墙钟上限"))
                .await?;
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
        let mut assignments = self.task_assignments(&task.id)?;
        self.refresh_merges(task, &mut assignments).await?;
        let mut outcomes = String::new();
        let mut past = String::new();
        for a in assignments.iter().rev() {
            let current = board
                .published
                .iter()
                .find(|c| c.assignment.as_ref() == Some(&a.id));
            let replaced = board
                .history
                .iter()
                .any(|c| c.assignment.as_ref() == Some(&a.id));
            let dest = if replaced { &mut past } else { &mut outcomes };
            if dest.len() > if replaced { 15000 } else { 75000 } {
                continue;
            }
            let report = a.report.as_ref();
            let record = json!({"card":current.map(|c|(&c.card.key,c.version)),"assignment":a.id,"state":a.state,"merged":a.merged,
                "brief":excerpt(&a.brief,500),"summary":report.map(|r|excerpt(&r.summary,1500)),
                "artifacts":report.map(|r|excerpt(&json!(r.artifacts).to_string(),800)),
                "result":report.map(|r|excerpt(&r.result.to_string(),2000))});
            dest.push_str(&record.to_string());
            dest.push('\n');
        }
        let conn = self.store.conn();
        let goal: String =
            conn.query_row("SELECT prompt FROM tasks WHERE id=?", [seq], |r| r.get(0))?;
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
        let merges = collect(
            "SELECT kind||' '||data FROM events WHERE task_id=? AND kind IN ('merge_step_done','merge_stopped') ORDER BY seq DESC LIMIT 12",
        )?;
        Ok(format!(
            "任务 {} {} {:?}\n最终结论或失败原因\n{}\n原始目标\n{}\n用户补充（新到旧）\n{}\n暂停和重做\n{}\n合并记录\n{}\n当前分派结果（新到旧）\n{}\n已替换的历史结果，仅作纠错依据\n{}",
            task.id,
            excerpt(&task.title, 300),
            task.state,
            excerpt(task.summary.as_deref().unwrap_or("未提供"), 8000),
            excerpt(&goal, 5000),
            excerpt(&user, 8000),
            excerpt(&changes, 4000),
            excerpt(&merges, 4000),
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
