//! 为已发布卡片选择成员。模型通过独立会话与单一选人工具返回决定。
use super::db::id;
use super::*;
use crate::Error;
use crate::event::Source;
use crate::host::{LaunchRequest, SessionRole};
use crate::ids::InstanceId;
use crate::router::NewSession;
use crate::store::events::EventKind;
use rusqlite::{OptionalExtension, params};
use serde_json::json;

impl Orchestrator {
    fn card_params(
        &self,
        task: &TaskInfo,
        plan: &BoardPlan,
        card: &BoardCard,
        member: MemberId,
    ) -> Result<Option<AssignParams>> {
        let lookup = |key: &str| {
            plan.published
                .iter()
                .find(|c| c.card.key == key)
                .and_then(|c| c.assignment.clone())
        };
        let Some(mut after) = card
            .after
            .iter()
            .map(|k| lookup(k))
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        let Some(review) = card
            .review_of
            .iter()
            .map(|k| lookup(k))
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        for a in &review {
            if !after.contains(a) {
                after.push(a.clone());
            }
        }
        let previous = match &card.continue_of {
            None => None,
            Some(key) => {
                let Some(prev) = lookup(key) else {
                    return Ok(None);
                };
                if !self.assignment_info(&prev)?.state.can_be_continued() {
                    return Ok(None);
                }
                Some(prev)
            }
        };
        let inputs = card
            .inputs
            .iter()
            .map(|i| {
                Ok(ArtifactInput {
                    from_assignment: lookup(&i.card)
                        .ok_or_else(|| Error::InvalidState("输入来源尚未分派".into()))?,
                    artifact: i.artifact.clone(),
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(AssignParams {
            task: Some(task.id.clone()),
            member,
            after,
            inputs,
            brief: card.brief.clone(),
            done_criteria: Some(card.done_criteria.clone()),
            request: card.request_id.clone(),
            result_format: card.result_format.clone(),
            continue_of: previous,
            review_of: (!review.is_empty()).then_some(review),
            workdir: None,
            max_turns: card.max_turns,
            max_minutes: card.max_minutes,
            idempotency_key: None,
        }))
    }

    fn candidates(
        &self,
        task: &TaskInfo,
        card: &BoardCard,
        after: &[AssignmentId],
    ) -> Result<(Vec<MemberId>, Vec<String>)> {
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let conn = self.store.conn();
        let request = card
            .request_id
            .as_ref()
            .map(|req| capabilities::request_on(&conn, req))
            .transpose()?;
        let template: Option<String> = conn.query_row(
            "SELECT template FROM tasks WHERE id=?",
            [id(task.id.as_str(), "t_")?],
            |r| r.get(0),
        )?;
        let template = template.as_deref().and_then(|n| team.template(n));
        let mut result = Vec::new();
        let mut excluded = Vec::new();
        for m in &team.members {
            if m.role.is_some()
                || template.is_some_and(|t| !t.members.is_empty() && !t.members.contains(&m.id))
            {
                continue;
            }
            if let Some(req) = &request {
                if !req.capability.is_empty() && !m.capabilities.contains(&req.capability) {
                    continue;
                }
                match wait_graph::check(&conn, &task.team, req, &m.id.clone().into(), after) {
                    Ok(()) => {}
                    Err(Error::InvalidState(reason)) => {
                        excluded.push(format!("{} · {reason}", m.id));
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            result.push(m.id.clone().into());
        }
        Ok((result, excluded))
    }

    fn card_issue(&self, task: &TaskInfo, card: &PublishedCard, reason: &str) -> Result<()> {
        self.mutate(self.event(&Caller::System,task,None,EventKind::BoardChanged,json!({"card":card.card.key,"reason":reason})),|tx|{
            tx.execute("UPDATE board_cards SET issue=? WHERE task_id=? AND card=? AND version=? AND current=1 AND assignment_id IS NULL",
                params![reason,id(task.id.as_str(),"t_")?,card.card.key,card.version])?;
            Ok(())
        })
    }

    pub(super) async fn schedule_cards(&self, task: &TaskInfo) -> Result<()> {
        let plan = self.board_plan(&task.id)?;
        if matches!(
            plan.hold.as_deref(),
            Some("failed" | "interrupted" | "paused")
        ) {
            return Ok(());
        }
        // 同一批已落库的绑定可以立即供后续卡片使用，旧执行的输入保持不变。
        let mut bindings = plan.clone();
        let mut batch = Vec::new();
        for (index, card) in plan.published.iter().enumerate() {
            if card.assignment.is_some() || card.issue.is_some() {
                continue;
            }
            if let Some(req) = &card.card.request_id {
                let request = capabilities::request_on(&self.store.conn(), req)?;
                if request.state.is_terminal() {
                    self.card_issue(
                        task,
                        card,
                        &format!(
                            "协助请求 {req} 已结束：{}",
                            super::db::name(&request.state)?
                        ),
                    )?;
                    continue;
                }
            }
            if plan.hold.is_some()
                && !self.store.conn().query_row(
                    "SELECT EXISTS(SELECT 1 FROM board_drain_cards WHERE task_id=? AND card=?)",
                    params![id(task.id.as_str(), "t_")?, card.card.key],
                    |r| r.get::<_, bool>(0),
                )?
            {
                continue;
            }
            let Some(mut p) = self.card_params(task, &bindings, &card.card, "".into())? else {
                continue;
            };
            let (candidates, excluded) = self.candidates(task, &card.card, &p.after)?;
            let choice = if let Some(prev) = &p.continue_of {
                let member = self.assignment_info(prev)?.member;
                if card.card.member.as_ref().is_some_and(|m| m != &member) {
                    self.card_issue(task, card, "续接成员与原卡片不符")?;
                    continue;
                }
                Some((member, format!("续接 {prev}"), None))
            } else if let Some(member) = &card.card.member {
                Some((member.clone(), "用户指定".to_owned(), None))
            } else if task.assignment_replay
                && let Some(req) = &card.card.request_id
            {
                let request = capabilities::request_on(&self.store.conn(), req)?;
                self.replay_choice(
                    self.config.current().team(&task.team)?,
                    &request,
                    &candidates,
                )?
                .map(|(member, b)| (member, format!("历史匹配 {b}"), Some(b)))
            } else if task.assignment_replay {
                let members=self.store.conn().prepare("SELECT a.member,max(e.seq) FROM board_cards b
                    JOIN assignments a ON a.id=b.assignment_id JOIN tasks t ON t.id=a.task_id
                    JOIN events e ON e.assignment_id=a.id AND e.kind='assignment_created'
                    WHERE t.team=? AND a.state='done' AND json_extract(b.spec,'$.brief')=?
                    AND json_extract(b.spec,'$.done_criteria')=? AND json_extract(b.spec,'$.request_id') IS NULL
                    AND json_extract(b.spec,'$.result_format') IS ? AND json_extract(e.data,'$.replay_basis') IS NULL
                    GROUP BY a.member")?
                    .query_map(params![task.team.as_str(),card.card.brief,card.card.done_criteria,card.card.result_format],
                    |r|Ok((MemberId::from(r.get::<_,String>(0)?),r.get::<_,i64>(1)?)))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                let valid: Vec<_> = members
                    .into_iter()
                    .filter(|(m, _)| candidates.contains(m))
                    .collect();
                match valid.as_slice() {
                    [(m, event)] => Some((
                        m.clone(),
                        format!("历史匹配事件 {event}"),
                        Some(json!({"event":event})),
                    )),
                    _ => None,
                }
            } else {
                None
            };
            let published: bool = self.store.conn().query_row(
                "SELECT user_published FROM board_cards WHERE task_id=? AND card=? AND version=?",
                params![id(task.id.as_str(), "t_")?, card.card.key, card.version],
                |r| r.get(0),
            )?;
            if !board::may_select(
                task.driver,
                card.card.request_id.is_some(),
                published,
                choice.as_ref().is_some_and(|(_, _, r)| r.is_some()),
            ) {
                continue;
            }
            if let Some((member, basis, replay)) = choice {
                p.member = member;
                let caller = if card.card.member.is_some() {
                    Caller::Me {
                        device: "board".into(),
                    }
                } else {
                    Caller::System
                };
                match self.queue_card_assignment(
                    &caller,
                    p,
                    None,
                    replay,
                    Some((card, &basis, None)),
                ) {
                    Ok((aid, _)) => bindings.published[index].assignment = Some(aid),
                    Err(e) => self.card_issue(task, card, &e.to_string())?,
                }
                continue;
            }
            if candidates.is_empty() {
                let reason = if excluded.is_empty() {
                    "没有满足任务能力及授权条件的成员".to_owned()
                } else {
                    excluded.join("；")
                };
                self.card_issue(task, card, &reason)?;
                continue;
            }
            let session: Option<i64> = self.store.conn().query_row(
                "SELECT decision_session FROM board_cards WHERE task_id=? AND card=? AND version=?",
                params![id(task.id.as_str(), "t_")?, card.card.key, card.version],
                |r| r.get(0),
            )?;
            if let Some(session) = session {
                if !self.host.is_running(&SessionId::from_seq(session)) {
                    self.card_issue(task, card, "派发会话已结束，请用户调整任务板")?;
                }
                continue;
            }
            batch.push((card, candidates));
        }
        if !batch.is_empty()
            && !self
                .host
                .instances()
                .iter()
                .any(|i| i.team == task.team && i.instance.member.as_str() == "dispatcher")
            && let Err(error) = self.start_dispatcher(task, &batch).await
        {
            for (card, _) in batch {
                self.card_issue(task, card, &error.to_string())?;
            }
        }
        Ok(())
    }

    fn reserve_cards(
        &self,
        task: &TaskId,
        session: &SessionId,
        batch: &[(&PublishedCard, Vec<MemberId>)],
    ) -> Result<()> {
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        for (card, _) in batch {
            let changed = tx.execute(
                "UPDATE board_cards SET decision_session=?
                    WHERE task_id=? AND card=? AND version=? AND current=1
                      AND assignment_id IS NULL AND decision_session IS NULL AND issue IS NULL",
                params![
                    id(session.as_str(), "s_")?,
                    id(task.as_str(), "t_")?,
                    card.card.key,
                    card.version
                ],
            )?;
            if changed != 1 {
                return Err(Error::InvalidState("待派发卡片已更新".into()));
            }
        }
        tx.commit()?;
        Ok(())
    }

    async fn start_dispatcher(
        &self,
        task: &TaskInfo,
        batch: &[(&PublishedCard, Vec<MemberId>)],
    ) -> Result<()> {
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let agent = config.global.agent_for(team, "dispatcher")?.1;
        let instance = InstanceId {
            member: "dispatcher".into(),
            index: 1,
        };
        let cwd = self.dirs.task(&task.team, &task.id);
        let session = self
            .router
            .create_session(NewSession {
                team: task.team.clone(),
                instance: instance.clone(),
                role: SessionRole::Dispatcher,
                task: Some(task.id.clone()),
                engine: agent.engine.clone(),
                cwd: cwd.clone(),
                title: Some(format!("派发 {} 张任务卡", batch.len())),
            })?
            .id;
        let result = async {
            self.reserve_cards(&task.id,&session,batch)?;
            self.router.launch(LaunchRequest {
                session: session.clone(),
                team: task.team.clone(),
                instance,
                role: SessionRole::Dispatcher,
                task: Some(task.id.clone()),
                cwd,
                add_dirs: vec![],
                system_prompt: "你是派发角色。根据任务和候选职责选人，对 cards 中每张卡各调用一次 dispatch_choice，card 填卡片 key。信息不足时省略 member 并提交澄清原因。".into(),
                extra_deny_tools: vec![],
                mcp_servers: Default::default(),
                skills: Default::default(),
                max_turns: None,
                resume: None,
            }).await?;
            let mut cards=vec![];
            for (card,candidates) in batch {
                let members: Vec<_> = team.members.iter()
                    .filter(|m| candidates.iter().any(|id| id.as_str() == m.id))
                    .map(|m| json!({"member":m.id,"description":config.global.description_of(m),"capabilities":m.capabilities}))
                    .collect();
                let envelope = card.card.request_id.as_ref()
                    .map(|r| capabilities::request_on(&self.store.conn(), r))
                    .transpose()?.map(|r| r.envelope);
                cards.push(json!({"task":card.card,"request":envelope,"candidates":members}));
            }
            let data=json!({"overview":self.task_overview(&task.id)?,"cards":cards});
            self.router.prompt(&session, task_flow::prompt(data.to_string(), Source::System)).await
        }.await;
        if result.is_err() {
            if self.host.is_running(&session) {
                self.host.stop(&session).await?;
            }
            self.router.close_session(&session)?;
        }
        result
    }

    pub fn dispatch_choice(&self, session: &SessionId, choice: DispatchChoice) -> Result<()> {
        let info = self.router.get_session(session)?;
        if info.role != SessionRole::Dispatcher || choice.reason.trim().is_empty() {
            return Err(Error::Denied("需要派发会话和选择理由".into()));
        }
        let task = self.task_info(&task_flow::task_required(info.task)?)?;
        let key:String=self.store.conn().query_row("SELECT card FROM board_cards WHERE decision_session=? AND card=? AND current=1 AND assignment_id IS NULL AND issue IS NULL",params![id(session.as_str(),"s_")?,choice.card],|r|r.get(0)).optional()?.ok_or_else(||Error::InvalidState("派发决定已失效".into()))?;
        let plan = self.board_plan(&task.id)?;
        let card = plan
            .published
            .iter()
            .find(|c| c.card.key == key)
            .ok_or_else(|| Error::InvalidState("卡片已变更".into()))?;
        let Some(member) = choice.member else {
            return self.mutate(self.event(&Caller::System,&task,None,EventKind::BoardChanged,json!({"card":key,"reason":choice.reason,"session":session})),|tx|{
                if tx.execute("UPDATE board_cards SET issue=? WHERE task_id=? AND card=? AND current=1 AND version=? AND decision_session=? AND assignment_id IS NULL AND issue IS NULL",params![choice.reason,id(task.id.as_str(),"t_")?,key,card.version,id(session.as_str(),"s_")?])?!=1{return Err(Error::InvalidState("派发决定已失效".into()));}
                Ok(())
            });
        };
        let p = self
            .card_params(&task, &plan, &card.card, member)?
            .ok_or_else(|| Error::InvalidState("前置分派已变更".into()))?;
        if !self
            .candidates(&task, &card.card, &p.after)?
            .0
            .contains(&p.member)
        {
            return Err(Error::Denied("所选成员不在合法候选中".into()));
        }
        self.queue_card_assignment(
            &Caller::System,
            p,
            None,
            None,
            Some((card, &choice.reason, Some(session))),
        )?;
        Ok(())
    }
}
