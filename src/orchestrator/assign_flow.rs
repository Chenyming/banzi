//! 分派调度、启动、续接与上报。
use super::assignment::{AssignmentEvent as AE, AssignmentState as AS};
use super::capabilities::{request_on, uses_worker};
use super::db::{id, name};
use super::task::{TaskEvent as TE, TaskState as TS};
use super::*;
use crate::config::WriteMode;
use crate::engine::AddDir;
use crate::error::Error;
use crate::event::Source;
use crate::host::{LaunchRequest, SessionRole};
use crate::ids::InstanceId;
use crate::router::attention::AttentionKind as AK;
use crate::router::{NewSession, TurnState};
use crate::store::events::EventKind as EK;
use crate::workspace::{shared, worktree};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::PathBuf;

use super::task_flow::prompt;
use super::task_flow::task_required;

impl Orchestrator {
    pub async fn assign_card(&self, caller: Caller, card: DirectCard) -> Result<AssignResult> {
        Self::require_me(&caller)?;
        // 幂等键标识用户提交的卡片请求，实际依赖可能已换绑或撤下。
        let original = serde_json::to_value(&card)?;
        let key = db::OperationKey {
            task: &card.task,
            operation: "assign",
            key: card.idempotency_key.as_deref(),
            params: original,
        };
        let prior = key.lookup(&self.store.conn())?;
        if let Some(id) = prior {
            let assignment = AssignmentId::from(id);
            return Ok(AssignResult {
                state: self.assignment_info(&assignment)?.state,
                assignment,
            });
        }
        let original = key.params;
        let plan = self.board_plan(&card.task)?;
        let resolve = |key: &str| -> Result<AssignmentId> {
            if let Some(c) = plan.published.iter().find(|c| c.card.key == key) {
                return c.assignment.clone().ok_or_else(|| {
                    Error::InvalidState(format!(
                        "卡片 {key} 版本 {} 尚未派发，请在任务板添加依赖",
                        c.version
                    ))
                });
            }
            if let Some(previous) = plan
                .history
                .iter()
                .chain(&plan.published)
                .find(|c| c.assignment.as_ref().is_some_and(|a| a.as_str() == key))
                && let Some(current) = plan
                    .published
                    .iter()
                    .find(|c| c.card.key == previous.card.key)
            {
                return Err(Error::InvalidParams(format!(
                    "请使用卡片 {}，当前版本 {}",
                    current.card.key, current.version
                )));
            }
            Err(Error::InvalidParams(format!(
                "当前发布版本 {} 中没有卡片 {key}",
                plan.revision
            )))
        };
        let review = card
            .review_of
            .iter()
            .map(|k| resolve(k))
            .collect::<Result<Vec<_>>>()?;
        let params = AssignParams {
            task: Some(card.task),
            member: card.member,
            brief: card.brief,
            done_criteria: card.done_criteria,
            result_format: card.result_format,
            max_turns: card.max_turns,
            max_minutes: card.max_minutes,
            idempotency_key: card.idempotency_key,
            request: card.request_id,
            workdir: None,
            after: card
                .after
                .iter()
                .map(|k| resolve(k))
                .collect::<Result<_>>()?,
            inputs: card
                .inputs
                .into_iter()
                .map(|i| {
                    Ok(ArtifactInput {
                        from_assignment: resolve(&i.card)?,
                        artifact: i.artifact,
                    })
                })
                .collect::<Result<_>>()?,
            continue_of: card.continue_of.as_deref().map(resolve).transpose()?,
            review_of: (!review.is_empty()).then_some(review),
        };
        self.submit_assignment(caller, params, Some(original)).await
    }

    pub(super) async fn assign_flow(
        &self,
        caller: Caller,
        p: AssignParams,
    ) -> Result<AssignResult> {
        self.submit_assignment(caller, p, None).await
    }
    async fn submit_assignment(
        &self,
        caller: Caller,
        p: AssignParams,
        original: Option<Value>,
    ) -> Result<AssignResult> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        let (aid, created) =
            self.queue_card_assignment(&caller, p.clone(), original, None, None)?;
        if created {
            self.schedule().await?;
            self.collab_notice(
                &caller,
                &task,
                format!(
                    "分派 {} 承接 {aid}，请求：{}。{}",
                    p.member,
                    p.request.as_ref().map_or("无", |id| id.as_str()),
                    p.brief
                ),
            )
            .await?;
        }
        Ok(AssignResult {
            state: self.assignment_info(&aid)?.state,
            assignment: aid,
        })
    }
    pub(super) fn queue_card_assignment(
        &self,
        caller: &Caller,
        mut p: AssignParams,
        original: Option<Value>,
        replay_basis: Option<Value>,
        card: Option<(&PublishedCard, &str, Option<&SessionId>)>,
    ) -> Result<(AssignmentId, bool)> {
        let task = self.task_info(&task_required(p.task.clone())?)?;
        self.authorize_task(caller, &task)?;
        let _guard = self
            .submitting_assignment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let key_string = p.idempotency_key.clone();
        let key = db::OperationKey {
            task: &task.id,
            operation: "assign",
            key: key_string.as_deref(),
            params: match original {
                Some(v) => v,
                None => serde_json::to_value(&p)?,
            },
        };
        if let Some(a) = key.lookup(&self.store.conn())? {
            return Ok((a.into(), false));
        }
        for dep in p
            .review_of
            .iter()
            .flatten()
            .chain(p.inputs.iter().map(|i| &i.from_assignment))
        {
            if !p.after.contains(dep) {
                p.after.push(dep.clone());
            }
        }
        let request = p
            .request
            .as_ref()
            .map(|request| request_on(&self.store.conn(), request))
            .transpose()?;
        if let Some(request) = &request {
            if request.task != task.id {
                return Err(Error::Denied("能力请求不属于此任务".into()));
            }
            if let Some(assignment) = &request.assignment {
                return Err(Error::InvalidState(format!("信封已绑定分派 {assignment}")));
            }
            if request.state != CapabilityRequestState::Pending || p.continue_of.is_some() {
                return Err(Error::InvalidState(
                    "需要待分派的能力请求和新的执行分派".into(),
                ));
            }
        }
        let user_queue = card.is_none() && matches!(caller, Caller::Me { .. });
        if !(task.state.accepts_assignments() || user_queue && task.recovery_pending) {
            return Err(Error::InvalidState("任务当前不接受分派".into()));
        }
        if p.brief.trim().is_empty() {
            return Err(Error::InvalidParams("分派说明不能为空".into()));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(p.member.as_str())
            .ok_or_else(|| Error::NotFound(format!("成员 {}", p.member)))?;
        config.global.agent_for(team, p.member.as_str())?;
        if member.role.is_some() {
            return Err(Error::Denied("记忆管理员由任务结束流程启动".into()));
        }
        if p.workdir
            .as_deref()
            .is_some_and(|name| name != crate::config::MANAGED_REPO)
        {
            return Err(Error::InvalidParams(
                "成员工作树由系统分配，外部目录只能附加".into(),
            ));
        }
        let root = crate::config::MANAGED_REPO.to_owned();
        if let Some(request) = &request {
            if !request.capability.is_empty() && !member.capabilities.contains(&request.capability)
            {
                return Err(Error::Denied(format!(
                    "成员 {} 未声明能力 {}",
                    p.member, request.capability
                )));
            }
            if let Some((source, _)) =
                self.checkout_source(&task.id, &request.requester, &request.args)?
                && (source.workdir.as_deref() != Some(root.as_str())
                    || source.mode != Some(WriteMode::Worktree))
            {
                return Err(Error::Denied("分派工作区与检出结果不一致".into()));
            }
            if request.envelope.kind.is_some() {
                p.result_format = Some(self.capability_result_schema(&request.id)?);
            } else if p.result_format.is_none() {
                p.result_format = request.envelope.result_format.clone();
            }
        }
        board::result_validator(p.result_format.as_deref())?;
        p.workdir = Some(root);
        if p.max_turns
            .is_some_and(|n| n == 0 || n > config.global.limits.default_assignment_max_turns)
            || p.max_minutes
                .is_some_and(|n| n == 0 || n > config.global.limits.default_assignment_max_minutes)
        {
            return Err(Error::InvalidParams(
                "分派上限必须为正数且不能超过全局上限".into(),
            ));
        }
        if let Some(previous) = &p.continue_of {
            let a = self.assignment_info(previous)?;
            if a.task != task.id
                || decision::continuation(a.state, a.member == p.member)
                    != Ok(decision::Dependency::Ready)
                || a.workdir != p.workdir
            {
                return Err(Error::InvalidState(
                    "续接必须是本任务同成员同目录且已完成、失败或取消的分派".into(),
                ));
            }
        }
        for dep in &p.after {
            if self.assignment_info(dep)?.task != task.id {
                return Err(Error::InvalidParams(
                    "after 只接受本任务中已有的分派".into(),
                ));
            }
        }
        for input in &p.inputs {
            shared::relative_path(std::path::Path::new(&input.artifact))?;
            let source = self.assignment_info(&input.from_assignment)?;
            if source.task != task.id || source.state != AS::Done && !p.after.contains(&source.id) {
                return Err(Error::InvalidParams(
                    "输入必须来自本任务已完成或列入 after 的分派".into(),
                ));
            }
        }
        if let Some(review) = &p.review_of {
            for a in review {
                let a = self.assignment_info(a)?;
                if a.task != task.id || a.mode != Some(WriteMode::Worktree) {
                    return Err(Error::Denied("只能审查本任务的 worktree 分派".into()));
                }
            }
        }
        let task_seq = id(task.id.as_str(), "t_")?;
        let params_json = serde_json::to_string(&p)?;
        let created = self.mutate_event(
            self.event(caller, &task, None, EK::AssignmentCreated, json!({"params":p,"replay_basis":replay_basis})),
            |tx, event| {
                let current = db::task_on(tx, &self.dirs, &task.id)?;
                Self::authorize_task_on(tx, caller, &current, false)?;
                if !(current.state.accepts_assignments() || user_queue && current.recovery_pending) || replay_basis.is_some() && !current.assignment_replay {
                    return Err(Error::InvalidState("任务当前不接受此分派".into()));
                }
                if tx.query_row("SELECT EXISTS(SELECT 1 FROM task_boards WHERE task_id=? AND merging=1)",[task_seq],|r|r.get::<_,bool>(0))? {
                    return Err(Error::InvalidState("任务正在合并，稍后再分派".into()));
                }
                if let Some(request) = &p.request {
                    let pending: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM capability_requests WHERE id=? AND state='pending' AND (deadline IS NULL OR deadline > ?))",
                        params![id(request.as_str(),"c_")?, chrono::Utc::now().timestamp()], |r| r.get(0),
                    )?;
                    if !pending {
                        return Err(Error::InvalidState("能力请求已分派或超时".into()));
                    }
                }
                let board_hold: Option<String> = tx.query_row("SELECT hold FROM task_boards WHERE task_id=?",[task_seq],|r|r.get(0)).optional()?.flatten();
                let drain_request = if let Some(req)=&request {
                    wait_graph::check(tx,&task.team,req,&p.member,&p.after)?;
                    tx.query_row("SELECT EXISTS(SELECT 1 FROM board_drain_requests WHERE request_id=?)",[id(req.id.as_str(),"c_")?],|r|r.get::<_,bool>(0))?
                } else {false};
                let drains = drain_request || if let Some((snapshot, _, _)) = card {
                    board_hold.as_deref() == Some("drain") && tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM board_drain_cards WHERE task_id=? AND card=?)",
                        params![task_seq, snapshot.card.key], |r|r.get::<_,bool>(0))?
                } else { false };
                if !(board::may_advance(board_hold.as_deref(),drains) || user_queue && current.recovery_pending) {
                    return Err(Error::InvalidState("任务板暂停，等待用户重排".into()));
                }
                if let Some((snapshot,_,_))=card {
                    let published:bool=tx.query_row("SELECT user_published FROM board_cards WHERE task_id=? AND card=? AND version=?",params![task_seq,snapshot.card.key,snapshot.version],|r|r.get(0))?;
                    if !board::may_select(current.driver,request.is_some(),published,replay_basis.is_some()){
                        return Err(Error::InvalidState("手动驱动的协助等待用户发布".into()));
                    }
                }
                let managed=tx.query_row("SELECT EXISTS(SELECT 1 FROM task_boards WHERE task_id=?)",[task_seq],|r|r.get::<_,bool>(0))?;
                if managed && card.is_none() && !matches!(caller,Caller::Me{..}) {
                    return Err(Error::InvalidState("请在任务板上保存并发布分派".into()));
                }
                let count = tx.query_row("SELECT count(*) FROM assignments WHERE task_id=?", [task_seq], |r| r.get(0))?;
                limits::check_new_assignment(&config.global.limits, &limits::TaskCounters { assignments_total: count, ..Default::default() })?;
                let template: Option<String> = tx.query_row("SELECT template FROM tasks WHERE id=?", [task_seq], |r| r.get(0))?;
                if template.and_then(|name| team.template(&name))
                    .is_some_and(|template| !template.members.is_empty() && !template.members.contains(&p.member.0))
                {
                    return Err(Error::Denied("成员不在任务模板范围内".into()));
                }
                if let Some(prev) = &p.continue_of {
                    let occupied: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM assignments a JOIN board_cards c ON c.assignment_id=a.id AND c.current=1 WHERE a.continue_of=?)",
                        [id(prev.as_str(), "a_")?], |r| r.get(0))?;
                    if occupied {
                        return Err(Error::InvalidState("此分派已经被续接，请续接最新分派".into()));
                    }
                }
                let direct=if managed && card.is_none(){Some(board::prepare_user_card(tx,task_seq,&p)?)}else{None};
                tx.execute(
                    "INSERT INTO assignments(task_id,member,continue_of,created_by,state,params,workdir,mode,created_at) VALUES(?,?,?,?,'queued',?,?,?,?)",
                    params![task_seq, p.member.as_str(), p.continue_of.as_ref().map(|a| id(a.as_str(),"a_")).transpose()?,
                        db::actor(caller).as_str(), params_json, p.workdir, name(&WriteMode::Worktree)?, chrono::Utc::now().to_rfc3339()],
                )?;
                let seq = tx.last_insert_rowid();
                if let Some(request) = &p.request {
                    tx.execute("UPDATE capability_requests SET assignment_id=?,state='assigned',replay_basis=? WHERE id=?",
                        params![seq, replay_basis.as_ref().map(Value::to_string), id(request.as_str(), "c_")?])?;
                }
                if let Some((card,basis,session))=card {
                    if tx.execute("UPDATE board_cards SET assignment_id=?,basis=?,issue=NULL WHERE task_id=? AND card=? AND version=? AND current=1 AND assignment_id IS NULL AND issue IS NULL AND decision_session IS ?",params![seq,basis,task_seq,card.card.key,card.version,session.map(|s|id(s.as_str(),"s_")).transpose()?])?!=1{
                        return Err(Error::InvalidState("派发决定已过期，请读取当前任务板".into()));
                    }
                    event.data["card"]=json!(card.card.key);event.data["version"]=json!(card.version);event.data["basis"]=json!(basis);
                }
                if let Some((key,version))=direct{
                    if tx.execute("UPDATE board_cards SET assignment_id=? WHERE task_id=? AND card=? AND version=? AND current=1 AND assignment_id IS NULL",params![seq,task_seq,key,version])?!=1{
                        return Err(Error::InvalidState("直接分派的卡片已变化".into()));
                    }
                    event.data["version"]=json!(version);
                    event.data["card"]=json!(key);event.data["basis"]=json!("用户指定");
                }
                if drains {tx.execute("INSERT OR IGNORE INTO board_drain VALUES(?,?)",params![task_seq,seq])?;}
                let assignment = AssignmentId::from_seq(seq);
                key.record(tx,assignment.as_str())?;
                event.assignment = Some(assignment.clone());
                Ok(assignment)
            },
        );
        let assignment = created?;
        if let Some(request) = &p.request {
            self.close_capability_notice(caller, request, "assigned")?;
        }
        Ok((assignment, true))
    }
    pub(super) async fn schedule_flow(&self) -> Result<()> {
        if self.router.is_stopping() {
            return Ok(());
        }
        let _schedule = self.scheduling.lock().await;
        let _launch = self.launching.lock().await;
        if self.router.is_stopping() {
            return Ok(());
        }
        let config = self.config.current();
        let mut tasks = self.list_task_rows(None, false)?;
        tasks.reverse();
        for task in &tasks {
            if task.state != TS::New {
                continue;
            }
            let Ok(team) = config.team(&task.team) else {
                continue;
            };
            let active = self
                .list_task_rows(Some(task.team.clone()), false)?
                .into_iter()
                .filter(|t| {
                    t.state != TS::New
                        && (t.state != TS::WaitingForMe || t.superagent_session.is_some())
                })
                .count();
            if active >= team.superagent.max_concurrent_tasks as usize {
                continue;
            }
            if self.member_breaker(&task.team, "superagent")?.is_some() {
                continue;
            }
            if let Err(error) = self.start_superagent(task).await {
                self.member_failed(task, "superagent", &error.to_string(), true)?;
                self.change_task(
                    &Caller::System,
                    task,
                    TE::StartupFailed,
                    Some(&error.to_string()),
                )?;
                self.task_attention(
                    task,
                    AK::TaskWaiting,
                    "启动失败",
                    json!({"error":error.to_string()}),
                    &[("recover", "恢复"), ("cancel", "取消")],
                )?;
                continue;
            }
            if task.driver.auto_wake() {
                self.change_task(&Caller::System, task, TE::SuperagentReady, None)?;
                self.prompt_superagent(&task.id).await?;
            } else {
                self.change_task(&Caller::System, task, TE::StartedByMe, None)?;
            }
        }
        for old in tasks {
            let task = self.task_info(&old.id)?;
            if task.recovery_pending
                || !task.state.accepts_assignments()
                || self.store.conn().query_row(
                    "SELECT merging FROM task_boards WHERE task_id=?",
                    [id(task.id.as_str(), "t_")?],
                    |r| r.get::<_, bool>(0),
                )?
            {
                continue;
            }
            self.reconcile_capabilities(&task).await?;
            if !task.state.accepts_assignments() {
                continue;
            }
            if self.has_current_interruption(&task.id)? {
                continue;
            }
            self.schedule_cards(&task).await?;
            for a in self.task_assignments(&task.id)? {
                if a.state != AS::Queued || self.worktree_setup_active(&a.id) {
                    continue;
                }
                if !board::may_start(
                    &self.store.conn(),
                    id(task.id.as_str(), "t_")?,
                    id(a.id.as_str(), "a_")?,
                )? {
                    self.queue_reason(&a, "任务板已暂停")?;
                    continue;
                }
                if let Some(reason) = self.member_breaker(&task.team, a.member.as_str())? {
                    self.queue_reason(&a, &format!("breaker_open：{reason}"))?;
                    continue;
                }
                if let Err(error) = self.start_assignment(&task, &a).await {
                    self.assignment_start_failed(&task, &a, &error)?;
                }
            }
            self.deliver_deferred_answers(&task).await?;
        }
        self.run_curators().await
    }
    pub(super) fn assignment_start_failed(
        &self,
        task: &TaskInfo,
        a: &AssignmentInfo,
        error: &Error,
    ) -> Result<()> {
        let current = self.assignment_info(&a.id)?;
        if current.state.is_terminal() {
            return Ok(());
        }
        let reason = error.to_string();
        let transition = if current.state == AS::Queued {
            AE::StartFailed
        } else {
            AE::Interrupted
        };
        self.change_assignment(&Caller::System, &current, transition, Some(&reason))?;
        self.release_lease(&current)?;
        if let Some(session) = &current.session
            && !self.host.is_running(session)
        {
            self.router.close_session(session)?;
        }
        self.member_failed(task, a.member.as_str(), &reason, true)?;
        self.task_attention(
            task,
            AK::AssignmentEnded,
            "分派启动失败",
            json!({"assignment":a.id,"error":reason}),
            &[("ack", "已读")],
        )?;
        Ok(())
    }

    fn queue_reason(&self, a: &AssignmentInfo, reason: &str) -> Result<()> {
        let reason = if reason.starts_with("waiting_deps") || reason.starts_with("breaker_open") {
            reason.to_owned()
        } else {
            format!("waiting_slot：{reason}")
        };

        self.store.conn().execute(
            "UPDATE assignments SET wait_reason=? WHERE id=? AND state='queued'",
            params![reason, id(a.id.as_str(), "a_")?],
        )?;
        Ok(())
    }
    pub(super) fn assignment_cwd(&self, a: &AssignmentInfo) -> Result<PathBuf> {
        let session = a
            .session
            .as_ref()
            .ok_or_else(|| Error::InvalidState("分派还没有会话".into()))?;
        let path: String = self.store.conn().query_row(
            "SELECT cwd FROM sessions WHERE id=?",
            [id(session.as_str(), "s_")?],
            |r| r.get(0),
        )?;
        Ok(path.into())
    }
    fn saved_base(&self, task: &TaskInfo, root: &str) -> Result<Option<(String, String)>> {
        let value: String = self.store.conn().query_row(
            "SELECT base_branches FROM tasks WHERE id=?",
            [id(task.id.as_str(), "t_")?],
            |r| r.get(0),
        )?;
        let value: Value = serde_json::from_str(&value)?;
        value
            .get(root)
            .map(|base| {
                let branch = base["branch"]
                    .as_str()
                    .ok_or_else(|| Error::InvalidState("缺少基准分支".into()))?;
                let commit = base["commit"]
                    .as_str()
                    .ok_or_else(|| Error::InvalidState("缺少基准提交".into()))?;
                Ok((branch.to_string(), commit.to_string()))
            })
            .transpose()
    }

    pub(super) fn base(&self, task: &TaskInfo, root: &str) -> Result<(String, String)> {
        self.saved_base(task, root)?
            .ok_or_else(|| Error::InvalidState("任务没有此路径的 Git 基准".into()))
    }

    async fn start_assignment(&self, task: &TaskInfo, a: &AssignmentInfo) -> Result<()> {
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let member = team
            .member(a.member.as_str())
            .ok_or_else(|| Error::Config("成员已从配置删除".into()))?;
        let p = self.assignment_params(&a.id)?;
        let task_dir = self.dirs.task(&task.team, &task.id);
        if let Some(request) = &p.request {
            let conn = self.store.conn();
            wait_graph::check(
                &conn,
                &task.team,
                &request_on(&conn, request)?,
                &p.member,
                &p.after,
            )?;
        }
        for dep in &p.after {
            let source = self.assignment_info(dep)?;
            let decision = decision::dependency(source.state);
            if decision != decision::Dependency::Ready {
                let reason = format!("waiting_deps：{} {:?}", dep, source.state);
                if decision == decision::Dependency::NeedsUser
                    && a.wait_reason.as_deref() != Some(&reason)
                {
                    self.task_attention(
                        task,
                        AK::TaskWaiting,
                        &reason,
                        json!({"assignment":a.id,"dependency":dep}),
                        &[("ack", "已读")],
                    )?;
                }
                return self.queue_reason(a, &reason);
            }
        }
        let mut input_paths = Vec::new();
        for input in &p.inputs {
            let upstream = self.assignment_info(&input.from_assignment)?;
            let path = std::path::Path::new(&input.artifact);
            let declared = {
                let conn = self.store.conn();
                let mut stmt=conn.prepare("SELECT DISTINCT j.value FROM events e, json_each(e.data,'$.report.artifacts') j
                    WHERE e.assignment_id=? AND e.kind='assignment_reported'")?;
                let mut entries = stmt.query([id(upstream.id.as_str(), "a_")?])?;
                let mut found = false;
                while let Some(entry) = entries.next()? {
                    if path.starts_with(entry.get::<_, String>(0)?) {
                        found = true;
                        break;
                    }
                }
                found
            };
            match shared::validate_artifact(
                &task_dir,
                task.legacy_artifacts.then_some(&upstream.id),
                path,
            ) {
                Ok(file) if declared => input_paths.push(format!(
                    "{}：{} ({})",
                    upstream.id,
                    file.display(),
                    upstream.report.map(|r| r.summary).unwrap_or_default()
                )),
                _ => {
                    let reason = format!(
                        "waiting_deps：{} 缺少已上报的产物 {}",
                        upstream.id, input.artifact
                    );
                    if a.wait_reason.as_deref() != Some(&reason) {
                        self.task_attention(
                            task,
                            AK::TaskWaiting,
                            &reason,
                            json!({"assignment":a.id}),
                            &[("ack", "已读")],
                        )?;
                    }
                    return self.queue_reason(a, &reason);
                }
            }
        }
        let artifact_dir = shared::artifact_dir(&task_dir, task.legacy_artifacts.then_some(&a.id))?;

        let (preparing, reserved) =
            self.worktree_setup_slots(Some(&task.id), &task.team, &a.member);
        let active = self
            .task_assignments(&task.id)?
            .into_iter()
            .filter(uses_worker)
            .count();
        if active + preparing >= team.superagent.max_workers as usize {
            return self.queue_reason(a, "等待任务内的并发名额");
        }
        let previous = p
            .continue_of
            .as_ref()
            .map(|id| self.assignment_info(id))
            .transpose()?;
        let prior_worktree = {
            self.store.conn().query_row(
                "SELECT a.branch, s.cwd FROM assignments a JOIN sessions s ON s.id=a.session_id
                 WHERE a.task_id=? AND a.member=? AND a.branch IS NOT NULL ORDER BY a.id DESC LIMIT 1",
                params![id(task.id.as_str(),"t_")?, a.member.as_str()],
                |r| Ok((r.get::<_, String>(0)?, PathBuf::from(r.get::<_, String>(1)?))),
            ).optional()?
        };
        let mut reuse = previous
            .as_ref()
            .and_then(|a| a.session.as_ref())
            .filter(|s| self.host.is_running(s))
            .cloned();
        if reuse.is_none()
            && p.review_of.as_ref().is_none_or(Vec::is_empty)
            && member.preload.is_empty()
            && let Some(prior) = &previous
            && let Some(cwd) = &prior.cwd
        {
            for session in self
                .router
                .list_sessions(Some(&task.team), Some(&task.id))?
                .into_iter()
                .rev()
            {
                if session.member == a.member
                    && session.assignment.is_none()
                    && session.cwd == std::path::Path::new(cwd)
                    && session.status == crate::router::SessionStatus::Active
                    && self
                        .host
                        .running_capabilities(&session.id)
                        .is_some_and(|c| c.live_tool_update)
                {
                    reuse = Some(session.id);
                    break;
                }
            }
        }
        if let Some(session) = reuse.clone() {
            let previous_params = previous
                .as_ref()
                .map(|a| self.assignment_params(&a.id))
                .transpose()?;
            let changed = previous_params.is_some_and(|old| old.review_of != p.review_of);
            if self.host.needs_restart(&session)? || changed || task.legacy_artifacts {
                if self.router.turn_state(&session) != TurnState::Idle {
                    return self.queue_reason(a, "等待原会话结束以应用新配置");
                }
                self.host.stop(&session).await?;
                reuse = None;
            }
        }
        let mut instances = self.host.instances();
        if reuse.is_none() {
            // 终态实例没有活动轮次时才能释放,避免 report 应答尚未返回就结束进程。
            for i in instances.clone() {
                if i.team == task.team
                    && i.instance.member == a.member
                    && self.router.turn_state(&i.session) == TurnState::Idle
                {
                    let busy:bool=self.store.conn().query_row("SELECT EXISTS(SELECT 1 FROM assignments WHERE session_id=? AND state IN ('queued','running','waiting','blocked'))",[id(i.session.as_str(),"s_")?],|r|r.get(0))?;
                    if !busy {
                        self.host.stop(&i.session).await?;
                        self.router.close_session(&i.session)?;
                    }
                }
            }
            instances = self.host.instances();
        }
        if !reserved.is_empty()
            || instances.iter().any(|i| i.team == task.team && i.instance.member == a.member && Some(&i.session) != reuse.as_ref())
            || self.store.conn().query_row(
                "SELECT EXISTS(SELECT 1 FROM assignments a JOIN tasks t ON a.task_id=t.id
                   WHERE t.team=? AND a.member=? AND a.id<>? AND a.state IN ('running','waiting','blocked'))",
                params![task.team.as_str(), a.member.as_str(), id(a.id.as_str(),"a_")?],
                |row| row.get::<_, bool>(0),
            )?
        {
            return self.queue_reason(a, "等待该成员结束当前分派");
        }
        if let Some(session) = &reuse
            && self.router.turn_state(session) != TurnState::Idle
        {
            return self.queue_reason(a, "等待原会话本轮结束");
        }
        let instance = InstanceId {
            member: a.member.clone(),
            index: 1,
        };
        let scratch = self.dirs.scratch(&task.team, &task.id, &instance);
        std::fs::create_dir_all(&scratch)?;
        let source = self.dirs.team_repo(&task.team);
        let rules = team.rules_text.clone();
        let (_, agent) = config.global.agent_for(team, a.member.as_str())?;
        let request = p
            .request
            .as_ref()
            .map(|request| request_on(&self.store.conn(), request))
            .transpose()?;
        let prepared = request
            .as_ref()
            .map(|request| self.checkout_source(&request.task, &request.requester, &request.args))
            .transpose()?
            .flatten();
        let mut branch = None;
        let cwd = if let Some((prepared, _)) = &prepared {
            let path = self.assignment_cwd(prepared)?;
            self.check_worktree_setup(&path)?;
            if !self.acquire_lease(task, a, &path)? {
                return self.queue_reason(a, "等待已检出工作区的租约");
            }
            path
        } else {
            let (_, base) = self.base(task, crate::config::MANAGED_REPO)?;
            // 独立检出的指定提交是可租用的构建输入，不能在成员的业务分支上切换 HEAD。
            let dedicated = request.as_ref().filter(|r| {
                r.capability == "checkout" || task.legacy_artifacts && r.envelope.kind.is_some()
            });
            let path = if let Some(request) = dedicated {
                self.dirs
                    .task(&task.team, &task.id)
                    .join("worktrees")
                    .join(request.id.as_str())
            } else {
                prior_worktree
                    .as_ref()
                    .map(|(_, path)| path.clone())
                    .unwrap_or_else(|| self.dirs.worktree(&task.team, &task.id, &instance))
            };
            if dedicated.is_none() {
                branch = Some(
                    previous
                        .as_ref()
                        .and_then(|a| a.branch.clone())
                        .or_else(|| a.branch.clone())
                        .or_else(|| prior_worktree.as_ref().map(|(branch, _)| branch.clone()))
                        .unwrap_or_else(|| {
                            crate::paths::branch_name(&task.team, &task.id, &instance)
                        }),
                );
            }
            let exists = self.check_worktree_setup(&path)?;
            let pending_add: Option<i64> = self.store.conn().query_row(
                        "SELECT id FROM intents WHERE kind='worktree_add'
                         AND json_extract(data,'$.path')=? AND json_extract(data,'$.setup_required')=1",
                        [path.to_string_lossy().as_ref()], |row| row.get(0),
                    ).optional()?;
            let setup = team
                .repo
                .setup_hook
                .as_deref()
                .filter(|_| !exists || pending_add.is_some());
            let intent = match pending_add {
                        Some(intent) => intent,
                        None => self.intent("worktree_add", json!({
                            "task":task.id,"assignment":a.id,"path":path,"branch":branch,"repo":source,"base":base,
                            "setup_required":setup.is_some(),
                        }))?,
                    };
            if let Some(branch) = &branch {
                worktree::ensure(
                    &worktree::Worktree {
                        repo: source.clone(),
                        path: path.clone(),
                        branch: branch.clone(),
                        base,
                    },
                    Some(&rules),
                )
                .await?;
            } else {
                worktree::ensure_detached(&source, &path, &base, Some(&rules)).await?;
            }
            if let Some(command) = setup {
                return self.start_worktree_setup(task, a, instance, path, command, intent);
            }
            self.intent_done(intent)?;
            path
        };
        if let Some(request) = &request {
            self.verify_checkout_dependency(request, &cwd).await?;
        }
        let skill_names = member.preload.clone();
        let loaded_skills = self
            .load_skills(
                &task.team,
                Some(&task.id),
                Some(&a.id),
                &a.member,
                skill_names,
            )
            .await?;
        let memory = self.memory.injection(&task.team).await?;
        let mut dirs = vec![
            AddDir {
                path: artifact_dir.clone(),
                writable: true,
            },
            AddDir {
                path: scratch.clone(),
                writable: true,
            },
        ];
        for skill in &loaded_skills {
            dirs.push(AddDir {
                path: skill.path.clone(),
                writable: false,
            });
        }
        if let Some(review) = &p.review_of {
            for other in review {
                dirs.push(AddDir {
                    path: self.assignment_cwd(&self.assignment_info(other)?)?,
                    writable: false,
                });
            }
        }
        let new_session = reuse.is_none();
        let session = match reuse {
            Some(s) => s,
            None => {
                self.router
                    .create_session(NewSession {
                        team: task.team.clone(),
                        instance: instance.clone(),
                        role: SessionRole::Member,
                        task: Some(task.id.clone()),
                        engine: agent.engine.clone(),
                        cwd: cwd.clone(),
                        title: Some(p.brief.chars().take(80).collect()),
                    })?
                    .id
            }
        };
        // 先绑定，host 在启动时据此提供审查工具;状态在进程准备完成后再迁移。
        let bound = self.store.conn().execute(
            "UPDATE assignments SET instance=1,session_id=?,branch=?,mode='worktree',workdir='@repo' WHERE id=? AND state='queued'
             AND task_id IN (SELECT id FROM tasks WHERE state='running')",
            params![
                id(session.as_str(), "s_")?,
                branch,
                id(a.id.as_str(), "a_")?
            ],
        )?;
        if bound == 0 {
            if new_session {
                self.router.close_session(&session)?;
            }
            self.release_lease(a)?;
            return Ok(());
        }
        if !self.host.is_running(&session) {
            let old_session = a
                .session
                .as_ref()
                .or_else(|| previous.as_ref().and_then(|a| a.session.as_ref()));
            let resume = self
                .host
                .resume_candidate(&task.team, a.member.as_str(), old_session, &session)
                .await?;
            if a.session.is_some()
                && resume.is_none()
                && !self.store.conn().query_row(
                    "SELECT allow_fresh FROM assignments WHERE id=?",
                    [id(a.id.as_str(), "a_")?],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Err(Error::InvalidState(
                    "原会话不可恢复，请核对后在任务板重做该卡片".into(),
                ));
            }
            let intent = self.intent(
                "launch",
                json!({"task":task.id,"assignment":a.id,"session":session}),
            )?;
            self.router
                .launch(LaunchRequest {
                    session: session.clone(),
                    team: task.team.clone(),
                    instance,
                    role: SessionRole::Member,
                    task: Some(task.id.clone()),
                    cwd,
                    add_dirs: dirs,
                    system_prompt: prompts::member_system_prompt(
                        team,
                        member,
                        member
                            .description
                            .as_deref()
                            .or(agent.description.as_deref())
                            .unwrap_or_default(),
                        &rules,
                    ),
                    extra_deny_tools: vec![],
                    mcp_servers: Default::default(),
                    skills: crate::skills::session_skills(
                        &self.dirs.member_skills(&task.team, &a.member),
                    )?,
                    max_turns: Some(
                        limits::effective_assignment_limits(
                            &config.global.limits,
                            p.max_turns,
                            p.max_minutes,
                        )
                        .0,
                    ),
                    resume,
                })
                .await?;
            self.intent_done(intent)?;
        } else {
            self.host.refresh_tools(&session).await?;
        }
        if let Err(error) = self.change_assignment(&Caller::System, a, AE::Started, None) {
            if !self.assignment_info(&a.id)?.state.is_terminal()
                && board::may_start(
                    &self.store.conn(),
                    id(task.id.as_str(), "t_")?,
                    id(a.id.as_str(), "a_")?,
                )?
            {
                return Err(error);
            }
            if self.host.is_running(&session) {
                self.host.stop(&session).await?;
            }
            self.router.close_session(&session)?;
            return Ok(());
        }
        self.store.conn().execute(
            "UPDATE assignments SET started_at=? WHERE id=?",
            params![chrono::Utc::now().to_rfc3339(), id(a.id.as_str(), "a_")?],
        )?;
        self.router.publish(
            &session,
            Source::System,
            Some(&a.id),
            crate::event::EventPayload::AssignmentBrief {
                assignment_id: a.id.to_string(),
                brief: p.brief.clone(),
                criteria: p.done_criteria.clone(),
                result_format: p.result_format.clone(),
                workdir: self.router.get_session(&session)?.cwd.display().to_string(),
                continue_of: p.continue_of.as_ref().map(ToString::to_string),
            },
        )?;
        if a.session.is_some() && self.has_open_capability(&a.id)? {
            // 恢复等待中的请求方，协助收齐后再一次性唤醒，避免重复请求。
            self.change_assignment(
                &Caller::System,
                &self.assignment_info(&a.id)?,
                AE::WaitingBegan,
                Some(super::capabilities::WAITING_FOR_CAPABILITY),
            )?;
            return Ok(());
        }
        let previous_result = previous
            .and_then(|a| a.report)
            .map(|r| serde_json::to_string(&r))
            .transpose()?;
        let mut text = prompts::assignment_first_prompt(&prompts::FirstPrompt {
            overview: &self.task_overview(&task.id)?,
            task_id: task.id.as_str(),
            task_dir: &self.dirs.task(&task.team, &task.id).to_string_lossy(),
            params: &p,
            skills: &loaded_skills,
            memory: &memory,
            previous_result: previous_result.as_deref(),
        });
        text.push_str(&format!(
            "\n任务交付目录：{}。上报 artifacts 使用该目录内的相对路径。使用明确文件名，避免覆盖其他成员的产物。",
            artifact_dir.display()
        ));
        text.push_str(&format!("\n本成员草稿目录：{}。", scratch.display()));
        if !input_paths.is_empty() {
            text.push_str(&format!(
                "\n# 上游输入（只读参考）\n{}",
                input_paths.join("\n")
            ));
        }
        if let Some(review) = &p.review_of {
            for target in review {
                text.push_str(&format!(
                    "\n审查目标 {target}，用 diff 查看当前分支，工作树只读：{}",
                    self.assignment_cwd(&self.assignment_info(target)?)?
                        .display()
                ));
            }
        }
        if let Some(request) = &request {
            text.push_str(&format!(
                "\n委派信封 {}：{}。用 report_task 上报并填写 request_id={}。",
                request.id,
                serde_json::to_string(&request.envelope)?,
                request.id
            ));
        }
        if a.session.is_some() {
            text.push_str(&format!(
                "\n{}",
                prompts::recovery_notice(
                    &chrono::Utc::now().to_rfc3339(),
                    a.ended_at.as_deref().unwrap_or("上次运行")
                )
            ));
        }
        let intent = self.intent(
            "prompt",
            json!({"task":task.id,"assignment":a.id,"session":session}),
        )?;
        self.router
            .prompt(&session, prompt(text, Source::System))
            .await?;
        self.intent_done(intent)?;
        Ok(())
    }
    pub(super) async fn cancel_assignment_flow(
        &self,
        caller: Caller,
        aid: AssignmentId,
    ) -> Result<AssignmentInfo> {
        let a = self.assignment_info(&aid)?;
        let task = self.task_info(&a.task)?;
        self.authorize_task(&caller, &task)?;
        self.require_assignment_control(&caller, &a)?;
        let next = self.stop_assignment(&caller, &a).await?;
        self.collab_notice(&caller, &task, format!("取消了分派 {aid}"))
            .await?;
        self.schedule().await?;
        Ok(next)
    }
    pub(super) fn require_assignment_control(
        &self,
        caller: &Caller,
        a: &AssignmentInfo,
    ) -> Result<()> {
        if matches!(caller, Caller::Superagent { .. })
            && let Some(session) = &a.session
            && self.router.get_session(session)?.taken_over
        {
            return Err(Error::Denied("会话已由我接管".into()));
        }
        Ok(())
    }
    pub(super) async fn stop_assignment(
        &self,
        caller: &Caller,
        a: &AssignmentInfo,
    ) -> Result<AssignmentInfo> {
        let next = self.change_assignment(caller, a, AE::Cancelled, None)?;
        self.cancel_worktree_setups(None, Some(&a.id)).await;
        if let Some(session) = &a.session {
            self.cancel_commands(session).await?;
            if self.host.is_running(session) {
                self.router.cancel(session).await?;
            }
        }
        self.release_lease(a)?;
        Ok(next)
    }
    pub(super) async fn report_flow(
        &self,
        caller: Caller,
        generation: i64,
        report: ReportParams,
    ) -> Result<()> {
        let (session, task_id, aid) = match &caller {
            Caller::Member {
                session,
                task,
                assignment,
            } => (session, task, assignment),
            _ => return Err(Error::Denied("只有成员可以 report".into())),
        };
        // 结算期间不能让下一次执行在同一工作树启动，或让合并读取半成品。
        let launch = if matches!(report.status, ReportStatus::Done | ReportStatus::Failed) {
            Some(self.launching.lock().await)
        } else {
            None
        };
        let a = self.assignment_info(aid)?;
        let task = self.task_info(task_id)?;
        if !self.router.is_current_generation(session, generation)
            || a.task != *task_id
            || a.session.as_ref() != Some(session)
            || a.state != AS::Running
            || task.state.is_terminal()
        {
            return Err(Error::InvalidState("分派不是此成员当前运行中的工作".into()));
        }
        let task_dir = self.dirs.task(&task.team, &task.id);
        if a.request != report.request_id {
            return Err(Error::Denied("上报的 request_id 与当前分派绑定不符".into()));
        }
        for artifact in &report.artifacts {
            shared::validate_artifact(
                &task_dir,
                task.legacy_artifacts.then_some(aid),
                std::path::Path::new(artifact),
            )?;
        }
        let next = match report.status {
            ReportStatus::Progress => a.state,
            ReportStatus::Blocked => assignment::transition(a.state, AE::BlockedOn)?,
            ReportStatus::Done => assignment::transition(a.state, AE::ReportedDone)?,
            ReportStatus::Failed => assignment::transition(a.state, AE::ReportedFailed)?,
        };
        if next.is_terminal() && a.tool_requests.iter().any(|r| !r.state.is_terminal()) {
            return Err(Error::InvalidState(
                "还有未完成的命令工具,请等待结果后上报".into(),
            ));
        }
        if next == AS::Done && self.has_open_capability(&a.id)? {
            return Err(Error::InvalidState("还有未完成的能力请求".into()));
        }
        if report.status == ReportStatus::Done
            && let Some(validator) =
                board::result_validator(self.assignment_params(aid)?.result_format.as_deref())?
        {
            validator
                .validate(&report.result)
                .map_err(|e| Error::InvalidParams(format!("result 不符合任务卡格式：{e}")))?;
        }
        if report.status == ReportStatus::Done
            && let Some(request) = &a.request
        {
            let request = request_on(&self.store.conn(), request)?;
            self.verify_capability_result(&a, &request, &report.result)
                .await?;
        }
        let checkpoint = if next.is_terminal() && a.mode == Some(WriteMode::Direct) {
            crate::workspace::direct::checkpoint(
                &self.assignment_cwd(&a)?,
                &self.dirs.data.join("tmp/checkpoints"),
            )
            .await?
        } else {
            None
        };
        let mut commit = None;
        let mut commit_intent = None;
        if next.is_terminal() && a.mode == Some(WriteMode::Worktree) && a.branch.is_some() {
            let (intent, sha) = self
                .commit_report(&task, &a, generation, &report, next)
                .await?;
            commit_intent = Some(intent);
            commit = sha;
        }
        self.mutate(self.event(&caller,&task,Some(a.id.clone()),EK::AssignmentReported,json!({"generation":generation,"report":report,"state":next,"commit":commit})),|tx|{
            if tx.execute("UPDATE assignments SET report=?,state=?,commit_sha=COALESCE(?,commit_sha),ended_at=CASE WHEN ? THEN ? ELSE ended_at END WHERE id=? AND state='running' AND EXISTS(SELECT 1 FROM sessions WHERE id=assignments.session_id AND generation=? AND closed_at IS NULL) AND NOT EXISTS(SELECT 1 FROM capability_requests WHERE assignment_id=assignments.id AND state<>'assigned')",params![serde_json::to_string(&report)?,name(&next)?,commit,next.is_terminal(),chrono::Utc::now().to_rfc3339(),id(aid.as_str(),"a_")?,generation])?!=1{return Err(Error::InvalidState("分派在上报期间已结束".into()));}
            if let Some(intent) = commit_intent { tx.execute("DELETE FROM intents WHERE id=?", [intent])?; }
            Ok(())
        })?;
        if next.is_terminal() {
            self.store.conn().execute(
                "UPDATE assignments SET checkpoint_end=? WHERE id=?",
                params![checkpoint, id(aid.as_str(), "a_")?],
            )?;
            self.release_lease(&a)?;
        }
        drop(launch);
        match report.status {
            ReportStatus::Progress => {}
            ReportStatus::Blocked => {
                self.wake_driver(
                    &task,
                    wake::Wake::AssignmentBlocked {
                        assignment: a.id,
                        member: a.member.0,
                        question: report
                            .result
                            .get("question")
                            .and_then(Value::as_str)
                            .unwrap_or(&report.summary)
                            .into(),
                    },
                )
                .await?
            }
            _ if a.request.is_none() || next == AS::Failed => {
                self.wake_driver(
                    &task,
                    wake::Wake::AssignmentEnded {
                        assignment: a.id,
                        member: a.member.0,
                        state: name(&next)?,
                        summary: report.summary,
                    },
                )
                .await?
            }
            _ => {}
        }
        // 当前轮次结束后调度,保留工具应答的传输机会。
        Ok(())
    }
    pub(super) fn member_team_info(&self, caller: Caller) -> Result<TeamInfo> {
        let Caller::Member {
            task,
            assignment,
            session,
        } = caller
        else {
            return Err(Error::Denied("只有成员可用 team_info".into()));
        };
        let task = self.task_info(&task)?;
        let a = self.assignment_info(&assignment)?;
        if a.task != task.id || a.session.as_ref() != Some(&session) {
            return Err(Error::Denied("成员身份与分派不一致".into()));
        }
        let p = self.assignment_params(&assignment)?;
        let config = self.config.current();
        let team = config.team(&task.team)?;
        Ok(TeamInfo {
            overview: self.task_overview(&task.id)?,
            team: task.team.clone(),
            rules: team.rules_text.clone(),
            task: task.id.clone(),
            task_dir: self
                .dirs
                .task(&task.team, &task.id)
                .to_string_lossy()
                .into_owned(),
            assignment,
            brief: p.brief,
            done_criteria: p.done_criteria,
            result_format: p.result_format,
            capability_requests: team
                .member(a.member.as_str())
                .filter(|_| p.request.is_none())
                .map(|member| {
                    team.capabilities
                        .iter()
                        .filter(|c| c.allows(member))
                        .map(|c| c.id.clone())
                        .collect()
                })
                .unwrap_or_default(),
        })
    }
    pub(super) fn assignment_transcript(
        &self,
        caller: Caller,
        p: ReadTranscriptParams,
    ) -> Result<HistoryPage> {
        let a = self.assignment_info(&p.assignment)?;
        self.authorize_task_lookup(&caller, &self.task_info(&a.task)?)?;
        let session = a
            .session
            .ok_or_else(|| Error::InvalidState("分派还没有会话".into()))?;
        let limit = p.limit.unwrap_or(p.tail.unwrap_or(20)).clamp(1, 100);
        if let Some(after) = p.after {
            let mut entries = self.router.events_after(&session, after)?;
            entries.truncate(limit as usize);
            return Ok(HistoryPage {
                entries,
                before: None,
            });
        }
        self.router.history(&session, None, limit as usize)
    }
    fn acquire_lease(
        &self,
        task: &TaskInfo,
        a: &AssignmentInfo,
        path: &std::path::Path,
    ) -> Result<bool> {
        let path = std::fs::canonicalize(path)?;
        let owner = id(a.id.as_str(), "a_")?;
        self.mutate(self.event(&Caller::System, task, Some(a.id.clone()), EK::LeaseAcquired, json!({"path":path})), |tx| {
            let mut stmt = tx.prepare("SELECT root_path FROM leases WHERE assignment_id <> ?")?;
            let paths = stmt.query_map([owner], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if paths.iter().any(|held| path.starts_with(held) || std::path::Path::new(held).starts_with(&path)) {
                return Ok(false);
            }
            tx.execute("INSERT OR IGNORE INTO leases(root_path,assignment_id,acquired_at) VALUES(?,?,?)",
                params![path.to_string_lossy(), owner, chrono::Utc::now().to_rfc3339()])?;
            Ok(true)
        })
    }
    pub(super) fn release_lease(&self, a: &AssignmentInfo) -> Result<()> {
        let owner = id(a.id.as_str(), "a_")?;
        let holds: bool = self.store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM leases WHERE assignment_id=?)",
            [owner],
            |r| r.get(0),
        )?;
        if holds {
            let task = self.task_info(&a.task)?;
            self.mutate(
                self.event(
                    &Caller::System,
                    &task,
                    Some(a.id.clone()),
                    EK::LeaseReleased,
                    json!({}),
                ),
                |tx| {
                    tx.execute(
                        "DELETE FROM leases WHERE assignment_id=?",
                        [id(a.id.as_str(), "a_")?],
                    )?;
                    Ok(())
                },
            )?;
        }
        Ok(())
    }
}

impl Orchestrator {}
