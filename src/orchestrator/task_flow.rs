//! 任务创建、计划与控制权。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::db::{id, name};
use super::task::{Driver, TaskEvent as TE, TaskState as TS};
use super::*;
use crate::error::Error;
use crate::event::{Prompt, Source};
use crate::host::{LaunchRequest, SessionRole};
use crate::ids::{InstanceId, MemberId};
use crate::router::attention::{AttentionKind as AK, AttentionOption, NewAttention};
use crate::router::{NewSession, TurnState};
use crate::store::events::{BusinessEvent, EventKind as EK};
use crate::workspace::{git, shared};
use rusqlite::params;
use serde::Serialize;
use serde_json::{Value, json};

pub(super) fn task_required(task: Option<TaskId>) -> Result<TaskId> {
    task.ok_or_else(|| Error::InvalidParams("缺少 task".into()))
}
pub(super) fn prompt(text: String, source: Source) -> Prompt {
    Prompt::text(source, text)
}

#[derive(Debug, Serialize)]
pub struct MemoryDecisionResult {
    pub decided: bool,
    pub archived: bool,
    pub pushed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub push_error: Option<String>,
}

impl Orchestrator {
    pub(super) fn list_task_rows(
        &self,
        team: Option<TeamId>,
        include_ended: bool,
    ) -> Result<Vec<TaskInfo>> {
        self.task_page(team, include_ended, None, None)
    }
    pub fn task_page(
        &self,
        team: Option<TeamId>,
        include_ended: bool,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Result<Vec<TaskInfo>> {
        let conn = self.store.conn();
        let mut query = conn.prepare(
            "SELECT id FROM tasks WHERE (?1 IS NULL OR team=?1) AND (?2 OR ended_at IS NULL)
             AND id <= ?3 ORDER BY id DESC LIMIT ?4",
        )?;
        let ids = query
            .query_map(
                params![
                    team.as_ref().map(TeamId::as_str),
                    include_ended,
                    before.map_or(i64::MAX, |id| id.saturating_sub(1)),
                    limit.map_or(-1, i64::from),
                ],
                |r| r.get::<_, i64>(0),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ids.into_iter()
            .map(|n| db::task_on(&conn, &self.dirs, &TaskId::from_seq(n)))
            .collect()
    }
    pub(super) fn task_tree(&self, caller: Caller, task: TaskId) -> Result<TaskTree> {
        let info = self.task_info(&task)?;
        self.authorize_task_lookup(&caller, &info)?;
        let attention = if matches!(caller, Caller::Superagent { .. }) {
            vec![]
        } else {
            self.router
                .attention
                .open_items()?
                .into_iter()
                .filter(|i| i.task.as_ref() == Some(&task))
                .collect()
        };
        let template: Option<String> = self.store.conn().query_row(
            "SELECT template FROM tasks WHERE id=?",
            [id(task.as_str(), "t_")?],
            |r| r.get(0),
        )?;
        let config = self.config.current();
        let eligible_members = config
            .team(&info.team)
            .map(|team| {
                let scope = template.as_deref().and_then(|n| team.template(n));
                team.members
                    .iter()
                    .filter(|m| {
                        m.role.is_none()
                            && scope
                                .is_none_or(|t| t.members.is_empty() || t.members.contains(&m.id))
                    })
                    .map(|m| m.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        Ok(TaskTree {
            eligible_members,
            approvals: if matches!(caller, Caller::Superagent { .. }) {
                vec![]
            } else {
                self.router.attention.task_approvals(&task)?
            },
            board: self.board_plan(&task)?,
            deliveries: self.router.deliveries(&task)?,
            sessions: if matches!(caller, Caller::Superagent { .. }) {
                vec![]
            } else {
                self.router.list_sessions(None, Some(&task))?
            },
            task: info,
            assignments: self.task_assignments(&task)?,
            delegations: self.delegations(&task)?,
            attention,
            cursor: self.store.last_event_seq()?,
        })
    }
    pub fn set_task_settings(&self, caller: Caller, p: TaskSettings) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let task = self.task_info(&p.task)?;
        if let Some(s) = &p.memory {
            self.config.current().team(&task.team)?.check_memory(s)?;
        }
        limits::validate(
            p.max_turns.unwrap_or(task.max_turns),
            p.max_cards.unwrap_or(task.max_cards),
        )?;
        self.mutate(self.event(&caller,&task,None,EK::TaskSettingsChanged,json!(p)), |tx|{
            if tx.execute("UPDATE tasks SET max_turns=coalesce(?,max_turns),max_cards=coalesce(?,max_cards),hint_dispatch=coalesce(?,hint_dispatch),memory=coalesce(?,memory) WHERE id=? AND ended_at IS NULL",
                params![p.max_turns,p.max_cards,p.hint_dispatch,p.memory.as_ref().map(serde_json::to_string).transpose()?,id(p.task.as_str(),"t_")?])?!=1{
                return Err(Error::InvalidState("任务已结束".into()));
            }
            Ok(())
        })?;
        self.task_info(&task.id)
    }

    pub(super) async fn create_task_flow(
        &self,
        caller: Caller,
        params: CreateTaskParams,
    ) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let config = self.config.current();
        let team = config.team(&params.team)?;
        let template = params
            .template
            .as_deref()
            .map(|n| {
                team.template(n)
                    .ok_or_else(|| Error::NotFound(format!("模板 {n}")))
            })
            .transpose()?;
        let memory = params
            .memory
            .as_ref()
            .or_else(|| template.and_then(|t| t.memory.as_ref()));
        if let Some(s) = memory {
            team.check_memory(s)?;
        }
        let defaults = &config.global.limits;
        let max_turns = params
            .max_turns
            .or_else(|| template.and_then(|t| t.max_turns))
            .unwrap_or(defaults.max_turns);
        let max_cards = params
            .max_cards
            .or_else(|| template.and_then(|t| t.max_cards))
            .unwrap_or(defaults.max_cards);
        let hint_dispatch = params
            .hint_dispatch
            .or_else(|| template.and_then(|t| t.hint_dispatch))
            .unwrap_or(defaults.hint_dispatch);
        limits::validate(max_turns, max_cards)?;
        let text = match params.prompt {
            Some(s) if !s.trim().is_empty() => s,
            Some(_) => return Err(Error::InvalidParams("任务说明不能为空".into())),
            None => template
                .map(|t| template::render_prompt(t, &params.args))
                .transpose()?
                .ok_or_else(|| Error::InvalidParams("需要 prompt 或 template".into()))?,
        };
        let driver = params
            .driver
            .or(template
                .and_then(|t| t.driver.as_ref())
                .map(|s| serde_json::from_value(json!(s)))
                .transpose()?)
            .unwrap_or_default();
        let repo = self.dirs.team_repo(&params.team);
        let base = git::run_ok(
            &repo,
            &[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{}^{{commit}}", team.repo.branch),
            ],
        )
        .await?;
        let bases = json!({(crate::config::MANAGED_REPO): {"branch":team.repo.branch,"commit":base.trim()}});
        let title = params
            .title
            .unwrap_or_else(|| text.chars().take(80).collect());
        let now = chrono::Utc::now().to_rfc3339();
        let task = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            tx.execute("INSERT INTO tasks(team,title,prompt,template,driver,state,wait_reason,base_branches,created_at,updated_at,max_turns,max_cards,hint_dispatch,memory) VALUES(?,?,?,?,?,'new','queued',?,?,?,?,?,?,?)",params![params.team.as_str(),title,text,params.template,name(&driver)?,serde_json::to_string(&bases)?,now,now,max_turns,max_cards,hint_dispatch,memory.map(serde_json::to_string).transpose()?])?;
            let task = TaskId::from_seq(tx.last_insert_rowid());
            tx.execute(
                "INSERT INTO task_boards(task_id) VALUES(?)",
                [id(task.as_str(), "t_")?],
            )?;
            let mut event = BusinessEvent::new(EK::TaskCreated, db::actor(&caller));
            event.task = Some(task.clone());
            event.team = Some(params.team.clone());
            event.data = json!({"title":title,"prompt":text,"driver":driver,"max_turns":max_turns,"max_cards":max_cards,"hint_dispatch":hint_dispatch,"memory":memory});
            Store::append_event_on(&tx, &event)?;
            tx.execute(
                "INSERT INTO intents(kind,data,created_at) VALUES('task_dir',?,?)",
                params![json!({"task":task,"team":params.team}).to_string(), now],
            )?;
            tx.commit()?;
            task
        };
        shared::create_task_dir(&self.dirs.task(&params.team, &task))?;
        self.store.conn().execute(
            "DELETE FROM intents WHERE kind='task_dir' AND json_extract(data,'$.task')=?",
            [task.as_str()],
        )?;
        self.schedule().await?;
        self.task_info(&task)
    }
    pub(super) async fn start_superagent(&self, task: &TaskInfo) -> Result<SessionId> {
        self.start_lead(task, true).await
    }
    pub(super) async fn start_lead(&self, task: &TaskInfo, allow_fresh: bool) -> Result<SessionId> {
        if let Some(session) = task
            .superagent_session
            .as_ref()
            .filter(|s| self.host.is_running(s))
        {
            return Ok(session.clone());
        }
        if !allow_fresh
            && let Some(old) = &task.superagent_session
            && self
                .host
                .resume_candidate(&task.team, MemberId::superagent().as_str(), Some(old), old)
                .await?
                .is_none()
        {
            return Err(Error::FreshSessionRequired(
                "无法恢复原 superagent 会话，请确认是否允许新会话".into(),
            ));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let (_, agent) = config.global.superagent_agent(team)?;
        let instances = self.host.instances();
        let index = (1..)
            .find(|i| {
                !instances.iter().any(|x| {
                    x.team == task.team
                        && x.instance.member == MemberId::superagent()
                        && x.instance.index == *i
                })
            })
            .ok_or_else(|| Error::LimitExceeded("实例编号耗尽".into()))?;
        let instance = InstanceId {
            member: MemberId::superagent(),
            index,
        };
        let cwd = self.dirs.task(&task.team, &task.id);
        let goal: String = self.store.conn().query_row(
            "SELECT prompt FROM tasks WHERE id=?",
            [id(task.id.as_str(), "t_")?],
            |row| row.get(0),
        )?;
        let system_prompt = prompts::superagent_task_system_prompt(team, task.id.as_str(), &goal);
        let session = self.router.create_session(NewSession {
            team: task.team.clone(),
            instance: instance.clone(),
            role: SessionRole::Superagent,
            task: Some(task.id.clone()),
            engine: agent.engine.clone(),
            cwd: cwd.clone(),
            title: Some(task.title.clone()),
        })?;
        let intent = self.intent("launch", json!({"task":task.id,"session":session.id}))?;
        let resume = self
            .host
            .resume_candidate(
                &task.team,
                MemberId::superagent().as_str(),
                task.superagent_session.as_ref(),
                &session.id,
            )
            .await?;
        if task.superagent_session.is_some() && resume.is_none() && !allow_fresh {
            self.router.close_session(&session.id)?;
            self.intent_done(intent)?;
            return Err(Error::FreshSessionRequired(
                "带队人无法恢复原会话，请核对后选择允许新会话".into(),
            ));
        }
        let result = self
            .router
            .launch(LaunchRequest {
                session: session.id.clone(),
                team: task.team.clone(),
                instance,
                role: SessionRole::Superagent,
                task: Some(task.id.clone()),
                cwd,
                add_dirs: Vec::new(),
                system_prompt,
                extra_deny_tools: vec![],
                mcp_servers: Default::default(),
                skills: crate::skills::session_skills(
                    &self.dirs.member_skills(&task.team, &MemberId::superagent()),
                )?,
                max_turns: None,
                resume,
            })
            .await;
        if result.is_err() {
            self.router.close_session(&session.id)?;
        }
        result?;
        self.intent_done(intent)?;
        Ok(session.id)
    }
    pub(super) async fn prompt_superagent(&self, task: &TaskId) -> Result<()> {
        let task = self.task_info(task)?;
        let session = task
            .superagent_session
            .as_ref()
            .ok_or_else(|| Error::InvalidState("superagent 尚未启动".into()))?;
        let text = self.task_overview(&task.id)?;
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let mut text = prompts::superagent_first_prompt(
            &text,
            &self.dirs.task(&task.team, &task.id).to_string_lossy(),
            &self
                .memory
                .scoped(&task.team, Some(&MemberId::superagent()), Some(&task.id))?
                .injection(&task.team)
                .await?,
        );
        let loaded = self
            .load_skills(
                &task.team,
                Some(&task.id),
                None,
                &MemberId::superagent(),
                team.superagent.preload.clone(),
            )
            .await?;
        for skill in loaded {
            text.push_str(&format!(
                "\n# 技能:{} ({})\n{}\n",
                skill.name,
                skill.path.display(),
                skill.content
            ));
        }
        let assignments = self.task_assignments(&task.id)?.into_iter().map(|assignment| {
            json!({
                "id":assignment.id, "member":assignment.member, "state":assignment.state,
                "created_by":assignment.created_by, "request":assignment.request,
                "brief":assignment.brief, "summary":assignment.report.map(|report| report.summary),
            })
        }).collect::<Vec<_>>();
        let pending = self
            .delegations(&task.id)?
            .into_iter()
            .filter(|request| request.state == DelegationState::Pending)
            .collect::<Vec<_>>();
        text.push_str(&format!(
            "\n分派轨迹：{}\n待分派请求：{}",
            serde_json::to_string(&assignments)?,
            serde_json::to_string(&pending)?
        ));
        self.router
            .prompt(session, prompt(text, Source::System))
            .await
    }
    async fn notify_superagent_handover(&self, task: &TaskInfo) -> Result<()> {
        let Some(session) = &task.superagent_session else {
            return Ok(());
        };
        let changes = {
            let conn = self.store.conn();
            let mut query = conn.prepare(
                "SELECT kind,assignment_id FROM events WHERE task_id=?1 AND assignment_id IS NOT NULL
                 AND seq > COALESCE((SELECT MAX(seq) FROM events WHERE task_id=?1 AND kind='task_taken_over'),0)
                 AND kind IN ('assignment_created','assignment_state_changed','assignment_reported','merge_step_done')
                 ORDER BY seq",
            )?;
            query
                .query_map([id(task.id.as_str(), "t_")?], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        AssignmentId::from_seq(row.get(1)?),
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let mut assignments = self.task_assignments(&task.id)?;
        self.refresh_merges(task, &mut assignments).await?;
        let summary: Vec<_> = changes
            .iter()
            .filter_map(|(kind, aid)| {
                assignments.iter().find(|a| &a.id == aid).map(|a| json!({
                "event":kind, "assignment":a.id, "member":a.member, "request":a.request,
                "state":a.state, "summary":a.report.as_ref().map(|r| &r.summary), "merged":a.merged,
            }))
            })
            .collect();
        let pending: Vec<_> = self
            .delegations(&task.id)?
            .into_iter()
            .filter(|r| r.state == DelegationState::Pending)
            .collect();
        self.router.prompt(session, prompt(format!(
            "已开启自动派发。请核对看板，为待分派卡选择执行成员。\n手动期间的分派与合并轨迹：{}\n待分派请求：{}",
            serde_json::to_string(&summary)?,serde_json::to_string(&pending)?,
        ),Source::System)).await
    }

    pub async fn skill_catalog(&self, team_id: &TeamId, member: &MemberId) -> Result<Value> {
        let config = self.config.current();
        let team = config.team(team_id)?;
        // 展示磁盘上已保存的清单。运行时仍从 config 快照取值。
        let saved: crate::config::TeamConfig =
            toml::from_str(&std::fs::read_to_string(&team.config_path)?)
                .map_err(|e| Error::Config(e.to_string()))?;
        let selected = if member == &MemberId::superagent() {
            &saved.superagent.skills
        } else {
            &saved
                .member(member.as_str())
                .ok_or_else(|| Error::NotFound(member.to_string()))?
                .skills
        };
        let sources = if member == &MemberId::superagent() {
            &saved.superagent.skill_sources
        } else {
            &saved
                .member(member.as_str())
                .ok_or_else(|| Error::NotFound(member.to_string()))?
                .skill_sources
        };
        let catalog = if config.global.skill_sources.is_empty() {
            crate::skills::catalog_legacy(
                &config.global.skills,
                &self.dirs.team_meta(team_id).join("skills"),
            )
            .await?
        } else {
            for source in sources {
                let source_config = config
                    .global
                    .skill_sources
                    .get(source)
                    .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source}")))?;
                crate::skills::ensure_source(source_config, &self.dirs.skill_source(source))
                    .await?;
            }
            crate::skills::catalog_from_sources(
                &config.global.skill_sources,
                &self.dirs.skill_sources(),
                sources,
                &config.global.skills,
            )?
        };
        Ok(json!({"items":catalog,"selected":selected,"skill_sources":sources}))
    }

    pub fn save_skills(
        &self,
        team: &TeamId,
        member: &MemberId,
        previous: &[String],
        selected: &[String],
    ) -> Result<()> {
        let _guard = self
            .reloading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config = self.config.current();
        let team = config.team(team)?;
        crate::skills::save_selection(&team.config_path, member.as_str(), previous, selected)
    }

    pub async fn sync_skills(
        &self,
        caller: Caller,
        team_id: &TeamId,
        member: Option<MemberId>,
    ) -> Result<Vec<Value>> {
        Self::require_me(&caller)?;
        let config = self.config.current();
        let team = config.team(team_id)?;
        let members = member.map(|m| vec![m]).unwrap_or_else(|| {
            team.members
                .iter()
                .map(|m| MemberId::from(m.id.clone()))
                .chain(std::iter::once(MemberId::superagent()))
                .collect()
        });
        let mut results = Vec::new();
        for member in members {
            let _sync = self.member_skill_sync(team_id, &member).lock_owned().await;
            if let Some(skip) = self.busy_skill_member(team_id, &member)? {
                results.push(skip);
                continue;
            }
            let names = match team.member(member.as_str()) {
                Some(m) => m.skills.clone(),
                None => team.superagent.skills.clone(),
            };
            let root = self.dirs.member_skills(team_id, &member);
            let prepared = if config.global.skill_sources.is_empty() {
                crate::skills::prepare_sync_legacy(
                    &config.global.skills,
                    &self.dirs.team_meta(team_id).join("skills"),
                    &names,
                    &root,
                )
                .await
            } else {
                crate::skills::prepare_sync_from_sources(
                    &config.global.skill_sources,
                    &self.dirs.skill_sources(),
                    &names,
                    &root,
                    &config.global.skills,
                )
                .await
            };
            let _launch = self.launching.lock().await;
            if let Some(skip) = self.busy_skill_member(team_id, &member)? {
                results.push(skip);
                continue;
            }
            let _reload = self
                .reloading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !std::sync::Arc::ptr_eq(&config, &self.config.current()) {
                results.push(json!({"member":member,"status":"failed","error":"准备技能时配置已重载，请再次同步"}));
                continue;
            }
            match prepared.and_then(|p| p.publish()) {
                Ok((manifest, changes)) => {
                    results.push(json!({"member":member,"status":"synced","manifest":manifest,"changes":changes}))
                }
                Err(error) => results
                    .push(json!({"member":member,"status":"failed","error":error.to_string()})),
            }
        }
        Ok(results)
    }

    fn member_skill_sync(&self, team: &TeamId, member: &MemberId) -> Arc<tokio::sync::Mutex<()>> {
        let mut runtime = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // 等待者和持锁者都持有 Arc，只有表本身还持有的条目可以清理。
        runtime
            .skill_syncs
            .retain(|_, lock| Arc::strong_count(lock) > 1);
        runtime
            .skill_syncs
            .entry((team.clone(), member.clone()))
            .or_default()
            .clone()
    }

    fn busy_skill_member(&self, team: &TeamId, member: &MemberId) -> Result<Option<Value>> {
        let mut sessions = Vec::new();
        for instance in self
            .host
            .instances()
            .into_iter()
            .filter(|i| &i.team == team && &i.instance.member == member)
        {
            let info = self.router.get_session(&instance.session)?;
            sessions.push(json!({"task":info.task,"session":info.id}));
        }
        Ok((!sessions.is_empty())
            .then(|| json!({"member":member,"status":"skipped","active":sessions})))
    }

    pub(super) async fn load_skills(
        &self,
        team: &TeamId,
        task: Option<&TaskId>,
        assignment: Option<&AssignmentId>,
        member: &MemberId,
        names: Vec<String>,
    ) -> Result<Vec<crate::skills::LoadedSkill>> {
        let root = self.dirs.member_skills(team, member);
        let loaded = crate::skills::private_preload(&root, &names)?;
        if let Some(manifest) = crate::skills::read_manifest(&root)? {
            let mut event =
                BusinessEvent::new(EK::SkillLoaded, crate::store::events::Actor::System);
            event.team = Some(team.clone());
            event.task = task.cloned();
            event.assignment = assignment.cloned();
            event.data = json!({"member":member,"manifest":manifest});
            self.store.append_event(&event)?;
        }
        for skill in &loaded {
            let mut event =
                BusinessEvent::new(EK::SkillLoaded, crate::store::events::Actor::System);
            event.team = Some(team.clone());
            event.task = task.cloned();
            event.assignment = assignment.cloned();
            event.data = json!({"name":skill.name,"path":skill.path,"digest":skill.digest,"commit":skill.commit});
            self.store.append_event(&event)?;
        }
        Ok(loaded)
    }
    pub(super) fn task_attention(
        &self,
        task: &TaskInfo,
        kind: AK,
        title: &str,
        payload: Value,
        options: &[(&str, &str)],
    ) -> Result<AttentionItem> {
        self.add_attention(NewAttention {
            kind,
            team: Some(task.team.clone()),
            task: Some(task.id.clone()),
            assignment: payload
                .get("assignment")
                .and_then(Value::as_str)
                .map(AssignmentId::from),
            session: None,
            title: title.into(),
            payload,
            options: options
                .iter()
                .map(|(id, label)| AttentionOption {
                    id: (*id).into(),
                    label: (*label).into(),
                    desc: None,
                })
                .collect(),
        })
    }
    pub(super) async fn end_task_flow(
        &self,
        caller: Caller,
        task: TaskId,
        action: TE,
        summary: String,
    ) -> Result<TaskInfo> {
        let task = self.task_info(&task)?;
        self.authorize_task(&caller, &task)?;
        if action == TE::Cancelled {
            Self::require_me(&caller)?;
        }
        let launch = self.launching.lock().await;
        let next = task::transition(task.state, action)?;
        self.mutate(self.event(&caller,&task,None,EK::TaskStateChanged,json!({"state":next,"summary":summary})),|tx|{
            let seq=id(task.id.as_str(),"t_")?;
            let current=db::task_on(tx,&self.dirs,&task.id)?;
            Self::authorize_task_on(tx,&caller,&current,false)?;
            if action!=TE::Cancelled && tx.query_row("SELECT EXISTS(SELECT 1 FROM current_interruptions WHERE task_id=?)",[seq],|r|r.get::<_,bool>(0))? {
                return Err(Error::InvalidState("仍有未处理的中断执行".into()));
            }
            let active=tx.prepare("SELECT id FROM assignments WHERE task_id=? AND state IN ('queued','running','waiting','blocked')")?
                .query_map([seq],|r|r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let requests=tx.query_row("SELECT EXISTS(SELECT 1 FROM delegation_status WHERE task_id=? AND status IN ('pending','assigned'))",[seq],|r|r.get(0))?;
            let merging=tx.query_row("SELECT EXISTS(SELECT 1 FROM task_boards WHERE task_id=? AND merging=1)",[seq],|r|r.get(0))?;
            if let Some(reason)=decision::end_blocker(action==TE::Cancelled,!active.is_empty(),requests,merging){
                return Err(Error::InvalidState(reason.into()));
            }
            if tx.execute("UPDATE tasks SET recovery_pending=0,wait_reason=NULL,state=?,summary=?,ended_at=?,updated_at=? WHERE id=? AND state=?",params![name(&next)?,summary,chrono::Utc::now().to_rfc3339(),chrono::Utc::now().to_rfc3339(),id(task.id.as_str(),"t_")?,name(&task.state)?])?!=1 {return Err(Error::InvalidState("任务状态已变化".into()));}
            for aid in active {
                tx.execute("UPDATE assignments SET state='cancelled',ended_at=? WHERE id=?",params![chrono::Utc::now().to_rfc3339(),aid])?;
                tx.execute("DELETE FROM leases WHERE assignment_id=?",[aid])?;
                Store::append_event_on(tx,&self.event(&caller,&task,Some(format!("a_{aid}").into()),EK::AssignmentStateChanged,json!({"state":"cancelled"})))?;
            }
            if action == TE::Cancelled {
                tx.execute("UPDATE delegations SET state='cancelled',reason='任务已取消' WHERE task_id=? AND state='pending'",[id(task.id.as_str(),"t_")?])?;
            }
            Ok(())
        })?;
        self.cancel_worktree_setups(Some(&task.id), None).await;
        for request in self.delegations(&task.id)? {
            self.close_delegation_notice(&caller, &request.id, "task_closed")?;
        }
        for session in self.router.list_sessions(None, Some(&task.id))? {
            self.clear_pending(&session.id)?;
            self.cancel_commands(&session.id).await?;
            if self.host.is_running(&session.id) {
                self.host.stop(&session.id).await?;
            }
            self.router.close_session(&session.id)?;
        }
        crate::records::trace::write_transcript(
            &self.store,
            &task.id,
            &self.dirs.transcript(&task.team, &task.id),
        )?;
        drop(launch);
        self.schedule().await?;
        self.task_info(&task.id)
    }
    pub async fn cleanup_worktrees(&self, caller: Caller, task: TaskId) -> Result<()> {
        Self::require_me(&caller)?;
        let _merge = self.merging.lock().await;
        let _launch = self.launching.lock().await;
        let task = self.task_info(&task)?;
        if !task.state.is_terminal() {
            return Err(Error::InvalidState("任务结束后才能清理工作树".into()));
        }
        let retained =
            crate::workspace::cleanup::cleanup_worktrees(&self.dirs.task(&task.team, &task.id))
                .await?;
        self.store.append_event(&self.event(
            &caller,
            &task,
            None,
            EK::WorktreesCleaned,
            json!({"retained":retained}),
        ))?;
        if !retained.is_empty() {
            return Err(Error::InvalidState(format!(
                "保留有未提交改动的工作树 {retained:?}"
            )));
        }
        Ok(())
    }
    pub(super) async fn send_message_flow(
        &self,
        caller: Caller,
        p: SendMessageParams,
    ) -> Result<String> {
        let a = self.assignment_info(&p.assignment)?;
        let task = self.task_info(&a.task)?;
        self.authorize_task(&caller, &task)?;
        let key = db::OperationKey {
            task: &task.id,
            operation: "send_message",
            key: p.idempotency_key.as_deref(),
            params: serde_json::to_value(&p)?,
        };
        if let Some(result) = key.lookup(&self.store.conn())? {
            return Ok(result);
        }
        if a.state.is_terminal() || a.state == AS::Queued {
            return Err(Error::InvalidState("分派当前不接受消息".into()));
        }
        let session = a
            .session
            .as_ref()
            .ok_or_else(|| Error::InvalidState("分派尚未启动".into()))?;
        if matches!(caller, Caller::Superagent { .. })
            && self.router.get_session(session)?.taken_over
        {
            return Err(Error::Denied("会话已由我接管".into()));
        }
        // 引擎内提问必须应答 responder,不能用另一个 prompt 替代。
        let pending = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .find(|i| i.kind == AK::Question && i.session.as_ref() == Some(session));
        let source = if matches!(caller, Caller::Superagent { .. }) {
            Source::Superagent
        } else {
            Source::Me
        };
        let payload = serde_json::to_string(&prompt(p.content.clone(), source))?;
        let seq = id(session.as_str(), "s_")?;
        let delivery = {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            if let Some(result) = key.lookup(&tx)? {
                return Ok(result);
            }
            let changed=tx.execute("INSERT INTO session_prompts(session_id,prompt,assignment_id,generation,state,turn_id,answer_to)
                SELECT s.id,?1,a.id,s.generation,?2,CASE WHEN ?3 IS NOT NULL THEN s.turn_id END,?3
                FROM sessions s JOIN assignments a ON a.session_id=s.id
                WHERE s.id=?4 AND s.closed_at IS NULL AND a.id=?5 AND a.state IN ('running','waiting','blocked')
                AND NOT (?6 AND s.taken_over=1)",
                params![payload,if pending.is_some(){"in_flight"}else{"queued"},pending.as_ref().map(|item|item.id.as_str()),seq,id(a.id.as_str(),"a_")?,matches!(caller,Caller::Superagent{..})])?;
            if changed != 1 {
                return Err(Error::InvalidState("分派已停止接受消息".into()));
            }
            let delivery = tx.last_insert_rowid();
            key.record(&tx, &format!("dl_{delivery}"))?;
            self.router.commit_deliveries(tx)?;
            delivery
        };
        if let Some(item) = pending {
            let by = if matches!(caller, Caller::Superagent { .. }) {
                "superagent"
            } else {
                "local"
            };
            let mut runtime = self
                .runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let resolution = self.router.attention.resolve(
                &item.id,
                by,
                Answer {
                    option: None,
                    text: Some(p.content.clone()),
                    updated_input: None,
                },
            );
            if let Err(error) = resolution {
                self.router
                    .record_send_failure(delivery, "fenced", &error.to_string())?;
                return Err(error);
            }
            if let Some((_, responder)) = runtime.pending_questions.remove(&item.id) {
                if responder.send(p.content.clone()).is_err() {
                    self.router
                        .record_send_failure(delivery, "uncertain", "回答通道已关闭")?;
                    return Err(Error::InvalidState("回答通道已关闭".into()));
                }
                self.router.set_turn(session, TurnState::Running)?;
            } else {
                self.router
                    .record_send_failure(delivery, "fenced", "提问应答通道已失效")?;
                return Err(Error::InvalidState("提问应答通道已失效".into()));
            }
        } else {
            self.router.dispatch_queued(session).await?;
        }
        if a.state == AS::Blocked {
            self.change_assignment(&caller, &a, AE::Answered, None)?;
        }
        self.mutate(
            self.event(
                &caller,
                &task,
                Some(a.id),
                EK::MessageSent,
                json!({"content":p.content,"delivery_id":format!("dl_{delivery}")}),
            ),
            |_| Ok(()),
        )?;
        self.collab_notice(
            &caller,
            &task,
            format!("向 {} 发送消息:{}", a.member, p.content),
        )
        .await?;
        Ok(format!("dl_{delivery}"))
    }
    pub(super) async fn switch_driver(
        &self,
        caller: Caller,
        task: TaskId,
        driver: Driver,
    ) -> Result<TaskInfo> {
        Self::require_me(&caller)?;
        let launch = self.launching.lock().await;
        let task = self.task_info(&task)?;
        if task.state.is_terminal() {
            return Err(Error::InvalidState("任务已结束".into()));
        }
        if driver == task.driver {
            return Ok(task);
        }
        let resume_auto = driver.auto_wake()
            && task.state == TS::Running
            && self.board_plan(&task.id)?.hold.is_none();
        let already_running = task
            .superagent_session
            .as_ref()
            .is_some_and(|s| self.host.is_running(s));
        if resume_auto {
            self.start_superagent(&task).await?;
        }
        let task_seq = id(task.id.as_str(), "t_")?;
        self.mutate(
            self.event(
                &caller,
                &task,
                None,
                if driver == Driver::Me {
                    EK::TaskTakenOver
                } else {
                    EK::TaskHandedOver
                },
                json!({"driver":driver}),
            ),
            |tx| {
                if tx.execute(
                    "UPDATE tasks SET driver=?,updated_at=? WHERE id=? AND ended_at IS NULL",
                    params![name(&driver)?, chrono::Utc::now().to_rfc3339(), task_seq],
                )? != 1
                {
                    return Err(Error::InvalidState("任务已结束".into()));
                }
                if driver == Driver::Me {
                    tx.execute(
                        "UPDATE session_prompts SET state='fenced',reason='切换为手动驱动' WHERE state IN ('pending','queued') AND session_id IN
                         (SELECT id FROM sessions WHERE task_id=? AND role='superagent')
                         AND json_extract(prompt,'$.source')='system'",
                        [task_seq],
                    )?;
                }
                Ok(())
            },
        )?;
        if driver != Driver::Me && resume_auto {
            if task.driver == Driver::Me && already_running {
                self.notify_superagent_handover(&task).await?;
            } else if !already_running {
                self.prompt_superagent(&task.id).await?;
            }
        }
        drop(launch);
        self.schedule().await?;
        self.task_info(&task.id)
    }
    pub(super) async fn ask_me_flow(&self, caller: Caller, p: AskMeParams) -> Result<AttentionId> {
        let task = self.task_info(&task_required(p.task)?)?;
        self.authorize_task(&caller, &task)?;
        if !matches!(caller, Caller::Superagent { .. }) {
            return Err(Error::Denied("只有 superagent 可以 ask_me".into()));
        }
        let item = self.task_attention(
            &task,
            AK::Question,
            &p.question,
            json!({"question":p.question,"context":p.context}),
            &[],
        )?;
        Ok(item.id)
    }
    pub(super) fn request_access_flow(
        &self,
        caller: Caller,
        p: RequestAccessParams,
    ) -> Result<String> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        self.authorize_task(&caller, &task)?;
        if !matches!(caller, Caller::Superagent { .. }) {
            return Err(Error::Denied("只有 superagent 可请求目录访问".into()));
        }
        self.mutate(
            self.event(&caller, &task, None, EK::AccessRequested, json!(p)),
            |_| Ok(()),
        )?;
        self.task_attention(
            &task,
            AK::AccessRequest,
            "申请登记访问路径",
            json!(p),
            &[("ack", "已读")],
        )?;
        Ok("需要我在配置中登记并热加载".into())
    }
    pub(super) fn board_view(&self) -> Result<Board> {
        let config = self.config.current();
        let tasks = self.list_task_rows(None, true)?;
        let mut board = Board {
            agents_running: self.host.running_count() as u32,
            running: vec![],
            queued: vec![],
            recent: vec![],
            teams: config.teams.keys().cloned().collect(),
            direct_sessions: self
                .router
                .list_sessions(None, None)?
                .iter()
                .filter(|s| s.task.is_none() && self.host.is_running(&s.id))
                .count() as u32,
            cursor: self.store.last_event_seq()?,
        };
        for task in tasks {
            if task.state.is_terminal() {
                if board.recent.len() < 20 {
                    board.recent.push(task);
                }
            } else if task.state == TS::New {
                board.queued.push(task);
            } else {
                board.running.push(self.task_tree(Caller::System, task.id)?);
            }
        }
        Ok(board)
    }
}

impl Orchestrator {
    pub(super) fn add_attention(&self, new: NewAttention) -> Result<AttentionItem> {
        self.router.attention.add_with(new, |tx, item| {
            if let Some(t)=&item.task {
                let seq=id(t.as_str(),"t_")?;
                let current=db::task_on(tx,&self.dirs,t)?;
                if current.state.is_terminal() && !matches!(item.kind, AK::MemoryProposal|AK::BreakerOpened) {
                    return Err(Error::InvalidState("任务已结束，待办失效".into()));
                }
                if current.state==TS::Running && let Some(reason)=db::pending_decision(tx,seq)? {
                    tx.execute("UPDATE tasks SET state='waiting_for_me',wait_reason=?,updated_at=? WHERE id=?",params![reason,chrono::Utc::now().to_rfc3339(),seq])?;
                    Store::append_event_on(tx,&self.event(&Caller::Superagent{task:t.clone(),session:current.superagent_session.clone().ok_or_else(||Error::InvalidState("缺少主会话".into()))?},&current,None,EK::TaskStateChanged,json!({"state":"waiting_for_me","reason":reason})))?;
                }
            }
            let mut event =
                BusinessEvent::new(EK::AttentionAdded, crate::store::events::Actor::System);
            event.team = item.team.clone();
            event.task = item.task.clone();
            event.assignment = item.assignment.clone();
            event.session = item.session.clone();
            event.data = json!({"item":item});
            Store::append_event_on(tx, &event)?;
            Ok(())
        })
    }
    pub(super) async fn answer_task_item(
        &self,
        caller: Caller,
        item: AttentionItem,
        answer: Answer,
    ) -> Result<AttentionItem> {
        Self::require_me(&caller)?;
        if item.kind == AK::Delegation {
            return Err(Error::InvalidParams("请通过分派或取消处理委派请求".into()));
        }
        let external = matches!(
            item.kind,
            AK::MemoryProposal | AK::MergeConfirm | AK::BreakerOpened
        ) || item.kind == AK::TaskWaiting
            && item
                .options
                .iter()
                .any(|o| matches!(o.id.as_str(), "recover" | "cancel" | "confirm_commit"));
        if !external {
            return self.complete_task_item(caller, item, answer).await;
        }
        let mut claim = self.router.attention.begin(&item.id, &answer)?;
        let result = self.complete_task_item(caller, item, answer).await;
        if let Err(error) = &result {
            if let Err(release) = claim.failed(
                &error.to_string(),
                matches!(error, Error::FreshSessionRequired(_)),
            ) {
                tracing::warn!(%release,"待办处理失败后无法更新提示");
            }
        } else {
            claim.complete();
        }
        result
    }

    async fn complete_task_item(
        &self,
        caller: Caller,
        item: AttentionItem,
        answer: Answer,
    ) -> Result<AttentionItem> {
        let option = answer.option.as_deref().unwrap_or_default();
        let attention = &self.router.attention;
        match item.kind {
            AK::MemoryProposal => {
                let proposal = item.payload["id"]
                    .as_str()
                    .ok_or_else(|| Error::InvalidParams("缺少提议 ID".into()))?;
                self.decide_memory(caller, proposal, option == "accept")
                    .await?;
                return attention.get(&item.id);
            }
            AK::BreakerOpened if option == "reset" => {
                let target = item.payload["target"]
                    .as_str()
                    .ok_or_else(|| Error::InvalidParams("缺少熔断对象".into()))?;
                self.reset_breaker(caller, target.to_owned()).await?;
                return attention.get(&item.id);
            }
            AK::TaskWaiting if option == "confirm_commit" => {
                let intent = item.payload["commit_intent"]
                    .as_i64()
                    .ok_or_else(|| Error::InvalidState("缺少提交意图".into()))?;
                self.confirm_commit(intent).await?;
                self.resolve_notices(&caller, std::slice::from_ref(&item), option)?;
                self.schedule().await?;
                return attention.get(&item.id);
            }
            AK::TaskWaiting if matches!(option, "recover" | "recover_fresh" | "cancel") => {
                let task = task_required(item.task.clone())?;
                if option == "cancel" {
                    self.end_task_flow(caller, task, TE::Cancelled, "已取消".into())
                        .await?;
                } else {
                    self.recover_task_flow(caller, task, option == "recover_fresh")
                        .await?;
                }
                return attention.get(&item.id);
            }
            _ => {}
        }
        let task = item.task.as_ref().map(|t| self.task_info(t)).transpose()?;
        if let Some(t) = &task
            && t.state.is_terminal()
            && !matches!(item.kind, AK::AssignmentEnded | AK::AccessRequest)
        {
            return Err(Error::InvalidState("任务已经结束".into()));
        }
        let mut deferred = false;
        let mut resumed = false;
        if item.kind == AK::MergeConfirm && option == "merge" {
            let task = task
                .as_ref()
                .ok_or_else(|| Error::InvalidState("缺少任务".into()))?;
            if task.recovery_pending {
                return Err(Error::InvalidState("请先恢复任务再合并".into()));
            }
            let ids: Vec<AssignmentId> =
                serde_json::from_value(item.payload["assignments"].clone())?;
            let mut rows = self.task_assignments(&task.id)?;
            self.refresh_merges(task, &mut rows).await?;
            let mut remaining = Vec::new();
            for aid in ids {
                if !rows.iter().any(|a| a.id == aid && a.merged) {
                    remaining.push(aid);
                }
            }
            if !remaining.is_empty() {
                self.merge_assignments(&task.id, &remaining, Some(&item.id))
                    .await?;
            }
        }
        let by = match &caller {
            Caller::Me { device } => device.as_str(),
            _ => "system",
        };
        let resolved =
            self.router
                .attention
                .resolve_with(&item.id, by, answer.clone(), |tx, item| {
                    let mut event = BusinessEvent::new(EK::AttentionResolved, db::actor(&caller));
                    event.team = item.team.clone();
                    event.task = item.task.clone();
                    event.assignment = item.assignment.clone();
                    event.data = json!({"id":item.id,"by":by,"answer":answer});
                    Store::append_event_on(tx, &event)?;
                    if let Some(task) = task.as_ref() {
                        let seq = id(task.id.as_str(), "t_")?;
                        let t = db::task_on(tx, &self.dirs, &task.id)?;
                        if t.state.is_terminal() {
                            return Err(Error::InvalidState("任务已经结束".into()));
                        }
                        let reason = db::pending_decision(tx, seq)?;
                        if !t.recovery_pending
                            && t.state == TS::WaitingForMe
                            && matches!(t.wait_reason.as_deref(), Some("等待回答" | "等待合并确认"))
                        {
                            let state = if reason.is_some() {
                                TS::WaitingForMe
                            } else {
                                TS::Running
                            };
                            resumed = state == TS::Running;
                            tx.execute(
                                "UPDATE tasks SET state=?,wait_reason=?,updated_at=? WHERE id=?",
                                params![
                                    name(&state)?,
                                    reason,
                                    chrono::Utc::now().to_rfc3339(),
                                    seq
                                ],
                            )?;
                            Store::append_event_on(
                                tx,
                                &self.event(
                                    &caller,
                                    task,
                                    None,
                                    EK::TaskStateChanged,
                                    json!({"state":state,"reason":reason,"answer":answer}),
                                ),
                            )?;
                        }
                        deferred = item.kind == AK::Question
                            && (t.recovery_pending
                                || item.assignment.is_none() && t.driver.auto_wake());
                        if deferred {
                            tx.execute(
                                "UPDATE attention SET deferred=1 WHERE id=?",
                                [id(item.id.as_str(), "n_")?],
                            )?;
                        }
                    }
                    Ok(())
                })?;
        if let Some(task) = task {
            match item.kind {
                AK::MergeConfirm if option == "merge" => {}
                AK::Question if deferred => {}
                AK::MergeConfirm => {
                    if let Err(error) = self
                        .wake_driver(
                            &task,
                            wake::Wake::Notice {
                                text: "合并提议已拒绝".into(),
                            },
                        )
                        .await
                    {
                        tracing::warn!(%error,"拒绝决定已生效，通知驱动方失败");
                    }
                }
                AK::Question => {
                    let text = answer.text.or(answer.option).unwrap_or_default();
                    if let Some(a) = item.assignment {
                        self.send_message_flow(
                            caller,
                            SendMessageParams {
                                idempotency_key: None,
                                assignment: a,
                                content: text,
                            },
                        )
                        .await?;
                    } else {
                        self.wake_driver(
                            &task,
                            wake::Wake::Answer {
                                question: item.title,
                                answer: text,
                            },
                        )
                        .await?;
                    }
                }
                _ => {}
            }
        }
        if resumed {
            self.schedule().await?;
            if let Some(t) = resolved.task.as_ref() {
                for s in self.router.list_sessions(None, Some(t))? {
                    if self.host.is_running(&s.id) {
                        self.flush_wakes(&s.id).await?;
                        self.router.dispatch_queued(&s.id).await?;
                    }
                }
            }
        }
        Ok(resolved)
    }
}

impl Orchestrator {
    pub async fn propose_memory(
        &self,
        session: &SessionId,
        params: crate::memory::ProposeParams,
    ) -> Result<crate::memory::Proposal> {
        self.propose_to_block(session, params, Default::default())
            .await
    }
    pub async fn propose_to_block(
        &self,
        session: &SessionId,
        params: crate::memory::ProposeParams,
        destination: crate::memory::Destination,
    ) -> Result<crate::memory::Proposal> {
        let info = self.router.get_session(session)?;
        if info.role == SessionRole::Superagent
            && let Some(task) = &info.task
        {
            self.authorize_task(
                &Caller::Superagent {
                    task: task.clone(),
                    session: session.clone(),
                },
                &self.task_info(task)?,
            )?;
        }
        let review = self.investigation(session)?;
        if let Some(r) = &review
            && (destination.block.as_ref() != Some(&r.block)
                || destination
                    .key
                    .as_deref()
                    .is_none_or(|k| k != r.key && format!("{k}.md") != r.key)
                || destination.version.as_ref() != Some(&r.version)
                || destination.create)
        {
            return Err(Error::Denied("来源复核只能修订本次选定的原条目".into()));
        }
        let proposal = self
            .session_memory(session)?
            .propose_from(
                &info.team,
                info.task.as_ref(),
                info.assignment.as_ref(),
                Some(&info.member),
                params,
                destination,
            )
            .await?;
        let mut event = BusinessEvent::new(
            EK::MemoryProposed,
            if info.role == SessionRole::Superagent {
                crate::store::events::Actor::Superagent
            } else {
                crate::store::events::Actor::Member
            },
        );
        if let Some(r) = review {
            self.store.conn().execute("UPDATE memory_reviews SET result=json_set(result,'$.status','待审修订','$.proposal',?) WHERE team=? AND block=? AND binding=? AND entry=? AND fingerprint=? AND json_extract(result,'$.status')='已交管理员'",
                params![proposal.id,info.team.as_str(),r.block,r.binding,r.key,r.fingerprint])?;
        }
        event.team = Some(info.team.clone());
        event.task = info.task.clone();
        event.assignment = info.assignment.clone();
        event.session = Some(session.clone());
        event.data = json!(proposal);
        self.store.append_event(&event)?;
        Ok(proposal)
    }
    pub async fn decide_memory(
        &self,
        caller: Caller,
        proposal: &str,
        accept: bool,
    ) -> Result<MemoryDecisionResult> {
        self.review_memory(caller, proposal, accept, None).await
    }
    pub async fn review_memory(
        &self,
        caller: Caller,
        proposal: &str,
        accept: bool,
        edits: Option<&crate::memory::DraftEdits>,
    ) -> Result<MemoryDecisionResult> {
        Self::require_me(&caller)?;
        if accept {
            self.sync_review_source(&caller, proposal).await?;
        }
        let _decision = self.memory_decisions.lock().await;
        self.apply_review_locked(caller, proposal, accept, edits)
            .await
    }
    pub(super) async fn apply_review_locked(
        &self,
        caller: Caller,
        proposal: &str,
        accept: bool,
        edits: Option<&crate::memory::DraftEdits>,
    ) -> Result<MemoryDecisionResult> {
        // 未核对完成前禁止丢弃原稿或改变回退依据。
        let pending = {
            let conn = self.store.conn();
            conn.prepare("SELECT id,data FROM intents WHERE kind='memory_decide' AND json_extract(data,'$.proposal')=? ORDER BY id")?
                .query_map([proposal],|r|Ok((r.get::<_,i64>(0)?,db::decode::<Value>(r.get(1)?)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        for (intent, data) in pending {
            self.reconcile_review_intent(intent, &data).await?;
            if let Some(done) = self.memory.decision(proposal)? {
                if done != accept {
                    return Err(Error::InvalidState("归档已经完成，不能反向处理".into()));
                }
                return self.memory_decision_result(&caller, proposal, accept).await;
            }
        }
        if let Some(done) = self.memory.decision(proposal)? {
            if done != accept {
                return Err(Error::InvalidState("归档已经完成，不能反向处理".into()));
            }
            return self.memory_decision_result(&caller, proposal, accept).await;
        }
        if let Some(edits) = edits {
            self.memory.edit_draft(proposal, edits).await?;
        }
        let draft = self
            .memory
            .proposals(None)
            .await?
            .into_iter()
            .find(|d| d.id == proposal)
            .ok_or_else(|| Error::NotFound(format!("草稿 {proposal}")))?;
        let target = self.memory.review_target(&draft)?;
        if accept {
            self.memory.check_archive_target(&draft).await?;
        }
        let data = json!({"proposal":proposal,"accept":accept,"target":target});
        let intent = self.intent("memory_decide", data.clone())?;
        if let Err(error) = self.memory.decide(proposal, accept).await {
            // 校验失败尚未改动记忆,不要把已拒绝的尝试留作重启后待执行动作。
            if matches!(
                error,
                Error::InvalidParams(_)
                    | Error::InvalidState(_)
                    | Error::Denied(_)
                    | Error::NotFound(_)
            ) {
                self.intent_done(intent)?;
            } else {
                self.reconcile_review_intent(intent, &data).await?;
                if self.memory.decision(proposal)? == Some(accept) {
                    return self.memory_decision_result(&caller, proposal, accept).await;
                }
            }
            return Err(error);
        }
        self.finish_memory_decision(&caller, proposal, accept, intent)?;
        self.memory_decision_result(&caller, proposal, accept).await
    }
    async fn memory_decision_result(
        &self,
        caller: &Caller,
        proposal: &str,
        accept: bool,
    ) -> Result<MemoryDecisionResult> {
        let mut result = MemoryDecisionResult {
            decided: true,
            archived: accept,
            pushed: false,
            push_error: None,
        };
        if accept
            && matches!(caller, Caller::Me { .. })
            && let Some(receipt) = self.memory.decision_receipt(proposal)?
        {
            match self.memory.push_proposal(&receipt.proposal).await {
                Ok(pushed) => result.pushed = pushed,
                Err(error) => result.push_error = Some(error.to_string()),
            }
        }
        Ok(result)
    }
    pub(super) fn finish_memory_decision(
        &self,
        caller: &Caller,
        proposal: &str,
        accept: bool,
        intent: i64,
    ) -> Result<()> {
        let pending = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .find(|i| i.kind == AK::MemoryProposal && i.payload["id"] == proposal);
        let recorded: bool = self.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM events WHERE kind='memory_decided' AND json_extract(data,'$.proposal')=?)", [proposal], |r|r.get(0))?;
        if recorded {
            return self.intent_done(intent);
        }
        let mut event = BusinessEvent::new(EK::MemoryDecided, db::actor(caller));
        event.data = json!({"proposal":proposal,"accept":accept});
        if let Some(receipt) = self.memory.decision_receipt(proposal)? {
            event.team = receipt.proposal.team;
            event.task = receipt.proposal.task;
            event.assignment = receipt.proposal.assignment;
        }
        if let Some(item) = pending {
            event.team = item.team.clone();
            event.task = item.task.clone();
            event.assignment = item.assignment.clone();
            let by = match &caller {
                Caller::Me { device } => device.as_str(),
                _ => "system",
            };
            self.router.attention.resolve_with(
                &item.id,
                by,
                Answer {
                    option: Some(if accept { "accept" } else { "reject" }.into()),
                    text: None,
                    updated_input: None,
                },
                |tx, item| {
                    Store::append_event_on(tx, &event)?;
                    let mut resolved = BusinessEvent::new(EK::AttentionResolved, db::actor(caller));
                    resolved.team = item.team.clone();
                    resolved.task = item.task.clone();
                    resolved.data = json!({"item":item});
                    Store::append_event_on(tx, &resolved)?;
                    tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
                    Ok(())
                },
            )?;
        } else {
            self.mutate(event, |tx| {
                tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
                Ok(())
            })?;
        }
        self.intent_done(intent)?;
        Ok(())
    }
    pub async fn get_team(&self, caller: Caller) -> Result<Value> {
        let task = match &caller {
            Caller::Superagent { task, .. } => {
                let info = self.task_info(task)?;
                self.authorize_task_lookup(&caller, &info)?;
                info
            }
            Caller::Member { task, .. } => self.task_info(task)?,
            _ => return Err(Error::Denied("此工具需要任务身份".into())),
        };
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let roots: serde_json::Map<String, Value> = team
            .roots
            .iter()
            .map(|(name, root)| {
                (
                    name.clone(),
                    json!({"path":root.path,"max_access":root.max_access}),
                )
            })
            .collect();
        let members:Vec<Value>=team.members.iter().map(|m|json!({"member":m.id,"description":config.global.description_of(m),"add_dirs":m.external_access(team),"role":m.role,"tools":m.tools,"allow_delegate":m.role.is_none() && m.allow_delegate,"skills":m.skills,"skill_sources":m.skill_sources})).collect();
        Ok(
            json!({"team":task.team,"task":task.id,"driver":task.driver,"rules":team.rules_text.clone(),"task_dir":self.dirs.task(&task.team,&task.id),"roots":roots,"members":members}),
        )
    }
}
