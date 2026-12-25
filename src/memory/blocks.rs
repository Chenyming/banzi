//! 可见范围、来源绑定和逐文件边界。所有用户与 Agent 共用。
use super::*;
use rusqlite::OptionalExtension;

impl Mount {
    pub(super) fn entry_version(&self, key: &str, text: &str) -> Result<String> {
        // Git 绑定必须按结构体的 url、branch 顺序序列化，不能先转成排序后的 JSON 对象。
        let bytes = if self.directory() {
            serde_json::to_vec(&(&self.name, self.path.canonicalize()?, key, text))?
        } else {
            serde_json::to_vec(&(&self.name, &self.binding, key, text))?
        };
        Ok(git_source::digest(bytes))
    }
    pub(super) fn directory(&self) -> bool {
        self.layer.is_none() && self.binding.is_none() && !self.tasks()
    }
    pub(super) fn tasks(&self) -> bool {
        self.name.starts_with("tasks:")
    }
    pub(super) fn writable(&self) -> bool {
        self.layer.is_some() || self.allow_write
    }
    pub(super) fn identity(&self) -> Result<String> {
        self.entry_version("", "")
    }
    pub(super) async fn version(&self, dirs: &Dirs) -> Result<Option<String>> {
        if let Some(source) = &self.binding {
            return source.verify(dirs).await.map(Some);
        }
        if self.layer.is_some() && self.path.is_dir() {
            if self.layer == Some(Layer::Global)
                && (self.path.join(".git").is_symlink()
                    || !self.path.join(".git").is_dir()
                    || git::current_branch(&self.path).await? != "main")
            {
                return Err(binding_changed());
            }
            return match git_source::head(&self.path).await {
                Ok(sha) => Ok(Some(sha)),
                Err(e) => {
                    // 只有尚无提交的内置仓库可以使用空基线。
                    if self.layer == Some(Layer::Global)
                        && git::run_ok(&self.path, &["rev-list", "--max-count=1", "--all"])
                            .await?
                            .is_empty()
                    {
                        Ok(None)
                    } else {
                        Err(e)
                    }
                }
            };
        }
        Ok(None)
    }
    pub(super) fn path_for(&self, key: &str, create: bool) -> Result<PathBuf> {
        if self.tasks() || canonical_key(key)? != key || self.path.is_symlink() {
            return Err(Error::unavailable());
        }
        let mut at = self.path.clone();
        let mut parts = key.split('/').peekable();
        while let Some(name) = parts.next() {
            if !self.directory()
                && (matches!(name.to_ascii_lowercase().as_str(), "proposals" | "_inbox")
                    || self.layer == Some(Layer::Global)
                        && at == self.path
                        && name.eq_ignore_ascii_case("blocks"))
            {
                return Err(Error::unavailable());
            }
            at.push(name);
            match at.symlink_metadata() {
                Ok(m)
                    if parts.peek().is_some()
                        && m.is_dir()
                        && at.join(".git").symlink_metadata().is_err() => {}
                Ok(m) if parts.peek().is_none() && m.is_file() => (),
                Ok(_) => return Err(Error::unavailable()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if create && parts.peek().is_some() {
                        std::fs::create_dir(&at)?;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(at)
    }
    /// 目录源可以被外部更新。某个目录在遍历时被移走，只影响本次枚举的完整性。
    pub(super) fn paths(&self) -> (Vec<String>, bool) {
        let mut files = vec![];
        let mut incomplete = false;
        let mut dirs = vec![self.path.clone()];
        while let Some(dir) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(dir) else {
                incomplete = true;
                continue;
            };
            for entry in entries {
                let Ok(e) = entry else {
                    incomplete = true;
                    continue;
                };
                let Some(name) = e.file_name().to_str().map(String::from) else {
                    continue;
                };
                let path = e.path();
                let Ok(ty) = e.file_type() else {
                    incomplete = true;
                    continue;
                };
                if name.starts_with('.') || ty.is_symlink() || name.chars().any(char::is_control) {
                    continue;
                }
                if ty.is_dir() {
                    if path.join(".git").symlink_metadata().is_ok()
                        || !self.directory()
                            && (matches!(
                                name.to_ascii_lowercase().as_str(),
                                "_inbox" | "proposals"
                            ) || self.layer == Some(Layer::Global)
                                && path.parent() == Some(&self.path)
                                && name.eq_ignore_ascii_case("blocks"))
                    {
                        continue;
                    }
                    dirs.push(path);
                } else if ty.is_file()
                    && name.ends_with(".md")
                    && let Ok(rel) = path.strip_prefix(&self.path)
                {
                    files.push(rel.to_string_lossy().into_owned());
                }
            }
        }
        files.sort();
        (files, incomplete)
    }
}

impl Memory {
    pub(super) fn mount(&self, team: &TeamId, name: &str) -> Result<Mount> {
        self.mounts(team)?
            .into_iter()
            .find(|m| m.name == name)
            .ok_or_else(Error::unavailable)
    }
    pub(super) fn verify_mount(&self, team: &TeamId, m: &Mount) -> Result<()> {
        let current = self.mount(team, &m.name)?;
        if current.path != m.path
            || current.binding != m.binding
            || current.branch != m.branch
            || current.writable() != m.writable()
        {
            return Err(binding_changed());
        }
        if m.tasks() {
            return Ok(());
        }
        if m.layer == Some(Layer::Team) {
            self.check_team_memory(team)?;
        }
        if m.directory() {
            let policy = self.policy(&m.name).ok_or_else(Error::unavailable)?;
            policy.verify_source(&self.dirs, &m.name)?;
            if m.path.starts_with(&self.dirs.data) {
                access::owned_dir(&self.dirs, &m.path, false)?;
            }
        } else {
            access::owned_dir(&self.dirs, &m.path, false)?;
        }
        if !m.path.is_dir() || m.path.is_symlink() {
            return Err(Error::unavailable());
        }
        Ok(())
    }
    pub(super) fn policy(&self, block: &str) -> Option<crate::config::MemoryBlock> {
        self.config
            .as_ref()?
            .current()
            .global
            .memory
            .blocks
            .get(block)
            .cloned()
    }
    pub(crate) fn names(&self, team: &TeamId) -> Result<Vec<String>> {
        Ok(self.mounts(team)?.into_iter().map(|m| m.name).collect())
    }
    pub(crate) fn writable(&self, team: &TeamId, name: &str) -> bool {
        self.mount(team, name).is_ok_and(|m| m.writable())
    }
    pub(crate) fn narrow(&self, team: &TeamId, selection: &[String]) -> Result<Self> {
        let mut result = self.clone();
        result.scope = Some(
            self.names(team)?
                .into_iter()
                .filter(|n| selection.contains(n))
                .collect(),
        );
        Ok(result)
    }
    pub fn scoped(
        &self,
        team: &TeamId,
        member: Option<&MemberId>,
        task: Option<&TaskId>,
    ) -> Result<Self> {
        let mut memory = self.clone();
        let Some(config) = &self.config else {
            return Ok(memory);
        };
        let config = config.current();
        let group = config.team(team)?;
        let mut names = self.names(team)?;
        if let Some(id) = member {
            let selected = if id.as_str() == MemberId::SUPERAGENT {
                &group.superagent.memory_blocks
            } else if id.as_str() == MemberId::CURATOR {
                &group
                    .memory_curator
                    .as_ref()
                    .ok_or_else(Error::unavailable)?
                    .memory_blocks
            } else {
                &group
                    .member(id.as_str())
                    .ok_or_else(|| Error::Denied(format!("未知成员 {id}")))?
                    .memory_blocks
            };
            if let Some(list) = selected {
                names.retain(|b| list.contains(b))
            }
        }
        if let Some(task) = task {
            let raw: Option<String> = self
                .task_store()?
                .conn()
                .query_row(
                    "SELECT memory FROM tasks WHERE id=? AND team=?",
                    rusqlite::params![crate::ids::parse_seq(task.as_str(), "t_")?, team.as_str()],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(Error::unavailable)?;
            if let Some(raw) = raw {
                let selection: crate::config::MemorySelection = serde_json::from_str(&raw)?;
                if let Some(list) = selection.blocks {
                    names.retain(|b| list.contains(b))
                }
                memory.references = selection.refs;
            }
        }
        memory.scope = Some(names);
        Ok(memory)
    }
    pub(super) fn sharing(&self, team: &TeamId, name: &str) -> Vec<TeamId> {
        self.config
            .as_ref()
            .map(|config| {
                config
                    .current()
                    .teams
                    .iter()
                    .filter_map(|(id, t)| match t {
                        crate::config::TeamEntry::Ok(g)
                            if g.mounted_memory().iter().any(|b| b == name) =>
                        {
                            Some(id.clone())
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_else(|| vec![team.clone()])
    }

    pub async fn list_blocks(
        &self,
        team: &TeamId,
        only: Option<&str>,
        user: bool,
    ) -> Result<Vec<Value>> {
        let mut values = vec![];
        for m in self.mounts(team)? {
            if only.is_some_and(|name| name != m.name) {
                continue;
            }
            let _lock = self.mount_guard(&m).await;
            let mut error = None;
            let commit = match self.verify_mount(team, &m) {
                Ok(()) => m.version(&self.dirs).await,
                Err(e) => Err(e),
            }
            .unwrap_or_else(|_| {
                error = Some("资料暂不可用，请核对来源");
                None
            });
            let backend = if m.tasks() {
                "sqlite"
            } else if m.directory() {
                "directory"
            } else {
                "git"
            };
            let policy = self.policy(&m.name);
            let rules = if m.tasks() {
                Some(m.description.clone())
            } else if error.is_none() {
                self.read_published(team, &m, "MEMORY.md")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            } else {
                None
            };
            let mut value = json!({"block":m.name,"description":m.description,"backend":backend,
                "layer":m.layer,"branch":m.branch,"commit":commit,"readable":error.is_none(),"writable":m.writable() && error.is_none(),
                "propose":m.writable() && error.is_none(),"missing_rules":rules.is_none(),"error":error,
                "inject":if m.index{"index"}else{"search_only"}});
            if user {
                value["shared"] = json!(self.sharing(team, &m.name));
                value["authority"] = json!(policy.as_ref().and_then(|p| p.authority.as_ref()));
                value["binding"] = json!(m.binding);
                if m.directory() {
                    value["path"] = json!(m.path);
                }
                if let Some(b) = &m.binding {
                    value["pending"] = json!([]);
                    if let Ok(state) = b.state(&self.dirs) {
                        // 访问策略允许初始化时，本地工作树还不存在，因此 writable 此刻仍为 false。
                        let fresh = state.synced.is_none()
                            && state.remote.is_none()
                            && m.path.try_exists().is_ok_and(|present| !present);
                        value["can_initialize"] = json!(fresh && m.writable());
                        if fresh {
                            value["error"] = json!(if m.writable() {
                                "尚未获取本地副本。可获取远端更新，或为不存在的新分支预览初始化。"
                            } else {
                                "尚未获取本地副本，请获取远端更新。"
                            });
                        }
                        if commit.is_some() {
                            match b.pending(&self.dirs, &state).await {
                                Ok(pending) => value["pending"] = json!(pending),
                                Err(_) => {
                                    value["error"] = json!("无法核对待推送提交，请检查分支状态")
                                }
                            }
                        }
                        value["sync"] = json!(state);
                    } else {
                        value["error"] = json!("无法读取同步记录，请核对本地分支与缓存");
                    }
                }
            }
            if only.is_some() {
                let rules = rules.unwrap_or_else(|| {
                    format!("{} 说明待补充，按 Markdown 相对路径查阅。", m.description)
                });
                value["match_enabled"] = json!(false);
                if let Some(p) = &policy
                    && error.is_none()
                {
                    match reference::Matcher::compile(&rules, &m.identity()?) {
                        Ok(Some(matcher)) => {
                            value["match_version"] = json!(matcher.version);
                            value["match_enabled"] =
                                json!(p.match_version.as_ref() == Some(&matcher.version));
                        }
                        Ok(None) => {}
                        Err(e) => value["match_error"] = json!(e.to_string()),
                    }
                }
                value["rules"] = json!(rules);
            }
            values.push(value);
        }
        if only.is_some() && values.is_empty() {
            return Err(Error::unavailable());
        }
        Ok(values)
    }

    pub(super) fn read_published(&self, team: &TeamId, m: &Mount, key: &str) -> Result<String> {
        if m.tasks() {
            return self.read_task(team, key).map_err(|_| Error::unavailable());
        }
        let path = m.path_for(key, false)?;
        let size = path
            .symlink_metadata()
            .map_err(|_| Error::unavailable())?
            .len();
        if size > MAX_ENTRY as u64 {
            return Err(Error::EntryTooLarge);
        }
        self.published_text(&path, &self.unsettled()?)?
            .filter(|s| !empty_index(key, s))
            .ok_or_else(Error::unavailable)
    }
    pub async fn read_block(&self, team: &TeamId, block: &str, key: &str) -> Result<String> {
        let m = self.mount(team, block)?;
        let _lock = self.mount_guard(&m).await;
        self.verify_mount(team, &m)
            .map_err(|_| Error::unavailable())?;
        m.version(&self.dirs)
            .await
            .map_err(|_| Error::unavailable())?;
        self.read_published(team, &m, &canonical_key(key)?)
    }
    pub async fn read(&self, team: &TeamId, layer: Layer, key: &str) -> Result<String> {
        let name = if layer == Layer::Team {
            format!("team:{team}")
        } else {
            "global".into()
        };
        self.read_block(team, &name, key).await
    }
    pub async fn document(&self, team: &TeamId, block: &str, key: &str) -> Result<Value> {
        let m = self.mount(team, block)?;
        let key = canonical_key(key)?;
        let (mut doc, version) = {
            let _lock = self.mount_guard(&m).await;
            self.verify_mount(team, &m)
                .map_err(|_| Error::unavailable())?;
            let commit = m
                .version(&self.dirs)
                .await
                .map_err(|_| Error::unavailable())?;
            let text = self.read_published(team, &m, &key)?;
            let version = m.entry_version(&key, &text)?;
            let mut history = vec![];
            if let Some(sha) = &commit {
                history = git::run_ok(
                    &m.path,
                    &[
                        "--literal-pathspecs",
                        "log",
                        "-30",
                        "--format=%H %cI %s",
                        sha,
                        "--",
                        &key,
                    ],
                )
                .await?
                .lines()
                .map(String::from)
                .collect();
            }
            let (yaml, body) = markdown_parts(&text);
            let meta = yaml.and_then(|y| serde_yaml_ng::from_str::<Value>(y).ok());
            (
                json!({"block":block,"path":key,"key":key,"title":entry_title(meta.as_ref(),body),"content":text,"body":body,"metadata":meta,
             "entry_version":version,"banzi_archived":archived(&text),"commit":commit,"history":history,
             "branch":m.branch,"shared":self.sharing(team,block),"writable":m.writable()}),
                version,
            )
        };
        let entries = self.catalog(team).await?;
        if let Some(entry) = entries
            .iter()
            .find(|e| e.target.block == block && e.target.key == key && e.version == version)
        {
            doc["links"] = json!(entry.links);
            doc["backlinks"] = json!(entry.backlinks);
        }
        Ok(doc)
    }

    pub async fn history_content(
        &self,
        team: &TeamId,
        block: &str,
        key: &str,
        sha: &str,
    ) -> Result<Value> {
        let m = self.mount(team, block)?;
        let _lock = self.mount_guard(&m).await;
        self.verify_mount(team, &m)?;
        let path = canonical_key(key)?;
        if self.unsettled()?.contains(&m.path_for(&path, false)?) {
            return Err(Error::unavailable());
        }
        let current = m
            .version(&self.dirs)
            .await?
            .ok_or_else(Error::unavailable)?;
        if !matches!(sha.len(), 40 | 64)
            || !sha.bytes().all(|c| c.is_ascii_hexdigit())
            || !git::run(&m.path, &["merge-base", "--is-ancestor", sha, &current])
                .await?
                .success
        {
            return Err(Error::unavailable());
        }
        let ls = git::run_ok(
            &m.path,
            &["--literal-pathspecs", "ls-tree", sha, "--", &path],
        )
        .await?;
        if !ls.starts_with("100644 blob ") && !ls.starts_with("100755 blob ") {
            return Err(Error::unavailable());
        }
        let spec = format!("{sha}:./{path}");
        if git::run_ok(&m.path, &["cat-file", "-s", &spec])
            .await?
            .trim()
            .parse::<usize>()
            .unwrap_or(usize::MAX)
            > MAX_ENTRY
        {
            return Err(Error::EntryTooLarge);
        }
        let text = git::read_utf8(&m.path, &["cat-file", "blob", &spec]).await?;
        Ok(
            json!({"block":block,"key":path,"commit":sha,"entry_version":m.entry_version(&path,&text)?,"content":text,"banzi_archived":archived(&text)}),
        )
    }
    pub fn file_version(path: &Path) -> Result<String> {
        Ok(git_source::digest(std::fs::read(path)?))
    }

    pub(crate) fn with_refs(
        mut self,
        team: &TeamId,
        refs: &[crate::config::MemoryRef],
    ) -> Result<Self> {
        for r in refs {
            self.mount(team, &r.block)?;
            Reference::new(&r.block, &r.key)?;
        }
        self.references.splice(0..0, refs.iter().cloned());
        Ok(self)
    }
    pub async fn agent_entry(&self, team: &TeamId, block: &str, key: &str) -> Result<Value> {
        let m = self.mount(team, block)?;
        let _lock = self.mount_guard(&m).await;
        self.verify_mount(team, &m)
            .map_err(|_| Error::unavailable())?;
        let key = canonical_key(key)?;
        let commit = m
            .version(&self.dirs)
            .await
            .map_err(|_| Error::unavailable())?;
        let text = self.read_published(team, &m, &key)?;
        Ok(
            json!({"block":block,"key":key,"entry_version":m.entry_version(&key,&text)?,"commit":commit,"banzi_archived":archived(&text),"content":text}),
        )
    }
    pub(crate) async fn agent_entries(
        &self,
        team: &TeamId,
        items: &[ReadItem],
    ) -> Result<Vec<Value>> {
        if !(1..=5).contains(&items.len()) {
            return Err(Error::InvalidParams("一次读取 1 至 5 条记忆".into()));
        }
        let mut total = 0;
        let mut rows = vec![];
        for item in items {
            let row = self.agent_entry(team, &item.block, &item.key).await?;
            total += row["content"].as_str().map_or(0, str::len);
            if total > MAX_ENTRY {
                return Err(Error::LimitExceeded(
                    "读取总量超过 256 KiB，请分批读取".into(),
                ));
            }
            rows.push(row)
        }
        Ok(rows)
    }
}
pub(super) fn empty_index(key: &str, text: &str) -> bool {
    key == "_index.md"
        && (text.trim().is_empty()
            || text.trim() == INITIAL_INDEX.trim()
            || text.trim() == "# 记忆索引")
}
