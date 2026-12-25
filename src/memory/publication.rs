//! R-MEM-9：预览锁定真实发布文件和影响范围。确认时按来源串行复核，再一次移动分支。
use super::drafts::{Acceptance, now};
use super::*;
use std::collections::BTreeSet;
use std::fs;
pub(super) const UPDATE: &str = "Update memory entries";
pub(super) const INIT: &str = "Initialize memory block";
pub(super) const MERGE: &str = "Merge memory changes";

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ReviewItem {
    Draft(DraftRef),
    Direct { candidate: Box<Candidate> },
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub(super) struct Change {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Publication {
    pub team: TeamId,
    pub block: String,
    pub binding: Option<Binding>,
    pub branch: String,
    pub shared: Vec<TeamId>,
    pub parents: Vec<String>,
    pub remote: Option<String>,
    pub changes: Vec<Change>,
    pub drafts: Vec<Draft>,
    pub originals: Vec<Draft>,
    pub direct: BTreeSet<String>,
    pub message: String,
}
impl Publication {
    pub(super) fn public(&self) -> Value {
        let files = self
            .changes
            .iter()
            .map(|c| {
                let sensitive = crate::records::redact::sensitive(&c.path)
                    || c.after
                        .as_deref()
                        .is_some_and(crate::records::redact::sensitive);
                json!({"path":c.path,"before":c.before,"after":c.after,"sensitive":sensitive})
            })
            .collect::<Vec<_>>();
        json!({"block":self.block,"branch":self.branch,"binding":self.binding,"shared":self.shared,"parents":self.parents,
              "files":files,"remote":self.remote,"message":self.message,"author":"banzi <banzi@localhost>",
              "committer":"banzi <banzi@localhost>","external":self.binding.is_some()})
    }
    pub(super) fn result(&self, commit: &str) -> Result<Vec<Value>> {
        let mut items = vec![];
        for d in &self.drafts {
            let key = d.candidate.destination()?;
            let text = self
                .changes
                .iter()
                .find(|c| c.path == key)
                .and_then(|c| c.after.as_deref())
                .ok_or_else(stale)?;
            let version = git_source::digest(serde_json::to_vec(&(
                &self.block,
                &self.binding,
                &key,
                text,
            ))?);
            items.push(json!({"proposal_id":d.proposal_id,"revision":d.revision,"block":self.block,"key":key,"result":"applied",
                "archived":true,"entry_version":version,"commit":commit,"binding_id":self.binding.as_ref().map(Binding::id).transpose()?,"push_state":if self.binding.is_some(){"pending"}else{"not_applicable"}}));
        }
        Ok(items)
    }
}

/// 每轮预览或确认只解析两处受管路径，不跟随正文中的路径访问文件系统。
pub(super) struct SharedCheck {
    roots: BTreeSet<String>,
}

impl SharedCheck {
    pub(super) fn new(dirs: &Dirs) -> Result<Self> {
        let mut roots = BTreeSet::new();
        for dir in [&dirs.data, &dirs.config] {
            for path in [
                dir.clone(),
                std::path::absolute(dir)?,
                crate::paths::canonicalize_planned_dir(dir)?,
            ] {
                let value = path.to_string_lossy();
                let root = value.trim_end_matches('/');
                if !root.is_empty() {
                    roots.insert(root.to_owned());
                }
            }
        }
        Ok(Self { roots })
    }

    fn contains_path(text: &str, root: &str) -> bool {
        text.match_indices(root).any(|(i, _)| {
            let tail = &text[i + root.len()..];
            // 单个相对目录名也可能是普通词。只有带路径分隔符时才按私有路径处理。
            if !root.starts_with('/') {
                if !tail.starts_with('/') && !root.contains('/') {
                    return false;
                }
                if text[..i].ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-')) {
                    return false;
                }
            }
            !tail.starts_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
                || tail
                    .strip_prefix('.')
                    .is_some_and(|s| s.is_empty() || s.starts_with(char::is_whitespace))
        })
    }

    /// 固定的内部指针与敏感信息提示是不同的规则。正文、YAML、自动生成的导航和路径都要检查。
    pub(super) fn check(&self, text: &str) -> Result<()> {
        static FORBIDDEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(concat!(
                r"(?i)@memory:\{?(?:team|tasks):",
                r"|(?:^|[\s/])(?:teams/[^/\s]+/(?:tasks|memory|runtime|meta)",
                r"|\.banzi/|memory/(?:inbox|archived|decisions|conversations)/)",
                r"|\b(?:t|a|s)_[0-9]+\b|\bp_[0-9a-f]{64}\b",
            ))
            .expect("内部指针表达式为固定常量")
        });
        if FORBIDDEN.is_match(text)
            || self
                .roots
                .iter()
                .any(|root| Self::contains_path(text, root))
        {
            return Err(Error::Denied(
                "共享内容包含本组私有引用，请将其保留在私有依据中".into(),
            ));
        }
        Ok(())
    }
}
fn conflict() -> Error {
    Error::conflict("entry_changed", "同一目标有多个候选，请先合并或选择一份")
}

impl Memory {
    pub async fn inbox_preview(&self, team: &TeamId, items: Vec<ReviewItem>) -> Result<Value> {
        self.ensure_private(team)?;
        let _guard = self.draft_lock(team)?;
        if items.is_empty() {
            return Err(Error::InvalidParams("请至少选择一份变更".into()));
        }
        let mut by_block: BTreeMap<String, Vec<Draft>> = BTreeMap::new();
        let mut direct = BTreeSet::new();
        let mut blocked = vec![];
        for item in items {
            let d = match item {
                ReviewItem::Draft(r) => self.pending(team, &r)?,
                ReviewItem::Direct { candidate } => {
                    if candidate.session.is_some() || !candidate.messages.is_empty() {
                        return Err(Error::Denied("消息选取必须先保存到本组草稿箱".into()));
                    }
                    let d = self
                        .prepare_candidate(team, *candidate, Provenance::default(), vec![])
                        .await?;
                    direct.insert(d.proposal_id.clone());
                    d
                }
            };
            by_block
                .entry(d.candidate.block.clone())
                .or_default()
                .push(d);
        }
        let mut plans = vec![];
        let mut summaries = vec![];
        let mut selected = BTreeSet::new();
        let mut sources = BTreeSet::new();
        for (block, drafts) in by_block {
            for d in &drafts {
                if !selected.insert(d.proposal_id.clone()) {
                    return Err(conflict());
                }
                sources.extend(d.sources.iter().map(|r| r.proposal_id.clone()));
            }
            let m = self.mount(team, &block)?;
            let _lock = self.mount_guard(&m).await;
            match self.plan(team, &m, &drafts, &direct).await {
                Ok(plan) => {
                    // 同块共用一个提交。每组仅首项携带完整变更，避免大批量确认重复传输整组正文。
                    let mut group = Some((
                        plan.public(),
                        review_diff(&self.dirs.private_memory(team), &plan.changes).await?,
                    ));
                    for d in &plan.drafts {
                        let key = d.candidate.destination()?;
                        let public = plan
                            .changes
                            .iter()
                            .find(|c| c.path == key)
                            .and_then(|c| c.after.as_ref());
                        let mut links = vec![];
                        for mention in reference::parse(public.map_or("", String::as_str)) {
                            if let Some(target) = mention.target
                                && target.block != block
                            {
                                let visible = self.sharing(team, &target.block);
                                let excluded: Vec<_> = plan
                                    .shared
                                    .iter()
                                    .filter(|t| !visible.contains(t))
                                    .collect();
                                if !excluded.is_empty() {
                                    links.push(json!({"target":target,"unavailable_in":excluded}));
                                }
                            }
                        }
                        let mut row = json!({
                            "proposal_id":d.proposal_id,"revision":d.revision,"operation":d.candidate.operation,
                            "block":block,"key":key,"from_key":d.candidate.from_key,"entry_version":d.candidate.entry_version,
                            "group":block,"shared":plan.shared,"sources":d.sources,"content":public,"previous":d.previous,
                            "link_warnings":links,"private":["来源","原稿","私有依据","审阅记录"],
                            "retained":{
                                "revision":d.revision,"created_at":d.created_at,"source":d.source,
                                "candidate":{"evidence":d.candidate.evidence,"uncertainties":d.candidate.uncertainties}
                            }
                        });
                        if let Some((publication, diff)) = group.take() {
                            row["publication"] = publication;
                            row["diff"] = Value::String(diff);
                        }
                        summaries.push(row);
                    }
                    plans.push(plan);
                }
                Err(e @ Error::Conflict { .. }) => {
                    for d in drafts {
                        blocked.push(json!({"block":block,"proposal_id":d.proposal_id,"revision":d.revision,"key":d.candidate.destination()?,
                        "result":"conflict","reason":e.to_rpc().data.and_then(|v|v["reason"].as_str().map(String::from)),"message":e.to_string()}));
                    }
                }
                Err(e) => return Err(e),
            }
        }
        if !selected.is_disjoint(&sources) {
            return Err(conflict());
        }
        if !blocked.is_empty() {
            summaries.append(&mut blocked);
            return Ok(json!({"items":summaries}));
        }
        let token = self.token(team, "archive", json!(plans))?;
        Ok(json!({"items":summaries,"preview_token":token}))
    }
    async fn plan(
        &self,
        team: &TeamId,
        m: &Mount,
        drafts: &[Draft],
        direct: &BTreeSet<String>,
    ) -> Result<Publication> {
        if !m.writable() || drafts.iter().any(|d| d.binding != m.binding) {
            return Err(binding_changed());
        }
        self.verify_mount(team, m)?;
        let head = m.version(&self.dirs).await?;
        if m.layer.is_some() {
            for path in ["MEMORY.md", "_index.md", ".gitignore"] {
                if path == ".gitignore" && m.layer != Some(Layer::Global) {
                    continue;
                }
                if !m
                    .path
                    .join(path)
                    .symlink_metadata()
                    .is_ok_and(|s| s.is_file())
                {
                    return Err(Error::conflict(
                        "entry_changed",
                        "内置库的说明、索引或忽略文件已变化，请先核对",
                    ));
                }
            }
        }
        let remote = m
            .binding
            .as_ref()
            .map(|b| b.state(&self.dirs))
            .transpose()?
            .and_then(|s| s.remote);
        let mut originals = vec![];
        let mut files = BTreeMap::new();
        let mut paths = BTreeSet::new();
        let mut index = read_optional(&m.path_for("_index.md", false)?)?;
        let old_index = index.clone();
        let manual_index = drafts
            .iter()
            .any(|d| d.candidate.key.as_deref() == Some("_index.md"));
        let hidden = self.unsettled()?;
        if hidden.iter().any(|p| p.starts_with(&m.path)) {
            return Err(busy());
        }
        for d in drafts {
            let c = &d.candidate;
            let old = c.source_key()?;
            let key = c.destination()?;
            if !paths.insert(old.clone()) || key != old && !paths.insert(key.clone()) {
                return Err(conflict());
            }
            if !direct.contains(&d.proposal_id)
                && self.pending(team, &d.reference())?.fingerprint != d.fingerprint
            {
                return Err(stale());
            }
            originals.extend(self.originals(team, &d.sources)?);
            let previous = self.baseline(m, c)?;
            if previous != d.previous {
                return Err(changed());
            }
            let published = c.render(previous.as_deref())?;
            if published.len() > MAX_ENTRY {
                return Err(Error::EntryTooLarge);
            }
            if drafts::has_markers(&published) {
                return Err(Error::InvalidParams("请先处理全部冲突标记".into()));
            }
            if old != key {
                if matches!(old.as_str(), "MEMORY.md" | "_index.md")
                    || matches!(key.as_str(), "MEMORY.md" | "_index.md")
                {
                    return Err(Error::Denied("块说明和索引须保留原键".into()));
                }
                files.insert(
                    old.clone(),
                    Change {
                        path: old.clone(),
                        before: previous.clone(),
                        after: None,
                    },
                );
            }
            files.insert(
                key.clone(),
                Change {
                    path: key.clone(),
                    before: if key == old { previous.clone() } else { None },
                    after: Some(published.clone()),
                },
            );
            if !manual_index && !matches!(key.as_str(), "MEMORY.md" | "_index.md" | "_pinned.md") {
                let text = index.get_or_insert_with(|| INITIAL_INDEX.into());
                if old != key {
                    let marker = format!("- [[{}]]:", old.strip_suffix(".md").unwrap_or(&old));
                    *text = text
                        .split_inclusive('\n')
                        .filter(|l| !l.starts_with(&marker))
                        .collect();
                }
                *text = updated_index(text, &key, previous.as_deref(), &published);
            }
        }
        if !manual_index && old_index != index {
            if index.as_ref().is_some_and(|s| s.len() > MAX_ENTRY) {
                return Err(Error::EntryTooLarge);
            }
            files.insert(
                "_index.md".into(),
                Change {
                    path: "_index.md".into(),
                    before: old_index,
                    after: index,
                },
            );
        }
        // 内置库首次归档同时展示并提交系统创建的说明和忽略规则。
        if m.layer.is_some() {
            for path in ["MEMORY.md", ".gitignore", "_index.md"] {
                if path == ".gitignore" && m.layer != Some(Layer::Global) {
                    continue;
                }
                if !files.contains_key(path)
                    && git::run_ok(&m.path, &["ls-files", "--", path])
                        .await?
                        .is_empty()
                    && let Some(text) = read_optional(&m.path.join(path))?
                {
                    files.insert(
                        path.into(),
                        Change {
                            path: path.into(),
                            before: None,
                            after: Some(text),
                        },
                    );
                }
            }
        }
        let changes: Vec<_> = files.into_values().collect();
        if m.layer != Some(Layer::Team) {
            let check = SharedCheck::new(&self.dirs)?;
            for c in &changes {
                check.check(&c.path)?;
                if let Some(text) = &c.after {
                    check.check(text)?;
                }
            }
        }
        let branch = m.branch.clone().ok_or_else(binding_changed)?;
        Ok(Publication {
            team: team.clone(),
            block: m.name.clone(),
            binding: m.binding.clone(),
            branch,
            shared: self.sharing(team, &m.name),
            parents: head.into_iter().collect(),
            remote,
            changes,
            drafts: drafts.to_vec(),
            originals,
            direct: direct.clone(),
            message: UPDATE.into(),
        })
    }

    pub async fn inbox_archive(&self, team: &TeamId, token: &str) -> Result<Value> {
        self.ensure_private(team)?;
        let _guard = self.draft_lock(team)?;
        if let Some(receipt) = self.archive_receipt(team, token)? {
            return self.with_push_states(team, receipt, "items").await;
        }
        let plans: Vec<Publication> =
            serde_json::from_value(self.preview(team, "archive", token)?)?;
        let mut items = vec![];
        for plan in &plans {
            let result = self.apply_plan(team, token, plan).await;
            match result {
                Ok(rows) => items.extend(rows),
                Err(e)
                    if plans.len() == 1
                        && matches!(
                            e,
                            Error::Conflict { .. } | Error::NotFound(_) | Error::Denied(_)
                        ) =>
                {
                    return Err(e);
                }
                Err(e) => {
                    let state = if matches!(e, Error::Conflict { .. }) {
                        "conflict"
                    } else {
                        "failed"
                    };
                    for d in &plan.drafts {
                        items.push(json!({"proposal_id":d.proposal_id,"revision":d.revision,"block":plan.block,"result":state,
                            "archived":false,"push_state":"not_applicable","commit":null,"reason":e.to_string()}));
                    }
                }
            }
        }
        self.save_receipt(team, token, &items)?;
        self.with_push_states(team, json!({"items":items}), "items")
            .await
    }
    async fn apply_plan(
        &self,
        team: &TeamId,
        token: &str,
        plan: &Publication,
    ) -> Result<Vec<Value>> {
        let m = self
            .mount(team, &plan.block)
            .map_err(|_| binding_changed())?;
        let _source = self.mount_guard(&m).await;
        if !m.writable() || m.binding != plan.binding || self.sharing(team, &m.name) != plan.shared
        {
            return Err(binding_changed());
        }
        if let Some(b) = &m.binding {
            self.check_remote(
                &m,
                b,
                plan.remote.as_deref(),
                plan.parents.first().map(String::as_str),
            )
            .await?;
        }
        let next = self.plan(team, &m, &plan.drafts, &plan.direct).await?;
        if serde_json::to_vec(&next)? != serde_json::to_vec(&plan)? {
            return Err(stale());
        }
        let commit = self.write_publication(&m, plan, token).await?;
        plan.result(&commit)
    }
    pub(super) fn finish_publication(
        &self,
        plan: &Publication,
        commit: &str,
    ) -> Result<Vec<Value>> {
        let rows = plan.result(commit)?;
        for (d, row) in plan.drafts.iter().zip(&rows) {
            let mut receipt = Acceptance {
                revision: d.revision,
                block: plan.block.clone(),
                key: d.candidate.destination()?,
                entry_version: row["entry_version"].as_str().ok_or_else(stale)?.into(),
                commit: commit.into(),
                at: now(),
                candidate: d.proposal_id.clone(),
                binding_id: plan.binding.as_ref().map(Binding::id).transpose()?,
                push_state: if plan.binding.is_some() {
                    "pending"
                } else {
                    "not_applicable"
                }
                .into(),
            };
            // 直接维护只在本地提交已经核实后留存原稿。失败的确认不会凭空产生待审稿。
            if plan.direct.contains(&d.proposal_id)
                && self.decision(&d.team, &d.proposal_id)?.is_none()
            {
                self.save_copy(d)?;
            }
            self.accept(d, receipt.clone(), true)?;
            let mut queue = d.sources.clone();
            let mut seen = BTreeSet::new();
            while let Some(r) = queue.pop() {
                if !seen.insert(r.proposal_id.clone()) {
                    continue;
                }
                let source = plan
                    .originals
                    .iter()
                    .find(|s| s.reference() == r)
                    .ok_or_else(stale)?;
                receipt.revision = source.revision;
                self.accept(source, receipt.clone(), false)?;
                queue.extend(source.sources.iter().cloned());
            }
        }
        Ok(rows)
    }
}

pub(super) fn read_optional(path: &Path) -> Result<Option<String>> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && meta.len() <= MAX_ENTRY as u64 => {
            Ok(Some(fs::read_to_string(path)?))
        }
        Ok(meta) if meta.is_file() => Err(Error::EntryTooLarge),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(Error::unavailable()),
    }
}
pub(super) async fn review_diff(root: &Path, changes: &[Change]) -> Result<String> {
    let tmp = tempfile::tempdir_in(root)?;
    for name in ["before", "after"] {
        fs::create_dir(tmp.path().join(name))?;
    }
    for c in changes {
        for (name, text) in [("before", &c.before), ("after", &c.after)] {
            if let Some(body) = text {
                let path = tmp.path().join(name).join(&c.path);
                fs::create_dir_all(path.parent().ok_or_else(Error::unavailable)?)?;
                fs::write(path, body)?;
            }
        }
    }
    let (diff, cut) = git::review_diff(tmp.path(), 4 * 1024 * 1024).await?;
    if cut {
        return Err(Error::LimitExceeded("差异过大，请分批审阅".into()));
    }
    Ok(diff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_paths_cover_aliases_and_planned_directories() {
        let temp = tempfile::tempdir().unwrap();
        let real = temp.path().join("real");
        fs::create_dir_all(real.join("config")).unwrap();
        std::os::unix::fs::symlink("real", temp.path().join("alias")).unwrap();
        let dirs = Dirs {
            config: temp.path().join("alias/config"),
            data: PathBuf::from("tmp/planned-data"),
        };
        let check = SharedCheck::new(&dirs).unwrap();
        for dir in [&dirs.config, &dirs.data] {
            let actual = crate::paths::canonicalize_planned_dir(dir).unwrap();
            for path in [dir.clone(), std::path::absolute(dir).unwrap(), actual] {
                let path = path.to_string_lossy();
                let path = path.trim_end_matches('/');
                assert!(check.check(&format!("说明 {path}/note.md")).is_err());
                assert!(check.check(&format!("evidence: '{path}'")).is_err());
                assert!(check.check(&format!("{path}-other/public")).is_ok());
            }
        }
    }
}
