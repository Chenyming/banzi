//! 仓库共享对象，分支各有一个工作树。只有登记与手动同步能初始化本地分支。
use super::*;
use sha2::{Digest, Sha256};

pub(super) fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Binding {
    pub url: String,
    pub branch: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncState {
    pub remote: Option<String>,
    pub synced: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub local: Option<String>,
    #[serde(default)]
    pub sync_state: String,
    #[serde(default)]
    pub failed: Vec<String>,
}

impl Binding {
    pub(super) fn id(&self) -> Result<String> {
        Ok(digest(serde_json::to_vec(self)?))
    }
    pub(super) fn cache(&self, dirs: &Dirs) -> PathBuf {
        dirs.data.join("memory-sources").join(digest(&self.url))
    }
    pub(super) fn root(&self, dirs: &Dirs) -> PathBuf {
        self.cache(dirs).join(digest(&self.branch))
    }
    pub(super) fn state_path(&self, dirs: &Dirs) -> PathBuf {
        self.root(dirs).with_extension("json")
    }
    pub(super) fn state(&self, dirs: &Dirs) -> Result<SyncState> {
        if self.state_path(dirs).is_symlink()
            || self.cache(dirs).is_symlink()
            || dirs.data.join("memory-sources").is_symlink()
        {
            return Err(binding_changed());
        }
        match std::fs::read(self.state_path(dirs)) {
            Ok(v) => Ok(serde_json::from_slice(&v)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SyncState::default()),
            Err(e) => Err(e.into()),
        }
    }
    pub(super) fn save(&self, dirs: &Dirs, state: &SyncState) -> Result<()> {
        atomic_write(&self.state_path(dirs), &serde_json::to_vec(state)?)
    }
    pub(super) async fn verify(&self, dirs: &Dirs) -> Result<String> {
        let root = self.root(dirs);
        access::owned_dir(dirs, &root, false)?;
        access::owned_dir(dirs, &self.cache(dirs).join("objects.git"), false)?;
        if !root
            .join(".git")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
            || root.is_symlink()
            || git::current_branch(&root).await? != self.branch
        {
            return Err(Error::InvalidState(
                "记忆分支尚未就绪或本地检出已变更，请核对同步状态".into(),
            ));
        }
        let git_dir = git::run_ok(
            &root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )
        .await?;
        if Path::new(git_dir.trim()).canonicalize()?
            != self.cache(dirs).join("objects.git").canonicalize()?
        {
            return Err(Error::InvalidState("记忆仓库绑定已变化".into()));
        }
        let worktree =
            git::run_ok(&root, &["rev-parse", "--path-format=absolute", "--git-dir"]).await?;
        let admin = Path::new(worktree.trim()).canonicalize()?;
        if !admin.starts_with(
            self.cache(dirs)
                .join("objects.git/worktrees")
                .canonicalize()?,
        ) || Path::new(std::fs::read_to_string(admin.join("gitdir"))?.trim()).canonicalize()?
            != root.join(".git").canonicalize()?
        {
            return Err(binding_changed());
        }
        head(&root).await
    }
    pub(super) async fn pending(&self, dirs: &Dirs, state: &SyncState) -> Result<Vec<String>> {
        let root = self.root(dirs);
        self.verify(dirs).await?;
        let range = state
            .remote
            .as_ref()
            .map(|h| format!("{h}..HEAD"))
            .unwrap_or_else(|| "HEAD".into());
        Ok(git::run_ok(&root, &["log", "--format=%H %s", &range])
            .await?
            .lines()
            .map(String::from)
            .collect())
    }
    pub(super) async fn remote_head(&self, repo: &Path) -> Result<Option<String>> {
        let reference = format!("refs/heads/{}", self.branch);
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            git::run(repo, &["ls-remote", "--refs", "--", &self.url, &reference]),
        )
        .await
        .map_err(|_| Error::InvalidState("远端引用核对超时".into()))??;
        if !out.success {
            return Err(Error::InvalidState(
                "无法连接记忆仓库或没有访问权限，未确认远端分支".into(),
            ));
        }
        if out.stdout.is_empty() {
            return Ok(None);
        }
        let (hash, name) = out
            .stdout
            .trim_end()
            .split_once('\t')
            .ok_or_else(|| Error::InvalidState("无法解析远端引用".into()))?;
        if name != reference || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::InvalidState("远端分支不唯一".into()));
        }
        Ok(Some(hash.into()))
    }
}
async fn head_ref(path: &Path, name: &str) -> Result<String> {
    Ok(git::run_ok(path, &["rev-parse", "--verify", name])
        .await?
        .trim()
        .into())
}
pub(super) async fn head(path: &Path) -> Result<String> {
    head_ref(path, "HEAD").await
}

use super::publication::{Change, INIT, MERGE, Publication, SharedCheck, review_diff};
use std::time::Duration;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resolution {
    pub path: String,
    pub content: String,
}

async fn ancestor(root: &Path, old: &str, new: &str) -> Result<bool> {
    Ok(old == new
        || git::run(root, &["merge-base", "--is-ancestor", old, new])
            .await?
            .success)
}
impl Binding {
    async fn fetch(
        &self,
        dirs: &Dirs,
        m: &Mount,
        old: &SyncState,
        initialize: bool,
    ) -> Result<SyncState> {
        let repo = access::owned_dir(dirs, &self.cache(dirs).join("objects.git"), true)?;
        let root = self.root(dirs);
        if root.is_symlink() || repo.join("HEAD").is_symlink() {
            return Err(binding_changed());
        }
        if !repo.join("HEAD").is_file() {
            git::run_ok(&repo, &["init", "--bare", "-b", "banzi-empty"]).await?;
        }
        let branch = git::run_ok(&repo, &["check-ref-format", "--branch", &self.branch]).await?;
        if branch.trim_end() != self.branch {
            return Err(binding_changed());
        }
        let remote = self.remote_head(&repo).await?;
        let local = root.join(".git").try_exists()?;
        if !local && old.synced.is_some() {
            return Err(Error::InvalidState("本地检出缺失，请核对".into()));
        }
        let mut sync = "up_to_date";
        if let Some(target) = &remote {
            let reference = format!("refs/heads/{}", self.branch);
            git::run_ok(
                &repo,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--",
                    &self.url,
                    &reference,
                ],
            )
            .await?;
            if head_ref(&repo, "FETCH_HEAD").await? != *target
                || self.remote_head(&repo).await?.as_ref() != Some(target)
            {
                return Err(stale());
            }
            if let Some(previous) = old.remote.as_ref()
                && !ancestor(&repo, previous, target).await?
            {
                return Err(Error::InvalidState("远端历史被改写，保留原检出".into()));
            }
            if !local {
                git::run_ok(
                    &repo,
                    &[
                        "worktree",
                        "add",
                        "--no-track",
                        "-b",
                        &self.branch,
                        "--",
                        &root.to_string_lossy(),
                        target,
                    ],
                )
                .await?;
            } else {
                let current = self.verify(dirs).await?;
                if &current != target {
                    if ancestor(&root, &current, target).await? {
                        if git::is_clean(&root).await? {
                            git::run_ok(
                                &root,
                                &["-c", "merge.autoStash=false", "merge", "--ff-only", target],
                            )
                            .await?;
                        } else {
                            sync = "behind"
                        }
                    } else if ancestor(&root, target, &current).await? {
                        sync = "ahead"
                    } else {
                        sync = "diverged"
                    }
                }
            }
        } else {
            if old.remote.is_some() {
                return Err(Error::InvalidState("已同步的远端分支已消失，请核对".into()));
            }
            if !m.writable() {
                return Err(Error::Denied("只读来源未找到分支".into()));
            }
            if !local {
                if !initialize || old.synced.is_some() {
                    return Err(Error::InvalidState("分支不存在，请预览并确认初始化".into()));
                }
                let text = initial_rules(&m.name, &m.description);
                SharedCheck::new(dirs)?.check(&text)?;
                git::run_ok(
                    &repo,
                    &[
                        "worktree",
                        "add",
                        "--orphan",
                        "-b",
                        &self.branch,
                        "--",
                        &root.to_string_lossy(),
                    ],
                )
                .await?;
                atomic_write(&root.join("MEMORY.md"), text.as_bytes())?;
                git::run_ok(&root, &["add", "--", "MEMORY.md"]).await?;
                let tree = git::run_ok(&root, &["write-tree"]).await?;
                let commit = super::recovery::commit_tree(&root, tree.trim(), &[], INIT).await?;
                git::run_ok(
                    &root,
                    &[
                        "update-ref",
                        &format!("refs/heads/{}", self.branch),
                        &commit,
                        "",
                    ],
                )
                .await?;
            }
            sync = "ahead";
        }
        let head = self.verify(dirs).await?;
        Ok(SyncState {
            remote,
            local: Some(head),
            synced: Some(drafts::now()),
            sync_state: sync.into(),
            error: None,
            failed: if matches!(sync, "up_to_date" | "behind") {
                vec![]
            } else {
                old.failed.clone()
            },
        })
    }
}

impl Memory {
    /// 回执保留原归档提交。只根据同一绑定中已经核实过的远端提交更新推送结果。
    pub(crate) async fn with_push_states(
        &self,
        team: &TeamId,
        mut value: Value,
        field: &str,
    ) -> Result<Value> {
        if let Some(rows) = value[field].as_array_mut() {
            for row in rows {
                let Some(id) = row.as_object_mut().and_then(|o| o.remove("binding_id")) else {
                    continue;
                };
                if id.is_null() {
                    continue;
                }
                let (Some(block), Some(commit)) = (row["block"].as_str(), row["commit"].as_str())
                else {
                    continue;
                };
                let Ok(m) = self.mount(team, block) else {
                    continue;
                };
                let Some(b) = m.binding.as_ref() else {
                    continue;
                };
                if id != b.id()? {
                    continue;
                }
                let _lock = self.source_guard(b).await;
                if self.verify_mount(team, &m).is_err() || b.verify(&self.dirs).await.is_err() {
                    continue;
                }
                let Ok(state) = b.state(&self.dirs) else {
                    continue;
                };
                if let Some(remote) = &state.remote
                    && ancestor(&m.path, commit, remote).await?
                {
                    row["push_state"] = json!("pushed");
                } else if state.failed.iter().any(|s| s == commit) {
                    row["push_state"] = json!("failed");
                }
            }
        }
        Ok(value)
    }
    pub(crate) async fn branches(&self, url: &str) -> Result<Vec<String>> {
        let config = self.config.as_ref().ok_or_else(binding_changed)?.current();
        config.global.memory.check_repo_url(&self.dirs, url)?;
        let out = tokio::time::timeout(
            Duration::from_secs(30),
            git::run(&self.dirs.config, &["ls-remote", "--heads", "--", url]),
        )
        .await
        .map_err(|_| Error::InvalidState("查询分支超时".into()))??;
        if !out.success {
            return Err(Error::InvalidState("无法列出远端分支，请核对来源".into()));
        }
        Ok(out
            .stdout
            .lines()
            .filter_map(|line| line.split_once("\trefs/heads/").map(|(_, b)| b.into()))
            .collect())
    }
    fn verify_upstream(&self, m: &Mount) -> Result<()> {
        let p = self.policy(&m.name).ok_or_else(binding_changed)?;
        let b = m.binding.as_ref().ok_or_else(binding_changed)?;
        if p.url.as_ref() != Some(&b.url)
            || p.branch.as_ref() != Some(&b.branch)
            || p.writable() != m.writable()
        {
            return Err(binding_changed());
        }
        p.verify_source(&self.dirs, &m.name)
    }
    pub async fn sync_block(
        &self,
        team: &TeamId,
        block: &str,
        initialize: bool,
    ) -> Result<SyncState> {
        let m = self.mount(team, block)?;
        let b = m
            .binding
            .as_ref()
            .ok_or_else(|| Error::InvalidParams("仅独立 Git 来源可获取分支".into()))?;
        let _guard = self.source_guard(b).await;
        let _repo = self.repo_guard(b).await;
        self.mount(team, block)?;
        self.verify_upstream(&m)?;
        if self.unsettled()?.iter().any(|p| p.starts_with(&m.path)) {
            return Err(busy());
        }
        std::fs::create_dir_all(&self.dirs.data)?;
        access::owned_dir(&self.dirs, &b.cache(&self.dirs), true)?;
        let mut state = b.state(&self.dirs)?;
        let outcome = tokio::time::timeout(
            Duration::from_secs(60),
            b.fetch(&self.dirs, &m, &state, initialize),
        )
        .await
        .unwrap_or_else(|_| Err(Error::InvalidState("获取超时，请核对缓存".into())));
        match outcome {
            Ok(next) => {
                b.save(&self.dirs, &next)?;
                Ok(next)
            }
            Err(e) => {
                state.error = Some(e.to_string());
                state.sync_state = "unavailable".into();
                state.local = b.verify(&self.dirs).await.ok();
                b.save(&self.dirs, &state)?;
                Err(e)
            }
        }
    }

    pub(super) async fn check_remote(
        &self,
        m: &Mount,
        b: &Binding,
        expected: Option<&str>,
        head: Option<&str>,
    ) -> Result<()> {
        self.verify_upstream(m)?;
        let state = b.state(&self.dirs)?;
        let local = b.verify(&self.dirs).await?;
        if !m.writable()
            || state.synced.is_none()
            || state.remote.as_deref() != expected
            || Some(local.as_str()) != head
            || self.unsettled()?.iter().any(|p| p.starts_with(&m.path))
            || !git::is_clean(&m.path).await?
            || b.remote_head(&m.path).await?.as_deref() != expected
        {
            return Err(stale());
        }
        if let Some(remote) = expected
            && !ancestor(&m.path, remote, &local).await?
        {
            return Err(Error::conflict(
                "entry_changed",
                "远端领先或分叉，请先获取并核对来源",
            ));
        }
        Ok(())
    }

    async fn push_details(&self, team: &TeamId, m: &Mount, b: &Binding) -> Result<Value> {
        self.verify_mount(team, m)?;
        let state = b.state(&self.dirs)?;
        let commit = b.verify(&self.dirs).await?;
        self.check_remote(m, b, state.remote.as_deref(), Some(&commit))
            .await?;
        let commits = b.pending(&self.dirs, &state).await?;
        if commits.is_empty() {
            return Err(Error::InvalidState("没有待推送提交".into()));
        }
        let base = match state.remote.as_ref() {
            Some(remote) => remote.clone(),
            None => git::with_input(&m.path, &["mktree"], &[], &[])
                .await?
                .trim()
                .into(),
        };
        let diff = git::run_ok(
            &m.path,
            &[
                "diff",
                "--binary",
                "--no-ext-diff",
                "--no-textconv",
                &base,
                &commit,
                "--",
            ],
        )
        .await?;
        Ok(
            json!({"binding":b,"commit":commit,"remote":state.remote,"commits":commits,"diff":diff,"shared":self.sharing(team,&m.name)}),
        )
    }
    pub async fn push_preview(&self, team: &TeamId, block: &str) -> Result<Value> {
        let m = self.mount(team, block)?;
        let b = m.binding.as_ref().ok_or_else(binding_changed)?;
        let _guard = self.source_guard(b).await;
        let mut details = self.push_details(team, &m, b).await?;
        // 提示不参与确认凭据。确认时核对相同的提交和远端引用，无需重新扫描历史。
        let commit = details["commit"].as_str().ok_or_else(stale)?;
        let range = details["remote"]
            .as_str()
            .map_or_else(|| commit.to_owned(), |base| format!("{base}..{commit}"));
        let sensitive = git::sensitive_history(&m.path, &range).await.ok();
        details["preview_token"] = json!(self.token(team, "push", json!([block, details]))?);
        details["sensitive"] = json!(sensitive);
        Ok(details)
    }
    pub async fn push(&self, team: &TeamId, block: &str, token: &str) -> Result<Value> {
        let preview = self.preview(team, "push", token)?;
        let m = self.mount(team, block)?;
        let b = m.binding.as_ref().ok_or_else(binding_changed)?;
        let _guard = self.source_guard(b).await;
        let details = self.push_details(team, &m, b).await?;
        if preview != json!([block, details]) {
            return Err(stale());
        }
        let commit = details["commit"].as_str().ok_or_else(stale)?;
        let reference = format!("refs/heads/{}", b.branch);
        let spec = format!("{commit}:{reference}");
        let mut state = b.state(&self.dirs)?;
        let result = tokio::time::timeout(
            Duration::from_secs(45),
            git::run(
                &m.path,
                &[
                    "push",
                    "--no-force",
                    "--no-follow-tags",
                    "--recurse-submodules=no",
                    "--",
                    &b.url,
                    &spec,
                ],
            ),
        )
        .await;
        let actual = b.remote_head(&m.path).await;
        let confirmed = actual.as_ref().ok().and_then(|o| o.as_deref()) == Some(commit);
        state.local = Some(commit.into());
        if confirmed {
            state.remote = Some(commit.into());
            state.error = None;
            state.synced = Some(drafts::now());
            state.sync_state = "up_to_date".into();
            state.failed.clear();
        } else {
            let msg = if matches!(result,Ok(Ok(ref out)) if out.success) {
                "远端结果未核实"
            } else {
                "推送失败，请先获取远端核对"
            };
            state.error = Some(msg.into());
            state.failed = details["commits"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str()?.split_whitespace().next().map(String::from))
                .collect();
            state.sync_state = "unavailable".into();
        }
        b.save(&self.dirs, &state)?;
        Ok(
            json!({"commit":commit,"remote":state.remote,"push_state":if confirmed{"pushed"}else{"failed"},"error":state.error}),
        )
    }

    async fn merge_plan(
        &self,
        team: &TeamId,
        m: &Mount,
        local: &str,
        remote: &str,
        resolutions: &[Resolution],
        confirm_remote: bool,
    ) -> Result<(Publication, Value)> {
        self.ensure_private(team)?;
        self.verify_mount(team, m)?;
        self.verify_upstream(m)?;
        let b = m.binding.as_ref().ok_or_else(binding_changed)?;
        let state = b.state(&self.dirs)?;
        if !m.writable()
            || b.verify(&self.dirs).await? != local
            || state.remote.as_deref() != Some(remote)
            || state.sync_state != "diverged"
            || !git::is_clean(&m.path).await?
            || self.unsettled()?.iter().any(|p| p.starts_with(&m.path))
            || confirm_remote && b.remote_head(&m.path).await?.as_deref() != Some(remote)
        {
            return Err(stale());
        }
        let bases = git::run_ok(&m.path, &["merge-base", "--all", local, remote])
            .await
            .map_err(|_| complex())?;
        let base = bases.trim();
        if base.is_empty() || base.contains('\n') || base == local || base == remote {
            return Err(complex());
        }
        let base_files = tree(&m.path, base).await?;
        let local_files = tree(&m.path, local).await?;
        let remote_files = tree(&m.path, remote).await?;
        let mut changes = vec![];
        let mut conflicts = vec![];
        let mut resolved = BTreeMap::new();
        for r in resolutions {
            if resolved.insert(r.path.as_str(), &r.content).is_some()
                || r.content.len() > MAX_ENTRY
                || drafts::has_markers(&r.content)
            {
                return Err(Error::InvalidParams(
                    "请核对冲突路径、正文及未处理标记".into(),
                ));
            }
        }
        let mut keys = std::collections::BTreeSet::new();
        keys.extend(base_files.keys());
        keys.extend(remote_files.keys());
        let check = SharedCheck::new(&self.dirs)?;
        for path in keys {
            let original = base_files.get(path);
            let left = local_files.get(path);
            let right = remote_files.get(path);
            if right == original || left == right {
                continue;
            }
            if !path.ends_with(".md")
                || m.path_for(path, false).is_err()
                || right.is_none()
                || left.is_none() && original.is_some()
            {
                return Err(complex());
            }
            let before = blob(&m.path, left).await?;
            let theirs = blob(&m.path, right).await?.ok_or_else(complex)?;
            let after = if original == left {
                theirs
            } else {
                let ours = before.as_deref().ok_or_else(complex)?;
                let common = blob(&m.path, original).await?.unwrap_or_default();
                let (merged, ranges) =
                    drafts::merge_text(&self.dirs.private_memory(team), &common, ours, &theirs)
                        .await?;
                if ranges.is_empty() {
                    merged
                } else if let Some(text) = resolved.remove(path.as_str()) {
                    text.clone()
                } else {
                    conflicts.push(json!({"path":path,"base":common,"local":ours,"remote":theirs,"merged":merged,"ranges":ranges}));
                    continue;
                }
            };
            check.check(path)?;
            check.check(&after)?;
            if after.len() > MAX_ENTRY || drafts::has_markers(&after) {
                return Err(complex());
            }
            if before.as_ref() != Some(&after) {
                changes.push(Change {
                    path: path.clone(),
                    before,
                    after: Some(after),
                });
            }
        }
        if !resolved.is_empty() {
            return Err(Error::InvalidParams("解决内容仅可指向已列出的冲突".into()));
        }
        let diff = review_diff(&self.dirs.private_memory(team), &changes).await?;
        let plan = Publication {
            team: team.clone(),
            block: m.name.clone(),
            binding: m.binding.clone(),
            branch: b.branch.clone(),
            shared: self.sharing(team, &m.name),
            parents: vec![local.into(), remote.into()],
            remote: Some(remote.into()),
            changes,
            drafts: vec![],
            originals: vec![],
            direct: Default::default(),
            message: MERGE.into(),
        };
        let value = json!({"base":base,"local":local,"remote":remote,"conflicts":conflicts,"diff":diff,"publication":plan.public()});
        Ok((plan, value))
    }

    /// 只从已经获取并核对过的两端版本提取用户指定的冲突段，不访问远端，也不签发合并凭据。
    pub(crate) async fn conflict_fragment(
        &self,
        team: &TeamId,
        block: &str,
        local: &str,
        remote: &str,
        path: &str,
        index: usize,
    ) -> Result<Value> {
        let m = self.mount(team, block)?;
        let _guard = self.mount_guard(&m).await;
        let (_, preview) = self.merge_plan(team, &m, local, remote, &[], false).await?;
        let file = preview["conflicts"]
            .as_array()
            .and_then(|files| files.iter().find(|f| f["path"] == path))
            .ok_or_else(Error::unavailable)?;
        let range = file["ranges"].get(index).ok_or_else(Error::unavailable)?;
        let first = range["start"].as_u64().ok_or_else(Error::unavailable)? as usize;
        let last = range["end"].as_u64().ok_or_else(Error::unavailable)? as usize;
        let excerpt = file["merged"]
            .as_str()
            .ok_or_else(Error::unavailable)?
            .split_inclusive('\n')
            .skip(first - 1)
            .take(last - first + 1)
            .collect::<String>();
        Ok(
            json!({"base":preview["base"],"range":range,"conflict":excerpt,
            "labels":{"当前版本":"本地","共同基线":"共同基线","候选版本":"远端"}}),
        )
    }

    pub async fn merge_preview(
        &self,
        team: &TeamId,
        block: &str,
        local: &str,
        remote: &str,
        resolutions: &[Resolution],
    ) -> Result<Value> {
        let m = self.mount(team, block)?;
        let _guard = self.mount_guard(&m).await;
        let (_, mut result) = self
            .merge_plan(team, &m, local, remote, resolutions, true)
            .await?;
        if result["conflicts"] == json!([]) {
            let token = self.token(
                team,
                "merge",
                json!({"block":block,"resolutions":resolutions,"preview":result}),
            )?;
            result["preview_token"] = json!(token);
        }
        Ok(result)
    }

    pub async fn merge(&self, team: &TeamId, block: &str, token: &str) -> Result<Value> {
        let input = self.preview(team, "merge", token)?;
        if input["block"] != block {
            return Err(stale());
        }
        let m = self.mount(team, block)?;
        let _guard = self.mount_guard(&m).await;
        let previous = &input["preview"];
        let local = previous["local"].as_str().ok_or_else(stale)?;
        let remote = previous["remote"].as_str().ok_or_else(stale)?;
        let resolutions: Vec<Resolution> = serde_json::from_value(input["resolutions"].clone())?;
        let (plan, preview) = self
            .merge_plan(team, &m, local, remote, &resolutions, true)
            .await?;
        if &preview != previous || preview["conflicts"] != json!([]) {
            return Err(stale());
        }
        let commit = self.write_publication(&m, &plan, token).await?;
        Ok(json!({"commit":commit,"push_state":"pending"}))
    }
}

fn complex() -> Error {
    Error::InvalidState("复杂冲突或缺少共同祖先，请在独立克隆中保留两端历史合并，再获取远端".into())
}
async fn tree(repo: &Path, sha: &str) -> Result<BTreeMap<String, String>> {
    let listing = git::read_utf8(repo, &["ls-tree", "--full-tree", "-r", "-z", sha])
        .await
        .map_err(|_| complex())?;
    listing
        .split_terminator('\0')
        .map(|line| {
            let (spec, path) = line.split_once('\t').ok_or_else(complex)?;
            Ok((path.into(), spec.into()))
        })
        .collect()
}
async fn blob(repo: &Path, spec: Option<&String>) -> Result<Option<String>> {
    let Some(spec) = spec else { return Ok(None) };
    let hash = spec.strip_prefix("100644 blob ").ok_or_else(complex)?;
    let size = git::run_ok(repo, &["cat-file", "-s", hash])
        .await?
        .trim()
        .parse::<usize>()
        .map_err(|_| complex())?;
    if size > MAX_ENTRY {
        return Err(complex());
    }
    let content = git::read_utf8(repo, &["cat-file", "blob", hash])
        .await
        .map_err(|_| complex())?;
    if content.contains('\0') {
        return Err(complex());
    }
    Ok(Some(content))
}

impl Memory {
    async fn initial_details(&self, team: &TeamId, name: &str) -> Result<Value> {
        let m = self.mount(team, name)?;
        let source = m.binding.as_ref().ok_or_else(binding_changed)?;
        self.verify_upstream(&m)?;
        let state = source.state(&self.dirs)?;
        if !m.writable()
            || state.synced.is_some()
            || m.path.try_exists()?
            || source.remote_head(&self.dirs.config).await?.is_some()
        {
            return Err(Error::InvalidState(
                "只能初始化从未同步且已确认不存在的可写分支".into(),
            ));
        }
        let content = initial_rules(name, &m.description);
        SharedCheck::new(&self.dirs)?.check(&content)?;
        let sensitive = crate::records::redact::sensitive(&content);
        Ok(
            json!({"binding":source,"shared":self.sharing(team,name),"content":content,"path":"MEMORY.md","message":INIT,"sensitive":sensitive,
            "author":"banzi <banzi@localhost>","committer":"banzi <banzi@localhost>","parents":[]}),
        )
    }
    pub async fn initialize_preview(&self, team: &TeamId, name: &str) -> Result<Value> {
        let mut details = self.initial_details(team, name).await?;
        details["preview_token"] = json!(self.token(team, "initialize", details.clone())?);
        Ok(details)
    }
    pub async fn initialize_branch(
        &self,
        team: &TeamId,
        name: &str,
        token: &str,
    ) -> Result<SyncState> {
        let expected = self.preview(team, "initialize", token)?;
        if expected != self.initial_details(team, name).await? {
            return Err(stale());
        }
        self.sync_block(team, name, true).await
    }
}
