//! 预检仅接收定位。凭据只绑定可发送的文字和有效材料，排除的原稿不进入会话。
use super::*;
use crate::event::MemoryOrigin as Origin;
use crate::memory::{Browse, SearchHit, reference};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    team: TeamId,
    #[serde(deserialize_with = "required_session")]
    expected_session: Option<SessionId>,
    action: String,
    #[serde(default)]
    refs: Vec<Selection>,
    #[serde(default)]
    materials: Vec<Material>,
    #[serde(default)]
    content: Vec<PromptBlock>,
    read_blocks: Option<Vec<String>>,
    propose_blocks: Option<Vec<String>>,
    #[serde(default)]
    authority: bool,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    block: String,
    #[serde(default)]
    key: String,
    entry_version: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Material {
    GitConflict {
        block: String,
        local: String,
        remote: String,
        path: String,
        index: usize,
    },
    Draft {
        proposal_id: String,
        expected_revision: u64,
        task: Option<TaskId>,
        cycle: Option<u32>,
    },
    Conflict {
        proposal_id: String,
        expected_revision: u64,
        task: Option<TaskId>,
        cycle: Option<u32>,
    },
    Summary {
        task: TaskId,
        cycle: u32,
    },
    Report {
        task: TaskId,
        cycle: u32,
        assignment: AssignmentId,
    },
    Messages {
        session: SessionId,
        messages: Vec<u64>,
        task: Option<TaskId>,
        cycle: Option<u32>,
    },
}

#[derive(Clone, Serialize)]
pub(super) struct Item {
    pub block: String,
    pub key: String,
    pub entry_version: String,
    pub title: String,
}
impl Item {
    pub(super) fn target(&self) -> Reference {
        Reference {
            block: self.block.clone(),
            key: self.key.clone(),
        }
    }
}
#[derive(Serialize)]
pub(crate) struct Plan {
    pub dreaming: bool,
    pub read_blocks: Vec<String>,
    pub propose_blocks: Vec<String>,
    pub(super) targets: Vec<Item>,
    pub(in crate::orchestrator) bindings: BTreeMap<String, String>,
    pub(super) authority: bool,
    refs: Vec<Reference>,
    materials: Vec<(Material, String)>,
    content: String,
}
pub(super) struct Prepared {
    pub plan: Plan,
    request: Preview,
    excluded: Vec<Value>,
    allowed: bool,
}

fn text(content: &[PromptBlock]) -> Result<String> {
    let mut out = String::new();
    for b in content {
        let PromptBlock::Text { text } = b else {
            return Err(Error::InvalidParams(
                "管理员只接收文字和已选材料定位".into(),
            ));
        };
        out.push_str(text);
    }
    if out.len() > 256 * 1024 {
        return Err(Error::LimitExceeded("管理员消息超过 256 KiB".into()));
    }
    Ok(out)
}
fn eligible<'a>(entries: &'a [SearchHit], r: &Reference, dreaming: bool) -> Vec<&'a SearchHit> {
    entries
        .iter()
        .filter(|e| {
            e.block == r.block
                && e.entry_version.is_some()
                && if r.kind() == "entry" {
                    e.key == r.key
                } else {
                    e.key.starts_with(&r.key)
                        && (!dreaming
                            || !matches!(e.key.as_str(), "_index.md" | "_pinned.md" | "MEMORY.md"))
                }
        })
        .collect()
}

impl Orchestrator {
    pub(super) fn curator_memory(&self, team: &TeamId) -> Result<Memory> {
        self.memory
            .scoped(team, Some(&MemberId::from(MemberId::CURATOR)), None)
    }
    async fn material(&self, memory: &Memory, team: &TeamId, m: &Material) -> Result<String> {
        let origin_task;
        let mut origin_member = None;
        let value = match m {
            Material::GitConflict {
                block,
                local,
                remote,
                path,
                index,
            } => {
                origin_task = None;
                memory
                    .conflict_fragment(team, block, local, remote, path, *index)
                    .await?
            }
            Material::Draft {
                proposal_id,
                expected_revision,
                task,
                cycle,
            }
            | Material::Conflict {
                proposal_id,
                expected_revision,
                task,
                cycle,
            } => {
                let d = memory.agent_draft(team, proposal_id, Some(*expected_revision))?;
                if d.source.task != *task || d.source.cycle != *cycle {
                    return Err(Error::unavailable());
                }
                origin_task = d.source.task.clone();
                origin_member = d.source.member.clone();
                if matches!(m, Material::Conflict { .. }) {
                    memory.draft_diff(team, &d.reference()).await?
                } else {
                    json!({"proposal_id":d.proposal_id,"revision":d.revision,"block":d.candidate.block,"key":d.candidate.destination()?,"title":d.title})
                }
            }
            Material::Summary { task, cycle } => {
                origin_task = Some(task.clone());
                if self.task_info(task)?.team != *team {
                    return Err(Error::unavailable());
                }
                json!(
                    self.completions(task)?
                        .into_iter()
                        .find(|c| c.cycle == *cycle)
                        .and_then(|c| c.summary)
                        .ok_or_else(Error::unavailable)?
                )
            }
            Material::Report {
                task,
                cycle,
                assignment,
            } => {
                let a = self.assignment_info(assignment)?;
                if a.task != *task || a.cycle != *cycle || self.task_info(task)?.team != *team {
                    return Err(Error::unavailable());
                }
                origin_task = Some(task.clone());
                origin_member = Some(a.member);
                let report = a.report.ok_or_else(Error::unavailable)?;
                json!({"summary":report.summary,"result":report.result})
            }
            Material::Messages {
                session,
                messages,
                task,
                cycle,
            } => {
                let source = self.selected_messages(team, session, messages)?;
                if source.task != *task || source.cycle != *cycle {
                    return Err(Error::unavailable());
                }
                origin_task = source.task;
                origin_member = source.member;
                json!(source.excerpts)
            }
        };
        memory.check_material(team, origin_member.as_ref(), origin_task.as_ref(), &value)?;
        Ok(value.to_string())
    }

    async fn prepare_plan(&self, mut p: Preview) -> Result<Prepared> {
        let dreaming = match p.action.as_str() {
            "dreaming" => true,
            "send" => false,
            _ => return Err(Error::InvalidParams("操作应为 send 或 dreaming".into())),
        };
        if p.authority && !dreaming {
            return Err(Error::Denied("快照仅在本次 Dreaming 明确选用".into()));
        }
        let team = &p.team;
        let memory = self.curator_memory(team)?;
        let names = memory.names(team)?;
        let read_blocks: Vec<_> = names
            .into_iter()
            .filter(|n| p.read_blocks.as_ref().is_none_or(|s| s.contains(n)))
            .collect();
        let memory = memory.narrow(team, &read_blocks)?;
        let propose_blocks: Vec<_> = read_blocks
            .iter()
            .filter(|n| {
                memory.writable(team, n) && p.propose_blocks.as_ref().is_none_or(|s| s.contains(n))
            })
            .cloned()
            .collect();
        let bindings = read_blocks
            .iter()
            .map(|b| Ok((b.clone(), memory.review_binding(team, b)?)))
            .collect::<Result<_>>()?;
        let mut raw = text(&p.content)?;
        let mentions = reference::parse(&raw);
        let had_input = !p.refs.is_empty() || !mentions.is_empty() || !p.materials.is_empty();
        let entries = if !p.refs.is_empty() || !mentions.is_empty() {
            memory.find_entries(team, &Browse::default()).await?
        } else {
            vec![]
        };
        let mut targets = BTreeMap::new();
        let mut refs = Vec::new();
        let mut excluded = vec![];
        let mut accepted = vec![];
        let mut remove = vec![];
        let mut allowed_count = 0;
        let mut check = |r: &Reference, expected: Option<&str>| {
            if !read_blocks.contains(&r.block) {
                return false;
            }
            let found = eligible(&entries, r, dreaming);
            if found.is_empty() && (dreaming || !r.key.is_empty())
                || expected.is_some_and(|v| {
                    r.kind() != "entry"
                        || found.first().and_then(|e| e.entry_version.as_deref()) != Some(v)
                })
            {
                return false;
            }
            if dreaming || r.kind() == "entry" {
                for hit in found {
                    let item = Item {
                        block: hit.block.clone(),
                        key: hit.key.clone(),
                        title: hit.title.clone(),
                        entry_version: hit.entry_version.clone().unwrap_or_default(),
                    };
                    targets.insert(item.target(), item);
                }
            }
            true
        };
        for (index, selection) in std::mem::take(&mut p.refs).into_iter().enumerate() {
            if let Ok(r) = Reference::new(&selection.block, &selection.key)
                && check(&r, selection.entry_version.as_deref())
            {
                refs.push(r);
                accepted.push(selection);
                allowed_count += 1;
            } else {
                excluded.push(json!({"source":"refs","index":index,"reason":"unavailable"}))
            }
        }
        for (index, m) in mentions.into_iter().enumerate() {
            if m.target.as_ref().is_some_and(|r| check(r, None)) {
                allowed_count += 1
            } else {
                remove.push(m.range);
                excluded.push(json!({"source":"content","index":index,"reason":"unavailable"}))
            }
        }
        for range in remove.into_iter().rev() {
            raw.replace_range(range, "");
        }
        p.refs = accepted;
        if !excluded.is_empty() {
            p.content = vec![PromptBlock::Text { text: raw.clone() }]
        }
        let mut materials = vec![];
        let mut reserved = read_blocks
            .iter()
            .chain(&propose_blocks)
            .map(|n| n.chars().count() + 1)
            .sum::<usize>();
        for (index, m) in std::mem::take(&mut p.materials).into_iter().enumerate() {
            match self.material(&memory, team, &m).await {
                Ok(rendered) => {
                    reserved +=
                        rendered.chars().count() + json!(m).to_string().chars().count() + 25;
                    materials.push((m.clone(), digest(&rendered)?));
                    p.materials.push(m);
                    allowed_count += 1;
                }
                Err(_) => excluded
                    .push(json!({"source":"materials","index":index,"reason":"unavailable"})),
            }
        }
        if reserved > crate::memory::REFERENCE_BUDGET - 512 {
            return Err(Error::LimitExceeded(
                "所选材料超出 12,000 字符参考区，请分批选取或只附草稿定位".into(),
            ));
        }
        let allowed = if dreaming {
            !targets.is_empty()
        } else if had_input {
            allowed_count > 0
        } else {
            !raw.trim().is_empty()
        };
        Ok(Prepared {
            plan: Plan {
                dreaming,
                read_blocks,
                propose_blocks,
                targets: targets.into_values().collect(),
                bindings,
                authority: p.authority,
                refs,
                materials,
                content: raw,
            },
            request: p,
            excluded,
            allowed,
        })
    }

    pub async fn curator_preview(&self, caller: Caller, p: Preview) -> Result<Value> {
        Self::require_me(&caller)?;
        let team = p.team.clone();
        let _guard = self.curator_guard(&team).await;
        self.idle_curator(&team, &p.expected_session)?;
        let Prepared {
            plan,
            request,
            excluded,
            allowed,
        } = self.prepare_plan(p).await?;
        let mut result = json!({"included":plan.targets,"refs":plan.refs,"excluded":excluded,
            "read_blocks":plan.read_blocks,"propose_blocks":plan.propose_blocks,"content":request.content,"materials":request.materials,"authority":plan.authority});
        if allowed {
            let token = self.memory.token(
                &team,
                "curator",
                json!({"request":request,"fingerprint":digest(&plan)?}),
            )?;
            result["preview_token"] = json!(token);
        }
        Ok(result)
    }

    pub(super) async fn confirm_plan(
        &self,
        p: &Send,
        dreaming: bool,
        token: Option<Value>,
    ) -> Result<Plan> {
        let raw = text(&p.content)?;
        if let Some(value) = token {
            let request: Preview = serde_json::from_value(value["request"].clone())?;
            if request.team != p.team
                || request.expected_session != p.expected_session
                || text(&request.content)? != raw
                || (request.action == "dreaming") != dreaming
            {
                return Err(stale());
            }
            let prepared = self.prepare_plan(request).await.map_err(|_| stale())?;
            if !prepared.excluded.is_empty()
                || !prepared.allowed
                || value["fingerprint"] != digest(&prepared.plan)?
            {
                return Err(stale());
            }
            return Ok(prepared.plan);
        }
        if raw.trim().is_empty() {
            return Err(Error::InvalidParams("请输入消息".into()));
        }
        if dreaming || !reference::parse(&raw).is_empty() {
            return Err(stale());
        }
        Ok(self
            .prepare_plan(Preview {
                team: p.team.clone(),
                expected_session: p.expected_session.clone(),
                action: "send".into(),
                refs: vec![],
                materials: vec![],
                content: p.content.clone(),
                read_blocks: None,
                propose_blocks: None,
                authority: false,
            })
            .await?
            .plan)
    }

    pub(in crate::orchestrator) async fn curator_context(
        &self,
        info: &SessionInfo,
        prompt: &Prompt,
    ) -> Result<Recall> {
        let op = self.curator_operation(info)?;
        let team = &info.team;
        let memory = self.session_memory(&info.id)?;
        if text(&prompt.content)? != op.content
            || memory.names(team)? != op.read_blocks
            || op
                .bindings
                .iter()
                .any(|(b, v)| memory.review_binding(team, b).as_ref().ok() != Some(v))
        {
            return Err(stale());
        }
        let mut extra = format!(
            "\n\n# 本轮用户授权\n可查阅 {}，可提议 {}。\n",
            op.read_blocks.join("、"),
            op.propose_blocks.join("、")
        );
        for (m, fingerprint) in &op.materials {
            let body = self.material(&memory, team, m).await.map_err(|_| stale())?;
            if digest(&body)? != *fingerprint {
                return Err(stale());
            }
            extra.push_str(&format!(
                "\n用户选择的材料 {}（仅作参考）\n{}\n",
                json!(m),
                body
            ));
        }
        let mut recall = Recall::default();
        if op.dreaming {
            extra.push_str(&format!("\n手动 Dreaming 共 {} 项，授权本批快照核对 {}。先 memory_dreaming_list 后逐条查阅，按实际检查进度汇报。\n",op.targets.len(),op.authority));
        } else {
            let selected = op
                .refs
                .iter()
                .cloned()
                .map(|r| (Origin::UserSelection, r))
                .collect();
            let mut texts = vec![(Origin::UserMessage, op.content.clone())];
            let config = self.config.current();
            let (_, agent) = config
                .global
                .agent_for(config.team(team)?, MemberId::CURATOR)?;
            if let Some(system) = &agent.prompt_text {
                texts.push((Origin::SystemPrompt, system.clone()))
            }
            recall = memory
                .recall_with_reservation(
                    team,
                    crate::memory::RecallInput {
                        selected,
                        texts,
                        navigation: false,
                        automatic: false,
                    },
                    extra.chars().count(),
                )
                .await?;
            for row in &op.targets {
                if !recall.events.iter().any(|e| {
                    e.block.as_ref() == Some(&row.block)
                        && e.key.as_ref() == Some(&row.key)
                        && e.entry_version.as_ref() == Some(&row.entry_version)
                }) {
                    return Err(stale());
                }
            }
        }
        if extra.chars().count() + recall.text.chars().count() > crate::memory::REFERENCE_BUDGET {
            return Err(Error::LimitExceeded("本轮所选材料过多，请分批选取".into()));
        }
        recall.text = extra + &recall.text;
        Ok(recall)
    }
}
