//! 记忆块的可见范围、可读版本与固定写入目标。
use super::*;
use crate::ids::MemberId;
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Target {
    pub block: String,
    pub binding: Option<Binding>,
    pub commit: Option<String>,
    pub scope: String,
    pub shared: Vec<TeamId>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
pub struct Destination {
    #[serde(skip)]
    pub expected_binding: Option<Binding>,
    #[serde(skip)]
    pub expected_shared: Option<Vec<TeamId>>,
    #[serde(skip)]
    pub preserve_body: bool,
    #[serde(skip)]
    pub archived: bool,
    #[serde(skip)]
    pub fields: Option<Value>,
    #[serde(skip)]
    pub messages: Option<Value>,
    pub block: Option<String>,
    pub key: Option<String>,
    pub scope: Option<String>,
    pub version: Option<String>,
    #[serde(default)]
    pub create: bool,
}

pub(super) fn entry_path(key: &str) -> String {
    if key.ends_with(".md") {
        key.into()
    } else {
        format!("{key}.md")
    }
}
impl Mount {
    // 同名同文的两个分支也不能共用修订凭据。
    pub(super) fn entry_version(&self, path: &str, text: &str) -> Result<String> {
        Ok(git_source::digest(serde_json::to_vec(&(
            &self.name,
            &self.binding,
            path,
            text,
        ))?))
    }
    pub(super) fn writable(&self) -> bool {
        self.layer.is_some() || self.allow_write
    }
    pub(super) async fn version(&self, dirs: &Dirs) -> Result<Option<String>> {
        if let Some(b) = &self.binding {
            let head = b.verify(dirs).await?;
            if !git::is_clean(&self.path).await? {
                return Err(Error::InvalidState(format!(
                    "{} 工作树存在未提交修改，须先核对",
                    self.name
                )));
            }
            return Ok(Some(head));
        }
        if self.layer.is_some() && self.path.is_dir() {
            return Ok(git_source::head(&self.path).await.ok());
        }
        Ok(None)
    }
}

impl Memory {
    pub(super) fn mount(&self, team: &TeamId, name: &str) -> Result<Mount> {
        self.mounts(team)?
            .into_iter()
            .find(|m| m.name == name)
            .ok_or_else(|| Error::Denied(format!("未挂载记忆块 {name} 或当前成员、任务不可访问")))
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
        let mut names = group.mounted_memory();
        if let Some(id) = member {
            let selected = if id.as_str() == MemberId::SUPERAGENT {
                &group.superagent.memory_blocks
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
            let raw: Option<String> = self.task_store()?.conn().query_row(
                "SELECT memory FROM tasks WHERE id=? AND team=?",
                rusqlite::params![crate::ids::parse_seq(task.as_str(), "t_")?, team.as_str()],
                |r| r.get(0),
            )?;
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
        let _guard = self.writes.lock().await;
        let mut values = Vec::new();
        for m in self.mounts(team)? {
            if only.is_some_and(|b| b != m.name) {
                continue;
            }
            let _source_guard = if let Some(source) = m.binding.as_ref() {
                Some(self.source_guard(source).await)
            } else {
                None
            };
            let mut error = None;
            let commit = m.version(&self.dirs).await.unwrap_or_else(|e| {
                error = Some(e.to_string());
                None
            });
            let backend = if m.binding.is_some() || m.layer.is_some() {
                "git"
            } else if m.name.starts_with("tasks:") {
                "sqlite"
            } else {
                "directory"
            };
            let mut value = json!({"block":m.name,"backend":backend,"description":m.description,"branch":m.branch,"commit":commit,"writable":m.writable(),"layer":m.layer});
            if let Some(source) = &m.binding {
                let state = source.state(&self.dirs)?;
                if let Some(issue) = &state.error {
                    error = Some(issue.clone())
                }
                if user {
                    value["binding"] = json!(source);
                    if commit.is_some() {
                        value["pending"] = json!(source.pending(&self.dirs, &state).await?)
                    }
                }
                value["sync"] = json!(state);
            } else if backend == "directory" && !m.path.is_dir() {
                error = Some("资料目录不可用".to_string())
            }
            if error.is_some() {
                value["writable"] = json!(false);
                value["error"] = json!(error)
            }
            if user {
                value["shared"] = json!(self.sharing(team, &m.name));
                if let Some(handle) = &self.config
                    && let Some(block) = handle.current().global.memory.blocks.get(&m.name)
                {
                    value["authority"] = json!(block.authority);
                    value["curator"] = json!(block.curator);
                    value["review_hours"] = json!(block.review_hours);
                    value["sync_fields"] = json!(block.sync_fields);
                }
            }
            if only.is_some() && value["error"].is_null() {
                let rules = if backend != "sqlite" && m.path.join("MEMORY.md").try_exists()? {
                    self.read_published(team, &m.name, "MEMORY.md")?
                } else {
                    None
                };
                value["rules"] = json!(rules.unwrap_or_else(|| if m.description.is_empty() {
                    "使用块内 Markdown 相对路径查阅，修订时保留证据与来源。".into()
                } else {
                    m.description.clone()
                }));
            }
            values.push(value)
        }
        if only.is_some() && values.is_empty() {
            return Err(Error::Denied("当前范围不可用的记忆块".into()));
        }
        Ok(values)
    }
    pub async fn document(&self, team: &TeamId, block: &str, key: &str) -> Result<Value> {
        let _guard = self.writes.lock().await;
        let m = self.mount(team, block)?;
        let _source_guard = if let Some(source) = m.binding.as_ref() {
            Some(self.source_guard(source).await)
        } else {
            None
        };
        let commit = m.version(&self.dirs).await?;
        let path = entry_path(key);
        let text = self
            .read_published(team, block, &path)?
            .ok_or_else(|| Error::InvalidState("条目等待核对".into()))?;
        let (yaml, body) = markdown_parts(&text);
        let meta = yaml.and_then(|y| serde_yaml_ng::from_str::<Value>(y).ok());
        let writable = m.writable()
            && check_target(&m.path, &path, false).is_ok()
            && m.binding
                .as_ref()
                .map(|b| b.state(&self.dirs))
                .transpose()?
                .is_none_or(|s| s.error.is_none());
        let mut history = vec![];
        if let Some(sha) = &commit
            && check_target(&m.path, &path, false).is_ok()
        {
            let log = git::run_ok(
                &m.path,
                &[
                    "--literal-pathspecs",
                    "log",
                    "-30",
                    "--format=%H %cI %s",
                    sha,
                    "--",
                    &path,
                ],
            )
            .await?;
            history = log.lines().map(String::from).collect();
        }
        Ok(
            json!({"block":block,"path":path,"key":path,"title":memory_title(&text),"content":body.trim(),"metadata":meta,"commit":commit,"version":m.entry_version(&path,&text)?,"history":history,"branch":m.branch,"shared":self.sharing(team,block),"writable":writable}),
        )
    }
    pub(super) fn proposal_root(&self, p: &Proposal) -> Result<PathBuf> {
        if let Some(b) = p.target.as_ref().and_then(|t| t.binding.as_ref()) {
            return Ok(b.root(&self.dirs));
        }
        self.root(p.layer, p.team.as_ref())
    }
    pub(super) async fn check_binding(&self, p: &Proposal) -> Result<()> {
        let Some(team) = p.team.as_ref() else {
            return Ok(());
        };
        let layer = match p.layer {
            Layer::Global => "global".to_string(),
            Layer::Team => format!("team:{team}"),
        };
        let block = p.target.as_ref().map_or(layer.as_str(), |t| &t.block);
        let m = self.mount(team, block)?;
        if !m.writable()
            || m.binding.as_ref() != p.target.as_ref().and_then(|t| t.binding.as_ref())
            || m.path != self.proposal_root(p)?
        {
            return Err(Error::Denied("记忆来源或写入授权已变化，保留原草稿".into()));
        }
        if let Some(target) = &p.target {
            if self.sharing(team, block) != target.shared {
                return Err(Error::InvalidState("共享范围已变化，请核对草稿".into()));
            }
            if let Some(source) = &target.binding {
                let state = source.state(&self.dirs)?;
                if state.error.is_some() || state.synced.is_none() {
                    return Err(Error::InvalidState("记忆来源未同步，请核对原分支".into()));
                }
                let head = m.version(&self.dirs).await?;
                if let Some(base) = &target.commit
                    && !git::run(
                        &m.path,
                        &[
                            "merge-base",
                            "--is-ancestor",
                            base,
                            head.as_deref().unwrap_or(""),
                        ],
                    )
                    .await?
                    .success
                {
                    return Err(Error::InvalidState("原分支历史已变化，保留草稿".into()));
                }
            }
        }
        Ok(())
    }
}

impl Memory {
    pub async fn history_content(
        &self,
        team: &TeamId,
        block: &str,
        key: &str,
        sha: &str,
    ) -> Result<Value> {
        let _guard = self.writes.lock().await;
        let m = self.mount(team, block)?;
        let _source_guard = if let Some(source) = m.binding.as_ref() {
            Some(self.source_guard(source).await)
        } else {
            None
        };
        let path = entry_path(key);
        check_target(&m.path, &path, false)?;
        let current = m
            .version(&self.dirs)
            .await?
            .ok_or_else(|| Error::InvalidParams("该来源无 Git 历史".into()))?;
        if !matches!(sha.len(), 40 | 64)
            || !sha.bytes().all(|c| c.is_ascii_hexdigit())
            || !git::run(&m.path, &["merge-base", "--is-ancestor", sha, &current])
                .await?
                .success
        {
            return Err(Error::Denied("该版本不在所选分支历史内".into()));
        }
        let spec = format!("{sha}:./{path}");
        if git::run_ok(&m.path, &["cat-file", "-s", &spec])
            .await?
            .trim()
            .parse::<usize>()
            .unwrap_or(usize::MAX)
            > 256 * 1024
        {
            return Err(Error::LimitExceeded("历史版本超过 256 KiB".into()));
        }
        Ok(json!({"commit":sha,"content":git::run_ok(&m.path,&["show",&spec]).await?}))
    }
    pub fn file_version(path: &Path) -> Result<String> {
        Ok(git_source::digest(std::fs::read(path)?))
    }
}

impl Memory {
    pub(crate) fn restrict(mut self, team: &TeamId, name: &str) -> Result<Self> {
        if !self.mount(team, name)?.writable() {
            return Err(Error::Denied("只能向可写记忆块提议".into()));
        }
        self.scope = Some(vec![name.into()]);
        self.references.retain(|r| r.block == name);
        Ok(self)
    }
    pub(crate) fn with_refs(
        mut self,
        team: &TeamId,
        refs: &[crate::config::MemoryRef],
    ) -> Result<Self> {
        if refs.len() > 5 {
            return Err(Error::LimitExceeded("卡片最多引用 5 条记忆".into()));
        }
        for r in refs {
            self.mount(team, &r.block)?;
            if r.key.trim().is_empty() || r.key.len() > 512 || r.key.chars().any(char::is_control) {
                return Err(Error::InvalidParams("无效的记忆引用".into()));
            }
        }
        self.references.splice(0..0, refs.iter().cloned());
        Ok(self)
    }
    pub(crate) async fn agent_entry(&self, team: &TeamId, block: &str, key: &str) -> Result<Value> {
        let _guard = self.writes.lock().await;
        let m = self.mount(team, block)?;
        let _source_guard = if let Some(source) = m.binding.as_ref() {
            Some(self.source_guard(source).await)
        } else {
            None
        };
        let commit = m.version(&self.dirs).await?;
        let text = self
            .read_published(team, block, &entry_path(key))?
            .ok_or_else(|| Error::InvalidState("条目待核对".into()))?;
        Ok(
            json!({"block":block,"key":key,"version":m.entry_version(&entry_path(key),&text)?,"commit":commit,"content":text}),
        )
    }
    pub(crate) async fn agent_entries(&self, team: &TeamId, items: &[ReadItem]) -> Result<Value> {
        if !(1..=5).contains(&items.len()) {
            return Err(Error::InvalidParams("一次读取 1 至 5 条记忆".into()));
        }
        let mut rows = vec![];
        let mut size = 0;
        for item in items {
            let entry = self.agent_entry(team, &item.block, &item.path).await?;
            size += entry["content"].as_str().map_or(0, str::len);
            if size > 256 * 1024 {
                return Err(Error::LimitExceeded("读取总量超过 256 KiB".into()));
            }
            rows.push(entry);
        }
        Ok(Value::Array(rows))
    }
}
