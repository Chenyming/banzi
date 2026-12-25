//! R-MEM-8：草稿以组和修订定位。清单最后发布，读取者只跟随清单引用的不可变副本。
use super::*;
use crate::ids::{AssignmentId, SessionId};
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Create,
    Revise,
    Rename,
    Deprecate,
    Restore,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub block: String,
    pub operation: Operation,
    pub key: Option<String>,
    pub from_key: Option<String>,
    pub to_key: Option<String>,
    pub entry_version: Option<String>,
    pub content: Option<String>,
    pub scope: Option<String>,
    pub evidence: String,
    pub public_evidence: Option<String>,
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub uncertainties: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(skip)]
    pub session: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schemars(skip)]
    pub messages: Vec<u64>,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
pub struct Provenance {
    pub task: Option<TaskId>,
    pub cycle: Option<u32>,
    pub assignment: Option<AssignmentId>,
    pub member: Option<MemberId>,
    pub session: Option<SessionId>,
    #[serde(default)]
    pub messages: Vec<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excerpts: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DraftRef {
    pub proposal_id: String,
    pub expected_revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Draft {
    pub proposal_id: String,
    pub team: TeamId,
    pub revision: u64,
    pub status: String,
    pub candidate: Candidate,
    pub previous: Option<String>,
    pub source: Provenance,
    pub sources: Vec<DraftRef>,
    pub binding: Option<Binding>,
    pub commit: Option<String>,
    pub title: String,
    pub sensitive: bool,
    pub created_at: String,
    pub updated_at: String,
    pub fingerprint: String,
}
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct InboxFilter {
    pub query: Option<String>,
    pub inspect: Option<bool>,
    pub status: Option<String>,
    pub task: Option<TaskId>,
    pub cycle: Option<u32>,
    pub member: Option<MemberId>,
    pub block: Option<String>,
    pub key: Option<String>,
    pub entry_version: Option<String>,
    pub after: Option<String>,
    pub before: Option<String>,
    pub cursor: Option<usize>,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Retarget {
    pub block: String,
    pub key: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Refresh {
    #[serde(flatten)]
    pub draft: DraftRef,
    pub entry_version: Option<String>,
    pub content: String,
    pub target: Option<Retarget>,
    pub operation: Option<Operation>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Acceptance {
    pub revision: u64,
    pub block: String,
    pub key: String,
    pub entry_version: String,
    pub commit: String,
    pub at: String,
    pub candidate: String,
    pub binding_id: Option<String>,
    pub push_state: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Decision {
    pub proposal_id: String,
    pub revision: u64,
    pub status: String,
    pub at: String,
    pub source: Provenance,
    pub accepted: Vec<Acceptance>,
}
fn revision_changed() -> Error {
    Error::conflict("revision_changed", "草稿修订已变化，请刷新核对")
}
fn invalid() -> Error {
    Error::InvalidParams("请核对操作、键、完整正文、依据和基线版本".into())
}
pub(super) fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}
fn id_ok(id: &str) -> Result<()> {
    if !id
        .strip_prefix("p_")
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(Error::unavailable());
    }
    Ok(())
}

impl Candidate {
    /// 只保留提示位。候选和本组私有依据逐字段检查，不把命中值放进回执。
    fn sensitive(&self) -> bool {
        [
            self.key.as_deref(),
            self.from_key.as_deref(),
            self.to_key.as_deref(),
            self.content.as_deref(),
            self.scope.as_deref(),
            self.public_evidence.as_deref(),
            Some(self.evidence.as_str()),
        ]
        .into_iter()
        .flatten()
        .chain(
            self.tags
                .iter()
                .flatten()
                .chain(&self.uncertainties)
                .map(String::as_str),
        )
        .any(crate::records::redact::sensitive)
    }
    pub fn source_key(&self) -> Result<String> {
        let s = if self.operation == Operation::Rename {
            &self.from_key
        } else {
            &self.key
        };
        canonical_key(s.as_deref().ok_or_else(invalid)?)
    }
    pub fn destination(&self) -> Result<String> {
        if self.operation == Operation::Rename {
            canonical_key(self.to_key.as_deref().ok_or_else(invalid)?)
        } else {
            self.source_key()
        }
    }
    fn normalize(&mut self) -> Result<()> {
        let key = self.source_key()?;
        if self.operation == Operation::Rename {
            let new = self.destination()?;
            if self.key.is_some() || new == key {
                return Err(invalid());
            }
            self.from_key = Some(key);
            self.to_key = Some(new);
        } else {
            if self.from_key.is_some() || self.to_key.is_some() {
                return Err(invalid());
            }
            self.key = Some(key);
        }
        if (self.operation == Operation::Create) != self.entry_version.is_none()
            || self.evidence.trim().is_empty()
            || self.content.as_deref().is_none_or(|s| s.trim().is_empty())
                && !matches!(self.operation, Operation::Deprecate | Operation::Restore)
        {
            return Err(invalid());
        }
        if self.content.as_ref().is_some_and(|s| s.len() > 64 * 1024) {
            return Err(Error::LimitExceeded("草稿正文最多 64 KiB".into()));
        }
        if self.tags.as_ref().is_some_and(|tags| {
            tags.iter()
                .any(|s| s.trim().is_empty() || s.chars().any(char::is_control))
        }) {
            return Err(invalid());
        }
        Ok(())
    }
    /// 只有预览中明确公开的字段进入 YAML。未触及的全文不重排、不转换换行。
    pub(super) fn render(&self, previous: Option<&str>) -> Result<String> {
        let raw = self.content.as_deref().or(previous).ok_or_else(invalid)?;
        let (yaml, body) = markdown_parts(raw);
        let old = previous.and_then(|s| markdown_parts(s).0);
        let parse = |s: &str| {
            serde_yaml_ng::from_str::<Value>(s)
                .ok()
                .filter(Value::is_object)
        };
        let existing = old.and_then(parse);
        let mut meta = yaml
            .and_then(parse)
            .or_else(|| existing.clone())
            .unwrap_or_else(|| json!({}));
        let before = meta.clone();
        if let Some(tags) = &self.tags {
            meta["tags"] = json!(tags)
        } else if let Some(tags) = existing.as_ref().and_then(|v| v.get("tags")) {
            meta["tags"] = tags.clone()
        }
        // 省略沿用正文或原稿。空串是显式删除，不能在重算基线时重新带回旧值。
        for (name, value) in [
            ("scope", &self.scope),
            ("public_evidence", &self.public_evidence),
        ] {
            if let Some(value) = value {
                if value.trim().is_empty() {
                    meta.as_object_mut().ok_or_else(invalid)?.remove(name);
                } else {
                    meta[name] = json!(value);
                }
            }
        }
        if self.operation == Operation::Deprecate {
            meta["banzi_archived"] = json!(true)
        } else if let Some(obj) = meta.as_object_mut() {
            obj.remove("banzi_archived");
        }
        if before == meta && (yaml.is_some() || meta == json!({})) {
            return Ok(raw.to_owned());
        }
        if yaml.is_some_and(|s| parse(s).is_none()) {
            return Err(Error::InvalidParams("请先核对 YAML 元数据".into()));
        }
        if meta == json!({}) {
            return Ok(body.to_owned());
        }
        let yaml = serde_yaml_ng::to_string(&meta).map_err(|_| invalid())?;
        Ok(format!("---\n{yaml}---\n{body}"))
    }
}

impl Draft {
    pub fn reference(&self) -> DraftRef {
        DraftRef {
            proposal_id: self.proposal_id.clone(),
            expected_revision: self.revision,
        }
    }
    pub fn receipt(&self) -> Value {
        json!({"proposal_id":self.proposal_id,"revision":self.revision,"status":self.status,"entry_version":self.candidate.entry_version,"sensitive":self.sensitive})
    }
    fn fingerprint(&self) -> Result<String> {
        let mut draft = self.clone();
        draft.fingerprint.clear();
        Ok(git_source::digest(serde_json::to_vec(&draft)?))
    }
    fn summary(&self) -> Result<Value> {
        let mut source = self.source.clone();
        source.excerpts.clear();
        Ok(
            json!({"proposal_id":self.proposal_id,"revision":self.revision,"status":self.status,"source":source,"sources":self.sources,
            "block":self.candidate.block,"key":self.candidate.destination()?,"from_key":self.candidate.from_key,"operation":self.candidate.operation,
            "entry_version":self.candidate.entry_version,"title":self.title,"tags":self.candidate.tags,"scope":self.candidate.scope,
            "uncertainties":self.candidate.uncertainties.len(),"evidence_chars":self.candidate.evidence.chars().count(),
            "updated_at":self.updated_at,"created_at":self.created_at,"sensitive":self.sensitive}),
        )
    }
    fn advance(&mut self) -> Result<()> {
        self.revision += 1;
        self.updated_at = now();
        self.title = memory_title(self.candidate.content.as_deref().unwrap_or_default());
        self.sensitive = self.candidate.sensitive();
        self.fingerprint = self.fingerprint()?;
        Ok(())
    }
}
struct TimeRange {
    after: Option<chrono::DateTime<chrono::FixedOffset>>,
    before: Option<chrono::DateTime<chrono::FixedOffset>>,
}

impl TimeRange {
    fn new(p: &InboxFilter) -> Result<Self> {
        let parse = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .map_err(|_| Error::InvalidParams("筛选时间须包含日期、时间与时区".into()))
        };
        Ok(Self {
            after: p.after.as_deref().map(parse).transpose()?,
            before: p.before.as_deref().map(parse).transpose()?,
        })
    }
    fn contains(&self, value: &str) -> bool {
        self.after.is_none() && self.before.is_none()
            || chrono::DateTime::parse_from_rfc3339(value).is_ok_and(|v| {
                self.after.is_none_or(|s| v >= s) && self.before.is_none_or(|s| v <= s)
            })
    }
}

impl InboxFilter {
    fn matches_source(&self, source: &Provenance) -> bool {
        self.task
            .as_ref()
            .is_none_or(|v| Some(v) == source.task.as_ref())
            && self.cycle.is_none_or(|n| Some(n) == source.cycle)
            && self
                .member
                .as_ref()
                .is_none_or(|v| Some(v) == source.member.as_ref())
    }
    fn matches_discarded(&self, record: &Decision, range: &TimeRange) -> bool {
        if !self.matches_source(&record.source) || !range.contains(&record.at) {
            return false;
        }
        let Some(query) = self.query.as_deref() else {
            return true;
        };
        let (terms, tags) = search_filters(query, &[]);
        let s = &record.source;
        let fields = [
            Some(record.proposal_id.as_str()),
            s.member.as_ref().map(MemberId::as_str),
            s.task.as_ref().map(TaskId::as_str),
            s.session.as_ref().map(SessionId::as_str),
            s.assignment.as_ref().map(AssignmentId::as_str),
        ];
        let text = fields
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        tags.is_empty() && terms.iter().all(|term| text.contains(term))
    }
    fn matches(&self, d: &Draft, range: &TimeRange) -> bool {
        if let Some(query) = self.query.as_deref().filter(|s| !s.trim().is_empty()) {
            let (terms, tags) = search_filters(query, &[]);
            let text = format!(
                "{} {} {} {} {}",
                d.title,
                d.proposal_id,
                d.candidate.destination().unwrap_or_default(),
                d.candidate.block,
                d.candidate.content.as_deref().unwrap_or_default()
            )
            .to_lowercase();
            if !terms.iter().all(|term| text.contains(term))
                || !tags
                    .iter()
                    .all(|tag| d.candidate.tags.as_ref().is_some_and(|v| v.contains(tag)))
            {
                return false;
            }
        }
        self.matches_source(&d.source)
            && range.contains(&d.updated_at)
            && self.block.as_ref().is_none_or(|v| v == &d.candidate.block)
            && self
                .key
                .as_deref()
                .is_none_or(|k| canonical_key(k).ok() == d.candidate.destination().ok())
    }
}

fn load_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(Error::unavailable());
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn file(path: &Path) -> Result<Option<String>> {
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => Ok(Some(fs::read_to_string(path)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(Error::unavailable()),
    }
}

impl Memory {
    pub(super) fn ensure_private(&self, team: &TeamId) -> Result<()> {
        valid_component(team.as_str())?;
        if let Some(config) = &self.config {
            config.current().team(team)?;
        }
        fs::create_dir_all(&self.dirs.data)?;
        let root = access::owned_dir(&self.dirs, &self.dirs.private_memory(team), true)?;
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
        for name in ["inbox", "archived", "decisions", "conversations"] {
            access::owned_dir(&self.dirs, &root.join(name), true)?;
        }
        Ok(())
    }
    pub(super) fn draft_lock(&self, team: &TeamId) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        self.lock(format!("inbox:{team}"))
            .try_lock_owned()
            .map_err(|_| busy())
    }
    fn inbox_dir(&self, team: &TeamId, id: &str) -> Result<PathBuf> {
        id_ok(id)?;
        access::owned_dir(&self.dirs, &self.dirs.memory_inbox(team).join(id), false)
            .map_err(|_| Error::unavailable())
    }
    fn manifest(&self, team: &TeamId, id: &str) -> Result<Draft> {
        let dir = self.inbox_dir(team, id)?;
        let draft: Draft = load_json(&dir.join("proposal.json"))?;
        if draft.team != *team || draft.proposal_id != id {
            return Err(Error::unavailable());
        }
        Ok(draft)
    }
    fn write_copy(dir: &Path, d: &Draft) -> Result<()> {
        let mut header = d.clone();
        let text = header.candidate.content.take().ok_or_else(invalid)?;
        atomic_write(&dir.join("content.md"), text.as_bytes())?;
        if let Some(previous) = header.previous.take() {
            atomic_write(&dir.join("previous.md"), previous.as_bytes())?;
        } else if dir.join("previous.md").try_exists()? {
            fs::remove_file(dir.join("previous.md"))?;
        }
        atomic_write(
            &dir.join("proposal.json"),
            &serde_json::to_vec_pretty(&header)?,
        )?;
        fs::File::open(dir)?.sync_all()?;
        Ok(())
    }
    fn snapshot(&self, team: &TeamId, id: &str, revision: u64, accepted: bool) -> Result<Draft> {
        id_ok(id)?;
        let base = if accepted {
            self.dirs.memory_archive(team).join(id)
        } else {
            self.inbox_dir(team, id)?.join("revisions")
        };
        let dir = access::owned_dir(&self.dirs, &base.join(revision.to_string()), false)
            .map_err(|_| Error::unavailable())?;
        let mut d: Draft = load_json(&dir.join("proposal.json"))?;
        d.candidate.content = file(&dir.join("content.md"))?;
        d.previous = file(&dir.join("previous.md"))?;
        if d.team != *team
            || d.proposal_id != id
            || d.revision != revision
            || d.fingerprint()? != d.fingerprint
        {
            return Err(revision_changed());
        }
        Ok(d)
    }
    pub(super) fn save_copy(&self, d: &Draft) -> Result<()> {
        let dir = access::owned_dir(
            &self.dirs,
            &self.dirs.memory_inbox(&d.team).join(&d.proposal_id),
            true,
        )?;
        let version = access::owned_dir(
            &self.dirs,
            &dir.join("revisions").join(d.revision.to_string()),
            true,
        )?;
        Self::write_copy(&version, d)?;
        Self::write_copy(&dir, d)
    }
    /// 任务材料同时受原任务、原位置和本次接收范围限制。手写引用也不能扩大该范围。
    pub(crate) fn check_material(
        &self,
        team: &TeamId,
        member: Option<&MemberId>,
        task: Option<&TaskId>,
        value: &Value,
    ) -> Result<()> {
        fn allowed(v: &Value, names: &[String]) -> bool {
            match v {
                Value::String(s) => reference::parse(s)
                    .iter()
                    .all(|r| r.target.as_ref().is_some_and(|r| names.contains(&r.block))),
                Value::Array(a) => a.iter().all(|v| allowed(v, names)),
                Value::Object(o) => o.values().all(|v| allowed(v, names)),
                _ => true,
            }
        }
        let names = self.scoped(team, member, task)?.names(team)?;
        if !allowed(value, &names) {
            return Err(Error::unavailable());
        }
        Ok(())
    }
    fn check_draft_scope(&self, team: &TeamId, d: &Draft) -> Result<()> {
        let m = self.mount(team, &d.candidate.block)?;
        if m.binding != d.binding {
            return Err(Error::unavailable());
        }
        self.check_material(
            team,
            d.source.member.as_ref(),
            d.source.task.as_ref(),
            &json!([d.title, d.candidate, d.previous, d.source.excerpts]),
        )
    }

    /// 管理员只获得授权范围内仍在待审的版本，不解引用已采纳快照。
    pub(crate) fn agent_draft(
        &self,
        team: &TeamId,
        id: &str,
        revision: Option<u64>,
    ) -> Result<Draft> {
        self.ensure_private(team)?;
        let header = self.manifest(team, id)?;
        self.check_draft_scope(team, &header)
            .map_err(|_| Error::unavailable())?;
        if self
            .decision(team, id)?
            .is_some_and(|r| r.status != "pending")
        {
            return Err(Error::unavailable());
        }
        let draft = self.pending(
            team,
            &DraftRef {
                proposal_id: id.into(),
                expected_revision: revision.unwrap_or(header.revision),
            },
        )?;
        self.check_draft_scope(team, &draft)
            .map_err(|_| Error::unavailable())?;
        Ok(draft)
    }
    pub(super) fn pending(&self, team: &TeamId, r: &DraftRef) -> Result<Draft> {
        let d = self.manifest(team, &r.proposal_id)?;
        if d.revision != r.expected_revision {
            return Err(revision_changed());
        }
        if self
            .decision(team, &r.proposal_id)?
            .is_some_and(|d| d.status != "pending")
        {
            return Err(revision_changed());
        }
        let snapshot = self.snapshot(team, &r.proposal_id, d.revision, false)?;
        if snapshot.fingerprint != d.fingerprint {
            return Err(revision_changed());
        }
        let dir = self.inbox_dir(team, &r.proposal_id)?;
        if file(&dir.join("content.md"))? != snapshot.candidate.content
            || file(&dir.join("previous.md"))? != snapshot.previous
        {
            return Err(revision_changed());
        }
        Ok(snapshot)
    }
    pub(super) fn originals(&self, team: &TeamId, sources: &[DraftRef]) -> Result<Vec<Draft>> {
        let mut seen = BTreeSet::new();
        let mut queue = sources.to_vec();
        let mut drafts = vec![];
        while let Some(r) = queue.pop() {
            if seen.insert(r.proposal_id.clone()) {
                self.ensure_not_publishing(team, &r.proposal_id)?;
                let d = self.pending(team, &r)?;
                if self.mount(team, &d.candidate.block)?.binding != d.binding {
                    return Err(binding_changed());
                }
                queue.extend(d.sources.iter().cloned());
                drafts.push(d);
            } else if drafts
                .iter()
                .any(|d| d.proposal_id == r.proposal_id && d.revision != r.expected_revision)
            {
                return Err(revision_changed());
            }
        }
        Ok(drafts)
    }

    pub(super) async fn prepare_candidate(
        &self,
        team: &TeamId,
        mut candidate: Candidate,
        source: Provenance,
        mut sources: Vec<DraftRef>,
    ) -> Result<Draft> {
        candidate.normalize()?;
        // 只合并完全相同的引用，不能隐藏同一稿的修订冲突。
        let mut seen = BTreeSet::new();
        sources.retain(|r| seen.insert((r.proposal_id.clone(), r.expected_revision)));
        let m = self.mount(team, &candidate.block)?;
        if !m.writable() {
            return Err(Error::Denied("只能向可写块提议".into()));
        }
        let _guard = self.mount_guard(&m).await;
        if let Some(layer) = m.layer {
            self.ensure_root(layer, (layer == Layer::Team).then_some(team))
                .await?;
        }
        self.verify_mount(team, &m)?;
        let commit = m.version(&self.dirs).await?;
        let previous = self.baseline(&m, &candidate)?;
        if candidate.content.is_none() {
            candidate.content = previous.clone();
        }
        let date = now();
        let mut d = Draft {
            team: team.clone(),
            proposal_id: format!("p_{}", random_id()?),
            revision: 0,
            status: "pending".into(),
            source,
            sources,
            candidate,
            previous,
            binding: m.binding,
            commit,
            title: String::new(),
            sensitive: false,
            created_at: date.clone(),
            updated_at: date,
            fingerprint: String::new(),
        };
        d.advance()?;
        Ok(d)
    }
    pub(super) fn baseline(&self, m: &Mount, c: &Candidate) -> Result<Option<String>> {
        let key = c.source_key()?;
        let path = m.path_for(&key, false)?;
        if self.unsettled()?.contains(&path) {
            return Err(changed());
        }
        if c.operation == Operation::Create {
            if path.try_exists()? {
                return Err(changed());
            }
            return Ok(None);
        }
        if path
            .symlink_metadata()
            .is_ok_and(|s| s.len() > MAX_ENTRY as u64)
        {
            return Err(Error::EntryTooLarge);
        }
        let previous = file(&path)?.ok_or_else(changed)?;
        if Some(&m.entry_version(&key, &previous)?) != c.entry_version.as_ref()
            || archived(&previous) != (c.operation == Operation::Restore)
            || c.operation == Operation::Rename
                && m.path_for(&c.destination()?, false)?.try_exists()?
        {
            return Err(changed());
        }
        Ok(Some(previous))
    }
    pub async fn save_draft(
        &self,
        team: &TeamId,
        candidate: Candidate,
        source: Provenance,
        edit: Option<DraftRef>,
        sources: Vec<DraftRef>,
    ) -> Result<Draft> {
        self.save_checked(team, candidate, source, edit, sources, || Ok(()))
            .await
    }
    pub(crate) async fn save_checked(
        &self,
        team: &TeamId,
        mut candidate: Candidate,
        source: Provenance,
        edit: Option<DraftRef>,
        sources: Vec<DraftRef>,
        check: impl FnOnce() -> Result<()>,
    ) -> Result<Draft> {
        self.ensure_private(team)?;
        let _lock = self.draft_lock(team)?;
        let d = if let Some(r) = edit {
            self.ensure_not_publishing(team, &r.proposal_id)?;
            let mut d = self.pending(team, &r)?;
            candidate.content = candidate.content.or(d.candidate.content.take());
            candidate.tags = candidate.tags.or(d.candidate.tags.take());
            candidate.scope = candidate.scope.or(d.candidate.scope.take());
            candidate.public_evidence = candidate
                .public_evidence
                .or(d.candidate.public_evidence.take());
            candidate.normalize()?;
            if !sources.is_empty()
                || candidate.block != d.candidate.block
                || candidate.operation != d.candidate.operation
                || candidate.source_key()? != d.candidate.source_key()?
                || candidate.destination()? != d.candidate.destination()?
                || candidate.entry_version != d.candidate.entry_version
            {
                return Err(invalid());
            }
            d.candidate = candidate;
            d.advance()?;
            d
        } else {
            self.originals(team, &sources)?;
            self.prepare_candidate(team, candidate, source, sources)
                .await?
        };
        check()?;
        self.save_copy(&d)?;
        Ok(d)
    }

    fn decision_path(&self, team: &TeamId, id: &str) -> Result<PathBuf> {
        id_ok(id)?;
        Ok(self.dirs.memory_decisions(team).join(format!("{id}.json")))
    }
    pub(super) fn decision(&self, team: &TeamId, id: &str) -> Result<Option<Decision>> {
        let path = self.decision_path(team, id)?;
        if !path.try_exists()? {
            return Ok(None);
        }
        load_json(&path).map(Some)
    }
    fn save_decision(&self, team: &TeamId, d: &Decision) -> Result<()> {
        let path = self.decision_path(team, &d.proposal_id)?;
        atomic_write(&path, &serde_json::to_vec_pretty(d)?)?;
        fs::File::open(self.dirs.memory_decisions(team))?.sync_all()?;
        Ok(())
    }
    fn new_decision(d: &Draft) -> Decision {
        let mut source = d.source.clone();
        source.excerpts.clear();
        Decision {
            proposal_id: d.proposal_id.clone(),
            revision: d.revision,
            status: "pending".into(),
            at: now(),
            source,
            accepted: vec![],
        }
    }

    /// 只有已经核实的正式提交才可调用。先校验采纳快照和决策，最后移出待审目录。
    pub(super) fn accept(&self, d: &Draft, acceptance: Acceptance, close: bool) -> Result<()> {
        let team = &d.team;
        let id = &d.proposal_id;
        let mut decision = self
            .decision(team, id)?
            .unwrap_or_else(|| Self::new_decision(d));
        if !decision.accepted.iter().any(|a| {
            a.commit == acceptance.commit
                && a.candidate == acceptance.candidate
                && a.key == acceptance.key
        }) {
            let current = self.pending(team, &d.reference())?;
            if current.fingerprint != d.fingerprint {
                return Err(revision_changed());
            }
            // 保留首投及已采纳修订的逐版来源，无论会话是否仍在。
            for revision in 1..=d.revision {
                let snapshot = self.snapshot(team, id, revision, false)?;
                let dir = access::owned_dir(
                    &self.dirs,
                    &self
                        .dirs
                        .memory_archive(team)
                        .join(id)
                        .join(revision.to_string()),
                    true,
                )?;
                Self::write_copy(&dir, &snapshot)?;
                self.snapshot(team, id, revision, true)?;
            }
            decision.revision = d.revision;
            decision.at = acceptance.at.clone();
            decision.accepted.push(acceptance);
            if close {
                decision.status = "closed".into()
            }
            self.save_decision(team, &decision)?;
        }
        if decision.status == "closed"
            && let Ok(dir) = self.inbox_dir(team, id)
        {
            fs::remove_dir_all(dir)?;
        }
        Ok(())
    }
    pub fn discard_draft(
        &self,
        team: &TeamId,
        r: &DraftRef,
        remaining_only: bool,
    ) -> Result<Value> {
        self.ensure_private(team)?;
        let _lock = self.draft_lock(team)?;
        self.ensure_not_publishing(team, &r.proposal_id)?;
        let d = self.pending(team, r)?;
        let mut record = self
            .decision(team, &d.proposal_id)?
            .unwrap_or_else(|| Self::new_decision(&d));
        if remaining_only == record.accepted.is_empty() {
            return Err(Error::InvalidParams(
                "部分采纳后须明确放弃余项，未采纳的草稿仅可丢弃".into(),
            ));
        }
        record.revision = d.revision;
        record.status = if remaining_only {
            "closed"
        } else {
            "discarded"
        }
        .into();
        record.at = now();
        self.save_decision(team, &record)?;
        fs::remove_dir_all(self.inbox_dir(team, &d.proposal_id)?)?;
        self.forget_previews(team, "archive");
        Ok(json!({"proposal_id":d.proposal_id,"revision":d.revision,"status":record.status}))
    }
    pub fn inbox_read(&self, team: &TeamId, id: &str, accepted: Option<u64>) -> Result<Value> {
        self.ensure_private(team)?;
        let decision = self.decision(team, id)?;
        if let Some(receipt) = &decision {
            if receipt.status == "discarded" {
                return Ok(json!(receipt));
            }
            if receipt.status == "closed" || accepted.is_some() {
                let n = accepted
                    .or_else(|| receipt.accepted.last().map(|a| a.revision))
                    .ok_or_else(Error::unavailable)?;
                if !receipt.accepted.iter().any(|a| a.revision == n) {
                    return Err(Error::unavailable());
                }
                let d = self.snapshot(team, id, n, true)?;
                let mut value = json!(d);
                value["status"] = json!(receipt.status);
                value["accepted"] = json!(receipt.accepted);
                value["entry_version"] = json!(d.candidate.entry_version);
                if n > 1 {
                    value["original"] = json!(self.snapshot(team, id, 1, true)?)
                }
                return Ok(value);
            }
        }
        if accepted.is_some() {
            return Err(Error::unavailable());
        }
        let d = self.pending(team, &self.manifest(team, id)?.reference())?;
        let mut value = json!(d);
        value["entry_version"] = json!(d.candidate.entry_version);
        value["accepted"] = json!(decision.map(|d| d.accepted).unwrap_or_default());
        value["writable"] = json!(
            self.mount(team, &d.candidate.block)
                .is_ok_and(|m| m.writable() && m.binding == d.binding)
        );
        if let Some(b) = d.binding {
            value["sync_error"] = json!(b.state(&self.dirs)?.error);
        }
        Ok(value)
    }
    pub fn inbox_list(&self, team: &TeamId, p: &InboxFilter) -> Result<Value> {
        self.ensure_private(team)?;
        let mut items = vec![];
        let status = p.status.as_deref().unwrap_or("pending");
        if !matches!(status, "pending" | "closed" | "discarded") {
            return Err(invalid());
        }
        if status == "discarded"
            && (p.block.is_some() || p.key.is_some() || p.entry_version.is_some())
        {
            return Err(Error::InvalidParams(
                "已丢弃记录不保留记忆块、条目键或版本，请移除这些筛选条件".into(),
            ));
        }
        let range = TimeRange::new(p)?;
        if p.entry_version.is_some() || status != "pending" {
            for entry in fs::read_dir(self.dirs.memory_decisions(team))? {
                let entry = entry?;
                if !entry.file_type()?.is_file() {
                    continue;
                }
                let path = entry.path();
                let Some(id) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|id| id_ok(id).is_ok())
                else {
                    continue;
                };
                let Some(record) = self.decision(team, id)? else {
                    continue;
                };
                if let Some(version) = &p.entry_version {
                    let mut seen = BTreeSet::new();
                    for a in &record.accepted {
                        if a.entry_version == *version
                            && Some(&a.block) == p.block.as_ref()
                            && p.key
                                .as_deref()
                                .and_then(|s| canonical_key(s).ok())
                                .as_ref()
                                == Some(&a.key)
                            && seen.insert(a.revision)
                        {
                            items.push(json!({"proposal_id":id,"revision":a.revision}));
                        }
                    }
                } else if record.status == status {
                    if status == "closed" {
                        if let Some(last) = record.accepted.last() {
                            let d = self.snapshot(team, id, last.revision, true)?;
                            if p.matches(&d, &range) {
                                let mut row = d.summary()?;
                                row["status"] = json!("closed");
                                items.push(row);
                            }
                        }
                    } else if p.matches_discarded(&record, &range) {
                        items.push(json!(record));
                    }
                }
            }
        } else {
            for entry in fs::read_dir(self.dirs.memory_inbox(team))? {
                let entry = entry?;
                if !entry.file_type()?.is_dir() {
                    continue;
                }
                let Some(id) = entry
                    .file_name()
                    .to_str()
                    .map(String::from)
                    .filter(|s| id_ok(s).is_ok())
                else {
                    continue;
                };
                let Ok(d) = self.manifest(team, &id) else {
                    continue;
                };
                if !p.matches(&d, &range)
                    || self
                        .scope
                        .as_ref()
                        .is_some_and(|s| !s.contains(&d.candidate.block))
                {
                    continue;
                }
                if self.scope.is_some() && self.check_draft_scope(team, &d).is_err() {
                    continue;
                }
                let record = self.decision(team, &id)?;
                if record.as_ref().is_some_and(|r| r.status != "pending") {
                    continue;
                }
                let mut value = d.summary()?;
                if self.scope.is_none() {
                    value["accepted_count"] = json!(record.map_or(0, |r| r.accepted.len()));
                }
                value["writable"] = json!(
                    self.mount(team, &d.candidate.block)
                        .is_ok_and(|m| m.writable() && m.binding == d.binding)
                );
                items.push(value);
            }
        }
        let time = if status == "discarded" {
            "at"
        } else {
            "updated_at"
        };
        items.sort_by_cached_key(|item| {
            let at = item[time]
                .as_str()
                .and_then(|v| chrono::DateTime::parse_from_rfc3339(v).ok());
            (
                std::cmp::Reverse(at),
                item["proposal_id"].as_str().unwrap_or_default().to_owned(),
            )
        });
        let total = items.len();
        let start = p.cursor.unwrap_or_default().min(total);
        let end = (start + p.limit.unwrap_or(50).clamp(1, 50)).min(total);
        // 仅工作台可请求当前页的冲突提示。正式的基线判断仍在持锁预览和确认时执行。
        if p.inspect == Some(true)
            && status == "pending"
            && p.entry_version.is_none()
            && self.scope.is_none()
        {
            for row in &mut items[start..end] {
                let d = self.manifest(team, row["proposal_id"].as_str().ok_or_else(invalid)?)?;
                let conflict = self.mount(team, &d.candidate.block).map_or(true, |m| {
                    if !m.writable()
                        || m.binding != d.binding
                        || self.verify_mount(team, &m).is_err()
                    {
                        return true;
                    }
                    let Ok(key) = d.candidate.source_key() else {
                        return true;
                    };
                    match self.read_published(team, &m, &key) {
                        Ok(text) => m.entry_version(&key, &text).ok() != d.candidate.entry_version,
                        Err(_) => {
                            d.candidate.entry_version.is_some()
                                || !m
                                    .path_for(&key, false)
                                    .is_ok_and(|p| p.try_exists().is_ok_and(|exists| !exists))
                        }
                    }
                });
                row["conflict"] = json!(conflict);
            }
        }
        Ok(
            json!({"items":&items[start..end],"total":total,"next_cursor":(end<total).then_some(end)}),
        )
    }

    pub async fn draft_diff(&self, team: &TeamId, r: &DraftRef) -> Result<Value> {
        self.ensure_private(team)?;
        let d = self.pending(team, r)?;
        let m = self.mount(team, &d.candidate.block)?;
        if m.binding != d.binding {
            return Err(binding_changed());
        }
        let _guard = self.mount_guard(&m).await;
        self.verify_mount(team, &m)?;
        m.version(&self.dirs).await?;
        let key = d.candidate.source_key()?;
        let latest = match self.read_published(team, &m, &key) {
            Ok(s) => Some(s),
            Err(Error::NotFound(_)) if !m.path_for(&key, false)?.try_exists()? => None,
            Err(e) => return Err(e),
        };
        let version = latest
            .as_ref()
            .map(|text| m.entry_version(&key, text))
            .transpose()?;
        let draft = d.candidate.content.as_deref().ok_or_else(invalid)?;
        let mut conflicts = vec![];
        let merged = if let (Some(previous), Some(current)) = (&d.previous, &latest) {
            let (merged, ranges) =
                merge_text(&self.dirs.private_memory(team), previous, current, draft).await?;
            conflicts = ranges;
            Some(merged)
        } else {
            None
        };
        Ok(
            json!({"previous":d.previous,"latest":latest,"draft":draft,"entry_version":version,"merged":merged,"conflicts":conflicts,"changed":version!=d.candidate.entry_version}),
        )
    }

    pub async fn refresh_baseline(&self, team: &TeamId, p: Refresh) -> Result<Draft> {
        self.ensure_private(team)?;
        let _lock = self.draft_lock(team)?;
        self.ensure_not_publishing(team, &p.draft.proposal_id)?;
        let mut d = self.pending(team, &p.draft)?;
        if has_markers(&p.content) {
            return Err(Error::InvalidParams("请先处理全部冲突标记".into()));
        }
        if let Some(target) = p.target {
            d.candidate.block = target.block;
            d.candidate.key = Some(target.key);
            d.candidate.from_key = None;
            d.candidate.to_key = None;
            d.candidate.operation = p.operation.ok_or_else(invalid)?;
        } else {
            let m = self.mount(team, &d.candidate.block)?;
            if m.binding != d.binding {
                return Err(binding_changed());
            }
            if let Some(op) = p.operation {
                d.candidate.operation = op;
            }
        }
        d.candidate.entry_version = p.entry_version;
        d.candidate.content = Some(p.content);
        let fresh = self
            .prepare_candidate(team, d.candidate, d.source, d.sources)
            .await?;
        let mut result = Draft {
            proposal_id: d.proposal_id,
            created_at: d.created_at,
            revision: d.revision,
            ..fresh
        };
        result.advance()?;
        self.save_copy(&result)?;
        Ok(result)
    }
}

pub(super) fn has_markers(content: &str) -> bool {
    content.lines().any(|l| {
        l.starts_with("<<<<<<< ") || l.starts_with(">>>>>>> ") || l.starts_with("||||||| ")
    })
}
pub(super) async fn merge_text(
    root: &Path,
    base: &str,
    latest: &str,
    draft: &str,
) -> Result<(String, Vec<Value>)> {
    if latest == base || draft == latest {
        return Ok((draft.into(), vec![]));
    }
    if draft == base {
        return Ok((latest.into(), vec![]));
    }
    let tmp = tempfile::tempdir_in(root)?;
    for (file, text) in [("base", base), ("current", latest), ("draft", draft)] {
        fs::write(tmp.path().join(file), text)?;
    }
    let out = git::run(
        tmp.path(),
        &[
            "merge-file",
            "--diff3",
            "-p",
            "-L",
            "当前版本",
            "-L",
            "共同基线",
            "-L",
            "候选版本",
            "--",
            "current",
            "base",
            "draft",
        ],
    )
    .await?;
    let conflicts = conflict_ranges(&out.stdout);
    if !out.success && conflicts.is_empty() {
        return Err(Error::InvalidState("无法合并，请手工核对文本".into()));
    }
    Ok((out.stdout, conflicts))
}
fn conflict_ranges(text: &str) -> Vec<Value> {
    let mut ranges = vec![];
    let mut start = None;
    for (i, line) in text.lines().enumerate() {
        if line.starts_with("<<<<<<< ") {
            start = Some(i + 1)
        }
        if line.starts_with(">>>>>>> ")
            && let Some(n) = start.take()
        {
            ranges.push(json!({"start":n,"end":i+1}));
        }
    }
    ranges
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changes_only_public_fields_and_restores_same_key() {
        let mut c:Candidate=serde_json::from_value(json!({"block":"global","key":"x","operation":"deprecate","entry_version":"v","evidence":"私有证据"})).unwrap();
        let original = "---\ntags: [a]\ncustom: 原始\n---\n# 原文\n";
        let marked = c.render(Some(original)).unwrap();
        assert!(archived(&marked) && marked.contains("原始") && !marked.contains("私有证据"));
        c.operation = Operation::Restore;
        let restored = c.render(Some(&marked)).unwrap();
        assert!(
            !archived(&restored) && restored.contains("原始") && restored.ends_with("# 原文\n")
        );
        c.tags = Some(vec![]);
        assert!(c.render(Some(&marked)).unwrap().contains("tags: []"));
    }
    #[tokio::test]
    async fn merge_retains_both_edits_and_reports_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let (m, r) = merge_text(dir.path(), "a\nb\nc\n", "A\nb\nc\n", "a\nb\nC\n")
            .await
            .unwrap();
        assert_eq!(m, "A\nb\nC\n");
        assert!(r.is_empty());
        let (m, r) = merge_text(dir.path(), "a\n", "A\n", "B\n").await.unwrap();
        assert!(has_markers(&m));
        assert_eq!(r.len(), 1);
    }
}
