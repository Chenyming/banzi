//! 用户的记忆工作台。查阅、草稿、人工归档和 Git 推送按流程授权。
use super::*;
use crate::error::Error;
use crate::host::SessionRole;
use crate::memory::{
    Browse, Candidate, DraftRef, InboxFilter, Provenance, Refresh, Resolution, ReviewItem,
};
use crate::store::events::{BusinessEvent, EventKind};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub struct Scope {
    pub team: TeamId,
    pub member: Option<MemberId>,
    pub task: Option<TaskId>,
}
#[derive(Deserialize)]
pub struct Search {
    #[serde(flatten)]
    pub scope: Scope,
    #[serde(flatten)]
    pub filter: Browse,
}
#[derive(Deserialize)]
pub struct Location {
    #[serde(flatten)]
    pub scope: Scope,
    pub block: String,
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub commit: String,
}
#[derive(Deserialize)]
pub struct Mounts {
    pub team: TeamId,
    pub blocks: Vec<String>,
    pub revision: String,
}
#[derive(Deserialize)]
pub struct Branches {
    pub team: TeamId,
    pub url: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    pub team: TeamId,
    pub block: String,
    pub source: Option<String>,
    pub url: Option<String>,
    pub branch: Option<String>,
    pub path: Option<String>,
    pub description: String,
    pub access: Option<String>,
    pub inject: Option<String>,
    pub revision: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub team: TeamId,
    pub block: String,
    pub revision: String,
    #[serde(default, deserialize_with = "nullable")]
    pub authority: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub match_version: Option<Option<String>>,
}
fn nullable<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Option<String>>, D::Error> {
    Ok(Some(Option::<String>::deserialize(d)?))
}
#[derive(Deserialize)]
pub struct List {
    pub team: TeamId,
    #[serde(flatten)]
    pub filter: InboxFilter,
}
#[derive(Deserialize)]
pub struct Read {
    pub team: TeamId,
    pub proposal_id: String,
    pub accepted_revision: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    pub team: TeamId,
    pub candidate: Candidate,
    pub proposal_id: Option<String>,
    pub expected_revision: Option<u64>,
    #[serde(default)]
    pub sources: Vec<DraftRef>,
}
#[derive(Deserialize)]
pub struct DraftAction {
    pub team: TeamId,
    #[serde(flatten)]
    pub draft: DraftRef,
    #[serde(default)]
    pub remaining_only: bool,
}
#[derive(Deserialize)]
pub struct RefreshRequest {
    pub team: TeamId,
    #[serde(flatten)]
    pub refresh: Refresh,
}
#[derive(Deserialize)]
pub struct PreviewRequest {
    pub team: TeamId,
    pub items: Vec<ReviewItem>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Confirm {
    pub team: TeamId,
    pub preview_token: String,
}
#[derive(Deserialize)]
pub struct GitAction {
    pub team: TeamId,
    pub block: String,
    pub preview_token: String,
}
#[derive(Deserialize)]
pub struct Merge {
    pub team: TeamId,
    pub block: String,
    pub local: String,
    pub remote: String,
    #[serde(default)]
    pub resolutions: Vec<Resolution>,
}
impl Orchestrator {
    fn scoped_memory(&self, s: &Scope) -> Result<Memory> {
        self.memory
            .scoped(&s.team, s.member.as_ref(), s.task.as_ref())
    }

    async fn visible_blocks(&self, s: &Scope, only: Option<&str>) -> Result<Vec<Value>> {
        let manage = s.member.is_none() && s.task.is_none();
        let mut blocks = self
            .scoped_memory(s)?
            .list_blocks(&s.team, only, manage)
            .await?;
        if s.member
            .as_ref()
            .is_some_and(|id| id.as_str() == MemberId::SUPERAGENT)
        {
            for block in &mut blocks {
                block["propose"] = json!(false);
            }
        }
        Ok(blocks)
    }

    pub async fn memory_blocks(&self, s: Scope) -> Result<Value> {
        let config = self.config.current();
        let group = config.team(&s.team)?;
        let mounted = group.mounted_memory();
        let blocks = self.visible_blocks(&s, None).await?;
        if s.member.is_some() || s.task.is_some() {
            // 查看某个位置的有效范围时，无须暴露其他块的登记、私有统计或管理信息。
            let names = blocks.iter().map(|row| &row["block"]).collect::<Vec<_>>();
            return Ok(json!({"blocks":blocks,"mounted":names}));
        }
        let mut available = vec![
            format!("team:{}", s.team),
            format!("tasks:{}", s.team),
            "global".into(),
        ];
        available.extend(config.global.memory.blocks.keys().cloned());
        let mut matrix = vec![];
        for (team, entry) in &config.teams {
            if let crate::config::TeamEntry::Ok(group) = entry {
                let memory = group.mounted_memory();
                let read = group.memory_curator.as_ref().map(|curator| {
                    memory
                        .iter()
                        .filter(|b| {
                            curator
                                .memory_blocks
                                .as_ref()
                                .is_none_or(|list| list.contains(b))
                        })
                        .collect::<Vec<_>>()
                });
                let propose = read.as_ref().map(|read| {
                    read.iter()
                        .filter(|b| self.memory.writable(team, b))
                        .collect::<Vec<_>>()
                });
                matrix.push(json!({"team":team,"blocks":memory,"read_blocks":read,"propose_blocks":propose}));
            }
        }
        let registry=config.global.memory.blocks.iter().map(|(name,b)|json!({"block":name,
            "description":b.description,"backend":if b.is_git(){"git"}else{"directory"},"writable":b.writable()})).collect::<Vec<_>>();
        Ok(
            json!({"blocks":blocks,"mounted":mounted,"available":available,"registry":registry,"matrix":matrix,
            "revision":Memory::file_version(&group.config_path).ok(),
            "global_revision":Memory::file_version(&self.dirs.global_config()).ok(),
            "drafts":self.memory.inbox_list(&s.team,&InboxFilter::default())?["total"],
            "curator":group.memory_curator.as_ref().map(|c|json!({"id":"memory_curator","engine":c.engine,"model":c.model,"memory_blocks":c.memory_blocks})),"unresolved":self.memory.unresolved(&s.team)?}),
        )
    }
    pub async fn memory_search(&self, p: Search) -> Result<Value> {
        self.scoped_memory(&p.scope)?
            .browse(&p.scope.team, &p.filter)
            .await
    }
    pub async fn memory_describe(&self, p: Location) -> Result<Value> {
        self.visible_blocks(&p.scope, Some(&p.block))
            .await?
            .pop()
            .ok_or_else(|| Error::NotFound(p.block))
    }
    pub async fn memory_read(&self, p: Location) -> Result<Value> {
        let memory = self.scoped_memory(&p.scope)?;
        if p.commit.is_empty() {
            memory.document(&p.scope.team, &p.block, &p.key).await
        } else {
            memory
                .history_content(&p.scope.team, &p.block, &p.key, &p.commit)
                .await
        }
    }
    pub async fn memory_history(&self, p: Location) -> Result<Value> {
        self.memory_read(p).await
    }

    fn source_event(
        &self,
        caller: &Caller,
        team: &TeamId,
        block: &str,
        action: &str,
        result: Value,
    ) -> Result<()> {
        let mut e = BusinessEvent::new(EventKind::MemorySourceChanged, db::actor(caller));
        e.team = Some(team.clone());
        e.data = json!({"action":action,"block":block,"result":result});
        self.store.append_event(&e)?;
        Ok(())
    }
    pub async fn memory_branches(&self, caller: Caller, p: Branches) -> Result<Vec<String>> {
        Self::require_me(&caller)?;
        self.config.current().team(&p.team)?;
        self.memory.branches(&p.url).await
    }
    pub async fn initialize_memory(&self) {
        let config = self.config.current();
        if let Err(e) = self.memory.ensure_repos(None).await {
            tracing::warn!(%e, "全局记忆初始化未完成");
        }
        for (id, entry) in &config.teams {
            if matches!(entry, crate::config::TeamEntry::Ok(_))
                && let Err(e) = self.memory.ensure_team(id).await
            {
                tracing::warn!(team=%id,%e,"内置记忆初始化未完成")
            }
        }
    }

    pub fn memory_list_drafts(&self, p: List) -> Result<Value> {
        self.memory.inbox_list(&p.team, &p.filter)
    }
    pub async fn memory_draft(&self, p: Read) -> Result<Value> {
        let value = self
            .memory
            .inbox_read(&p.team, &p.proposal_id, p.accepted_revision)?;
        self.memory
            .with_push_states(&p.team, value, "accepted")
            .await
    }
    pub fn selected_messages(
        &self,
        team: &TeamId,
        s: &SessionId,
        messages: &[u64],
    ) -> Result<Provenance> {
        let info = self.router.get_session(s)?;
        if info.team != *team || info.role == SessionRole::MemoryCurator {
            return Err(Error::unavailable());
        }
        if !(1..=20).contains(&messages.len())
            || messages
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != messages.len()
        {
            return Err(Error::InvalidParams(
                "选择本组同一会话的 1–20 条可见消息".into(),
            ));
        }
        let mut excerpts = vec![];
        let mut assignments = std::collections::BTreeSet::new();
        for seq in messages {
            let event = self
                .router
                .history(s, Some(seq.saturating_add(1)), 1)?
                .entries
                .pop()
                .filter(|e| e.seq == *seq)
                .ok_or_else(Error::unavailable)?;
            match event.event {
                crate::event::EventPayload::UserMessage { text, .. }
                | crate::event::EventPayload::AssistantDelta { text } => excerpts.push(text),
                _ => return Err(Error::Denied("仅可选取用户和助手的可见消息".into())),
            }
            assignments.insert(event.assignment);
        }
        Ok(Provenance {
            session: Some(s.clone()),
            messages: messages.to_vec(),
            excerpts,
            member: Some(info.member),
            task: info.task,
            cycle: info.cycle,
            assignment: if assignments.len() == 1 {
                assignments.pop_first().flatten()
            } else {
                None
            },
        })
    }
    pub async fn memory_save(&self, caller: Caller, mut p: Save) -> Result<Value> {
        Self::require_me(&caller)?;
        let edit = match (p.proposal_id, p.expected_revision) {
            (Some(proposal_id), Some(expected_revision)) => Some(DraftRef {
                proposal_id,
                expected_revision,
            }),
            (None, None) => None,
            _ => {
                return Err(Error::InvalidParams(
                    "编辑草稿须同时指定 ID 和修订号".into(),
                ));
            }
        };
        let source = if let Some(session) = p.candidate.session.take() {
            if edit.is_some() {
                return Err(Error::InvalidParams("编辑不能改变消息来源".into()));
            }
            self.selected_messages(
                &p.team,
                &session,
                &std::mem::take(&mut p.candidate.messages),
            )?
        } else if !p.candidate.messages.is_empty() {
            return Err(Error::InvalidParams("缺少来源会话".into()));
        } else {
            Provenance::default()
        };
        let d = self
            .memory
            .save_draft(&p.team, p.candidate, source, edit, p.sources)
            .await?;
        if d.revision == 1 {
            self.record_draft(&caller, &d, "submitted")?;
        }
        Ok(d.receipt())
    }
    pub async fn memory_diff(&self, p: DraftAction) -> Result<Value> {
        self.memory.draft_diff(&p.team, &p.draft).await
    }
    pub async fn memory_refresh(&self, caller: Caller, p: RefreshRequest) -> Result<Value> {
        Self::require_me(&caller)?;
        Ok(self
            .memory
            .refresh_baseline(&p.team, p.refresh)
            .await?
            .receipt())
    }
    pub async fn memory_preview(&self, caller: Caller, p: PreviewRequest) -> Result<Value> {
        Self::require_me(&caller)?;
        self.memory.inbox_preview(&p.team, p.items).await
    }
    pub async fn memory_archive(&self, caller: Caller, p: Confirm) -> Result<Value> {
        Self::require_me(&caller)?;
        let result = self.memory.inbox_archive(&p.team, &p.preview_token).await?;
        self.record_receipt(&caller, &p.team, &p.preview_token)?;
        Ok(result)
    }
    pub fn memory_discard(&self, caller: Caller, p: DraftAction) -> Result<Value> {
        Self::require_me(&caller)?;
        let row = self
            .memory
            .discard_draft(&p.team, &p.draft, p.remaining_only)?;
        self.record_reviews(&caller, &p.team, std::slice::from_ref(&row))?;
        Ok(row)
    }
    pub(super) fn record_receipt(&self, caller: &Caller, team: &TeamId, token: &str) -> Result<()> {
        let receipt = self
            .memory
            .archive_receipt(team, token)?
            .ok_or_else(Error::unavailable)?;
        self.record_reviews(
            caller,
            team,
            receipt["items"].as_array().ok_or_else(Error::unavailable)?,
        )?;
        self.store.conn().execute("DELETE FROM intents WHERE kind='memory_receipt' AND json_extract(data,'$.team')=? AND json_extract(data,'$.token')=?",
            rusqlite::params![team.as_str(),token])?;
        Ok(())
    }
    pub async fn reconcile_memory(&self, team: &TeamId) -> Result<Value> {
        self.verify_curator_archives(team).await?;
        self.reconcile_publications(team).await
    }

    pub(super) async fn reconcile_publications(&self, team: &TeamId) -> Result<Value> {
        let rows = self.memory.reconcile(team).await?;
        let tokens=self.store.conn().prepare("SELECT DISTINCT json_extract(data,'$.token') FROM intents WHERE kind='memory_receipt' AND json_extract(data,'$.team')=?")?
            .query_map([team.as_str()],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for token in tokens {
            self.record_receipt(&Caller::System, team, &token)?;
        }
        Ok(json!({"items":rows,"unresolved":self.memory.unresolved(team)?}))
    }
    pub(super) fn record_draft(
        &self,
        caller: &Caller,
        d: &crate::memory::Draft,
        action: &str,
    ) -> Result<()> {
        self.draft_event(
            caller,
            &d.team,
            &d.source,
            &d.proposal_id,
            d.revision,
            action,
        )
    }
    fn record_reviews(&self, caller: &Caller, team: &TeamId, rows: &[Value]) -> Result<()> {
        for row in rows {
            if row["archived"] == false {
                continue;
            }
            let Some(id) = row["proposal_id"].as_str() else {
                continue;
            };
            let action = if row["archived"] == true {
                "archived"
            } else if row["status"] == "closed" {
                "remaining_closed"
            } else {
                "discarded"
            };
            let reviewed = self.memory.inbox_read(team, id, None)?;
            let source: Provenance = serde_json::from_value(reviewed["source"].clone())?;
            self.draft_event(
                caller,
                team,
                &source,
                id,
                row["revision"].as_u64().unwrap_or(1),
                action,
            )?;
            if action == "archived"
                && let Some(items) = reviewed["sources"].as_array()
            {
                for item in items {
                    let r: DraftRef = serde_json::from_value(item.clone())?;
                    let original =
                        self.memory
                            .inbox_read(team, &r.proposal_id, Some(r.expected_revision))?;
                    let source: Provenance = serde_json::from_value(original["source"].clone())?;
                    self.draft_event(
                        caller,
                        team,
                        &source,
                        &r.proposal_id,
                        r.expected_revision,
                        "partially_accepted",
                    )?;
                }
            }
        }
        Ok(())
    }
    fn draft_event(
        &self,
        caller: &Caller,
        team: &TeamId,
        source: &Provenance,
        proposal: &str,
        revision: u64,
        action: &str,
    ) -> Result<()> {
        let Some(task) = source.task.as_ref() else {
            return Ok(());
        };
        let mut event = BusinessEvent::new(
            if action == "submitted" {
                EventKind::MemoryProposed
            } else {
                EventKind::MemoryDecided
            },
            db::actor(caller),
        );
        event.team = Some(team.clone());
        event.task = Some(task.clone());
        event.assignment = source.assignment.clone();
        event.session = source.session.clone();
        event.data = json!({"proposal_id":proposal,"revision":revision,"action":action,"cycle":source.cycle});
        {
            let conn = self.store.conn();
            let tx = conn.unchecked_transaction()?;
            if tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM events WHERE kind=? AND team=? AND data=?)",
                rusqlite::params![event.kind.as_str(), team.as_str(), event.data.to_string()],
                |r| r.get::<_, bool>(0),
            )? {
                return Ok(());
            }
            let seq = Store::append_event_on(&tx, &event)?;
            tx.execute(
                "UPDATE events SET cycle=coalesce(?,cycle) WHERE seq=?",
                rusqlite::params![source.cycle, seq],
            )?;
            tx.commit()?;
        }
        self.archive_changed(task);
        Ok(())
    }

    pub async fn memory_fetch(&self, caller: Caller, p: Location) -> Result<Value> {
        Self::require_me(&caller)?;
        let team = &p.scope.team;
        self.scoped_memory(&p.scope)?
            .names(team)?
            .iter()
            .find(|n| *n == &p.block)
            .ok_or_else(Error::unavailable)?;
        let result = self.memory.sync_block(team, &p.block, false).await;
        let details = self
            .memory
            .list_blocks(team, Some(&p.block), true)
            .await?
            .pop()
            .ok_or_else(Error::unavailable)?;
        let mut state = details["sync"].clone();
        if state.is_null() {
            return Err(Error::InvalidParams("仅独立 Git 来源可获取分支".into()));
        }
        if let Err(e) = result {
            state["sync_state"] = json!("unavailable");
            state["error"] = json!(e.to_string());
        }
        state["binding"] = details["binding"].clone();
        self.source_event(
            &caller,
            team,
            &p.block,
            "fetch",
            json!({"sync_state":state["sync_state"]}),
        )?;
        Ok(state)
    }
    pub async fn memory_initialize_preview(&self, caller: Caller, p: Location) -> Result<Value> {
        Self::require_me(&caller)?;
        self.memory
            .initialize_preview(&p.scope.team, &p.block)
            .await
    }
    pub async fn memory_initialize(&self, caller: Caller, p: GitAction) -> Result<Value> {
        Self::require_me(&caller)?;
        let result = self
            .memory
            .initialize_branch(&p.team, &p.block, &p.preview_token)
            .await?;
        self.source_event(
            &caller,
            &p.team,
            &p.block,
            "initialize",
            json!({"commit":result.local}),
        )?;
        Ok(json!(result))
    }
    pub async fn memory_merge_preview(&self, caller: Caller, p: Merge) -> Result<Value> {
        Self::require_me(&caller)?;
        self.memory
            .merge_preview(&p.team, &p.block, &p.local, &p.remote, &p.resolutions)
            .await
    }
    pub async fn memory_merge(&self, caller: Caller, p: GitAction) -> Result<Value> {
        Self::require_me(&caller)?;
        let result = self
            .memory
            .merge(&p.team, &p.block, &p.preview_token)
            .await?;
        self.source_event(&caller, &p.team, &p.block, "merge", result.clone())?;
        Ok(result)
    }
    pub async fn memory_push_preview(&self, caller: Caller, p: Location) -> Result<Value> {
        Self::require_me(&caller)?;
        self.memory.push_preview(&p.scope.team, &p.block).await
    }
    pub async fn memory_push(&self, caller: Caller, p: GitAction) -> Result<Value> {
        Self::require_me(&caller)?;
        let result = self
            .memory
            .push(&p.team, &p.block, &p.preview_token)
            .await?;
        self.source_event(&caller, &p.team, &p.block, "push", result.clone())?;
        Ok(result)
    }
}
// 配置编辑只触碰指定项。修订号覆盖整个文件，避免覆盖本机编辑器刚保存的内容。
fn edit_file(
    path: &std::path::Path,
    revision: &str,
    edit: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<()>,
) -> Result<()> {
    use std::io::Write;
    let original = std::fs::read_to_string(path)?;
    if path.is_symlink() || Memory::file_version(path)? != revision {
        return Err(Error::conflict(
            "revision_changed",
            "配置已变化，请重载并刷新",
        ));
    }
    let mut doc = original
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::Config(e.to_string()))?;
    edit(&mut doc)?;
    let mut file = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| Error::Config("配置目录无效".into()))?,
    )?;
    file.as_file()
        .set_permissions(path.metadata()?.permissions())?;
    file.write_all(doc.to_string().as_bytes())?;
    file.as_file().sync_all()?;
    if std::fs::read_to_string(path)? != original {
        return Err(Error::conflict("revision_changed", "配置已被修改"));
    }
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}
impl Orchestrator {
    fn save_memory_config(
        &self,
        team: &TeamId,
        revision: &str,
        global: bool,
        edit: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<()>,
    ) -> Result<()> {
        let _guard = self
            .reloading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config = self.config.current();
        let group = config.team(team)?;
        let path = if global {
            self.dirs.global_config()
        } else {
            group.config_path.clone()
        };
        edit_file(&path, revision, |doc| {
            edit(doc)?;
            if global {
                let mut updated: crate::config::GlobalConfig =
                    toml::from_str(&doc.to_string()).map_err(|e| Error::Config(e.to_string()))?;
                updated.resolve_paths(&self.dirs)?;
                updated.validate()?;
                updated.memory.resolve_sources(&self.dirs)?;
                for entry in config.teams.values() {
                    if let crate::config::TeamEntry::Ok(t) = entry {
                        let errors = crate::config::validate_team(&updated, t, false);
                        if !errors.is_empty() {
                            return Err(Error::Config(errors.join("、")));
                        }
                    }
                }
            } else {
                let new: crate::config::TeamConfig =
                    toml::from_str(&doc.to_string()).map_err(|e| Error::Config(e.to_string()))?;
                let mut updated = group.as_ref().clone();
                updated.memory = new.memory;
                let errors = crate::config::validate_team(&config.global, &updated, false);
                if !errors.is_empty() {
                    return Err(Error::Config(errors.join("、")));
                }
            }
            Ok(())
        })
    }
    async fn apply_memory_config(&self, team: &TeamId) -> Result<()> {
        let orch = self
            .self_ref
            .get()
            .and_then(|o| o.upgrade())
            .ok_or_else(|| Error::InvalidState("daemon 已停止".into()))?;
        let result = orch.reload_service().await?;
        if let Some(e) = result.error {
            return Err(Error::Config(e));
        }
        self.config.current().team(team)?;
        self.initialize_memory().await;
        Ok(())
    }
    pub async fn memory_mounts(&self, caller: Caller, p: Mounts) -> Result<()> {
        Self::require_me(&caller)?;
        self.save_memory_config(&p.team, &p.revision, false, |doc| {
            doc["memory"]["blocks"] =
                toml_edit::value(p.blocks.iter().collect::<toml_edit::Array>());
            Ok(())
        })?;
        self.apply_memory_config(&p.team).await
    }
    pub async fn memory_register(&self, caller: Caller, p: Register) -> Result<()> {
        Self::require_me(&caller)?;
        self.save_memory_config(&p.team, &p.revision, true, |doc| {
            let item = &mut doc["memory"]["blocks"][&p.block];
            if !item.is_none() {
                return Err(Error::InvalidParams("块名已登记".into()));
            }
            let mut t = toml_edit::InlineTable::new();
            let source = p.source.as_deref().unwrap_or("git");
            if source == "directory" && p.path.as_deref().is_some_and(|s| s.trim().is_empty()) {
                return Err(Error::InvalidParams("目录路径不能为空".into()));
            }
            for (k, v) in [
                ("source", Some(source)),
                ("path", p.path.as_deref()),
                ("url", p.url.as_deref()),
                ("branch", p.branch.as_deref()),
                ("description", Some(p.description.as_str())),
                ("access", p.access.as_deref()),
                ("inject", p.inject.as_deref()),
            ] {
                if let Some(s) = v {
                    t.insert(k, s.into());
                }
            }
            *item = toml_edit::value(t);
            Ok(())
        })?;
        self.apply_memory_config(&p.team).await
    }
    pub async fn memory_configure(&self, caller: Caller, p: Policy) -> Result<Value> {
        Self::require_me(&caller)?;
        let mut block = self
            .memory
            .list_blocks(&p.team, Some(&p.block), true)
            .await?
            .pop()
            .ok_or_else(Error::unavailable)?;
        if let Some(Some(version)) = &p.match_version
            && block["match_version"].as_str() != Some(version.as_str())
        {
            return Err(Error::conflict(
                "binding_changed",
                "映射或来源已变化，请重新核对说明",
            ));
        }
        self.save_memory_config(&p.team, &p.revision, true, |doc| {
            let item = doc["memory"]["blocks"][&p.block]
                .as_table_like_mut()
                .ok_or_else(|| Error::InvalidParams("请先登记自定义块".into()))?;
            for (name, change) in [
                ("match_version", &p.match_version),
                ("authority", &p.authority),
            ] {
                if let Some(value) = change {
                    item.remove(name);
                    if let Some(s) = value {
                        item.insert(name, toml_edit::value(s));
                    }
                }
            }
            Ok(())
        })?;
        self.apply_memory_config(&p.team).await?;
        block = self
            .memory
            .list_blocks(&p.team, Some(&p.block), true)
            .await?
            .pop()
            .ok_or_else(Error::unavailable)?;
        Ok(
            json!({"revision":Memory::file_version(&self.dirs.global_config())?,"match_version":block["match_version"],"match_enabled":block["match_enabled"]}),
        )
    }
}
