//! 用户的记忆工作台。查阅、草稿、人工归档和 Git 推送按流程授权。
use super::*;
use crate::error::Error;
use crate::memory::{Binding, Destination, Layer, Proposal, ProposeParams, SearchHit, SyncState};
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
    pub block: Option<String>,
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub tags: Vec<String>,
}
#[derive(Deserialize)]
pub struct Location {
    #[serde(flatten)]
    pub scope: Scope,
    pub block: String,
    #[serde(default, alias = "path")]
    pub key: String,
    #[serde(default)]
    pub commit: String,
}
#[derive(Deserialize)]
pub struct Write {
    pub binding: Option<Binding>,
    pub shared: Option<Vec<TeamId>>,
    pub team: TeamId,
    pub block: String,
    #[serde(alias = "path")]
    pub key: String,
    pub version: Option<String>,
    #[serde(default)]
    pub create: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub content: String,
    pub scope: String,
    pub evidence: String,
    pub session: Option<SessionId>,
    #[serde(default)]
    pub messages: Vec<u64>,
}
#[derive(Deserialize)]
pub struct PushBranch {
    pub team: TeamId,
    pub block: String,
    pub binding: Binding,
    pub commit: String,
    pub remote: Option<String>,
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
pub struct Register {
    pub team: TeamId,
    pub block: String,
    pub url: String,
    pub branch: String,
    pub description: String,
    pub access: String,
    pub revision: String,
}
#[derive(Deserialize)]
pub struct Policy {
    pub team: TeamId,
    pub block: String,
    pub revision: String,
    pub curator: Option<String>,
    pub review_hours: Option<u32>,
    pub authority: Option<String>,
    pub sync_fields: Vec<String>,
}
impl Orchestrator {
    fn scoped_memory(&self, s: &Scope) -> Result<Memory> {
        self.memory
            .scoped(&s.team, s.member.as_ref(), s.task.as_ref())
    }

    pub(super) async fn sync_review_source(&self, caller: &Caller, proposal: &str) -> Result<()> {
        let draft = if let Some(draft) = self
            .memory
            .proposals(None)
            .await?
            .into_iter()
            .find(|p| p.id == proposal)
        {
            draft
        } else if let Some(receipt) = self.memory.decision_receipt(proposal)? {
            receipt.proposal
        } else {
            return Err(Error::NotFound(format!("记忆草稿 {proposal}")));
        };
        let Some(team) = draft.team.as_ref() else {
            return Ok(());
        };
        let Some(target) = draft.target.as_ref() else {
            return Ok(());
        };
        if target.binding.is_none() {
            return Ok(());
        }
        let result = self.memory.sync_block(team, &target.block, false).await;
        self.source_event(
            caller,
            team,
            &target.block,
            "review_sync",
            match &result {
                Ok(state) => json!(state),
                Err(error) => json!({"error":error.to_string()}),
            },
        )?;
        result.map(|_| ())
    }

    pub async fn memory_draft(
        &self,
        caller: Caller,
        proposal: &str,
    ) -> Result<(Proposal, String, Vec<String>, Option<String>)> {
        Self::require_me(&caller)?;
        let (proposal, content, tags) = self.memory.draft(proposal).await?;
        let sync_error = self.memory.draft_sync_error(&proposal)?;
        Ok((proposal, content, tags, sync_error))
    }

    pub async fn memory_blocks(&self, s: Scope) -> Result<Value> {
        let config = self.config.current();
        let group = config.team(&s.team)?;
        let mounted = group.mounted_memory();
        let blocks = self
            .scoped_memory(&s)?
            .list_blocks(&s.team, None, true)
            .await?;
        let mut available = vec![
            format!("team:{}", s.team),
            format!("tasks:{}", s.team),
            "global".into(),
        ];
        available.extend(config.global.memory.blocks.keys().cloned());
        Ok(
            json!({"blocks":blocks,"mounted":mounted,"available":available,
            "revision":Memory::file_version(&group.config_path).ok(),
            "global_revision":Memory::file_version(&self.dirs.global_config()).ok(),
            "drafts":self.memory.inbox(&s.team).await?.len()}),
        )
    }
    pub async fn memory_search(&self, p: Search) -> Result<Vec<SearchHit>> {
        self.scoped_memory(&p.scope)?
            .search_blocks(&p.scope.team, &p.query, p.block.as_deref(), &p.tags)
            .await
    }
    pub async fn memory_describe(&self, p: Location) -> Result<Value> {
        self.scoped_memory(&p.scope)?
            .list_blocks(&p.scope.team, Some(&p.block), true)
            .await?
            .pop()
            .ok_or_else(|| Error::NotFound(p.block))
    }
    pub async fn memory_read(&self, p: Location) -> Result<Value> {
        self.scoped_memory(&p.scope)?
            .document(&p.scope.team, &p.block, &p.key)
            .await
    }
    pub async fn memory_history(&self, p: Location) -> Result<Value> {
        self.scoped_memory(&p.scope)?
            .history_content(&p.scope.team, &p.block, &p.key, &p.commit)
            .await
    }

    pub async fn memory_write(
        &self,
        caller: Caller,
        mut p: Write,
        archive: bool,
    ) -> Result<Proposal> {
        Self::require_me(&caller)?;
        if p.scope.trim().is_empty()
            || p.key.trim().is_empty()
            || p.version.is_some() == p.create
            || archive && (p.create || p.draft || p.session.is_some())
        {
            return Err(Error::InvalidParams(
                "请提供适用范围与条目键。新建指定 create，修订或废弃须提供原版本".into(),
            ));
        }
        if archive {
            let doc = self.memory.document(&p.team, &p.block, &p.key).await?;
            p.content = doc["content"].as_str().unwrap_or_default().into();
        }
        let mut task = None;
        let mut member = None;
        let mut messages = None;
        if let Some(s) = &p.session {
            let info = self.router.get_session(s)?;
            if info.team != p.team || p.messages.is_empty() || p.messages.len() > 20 {
                return Err(Error::InvalidParams(
                    "须选择本组会话的 1 到 20 条消息".into(),
                ));
            }
            let mut selected = vec![];
            for seq in &p.messages {
                let event = self
                    .router
                    .history(s, Some(seq.saturating_add(1)), 1)?
                    .entries
                    .pop()
                    .filter(|e| e.seq == *seq)
                    .ok_or_else(|| Error::InvalidState("原消息已变化，请重新选择".into()))?;
                if !matches!(
                    event.event,
                    crate::event::EventPayload::UserMessage { .. }
                        | crate::event::EventPayload::AssistantDelta { .. }
                ) {
                    return Err(Error::Denied("只能提炼用户或成员消息".into()));
                }
                selected.push(json!({"session":s,"seq":seq,"ts":event.ts}));
            }
            task = info.task;
            member = Some(info.member);
            messages = Some(json!(selected));
            p.draft = true;
        } else if !p.messages.is_empty() {
            return Err(Error::InvalidParams("缺少会话".into()));
        }
        let params = ProposeParams {
            layer: Layer::Team,
            path: None,
            content: p.content,
            evidence: p.evidence,
        };
        let destination = Destination {
            expected_binding: p.binding,
            expected_shared: p.shared,
            block: Some(p.block),
            key: Some(p.key),
            version: p.version,
            create: p.create,
            scope: Some(p.scope),
            messages,
            archived: archive,
            ..Default::default()
        };
        let proposal = self
            .memory
            .propose_from(
                &p.team,
                task.as_ref(),
                None,
                member.as_ref(),
                params,
                destination,
            )
            .await?;
        let mut event = BusinessEvent::new(EventKind::MemoryProposed, db::actor(&caller));
        event.team = Some(p.team);
        event.session = p.session;
        event.task = task;
        event.data = json!(proposal);
        self.store.append_event(&event)?;
        if !p.draft {
            self.decide_memory(caller, &proposal.id, true).await?;
        }
        Ok(proposal)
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
        for (name, policy) in &config.global.memory.blocks {
            if !policy.is_git() {
                continue;
            }
            let result = self.memory.initialize_source(name).await;
            let data = match result {
                Ok(None) => continue,
                Ok(Some(s)) => json!(s),
                Err(e) => {
                    tracing::warn!(%name,%e,"记忆源初始化未完成");
                    json!({"error":e.to_string()})
                }
            };
            let mut event =
                BusinessEvent::new(EventKind::MemorySourceChanged, db::actor(&Caller::System));
            event.data = json!({"action":"initialize","block":name,"result":data});
            if let Err(e) = self.store.append_event(&event) {
                tracing::warn!(%e,"初始化事件未记录")
            }
        }
    }
    async fn sync_source(
        &self,
        caller: &Caller,
        team: &TeamId,
        block: &str,
        initialize: bool,
    ) -> Result<SyncState> {
        let result = self.memory.sync_block(team, block, initialize).await;
        self.source_event(
            caller,
            team,
            block,
            "sync",
            match &result {
                Ok(s) => json!(s),
                Err(e) => json!({"error":e.to_string()}),
            },
        )?;
        result
    }
    pub async fn memory_sync(&self, caller: Caller, p: Location) -> Result<SyncState> {
        Self::require_me(&caller)?;
        self.sync_source(&caller, &p.scope.team, &p.block, true)
            .await
    }
    pub async fn memory_push(&self, caller: Caller, p: PushBranch) -> Result<()> {
        Self::require_me(&caller)?;
        self.memory
            .push_block(
                &p.team,
                &p.block,
                &p.commit,
                &p.binding,
                p.remote.as_deref(),
            )
            .await?;
        self.source_event(
            &caller,
            &p.team,
            &p.block,
            "push",
            json!({"branch":p.binding.branch,"commit":p.commit}),
        )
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
        return Err(Error::InvalidState("配置已变化，请重载并刷新".into()));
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
        return Err(Error::InvalidState("配置已被修改".into()));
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
                let updated: crate::config::GlobalConfig =
                    toml::from_str(&doc.to_string()).map_err(|e| Error::Config(e.to_string()))?;
                updated.validate()?;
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
        let result = tokio::task::spawn_blocking(move || orch.reload_config())
            .await
            .map_err(anyhow::Error::from)??;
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
            for (k, v) in [
                ("source", "git"),
                ("url", &p.url),
                ("branch", &p.branch),
                ("description", &p.description),
                ("access", &p.access),
            ] {
                t.insert(k, v.into());
            }
            *item = toml_edit::value(t);
            Ok(())
        })?;
        self.apply_memory_config(&p.team).await
    }
    pub async fn memory_configure(&self, caller: Caller, p: Policy) -> Result<()> {
        Self::require_me(&caller)?;
        self.save_memory_config(&p.team, &p.revision, true, |doc| {
            let item = doc["memory"]["blocks"][&p.block]
                .as_table_like_mut()
                .ok_or_else(|| Error::InvalidParams("请先登记自定义块".into()))?;
            for k in ["curator", "review_hours", "sync_fields", "authority"] {
                item.remove(k);
            }
            if let Some(m) = &p.curator {
                item.insert("curator", toml_edit::value(m));
            }
            if let Some(root) = &p.authority {
                item.insert("authority", toml_edit::value(root));
            }
            if let Some(h) = p.review_hours {
                item.insert("review_hours", toml_edit::value(h as i64));
            }
            if !p.sync_fields.is_empty() {
                item.insert(
                    "sync_fields",
                    toml_edit::value(p.sync_fields.iter().collect::<toml_edit::Array>()),
                );
            }
            Ok(())
        })?;
        self.apply_memory_config(&p.team).await
    }
}
