//! Agent 只能在真实会话内查阅和提交候选。工具参数不能指定身份和授权来源。
use super::db::id;
use super::*;
use crate::error::Error;
use crate::event::{
    Coverage, EventPayload, MemoryOrigin as Origin, MemoryReference, ReferenceAction as Action,
    Source,
};
use crate::host::SessionRole;
use crate::memory::{InboxFilter, Operation, Provenance, ReadItem, reference::Reference};
use crate::router::{SessionInfo, SessionStatus, TurnState};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

struct Access<'a> {
    info: &'a SessionInfo,
    generation: i64,
    turn: Option<String>,
    call_id: String,
}

impl Orchestrator {
    fn check_access(&self, access: &Access<'_>) -> Result<()> {
        let info = access.info;
        let current = self.router.get_session(&info.id)?;
        if current.status != SessionStatus::Active
            || current.turn == TurnState::Idle
            || access.turn.is_none()
            || !self
                .router
                .is_current_generation(&info.id, access.generation)
            || access.turn != self.router.active_turn(&info.id)?
            || current.assignment != info.assignment
        {
            return Err(Error::conflict("turn_changed", "记忆工具所属轮次已变化"));
        }
        if info.role == SessionRole::MemoryCurator {
            self.curator_operation(info)?;
        }
        Ok(())
    }

    /// 仅真实返回的全文算作基线。工具读取和完整注入可用，摘要、标题或历史轮次均不可用。
    pub(super) fn require_full_read(
        &self,
        info: &SessionInfo,
        block: &str,
        key: &str,
        version: &str,
    ) -> Result<()> {
        let turn = self
            .router
            .active_turn(&info.id)?
            .ok_or_else(Error::unavailable)?;
        let read: bool = self.store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM session_events
            WHERE session_id=? AND json_extract(event,'$.turn_id')=? AND json_extract(event,'$.source')='system'
            AND json_extract(event,'$.event.type')='memory_reference'
            AND json_extract(event,'$.event.action') IN ('injected','read') AND json_extract(event,'$.event.coverage')='full'
            AND json_extract(event,'$.event.block')=? AND json_extract(event,'$.event.key')=? AND json_extract(event,'$.event.entry_version')=?)",
            params![id(info.id.as_str(), "s_")?, turn, block, key, version],
            |row| row.get(0),
        )?;
        if !read {
            return Err(Error::Denied("须在本轮完整读取并核对同一条目版本".into()));
        }
        Ok(())
    }

    fn proposal_source(&self, access: &Access<'_>) -> Result<Provenance> {
        let info = access.info;
        let turn = access
            .turn
            .as_ref()
            .ok_or_else(|| Error::Denied("没有生效的用户要求".into()))?;
        if info.role == SessionRole::Superagent {
            return Err(Error::Denied("带队人不可投稿".into()));
        }
        let message: Option<u64> = self.store.conn().query_row(
            "SELECT seq FROM session_events
            WHERE session_id=? AND json_extract(event,'$.turn_id')=? AND json_extract(event,'$.source')='me'
            AND json_extract(event,'$.event.type')='user_message' ORDER BY seq DESC LIMIT 1",
            params![id(info.id.as_str(), "s_")?, turn],
            |row| row.get::<_, i64>(0),
        ).optional()?.and_then(|seq| u64::try_from(seq).ok());
        let mut authorized = message.is_some();
        if let Some(task) = &info.task {
            let current = self.task_info(task)?;
            if current.ended_at.is_some() || Some(current.cycle) != info.cycle {
                return Err(Error::unavailable());
            }
            if let Some(a) = &info.assignment {
                let assignment = self.assignment_info(a)?;
                if assignment.cycle != current.cycle
                    || assignment.state.is_terminal()
                    || assignment.session.as_ref() != Some(&info.id)
                {
                    return Err(Error::unavailable());
                }
                // 用户的初始任务说明、当前 cycle 追加要求和当前用户派卡是可核对的来源。
                authorized |= assignment.created_by == "me"
                    || current.cycle == 1
                    || self
                        .requirements(task)?
                        .iter()
                        .any(|r| r.cycle == current.cycle);
            }
        }
        if !authorized {
            return Err(Error::Denied(
                "缺少本次用户指令或当前分派的用户交付要求".into(),
            ));
        }
        Ok(Provenance {
            task: info.task.clone(),
            cycle: info.cycle,
            assignment: info.assignment.clone(),
            session: Some(info.id.clone()),
            member: Some(info.member.clone()),
            messages: message.into_iter().collect(),
            excerpts: vec![],
        })
    }

    async fn propose_from_session(
        &self,
        access: &Access<'_>,
        memory: &Memory,
        p: MemoryProposal,
    ) -> Result<Value> {
        let info = access.info;
        let candidate = p.candidate;
        if candidate.session.is_some()
            || !candidate.messages.is_empty()
            || info.role != SessionRole::MemoryCurator && !p.sources.is_empty()
        {
            return Err(Error::Denied("不能指定或借用其他会话的来源".into()));
        }
        let source = self.proposal_source(access)?;
        let key = candidate.source_key()?;
        if candidate.operation != Operation::Create {
            let version = candidate
                .entry_version
                .as_deref()
                .ok_or_else(|| Error::InvalidParams("缺少 entry_version".into()))?;
            self.require_full_read(info, &candidate.block, &key, version)?;
        }
        let block = candidate.block.clone();
        if info.role == SessionRole::MemoryCurator {
            self.curator_validate_proposal(info, &candidate, &p.sources)
                .await?;
        }
        let draft = memory
            .save_checked(&info.team, candidate, source, None, p.sources, || {
                self.check_access(access)?;
                if !self.session_memory(&info.id)?.writable(&info.team, &block) {
                    return Err(Error::unavailable());
                }
                self.proposal_source(access)?;
                Ok(())
            })
            .await?;
        let caller = match (&info.task, &info.assignment) {
            (Some(task), Some(assignment)) => Caller::Member {
                session: info.id.clone(),
                task: task.clone(),
                assignment: assignment.clone(),
            },
            _ => Caller::System,
        };
        self.record_draft(&caller, &draft, "submitted")?;
        if info.role == SessionRole::MemoryCurator {
            self.curator_submitted(info, &draft);
        }
        Ok(json!({"proposal_id":draft.proposal_id,"revision":draft.revision,"status":draft.status}))
    }

    async fn check_link(
        &self,
        info: &SessionInfo,
        memory: &Memory,
        via: &ReadItem,
        items: &[ReadItem],
    ) -> Result<()> {
        let source = memory.agent_entry(&info.team, &via.block, &via.key).await?;
        self.require_full_read(
            info,
            &via.block,
            source["key"].as_str().ok_or_else(Error::unavailable)?,
            source["entry_version"]
                .as_str()
                .ok_or_else(Error::unavailable)?,
        )?;
        let targets = crate::memory::reference::parse(
            source["content"].as_str().ok_or_else(Error::unavailable)?,
        )
        .into_iter()
        .filter_map(|mention| mention.target)
        .collect::<std::collections::BTreeSet<_>>();
        for item in items {
            if !targets.contains(&Reference::new(&item.block, &item.key)?) {
                return Err(Error::unavailable());
            }
        }
        Ok(())
    }

    pub(crate) async fn memory_tool(
        &self,
        session: &SessionId,
        generation: i64,
        turn: Option<String>,
        tool: MemoryTool,
    ) -> Result<Value> {
        // 内带和转接工具共用投递屏障，等待后仍按收到请求时的代次和轮次校验。
        let info = self.router.session_after_delivery(session).await?;
        let a = Access {
            info: &info,
            generation,
            turn,
            call_id: format!("call_{}", crate::memory::random_id()?),
        };
        self.check_access(&a)?;
        let team = &info.team;
        let returns_content = matches!(
            &tool,
            MemoryTool::List
                | MemoryTool::Describe(_)
                | MemoryTool::Search(_)
                | MemoryTool::Read(_)
                | MemoryTool::Drafts(_)
                | MemoryTool::Draft(_, _)
                | MemoryTool::Dreaming(_)
        );
        let config = self.config.current();
        let memory = self.session_memory(session)?;
        let mut references = Vec::new();
        let result = self
            .perform_memory_tool(&a, &memory, tool, &mut references)
            .await;
        self.check_access(&a)?;
        if returns_content
            && result.is_ok()
            && (!Arc::ptr_eq(&config, &self.config.current())
                || memory.names(team)? != self.session_memory(session)?.names(team)?)
        {
            // 重载期间读取到旧快照时不再向会话交付旧范围的数据。
            return Err(Error::unavailable());
        }
        if let Err(error) = &result {
            references.clear();
            let reason = match error {
                Error::EntryTooLarge => "too_large",
                Error::LimitExceeded(_) => "limit",
                Error::NotFound(_) => "unavailable",
                Error::Conflict { reason, .. } => reason,
                _ => return result,
            };
            references.push(MemoryReference::new(None, Origin::Tool).unavailable(reason));
        }
        for mut e in references {
            e.call_id = Some(a.call_id.clone());
            self.router.publish(
                session,
                Source::System,
                info.assignment.as_ref(),
                EventPayload::MemoryReference(e),
            )?;
        }
        result
    }

    async fn perform_memory_tool(
        &self,
        a: &Access<'_>,
        memory: &Memory,
        tool: MemoryTool,
        references: &mut Vec<MemoryReference>,
    ) -> Result<Value> {
        let info = a.info;
        let team = &info.team;
        let op = if info.role == SessionRole::MemoryCurator {
            Some(self.curator_operation(info)?)
        } else {
            None
        };
        use MemoryTool::*;
        match tool {
            List | Describe(_) => {
                let only = if let Describe(name) = &tool {
                    Some(name.as_str())
                } else {
                    None
                };
                let mut rows = memory.list_blocks(team, only, false).await?;
                for row in &mut rows {
                    let name = row["block"]
                        .as_str()
                        .ok_or_else(Error::unavailable)?
                        .to_owned();
                    let can_propose = info.role != SessionRole::Superagent
                        && row["writable"] == true
                        && op
                            .as_ref()
                            .is_none_or(|op| op.propose_blocks.contains(&name));
                    row["propose"] = json!(can_propose);
                    let r = Reference::new(&name, "")?;
                    let mut e = MemoryReference::new(Some(&r), Origin::Tool);
                    e.action = Action::Read;
                    e.coverage = Coverage::Summary;
                    e.chars = row[if only.is_some() {
                        "rules"
                    } else {
                        "description"
                    }]
                    .as_str()
                    .map_or(0, |s| s.chars().count());
                    references.push(e);
                }
                if only.is_some() {
                    rows.pop().ok_or_else(Error::unavailable)
                } else {
                    Ok(json!(rows))
                }
            }
            Search(p) => {
                let result = memory.browse(team, &p).await?;
                for row in result["items"].as_array().into_iter().flatten() {
                    let mut e = reference_for(row, Action::Matched)?;
                    e.coverage = Coverage::Summary;
                    e.chars = row["snippet"].as_str().map_or(0, |s| s.chars().count());
                    references.push(e);
                }
                Ok(result)
            }
            Read(p) => {
                let single = p.items.is_none();
                let items = match (p.items, p.block, p.key) {
                    (Some(items), None, None) => items,
                    (None, Some(block), Some(key)) => vec![ReadItem { block, key }],
                    _ => {
                        return Err(Error::InvalidParams(
                            "指定 block 和 key，或提供 items 列表".into(),
                        ));
                    }
                };
                if let Some(via) = &p.via {
                    self.check_link(info, memory, via, &items).await?;
                }
                let mut rows = memory.agent_entries(team, &items).await?;
                for row in &mut rows {
                    let mut e = reference_for(row, Action::Read)?;
                    if p.via.is_some() {
                        e.origins.insert(0, Origin::Link);
                    }
                    e.coverage = Coverage::Full;
                    e.chars = row["content"].as_str().map_or(0, |s| s.chars().count());
                    if let Some(op) = &op
                        && op.dreaming
                    {
                        self.curator_validate_read(info, row).await?;
                        e.origins.insert(0, Origin::Dreaming);
                    }
                    references.push(e);
                }
                if single {
                    rows.pop().ok_or_else(Error::unavailable)
                } else {
                    Ok(json!(rows))
                }
            }
            Propose(p) => self.propose_from_session(a, memory, *p).await,
            _ if op.is_none() => Err(Error::Denied("仅记忆管理员可用".into())),
            Drafts(p) => memory.inbox_list(
                team,
                &InboxFilter {
                    task: p.task,
                    cycle: p.cycle,
                    cursor: p.cursor,
                    limit: p.limit,
                    ..Default::default()
                },
            ),
            Draft(p, diff) => {
                let d = memory.agent_draft(team, &p.proposal_id, p.expected_revision)?;
                if diff {
                    memory.draft_diff(team, &d.reference()).await
                } else {
                    Ok(
                        json!({"proposal_id":d.proposal_id,"revision":d.revision,"candidate":d.candidate,"source":d.source,"sources":d.sources,"previous":d.previous}),
                    )
                }
            }
            Dreaming(p) => self.dreaming_page(info, p).await,
            Check(p) => self.dreaming_check(info, p).await,
            Suggest(p) => self.suggest_task(info, p),
        }
    }
}

fn reference_for(row: &Value, action: Action) -> Result<MemoryReference> {
    let r = Reference::new(
        row["block"].as_str().ok_or_else(Error::unavailable)?,
        row["key"].as_str().ok_or_else(Error::unavailable)?,
    )?;
    let mut e = MemoryReference::new(Some(&r), Origin::Tool);
    e.action = action;
    e.entry_version = row["entry_version"].as_str().map(String::from);
    e.commit = row["commit"].as_str().map(String::from);
    Ok(e)
}
