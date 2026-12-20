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
}

impl Binding {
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
        match std::fs::read(self.state_path(dirs)) {
            Ok(v) => Ok(serde_json::from_slice(&v)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(SyncState::default()),
            Err(e) => Err(e.into()),
        }
    }
    fn save(&self, dirs: &Dirs, state: &SyncState) -> Result<()> {
        atomic_write(&self.state_path(dirs), &serde_json::to_vec(state)?)
    }
    pub(super) async fn verify(&self, dirs: &Dirs) -> Result<String> {
        let root = self.root(dirs);
        if !root.join(".git").is_file()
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
        let out = git::run(repo, &["ls-remote", "--refs", "--", &self.url, &reference]).await?;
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
    async fn sync(
        &self,
        dirs: &Dirs,
        block: &Mount,
        previous: &SyncState,
        initialize: bool,
    ) -> Result<SyncState> {
        let repo = self.cache(dirs).join("objects.git");
        let root = self.root(dirs);
        if !repo.join("HEAD").is_file() {
            std::fs::create_dir_all(&repo)?;
            git::run_ok(&repo, &["init", "--bare", "-b", "banzi-empty"]).await?;
        }
        git::run_ok(&repo, &["check-ref-format", "--branch", &self.branch]).await?;
        let remote = self.remote_head(&repo).await?;
        let local = root.join(".git").exists();
        if let Some(target) = &remote {
            let reference = format!("refs/heads/{}", self.branch);
            git::run_ok(&repo, &["fetch", "--no-tags", "--", &self.url, &reference]).await?;
            if head_ref(&repo, "FETCH_HEAD").await? != *target {
                return Err(Error::InvalidState(
                    "获取期间远端发生变化，请重新核对".into(),
                ));
            }
            if !local {
                if previous.synced.is_some() {
                    return Err(Error::InvalidState("本地工作树丢失，请核对原分支".into()));
                }
                git::run_ok(
                    &repo,
                    &[
                        "worktree",
                        "add",
                        "--no-track",
                        "-b",
                        &self.branch,
                        &root.to_string_lossy(),
                        target,
                    ],
                )
                .await?;
            } else {
                let current = self.verify(dirs).await?;
                if &current != target && previous.remote.as_ref() != Some(target) {
                    if previous.remote.as_ref() != Some(&current)
                        || !git::is_clean(&root).await?
                        || !git::run(&root, &["merge-base", "--is-ancestor", &current, target])
                            .await?
                            .success
                    {
                        return Err(Error::InvalidState(
                            "远端与本地分支发生冲突，已保留本地提交和草稿".into(),
                        ));
                    }
                    git::run_ok(&root, &["merge", "--ff-only", target]).await?;
                }
            }
        } else {
            if previous.remote.is_some() {
                return Err(Error::InvalidState(
                    "已同步的远端分支被删除，暂停写入".into(),
                ));
            }
            if !block.writable() {
                return Err(Error::Denied("只读分支不存在".into()));
            }
            if !local {
                if !initialize || previous.synced.is_some() {
                    return Err(Error::InvalidState("分支不存在，请在登记时初始化".into()));
                }
                git::run_ok(
                    &repo,
                    &[
                        "worktree",
                        "add",
                        "--orphan",
                        "-b",
                        &self.branch,
                        &root.to_string_lossy(),
                    ],
                )
                .await?;
            }
            // 重启时只补齐尚无提交的本地初始化，不能复制其他分支的内容。
            if !git::run(&root, &["rev-parse", "--verify", "HEAD"])
                .await?
                .success
            {
                if !initialize
                    || previous.synced.is_some()
                    || git::run_ok(&root, &["symbolic-ref", "--short", "HEAD"])
                        .await?
                        .trim()
                        != self.branch
                {
                    return Err(Error::InvalidState("记忆分支初始化未完成".into()));
                }
                let text = format!("# {}\n\n{}\n", block.name, block.description);
                let path = root.join("MEMORY.md");
                if !path.try_exists()? {
                    atomic_write(&path, text.as_bytes())?
                }
                if path.is_symlink() || std::fs::read_to_string(path)? != text {
                    return Err(Error::InvalidState("本地块说明发生变化".into()));
                }
                git::run_ok(&root, &["add", "--", "MEMORY.md"]).await?;
                git::run_ok(
                    &root,
                    &[
                        "-c",
                        "user.name=banzi",
                        "-c",
                        "user.email=banzi@localhost",
                        "commit",
                        "--only",
                        "-m",
                        "Initialize memory block",
                        "--",
                        "MEMORY.md",
                    ],
                )
                .await?;
            }
        }
        self.verify(dirs).await?;
        Ok(SyncState {
            remote,
            synced: Some(chrono::Utc::now().to_rfc3339()),
            error: None,
        })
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

impl Memory {
    pub(crate) async fn branches(&self, url: &str) -> Result<Vec<String>> {
        let probe = crate::config::MemoryBlock {
            source: Some("git".into()),
            url: Some(url.into()),
            branch: Some("probe".into()),
            ..Default::default()
        };
        probe.validate("分支查询")?;
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            git::run(&self.dirs.config, &["ls-remote", "--heads", "--", url]),
        )
        .await
        .map_err(|_| Error::InvalidState("查询分支超时".into()))??;
        if !output.success {
            return Err(Error::InvalidState(
                "无法获取分支，请检查地址和宿主 Git 凭据".into(),
            ));
        }
        Ok(output
            .stdout
            .lines()
            .filter_map(|line| {
                line.split_once("\trefs/heads/")
                    .map(|(_, branch)| branch.to_owned())
            })
            .collect())
    }

    pub async fn sync_block(
        &self,
        team: &TeamId,
        name: &str,
        initialize: bool,
    ) -> Result<SyncState> {
        let block = self.mount(team, name)?;
        self.sync_mount(block, initialize, false).await
    }

    pub(crate) async fn initialize_source(&self, name: &str) -> Result<Option<SyncState>> {
        let config = self
            .config
            .as_ref()
            .ok_or_else(|| Error::Config("记忆配置未加载".into()))?
            .current();
        let policy = config
            .global
            .memory
            .blocks
            .get(name)
            .filter(|b| b.is_git())
            .ok_or_else(|| Error::Config("未登记 Git 记忆块".into()))?;
        let source = Binding {
            url: policy.url.clone().unwrap_or_default(),
            branch: policy.branch.clone().unwrap_or_default(),
        };
        if source.state_path(&self.dirs).exists() {
            return Ok(None);
        }
        let block = Mount {
            allow_write: policy.writable(),
            branch: policy.branch.clone(),
            name: name.into(),
            layer: None,
            path: source.root(&self.dirs),
            binding: Some(source),
            index: false,
            description: policy.description.clone(),
        };
        self.sync_mount(block, true, true).await.map(Some)
    }

    async fn sync_mount(&self, block: Mount, initialize: bool, first: bool) -> Result<SyncState> {
        let source = block
            .binding
            .as_ref()
            .ok_or_else(|| Error::InvalidParams("仅独立 Git 记忆块支持同步".into()))?;
        let _source_guard = self.source_guard(source).await;
        // 同一裸仓库的不同分支共享 FETCH_HEAD，fetch 和读取必须按仓库串行。
        let _repo_guard = self.repo_guard(source).await;
        std::fs::create_dir_all(source.cache(&self.dirs))?;
        let mut state = source.state(&self.dirs)?;
        if first && source.state_path(&self.dirs).exists() {
            return Ok(state);
        }
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(45),
            source.sync(&self.dirs, &block, &state, initialize),
        )
        .await
        .unwrap_or_else(|_| Err(Error::InvalidState("远端同步超时，请核对本地分支".into())));
        match result {
            Ok(s) => {
                source.save(&self.dirs, &s)?;
                Ok(s)
            }
            Err(e) => {
                state.error = Some(e.to_string());
                source.save(&self.dirs, &state)?;
                Err(e)
            }
        }
    }

    pub async fn push_block(
        &self,
        team: &TeamId,
        name: &str,
        expected: &str,
        expected_binding: &Binding,
        expected_remote: Option<&str>,
    ) -> Result<()> {
        let block = self.mount(team, name)?;
        let source = block
            .binding
            .as_ref()
            .filter(|s| *s == expected_binding)
            .ok_or_else(|| Error::InvalidState("记忆来源已变化".into()))?;
        let _source_guard = self.source_guard(source).await;
        self.push_block_locked(&block, source, expected, expected_remote)
            .await
    }

    async fn push_block_locked(
        &self,
        block: &Mount,
        source: &Binding,
        expected: &str,
        expected_remote: Option<&str>,
    ) -> Result<()> {
        let mut state = source.state(&self.dirs)?;
        if !block.writable()
            || state.error.is_some()
            || state.synced.is_none()
            || state.remote.as_deref() != expected_remote
            || source.verify(&self.dirs).await? != expected
            || self.unsettled()?.iter().any(|p| p.starts_with(&block.path))
        {
            return Err(Error::InvalidState(
                "分支未就绪或待推送提交已变化，请刷新核对".into(),
            ));
        }
        if let Some(remote) = expected_remote
            && !git::run(
                &block.path,
                &["merge-base", "--is-ancestor", remote, expected],
            )
            .await?
            .success
        {
            return Err(Error::InvalidState("远端历史与本地不一致，禁止覆盖".into()));
        }
        let reference = format!("refs/heads/{}", source.branch);
        let lease = format!(
            "--force-with-lease={reference}:{}",
            expected_remote.unwrap_or("")
        );
        let spec = format!("{expected}:{reference}");
        let push = tokio::time::timeout(
            std::time::Duration::from_secs(45),
            git::run(
                &block.path,
                &["push", "--no-follow-tags", &lease, "--", &source.url, &spec],
            ),
        )
        .await;
        if !matches!(push,Ok(Ok(ref out)) if out.success) {
            state.error = Some("推送未确认，请同步核对远端引用，本地提交已保留".into());
            source.save(&self.dirs, &state)?;
            return Err(Error::InvalidState(state.error.unwrap_or_default()));
        }
        state.remote = Some(expected.into());
        state.synced = Some(chrono::Utc::now().to_rfc3339());
        source.save(&self.dirs, &state)
    }

    pub(crate) async fn push_proposal(&self, proposal: &Proposal) -> Result<bool> {
        let Some(team) = proposal.team.as_ref() else {
            return Ok(false);
        };
        let Some(target) = proposal.target.as_ref() else {
            return Ok(false);
        };
        let Some(source) = target.binding.as_ref() else {
            return Ok(false);
        };
        let block = self.mount(team, &target.block)?;
        let _source_guard = self.source_guard(source).await;
        let commit = source.verify(&self.dirs).await?;
        let state = source.state(&self.dirs)?;
        let Some(base) = target.commit.as_deref() else {
            return Ok(false);
        };
        let pending_since_review = git::run_ok(
            &block.path,
            &["rev-list", "--count", &format!("{base}..{commit}")],
        )
        .await?
        .trim()
        .parse::<u32>()
        .unwrap_or(0);
        let review_base_is_current =
            state.remote.as_deref() == Some(base) || state.remote.is_none();
        if !review_base_is_current || pending_since_review != 1 {
            return Ok(false);
        }
        self.push_block_locked(&block, source, &commit, state.remote.as_deref())
            .await?;
        Ok(true)
    }
}
