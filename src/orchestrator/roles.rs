//! 按位置查询和替换实际运行中的实例。确认值只在本次 daemon 生命周期内有效。
use super::{
    Caller, MemberId, Orchestrator, SessionId, TaskInfo, TeamId, assign_flow, db::id, preview,
};
use crate::{
    Error, Result,
    config::{Config, TeamConfig, TeamEntry},
    engine,
    host::{
        SessionRole,
        snapshot::{definition, signature},
    },
    ids::{AssignmentId, InstanceId},
    router::{NewSession, SessionInfo},
    skills::Selection,
    store::events::{Actor, BusinessEvent, EventKind as EK},
    workspace::{access, shared, worktree},
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reload {
    team: TeamId,
    member: MemberId,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    session: SessionId,
    expected: String,
}

/// 末次投递号可识别“空闲 → 新一轮 → 空闲”。不绑定流式正文、临时模型或别的实例。
#[derive(Serialize, PartialEq)]
struct Position {
    generation: i64,
    turn: Option<String>,
    assignment: Option<AssignmentId>,
    last_delivery: i64,
}

impl Position {
    fn read(conn: &Connection, info: &SessionInfo) -> Result<Self> {
        Ok(conn.query_row(
            "SELECT s.generation,s.turn_id,
             (SELECT max(a.id) FROM assignments a WHERE a.session_id=s.id AND a.state IN ('running','waiting','blocked')),
             coalesce((SELECT max(p.id) FROM session_prompts p WHERE p.session_id=s.id),0)
             FROM sessions s LEFT JOIN tasks t ON t.id=s.task_id
             WHERE s.id=? AND NOT s.user_closed AND s.closed_at IS NULL AND s.team=? AND s.member=?
             AND (s.task_id IS NULL OR (t.ended_at IS NULL AND s.cycle=t.cycle))",
            params![id(info.id.as_str(),"s_")?,info.team.as_str(),info.member.as_str()],
            |row| Ok(Self {generation:row.get(0)?,turn:row.get(1)?,
                assignment:row.get::<_,Option<i64>>(2)?.map(AssignmentId::from_seq),
                last_delivery:row.get(3)?})
        )?)
    }
}

/// 差异只展示受控标识和计数，提示词、MCP 环境、命令、目录及凭据值不出现在结果中。
fn display(field: &str, value: Option<&Value>) -> Value {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Value::Null;
    };
    let labels = |names: Vec<&str>| {
        if names.is_empty() {
            json!("无")
        } else {
            json!(names.join("、"))
        }
    };
    match (field, value) {
        (_, Value::Bool(v)) => json!(if *v { "开启" } else { "关闭" }),
        ("engine" | "model" | "mode" | "thinking", Value::String(_)) => value.clone(),
        ("description" | "system_prompt" | "rules", Value::String(s)) => {
            json!(format!("{} 字（正文已隐藏）", s.chars().count()))
        }
        ("skills" | "preload", Value::Array(values)) => {
            labels(values.iter().filter_map(Value::as_str).collect())
        }
        ("env" | "mcp" | "add_dirs" | "roots", Value::Object(values)) => {
            labels(values.keys().map(String::as_str).collect())
        }
        ("tools" | "members" | "memory_blocks", Value::Array(values)) => {
            labels(values.iter().filter_map(|v| v[0].as_str()).collect())
        }
        ("skill_versions", Value::Object(_)) => {
            let mut versions = vec![];
            if let Some(items) = value["digests"].as_object() {
                for (skill, digest) in items {
                    if let Some(id) = digest
                        .as_str()
                        .and_then(|s| s.strip_prefix("sha256:"))
                        .and_then(|s| s.get(..12))
                    {
                        versions.push(format!("{skill} · {id}"));
                    }
                }
            }
            if let Some(missing) = value["missing"].as_array() {
                versions.extend(
                    missing
                        .iter()
                        .filter_map(Value::as_str)
                        .map(|id| format!("{id} · 缺失")),
                );
            }
            if versions.is_empty() {
                json!("无")
            } else {
                json!(versions.join("、"))
            }
        }
        (_, Value::Array(list)) => json!(format!("{} 项", list.len())),
        _ => json!("已隐藏"),
    }
}

fn differences(before: &Value, after: &Value) -> Vec<Value> {
    let fields = [before, after]
        .into_iter()
        .filter_map(Value::as_object)
        .flat_map(|v| v.keys())
        .collect::<BTreeSet<_>>();
    fields.into_iter()
        .filter(|key| before.get(*key) != after.get(*key))
        .map(|field| {
            json!({"field":field,"before":display(field,before.get(field)),"after":display(field,after.get(field))})
        }).collect()
}

struct Inspection {
    view: Value,
    position: Position,
    token: Option<String>,
    ready: bool,
}

fn rejected(session: &SessionId, code: &str) -> Value {
    let message = match code {
        "stale_target" => "目标或待应用的版本已变化，请重新确认",
        "broken_team" => "项目配置异常，请修复并重读配置",
        _ => "请核对实例归属、引擎能力、角色授权、技能、档案与工作目录",
    };
    json!({"session":session,"status":"rejected","error":{"code":code,"message":message}})
}

fn failed(session: &SessionId, code: &str, message: &str) -> Value {
    json!({"session":session,"status":"start_failed","error":{"code":code,"message":message}})
}

fn launch_failed(session: &SessionId) -> Value {
    failed(
        session,
        "launch_failed",
        "原实例已停止，未能启动新会话，请检查配置与工作目录",
    )
}

impl Orchestrator {
    pub(super) fn awaiting_role_instruction(
        &self,
        task: &TaskInfo,
        member: &MemberId,
    ) -> Result<bool> {
        Ok(self.store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM roles_awaiting_input WHERE task_id=? AND cycle=? AND member=?)",
            params![id(task.id.as_str(),"t_")?,task.cycle,member.as_str()],|r|r.get(0))?)
    }

    fn role_token(
        &self,
        info: &SessionInfo,
        position: &Position,
        fields: &Value,
    ) -> Result<String> {
        let mut nonces = self
            .role_nonces
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !nonces.contains_key(&info.team) {
            let mut random = [0; 32];
            getrandom::fill(&mut random)
                .map_err(|_| Error::InvalidState("无法签发实例确认值".into()))?;
            nonces.insert(info.team.clone(), random);
        }
        signature(&json!([
            nonces[&info.team],
            info.team,
            info.id,
            info.member,
            info.role,
            info.task,
            info.cycle,
            position,
            fields
        ]))
    }

    fn check_position(&self, info: &SessionInfo, team: &TeamConfig) -> Result<()> {
        let dirs = &self.dirs;
        team.role(info.member.as_str())?;
        if self.router.is_stopping() {
            return Err(Error::InvalidState("服务正在退出".into()));
        }
        if info.role == SessionRole::MemoryCurator {
            self.live_curator(&info.team, &info.id)?;
            if self.curator_archive_error(&info.team)?.is_some() {
                return Err(Error::InvalidState("请先核对管理员档案".into()));
            }
            access::owned_dir(
                dirs,
                &dirs.curation_work(&info.team, &info.member, &info.id),
                false,
            )?;
            return Ok(());
        }
        if let Some(task) = &info.task {
            let record = self.task_info(task)?;
            if record.team != info.team
                || Some(record.cycle) != info.cycle
                || record.recovery_pending
                || record.state.is_terminal()
                || self
                    .member_breaker(&info.team, info.member.as_str())?
                    .is_some()
            {
                return Err(Error::InvalidState("任务当前不能启动实例".into()));
            }
            let tid = id(task.as_str(), "t_")?;
            if self.store.conn().query_row(
                "SELECT merging FROM task_boards WHERE task_id=?",
                [tid],
                |r| r.get::<_, bool>(0),
            )? {
                return Err(Error::InvalidState("工作树正在合并".into()));
            }
            let root = worktree::task_root(dirs, &info.team, task)?;
            let cwd = if info.role == SessionRole::Superagent {
                if record.superagent_session.as_ref() != Some(&info.id) {
                    return Err(Error::InvalidState("带队人已变化".into()));
                }
                root.clone()
            } else {
                assign_flow::check_template(&self.store.conn(), tid, team, &info.member)?;
                access::owned_dir(dirs, &dirs.task_home(&info.team, task, &info.member), false)?
            };
            if cwd != info.cwd {
                return Err(Error::Denied("会话工作目录与登记不符".into()));
            }
            shared::task_instructions(&root, task, &info.member, &cwd)?;
        } else if info.role != SessionRole::Direct
            || access::direct_dir(dirs, &info.team, &info.cwd)? != info.cwd
        {
            return Err(Error::Denied("直接会话工作目录不符".into()));
        }
        if let Some(member) = team.member(info.member.as_str()) {
            access::session_dirs(dirs, team, member, info.task.as_ref())?;
            access::check_tree(&info.cwd)?;
        }
        Ok(())
    }

    fn inspect_instance(&self, info: &SessionInfo, config: &Config) -> Result<Inspection> {
        let position = Position::read(&self.store.conn(), info)?;
        let startup = self.host.startup(&info.id)?;
        if startup.generation != position.generation {
            return Err(Error::InvalidState("会话代次已变化".into()));
        }
        let mut view = json!({"session":info.id,"scenario":info.role,"task":info.task,"cycle":info.cycle,
            "turn":position.turn,"assignment":position.assignment,"needs_reload":null,"changes":[],"issues":[],"expected":null});
        let Ok(team) = config.team(&info.team) else {
            view["issues"] = json!([preview::issue(
                "broken_team",
                "本组配置异常，请先修复并重读配置",
                "team"
            )]);
            return Ok(Inspection {
                view,
                position,
                token: None,
                ready: false,
            });
        };
        let member = info.member.as_str();
        let role = team.role(member)?;
        let caps = preview::capabilities_for(Some(&self.host), config, &role.engine);
        let mut issues = preview::capability_issues(
            info.role,
            caps,
            team.member(member).is_some_and(|m| !m.mcp.is_empty()),
        );
        let Ok(selected) = Selection::resolve(&self.dirs, config, team, member) else {
            view["issues"] = json!([preview::issue(
                "skill_missing",
                "技能快照不可用，请核对导入结果",
                "skills"
            )]);
            return Ok(Inspection {
                view,
                position,
                token: None,
                ready: false,
            });
        };
        preview::skill_details(team, member, &selected, caps, &mut issues);
        issues.extend(preview::environment_issues(role));
        let current = definition(config, &info.team, member, info.role, &selected)?;
        let changes = differences(&startup.fields, &current);
        let token = self.role_token(info, &position, &current)?;
        let mut ready = !issues.iter().any(|i| {
            matches!(
                i["code"].as_str(),
                Some("skill_missing" | "capability_conflict" | "precheck_failed")
            )
        });
        if let Err(error) = self.check_position(info, team) {
            let (field, message) = if info.role == SessionRole::MemoryCurator
                && self.curator_archive_error(&info.team)?.is_some()
            {
                ("archive", "管理员档案尚未核对")
            } else {
                ("workspace", "请核对工作目录、任务状态和当前授权")
            };
            tracing::debug!(event="role.check_position",session_id=%info.id,error_code=error.code());
            issues.push(preview::issue("precheck_failed", message, field));
            ready = false;
        }
        view["needs_reload"] = json!(!changes.is_empty());
        view["changes"] = json!(changes);
        view["issues"] = json!(issues);
        if ready {
            view["expected"] = json!(token);
        }
        Ok(Inspection {
            view,
            position,
            token: Some(token),
            ready,
        })
    }

    pub fn role_instances(&self, caller: Caller, team: TeamId, member: MemberId) -> Result<Value> {
        if !matches!(caller, Caller::Me { .. }) {
            return Err(Error::Denied("仅用户可查询或重载实例".into()));
        }
        let config = self.config.current();
        if !matches!(config.teams.get(&team), Some(TeamEntry::Broken { .. })) {
            config.team(&team)?.role(member.as_str())?;
        }
        let mut items = vec![];
        let mut instances = self.host.instances();
        instances.sort_by_key(|i| crate::store::seq_of(i.session.as_str()));
        for live in instances
            .into_iter()
            .filter(|i| i.team == team && i.instance.member == member)
        {
            let info = self.router.get_session(&live.session)?;
            match self.inspect_instance(&info, &config) {
                Ok(result) => items.push(result.view),
                Err(_)
                    if !self.host.is_running(&live.session)
                        || self.session_was_closed(&live.session)? =>
                {
                    continue;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(Value::Array(items))
    }

    pub async fn reload_roles(&self, caller: Caller, params: Reload) -> Result<Value> {
        if !matches!(caller, Caller::Me { .. }) {
            return Err(Error::Denied("仅用户可查询或重载实例".into()));
        }
        let mut seen = BTreeSet::new();
        if params.targets.is_empty()
            || params.targets.iter().any(|t| {
                t.expected.trim().is_empty()
                    || id(t.session.as_str(), "s_").is_err()
                    || !seen.insert(t.session.as_str())
            })
        {
            return Err(Error::InvalidParams(
                "请逐项提供唯一的会话和非空的重载确认值".into(),
            ));
        }
        let mut results = vec![];
        for target in params.targets {
            let start = Instant::now();
            let info = self
                .router
                .get_session(&target.session)
                .ok()
                .filter(|s| s.team == params.team && s.member == params.member);
            let result = match self
                .replace_instance(&params.team, &params.member, &target)
                .await
            {
                Ok(result) => result,
                Err(error) => {
                    tracing::warn!(event="role.reload_error",session_id=%target.session,error_code=error.code());
                    // 只有预检阶段会把错误传到这里。并发关闭不算本次操作停止了目标。
                    rejected(&target.session, "precheck_failed")
                }
            };
            let stage = match (result["status"].as_str(), result["error"]["code"].as_str()) {
                (Some("rejected"), _) => "precheck",
                (Some("start_failed"), Some("archive_error")) => "archive",
                (Some("start_failed"), _) => "launch",
                _ => "complete",
            };
            tracing::info!(event="role.reload",stage,team=%params.team,member=%params.member,session_id=%target.session,
                task_id=info.as_ref().and_then(|s|s.task.as_ref()).map(|task| task.as_str()),cycle=info.as_ref().and_then(|s|s.cycle),
                new_session=result["new_session"].as_str(),status=result["status"].as_str(),error_code=result["error"]["code"].as_str(),
                elapsed_ms=start.elapsed().as_millis() as u64);
            results.push(result);
        }
        Ok(Value::Array(results))
    }

    async fn check_engine(
        &self,
        config: &Config,
        team: &TeamConfig,
        info: &SessionInfo,
    ) -> Result<()> {
        let role = team.role(info.member.as_str())?;
        let engine = config
            .global
            .engines
            .get(&role.engine)
            .ok_or_else(|| Error::Config("引擎未登记".into()))?;
        let adapter = engine::build_adapter_in(engine, Some(&self.dirs));
        let (caps, health) = tokio::time::timeout(Duration::from_secs(30), async {
            Ok::<_, Error>((adapter.capabilities().await?, adapter.self_check().await))
        })
        .await
        .map_err(|_| Error::InvalidState("引擎自检超时".into()))??;
        let mcp = team
            .member(info.member.as_str())
            .is_some_and(|m| !m.mcp.is_empty());
        if !health.ok || !preview::capability_issues(info.role, Some(caps), mcp).is_empty() {
            return Err(Error::InvalidState("引擎自检或能力检查未通过".into()));
        }
        Ok(())
    }

    /// 在事务中先标记原投递，再改变会话代次，保留逐项原因和原轮次。
    fn seal_for_reload(&self, info: &SessionInfo, confirmed: &Position) -> Result<()> {
        use crate::{
            router::{
                Push,
                attention::{Answer, Attention, CloseReason},
            },
            store::Store,
        };
        let sid = id(info.id.as_str(), "s_")?;
        let mut runtime = self
            .runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.router.seal_session_with(&info.id,|tx,pushes| {
            if tx.query_row("SELECT EXISTS(SELECT 1 FROM busy_hook_sessions WHERE id=?)",[sid],|r|r.get::<_,bool>(0))? {
                return Err(Error::InvalidState("请等待成员的准备、检查和收尾钩子结束".into()));
            }
            if Position::read(tx,info)? != *confirmed || !self.host.is_running(&info.id) {
                return Err(Error::InvalidState("确认后会话状态已变化".into()));
            }
            tx.execute(
                "UPDATE session_prompts SET state=CASE WHEN state='in_flight' THEN 'uncertain' ELSE 'fenced' END,
                 reason='role_reloaded',retry_allowed=0 WHERE session_id=? AND state IN ('pending','queued','in_flight')",
                [sid])?;
            tx.execute("UPDATE session_prompts SET retry_allowed=0 WHERE session_id=? AND retry_allowed",[sid])?;
            tx.execute("INSERT INTO role_reloads(session_id,assignment_id) VALUES(?,?)",
                params![sid,confirmed.assignment.as_ref().map(|a|id(a.as_str(),"a_")).transpose()?])?;
            let ids = tx.prepare("SELECT id FROM attention WHERE session_id=? AND kind IN ('permission','question') AND resolved_at IS NULL")?
                .query_map([sid], |row|Ok(crate::ids::AttentionId::from_seq(row.get(0)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for aid in ids {
                let mut item = Attention::read(tx,&aid)?;
                let answer = Answer {option:None,text:Some("角色已重载，原会话已结束".into()),updated_input:None};
                if let Some(card) = Attention::close_on(tx,&mut item,"system",answer,CloseReason::SessionEnded)? {
                    pushes.push(Push::SessionEvent(Arc::new(card)));
                }
                let mut event = BusinessEvent::new(EK::AttentionResolved,Actor::System);
                event.team = Some(info.team.clone());
                event.task = info.task.clone();
                event.session = Some(info.id.clone());
                event.assignment = item.assignment.clone();
                event.data = json!({"id":aid,"reason":"session_ended"});
                Store::append_event_on(tx,&event)?;
                pushes.push(Push::AttentionResolved(Arc::new(item)));
            }
            if let (Some(task),Some(a)) = (&info.task,&confirmed.assignment) {
                let tid = id(task.as_str(),"t_")?;
                let aid = id(a.as_str(),"a_")?;
                let prior:String = tx.query_row("SELECT state FROM assignments WHERE id=?",[aid],|r|r.get(0))?;
                let changed = tx.execute(
                    "UPDATE assignments SET state='interrupted',wait_reason='role_reloaded',ended_at=?
                     WHERE id=? AND session_id=? AND task_id=? AND state IN ('running','waiting','blocked')",
                    params![chrono::Utc::now().to_rfc3339(),aid,sid,tid])?;
                if changed!=1 {return Err(Error::InvalidState("目标分派已变化".into()));}
                let mut event = BusinessEvent::new(EK::AssignmentStateChanged,Actor::Me);
                event.task = Some(task.clone());
                event.team = Some(info.team.clone());
                event.session = Some(info.id.clone());
                event.assignment = Some(a.clone());
                event.data = json!({"from":prior,"state":"interrupted","reason":"role_reloaded"});
                Store::append_event_on(tx,&event)?;
                // 不使用崩溃中断的全板暂停分支。
                tx.execute("UPDATE task_boards SET revision=revision+1 WHERE task_id=?",[tid])?;
                super::board::record_phases(tx,tid)?;
            }
            let mut event = BusinessEvent::new(EK::SessionClosed,Actor::Me);
            event.task = info.task.clone();
            event.team = Some(info.team.clone());
            event.session = Some(info.id.clone());
            event.data = json!({"reason":"role_reloaded","cycle":info.cycle});
            let seq=Store::append_event_on(tx,&event)?;
            if let Some(task) = &info.task {
                pushes.push(Push::TaskUpdated {task:task.clone(),seq});
            }
            pushes.push(Push::BoardUpdated {seq});
            Ok(())
        })?;
        runtime
            .pending_permissions
            .retain(|_, (s, _)| s != &info.id);
        runtime.pending_questions.retain(|_, (s, _)| s != &info.id);
        Ok(())
    }

    async fn replacement(&self, info: &SessionInfo, config: &Arc<Config>) -> Result<SessionId> {
        match info.role {
            SessionRole::MemoryCurator => return self.new_curator(config, &info.team).await,
            SessionRole::Superagent => {
                let task = info
                    .task
                    .as_ref()
                    .ok_or_else(|| Error::InvalidState("缺少带队人任务".into()))?;
                let mut task = self.task_info(task)?;
                // 清空恢复候选，即便引擎支持 resume 也只能建立全新会话。
                task.superagent_session = None;
                return self.start_lead(config, &task, true).await;
            }
            _ => (),
        }
        let next = self.router.create_session(NewSession {
            team: info.team.clone(),
            task: info.task.clone(),
            role: info.role,
            instance: InstanceId {
                member: info.member.clone(),
                index: 1,
            },
            engine: config
                .team(&info.team)?
                .role(info.member.as_str())?
                .engine
                .clone(),
            cwd: info.cwd.clone(),
            title: Some(info.title.clone()),
        })?;
        let start = if info.role == SessionRole::Direct {
            self.launch_direct(config, &next, None, false).await
        } else {
            self.ensure_member_chat(config, &next, false, true).await
        };
        if let Err(e) = start {
            self.router.seal_session(&next.id, |_| Ok(()))?;
            return Err(e);
        }
        Ok(next.id)
    }

    async fn replace_instance(
        &self,
        team: &TeamId,
        member: &MemberId,
        target: &Target,
    ) -> Result<Value> {
        let sid = &target.session;
        let reject = |code: &str| Ok(rejected(sid, code));
        let first = self.config.current();
        if matches!(first.teams.get(team), Some(TeamEntry::Broken { .. })) {
            return reject("broken_team");
        }
        let Ok(info) = self.router.get_session(sid) else {
            return reject("stale_target");
        };
        if &info.team != team || &info.member != member {
            return reject("precheck_failed");
        }
        if !self.host.is_running(sid) || self.session_was_closed(sid)? {
            return reject("stale_target");
        }
        let group = first.team(team)?;
        let before = self.inspect_instance(&info, &first)?;
        if before
            .token
            .as_ref()
            .is_some_and(|token| token != &target.expected)
        {
            return reject("stale_target");
        }
        if !before.ready || self.check_engine(&first, group, &info).await.is_err() {
            return reject("precheck_failed");
        }

        // 网络探测在编排锁外完成。锁内重读位置与版本，直到新实例固定副本前不切换这些来源。
        let sources = group
            .selected_skills(member.as_str())
            .0
            .iter()
            .filter_map(|s| s.split_once('/').map(|p| p.0))
            .collect::<BTreeSet<_>>();
        let mut publications = Vec::new();
        for source in sources {
            publications.push(
                self.memory
                    .lock(format!("skill-source:{source}"))
                    .lock_owned()
                    .await,
            );
        }
        let _schedule = self.scheduling.lock().await;
        let _launch = self.launching.lock().await;
        let _curator = if info.role == SessionRole::MemoryCurator {
            Some(self.curator_guard(team).await)
        } else {
            None
        };
        let operation = self.router.operation(sid);
        let _operation = operation.lock().await;
        // 复查到封存是一次同步操作，不能在这个间隙发布配置或使项目进入异常状态。
        let (config, info) = {
            let _reload = self
                .reloading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let config = self.config.current();
            if matches!(config.teams.get(team), Some(TeamEntry::Broken { .. })) {
                return reject("broken_team");
            }
            let group = config.team(team)?;
            if !self.host.is_running(sid) || self.session_was_closed(sid)? {
                return reject("stale_target");
            }
            let info = self.router.get_session(sid)?;
            let current = self.inspect_instance(&info, &config)?;
            if current
                .token
                .as_ref()
                .is_some_and(|token| token != &target.expected)
            {
                return reject("stale_target");
            }
            if !current.ready {
                return reject("precheck_failed");
            }
            Selection::resolve(&self.dirs, &config, group, member.as_str())?.verify_files()?;
            match self.seal_for_reload(&info, &current.position) {
                Ok(()) => (),
                Err(Error::InvalidState(_)) => return reject("stale_target"),
                Err(error) => return Err(error),
            }
            (config, info)
        };
        // 从此处起旧会话已经封存，后续任何失败都不能报成预检拒绝。
        let result = match self.finish_reload(&info, &config).await {
            Ok(result) => result,
            Err(error) => {
                tracing::warn!(event="role.launch_failed",session_id=%sid,error_code=error.code());
                launch_failed(sid)
            }
        };
        let mut event = BusinessEvent::new(EK::RoleReloaded, Actor::Me);
        event.session = Some(sid.clone());
        event.task = info.task;
        event.team = Some(team.clone());
        event.data = json!({"member":member,"cycle":info.cycle,"status":result["status"],
            "new_session":result["new_session"],"error_code":result["error"]["code"]});
        if let Err(error) = self.mutate(event, |_| Ok(())) {
            // 新实例可能已经运行，记录失败不能改变返回给用户的真实结果。
            tracing::error!(event="role.record_failed",session_id=%sid,error_code=error.code());
        }
        Ok(result)
    }

    async fn finish_reload(&self, info: &SessionInfo, config: &Arc<Config>) -> Result<Value> {
        let sid = &info.id;
        let stopped = self.host.stop(sid).await;
        if stopped.is_err() && self.host.is_running(sid) {
            return Ok(launch_failed(sid));
        }
        self.cancel_commands(sid).await?;
        self.store.conn().execute(
            "DELETE FROM instances WHERE session_id=?",
            [id(sid.as_str(), "s_")?],
        )?;
        if let Some(task) = &info.task {
            self.archive_changed(task);
        }
        let archive = match info.role {
            SessionRole::MemoryCurator => self.end_curator(sid, false).await,
            SessionRole::Direct => self.archive_conversation(sid, false),
            _ => Ok(()),
        };
        if let Err(error) = archive {
            tracing::warn!(event="role.archive_failed",session_id=%sid,error_code=error.code());
            let message = if info.role == SessionRole::MemoryCurator {
                "原管理员已停止，请核对档案与临时目录"
            } else {
                "原直接对话已停止，档案核对失败，请检查会话档案和工作目录"
            };
            return Ok(failed(sid, "archive_error", message));
        }
        let next = self.replacement(info, config).await?;
        Ok(json!({"session":sid,"status":"reloaded","new_session":next}))
    }
}
