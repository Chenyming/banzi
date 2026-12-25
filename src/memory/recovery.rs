//! 归档使用临时索引，先生成可逐字核对的提交，再登记其精确 ID。
//! 进程重启只查实已发生的移动和落盘结果，不重放提交、合并或推送。
use super::publication::{Change, Publication, read_optional};
use super::*;
use rusqlite::params;
use std::fs;

#[derive(Serialize, Deserialize)]
struct Intent {
    team: TeamId,
    block: String,
    commit: String,
    token: String,
    paths: Vec<PathBuf>,
    plan_hash: String,
    drafts: Vec<String>,
}

fn hex(id: &str) -> Result<()> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(stale());
    }
    Ok(())
}

pub(super) async fn commit_tree(
    root: &Path,
    tree: &str,
    parents: &[String],
    message: &str,
) -> Result<String> {
    let mut args = vec!["-c", "commit.gpgSign=false", "commit-tree", tree];
    for p in parents {
        args.extend(["-p", p])
    }
    args.extend(["-m", message]);
    let env = ["AUTHOR", "COMMITTER"]
        .into_iter()
        .flat_map(|k| {
            [
                (format!("GIT_{k}_NAME"), "banzi".into()),
                (format!("GIT_{k}_EMAIL"), "banzi@localhost".into()),
            ]
        })
        .collect::<Vec<_>>();
    Ok(git::run_env(root, &args, &env).await?.trim().to_string())
}

fn target(m: &Mount, c: &Change, create: bool) -> Result<PathBuf> {
    if c.path == ".gitignore" && m.layer == Some(Layer::Global) {
        let path = m.path.join(&c.path);
        if !path.is_symlink() {
            return Ok(path);
        }
    }
    m.path_for(&c.path, create)
}

async fn verify_base(m: &Mount, plan: &Publication) -> Result<()> {
    if m.binding.is_some() && !git::is_clean(&m.path).await? {
        return Err(Error::InvalidState("工作树或暂存区有改动，请先核对".into()));
    }
    // 另一位 Git 使用者正在写索引时，在移动分支之前退出。
    let lock = git::run_ok(
        &m.path,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "index.lock",
        ],
    )
    .await?;
    if Path::new(lock.trim_end()).symlink_metadata().is_ok() {
        return Err(busy());
    }
    let names: Vec<_> = plan.changes.iter().map(|c| c.path.as_str()).collect();
    for cached in [false, true] {
        let mut args = vec!["--literal-pathspecs", "diff", "--no-ext-diff", "--quiet"];
        if cached {
            args.push("--cached")
        }
        args.push("--");
        args.extend_from_slice(&names);
        if !git::run(&m.path, &args).await?.success {
            return Err(changed());
        }
    }
    for c in &plan.changes {
        let path = target(m, c, false)?;
        let actual = read_optional(&path)?;
        if actual != c.before
            && !(m.layer.is_some()
                && c.before.is_none()
                && matches!(c.path.as_str(), "MEMORY.md" | "_index.md" | ".gitignore")
                && actual == c.after)
        {
            return Err(changed());
        }
    }
    Ok(())
}
impl Memory {
    fn intentions(&self) -> Result<Vec<(i64, Intent)>> {
        let Some(store) = &self.store else {
            return Ok(vec![]);
        };
        let conn = store.conn();
        let mut stmt =
            conn.prepare("SELECT id,data FROM intents WHERE kind='memory_publish' ORDER BY id")?;
        stmt.query_map([], |r| Ok((r.get(0)?, r.get::<_, String>(1)?)))?
            .map(|r| {
                let (id, text) = r?;
                Ok((id, serde_json::from_str(&text)?))
            })
            .collect()
    }
    pub(super) fn unsettled(&self) -> Result<Vec<PathBuf>> {
        Ok(self
            .intentions()?
            .into_iter()
            .flat_map(|(_, i)| i.paths)
            .collect())
    }
    pub(super) fn ensure_not_publishing(&self, team: &TeamId, id: &str) -> Result<()> {
        if self
            .intentions()?
            .iter()
            .any(|(_, i)| &i.team == team && i.drafts.iter().any(|s| s == id))
        {
            return Err(Error::conflict("busy", "该稿有尚未核实的归档，请先核对"));
        }
        Ok(())
    }
    pub(super) fn published_text(&self, path: &Path, hidden: &[PathBuf]) -> Result<Option<String>> {
        if hidden.iter().any(|p| p == path) {
            return Ok(None);
        }
        let mut text = fs::read_to_string(path)?;
        if text.len() > MAX_ENTRY {
            return Err(Error::EntryTooLarge);
        }
        if path.file_name().is_some_and(|s| s == "_index.md")
            && let Some(base) = path.parent()
        {
            for p in hidden {
                if let Ok(rel) = p.strip_prefix(base) {
                    let rel = rel.to_string_lossy();
                    let link = format!("[[{}]]", rel.strip_suffix(".md").unwrap_or(&rel));
                    text = text
                        .split_inclusive('\n')
                        .filter(|l| !l.contains(&link))
                        .collect()
                }
            }
        }
        Ok(Some(text))
    }
    fn receipt_path(&self, team: &TeamId, token: &str) -> Result<PathBuf> {
        hex(token)?;
        Ok(self
            .dirs
            .memory_decisions(team)
            .join(format!("archive-{token}.json")))
    }
    pub(crate) fn archive_receipt(&self, team: &TeamId, token: &str) -> Result<Option<Value>> {
        let path = self.receipt_path(team, token)?;
        if !path.try_exists()? {
            return Ok(None);
        }
        if !path.symlink_metadata()?.is_file() {
            return Err(stale());
        }
        Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
    }
    pub(super) fn save_receipt(&self, team: &TeamId, token: &str, items: &[Value]) -> Result<()> {
        let path = self.receipt_path(team, token)?;
        atomic_write(&path, &serde_json::to_vec_pretty(&json!({"items":items}))?)?;
        fs::File::open(self.dirs.memory_decisions(team))?.sync_all()?;
        Ok(())
    }
    fn plan_path(&self, i: &Intent) -> Result<PathBuf> {
        hex(&i.token)?;
        hex(&i.plan_hash)?;
        Ok(self
            .dirs
            .memory_decisions(&i.team)
            .join(format!(".pending-{}.json", i.plan_hash)))
    }
    pub(super) async fn write_publication(
        &self,
        m: &Mount,
        plan: &Publication,
        token: &str,
    ) -> Result<String> {
        verify_base(m, plan).await?;
        let dir = tempfile::tempdir_in(self.dirs.private_memory(&plan.team))?;
        let env = [(
            "GIT_INDEX_FILE".into(),
            dir.path().join("index").to_string_lossy().into_owned(),
        )];
        let top = PathBuf::from(
            git::run_ok(&m.path, &["rev-parse", "--show-toplevel"])
                .await?
                .trim_end(),
        );
        let prefix = m
            .path
            .canonicalize()?
            .strip_prefix(top.canonicalize()?)
            .map_err(|_| binding_changed())?
            .to_owned();
        let parent = plan.parents.first().map(String::as_str);
        git::run_env(&top, &["read-tree", parent.unwrap_or("--empty")], &env).await?;
        let mut edits = Vec::new();
        let zeros = "0".repeat(
            if git::run_ok(&top, &["rev-parse", "--show-object-format"])
                .await?
                .trim()
                == "sha256"
            {
                64
            } else {
                40
            },
        );
        for c in &plan.changes {
            let key = prefix.join(&c.path);
            let (mode, id) = if let Some(content) = &c.after {
                let blob = git::with_input(
                    &top,
                    &["hash-object", "-w", "--stdin"],
                    &[],
                    content.as_bytes(),
                )
                .await?;
                ("100644", blob.trim().to_owned())
            } else {
                ("0", zeros.clone())
            };
            edits.extend_from_slice(format!("{mode} {id}\t{}\0", key.display()).as_bytes());
        }
        git::update_index(&top, &env, &edits).await?;
        let tree = git::run_env(&top, &["write-tree"], &env).await?;
        let commit = commit_tree(&top, tree.trim(), &plan.parents, &plan.message).await?;
        let body = serde_json::to_vec(plan)?;
        let intention = Intent {
            team: plan.team.clone(),
            block: m.name.clone(),
            token: token.into(),
            commit: commit.clone(),
            plan_hash: git_source::digest(&body),
            drafts: plan
                .drafts
                .iter()
                .chain(&plan.originals)
                .map(|d| d.proposal_id.clone())
                .collect(),
            paths: plan.changes.iter().map(|c| m.path.join(&c.path)).collect(),
        };
        // 从这一刻起，异常只允许核查。SQLite 不保存草稿正文或证据。
        let file = self.plan_path(&intention)?;
        verify_base(m, plan).await?;
        self.verify_mount(&plan.team, m)?;
        if !m.writable()
            || self.sharing(&plan.team, &m.name) != plan.shared
            || m.version(&self.dirs).await?.as_deref() != parent
        {
            return Err(stale());
        }
        let branch = git::run_ok(&top, &["symbolic-ref", "HEAD"])
            .await?
            .trim()
            .to_owned();
        if self.config.is_some() && branch != format!("refs/heads/{}", plan.branch) {
            return Err(binding_changed());
        }
        atomic_write(&file, &body)?;
        let intent = if let Some(store) = &self.store {
            let conn = store.conn();
            conn.execute(
                "INSERT INTO intents(kind,data,created_at) VALUES('memory_publish',?,?)",
                params![serde_json::to_string(&intention)?, drafts::now()],
            )?;
            Some(conn.last_insert_rowid())
        } else {
            None
        };
        git::run_ok(
            &top,
            &["update-ref", &branch, &commit, parent.unwrap_or(&zeros)],
        )
        .await?;
        for c in &plan.changes {
            let path = target(m, c, true)?;
            let actual = read_optional(&path)?;
            if actual == c.after {
                continue;
            }
            if actual != c.before {
                return Err(changed());
            }
            if let Some(text) = &c.after {
                atomic_write(&path, text.as_bytes())?;
            } else {
                fs::remove_file(&path)?;
            }
        }
        // 选择保留本地全文的合并也会生成双亲提交。空路径集不能退化为重置整个索引。
        if !plan.changes.is_empty() {
            let mut args = vec!["--literal-pathspecs", "reset", "--quiet", &commit, "--"];
            args.extend(plan.changes.iter().map(|c| c.path.as_str()));
            git::run_ok(&m.path, &args).await?;
        }
        self.complete_intent(intent, &intention, plan, m).await?;
        Ok(commit)
    }

    fn retire_intent(&self, id: Option<i64>, intent: &Intent) -> Result<()> {
        if let (Some(id), Some(store)) = (id, &self.store) {
            // 正式提交和本组回执已核对。保留最小定位直到编排层确认事件已写。
            if self.archive_receipt(&intent.team, &intent.token)?.is_some() {
                store.conn().execute("UPDATE intents SET kind='memory_receipt',data=? WHERE id=? AND kind='memory_publish'",
                    params![json!({"team":intent.team,"token":intent.token}).to_string(),id])?;
            } else {
                store.conn().execute(
                    "DELETE FROM intents WHERE id=? AND kind='memory_publish'",
                    [id],
                )?;
            }
        }
        fs::remove_file(self.plan_path(intent)?)?;
        Ok(())
    }
    async fn complete_intent(
        &self,
        id: Option<i64>,
        intent: &Intent,
        plan: &Publication,
        m: &Mount,
    ) -> Result<Vec<Value>> {
        self.verify_mount(&plan.team, m)?;
        if m.binding != plan.binding {
            return Err(binding_changed());
        }
        let unresolved = |what: &str| {
            Error::conflict(
                "entry_changed",
                format!(
                    "记忆块 {} 的分支 {} 需要核对提交 {}。{what}。请先备份其他改动，逐项核对分支、工作树和暂存区，再执行「核对归档」。核对不会重写文件或重置索引。",
                    plan.block, plan.branch, intent.commit
                ),
            )
        };
        let head = m.version(&self.dirs).await?;
        if head.as_ref() != Some(&intent.commit) {
            return Err(unresolved(&format!(
                "当前分支指向 {}",
                head.as_deref().unwrap_or("空分支")
            )));
        }
        let mut names = vec![];
        let mut differences = vec![];
        for c in &plan.changes {
            let state = match target(m, c, false).and_then(|p| read_optional(&p)) {
                Ok(actual) if actual == c.after => None,
                Ok(actual) if actual == c.before && c.after.is_none() => Some("尚未删除"),
                Ok(actual) if actual == c.before => Some("尚未写入提交版本"),
                Ok(_) => Some("另有改动"),
                Err(_) => Some("无法安全读取"),
            };
            if let Some(state) = state {
                differences.push(format!("工作树 {} {state}", c.path));
            }
            names.push(c.path.as_str());
        }
        // 单独核对暂存区。仅检查本次发布的路径，不触及其他暂存内容。
        for cached in [true, false] {
            if names.is_empty() || !cached && !differences.is_empty() {
                break;
            }
            let mut args = vec![
                "--literal-pathspecs",
                "diff",
                "--no-renames",
                "--relative",
                "--name-only",
                "-z",
                "--no-ext-diff",
            ];
            if cached {
                args.push("--cached")
            }
            args.extend([&intent.commit, "--"]);
            args.extend_from_slice(&names);
            let diff = git::run_ok(&m.path, &args).await?;
            let area = if cached { "暂存区" } else { "工作树" };
            for name in diff.split_terminator('\0') {
                differences.push(format!("{area} {name} 与提交不一致"));
            }
        }
        if !differences.is_empty() {
            return Err(unresolved(&differences.join("，")));
        }
        if let Some(b) = &m.binding {
            let mut state = b.state(&self.dirs)?;
            state.local = Some(intent.commit.clone());
            state.sync_state = "ahead".into();
            state.error = None;
            b.save(&self.dirs, &state)?;
        }
        let rows = self.finish_publication(plan, &intent.commit)?;
        if !rows.is_empty() {
            let mut all = self
                .archive_receipt(&plan.team, &intent.token)?
                .and_then(|v| v["items"].as_array().cloned())
                .unwrap_or_default();
            all.retain(|r| r["block"] != plan.block);
            all.extend(rows.iter().cloned());
            self.save_receipt(&plan.team, &intent.token, &all)?;
        }
        self.retire_intent(id, intent)?;
        Ok(rows)
    }
    /// 只补齐已落地提交的私有回执。不把同文的其他提交判定为成功。
    pub(crate) async fn reconcile(&self, team: &TeamId) -> Result<Vec<Value>> {
        self.ensure_private(team)?;
        let _lock = self.draft_lock(team)?;
        let mut rows = vec![];
        for (id, intent) in self
            .intentions()?
            .into_iter()
            .filter(|(_, i)| i.team == *team)
        {
            let path = self.plan_path(&intent)?;
            if !path.symlink_metadata()?.is_file() {
                return Err(stale());
            }
            let bytes = fs::read(&path)?;
            if git_source::digest(&bytes) != intent.plan_hash {
                return Err(stale());
            }
            let plan: Publication = serde_json::from_slice(&bytes)?;
            let m = self.mount(team, &intent.block)?;
            let _guard = self.mount_guard(&m).await;
            self.verify_mount(team, &m)?;
            if m.binding != plan.binding {
                return Err(binding_changed());
            }
            if m.version(&self.dirs).await?.as_ref() == plan.parents.first() {
                verify_base(&m, &plan).await?;
                self.retire_intent(Some(id), &intent)?;
            } else {
                rows.extend(self.complete_intent(Some(id), &intent, &plan, &m).await?);
            }
        }
        Ok(rows)
    }
    pub(crate) fn unresolved(&self, team: &TeamId) -> Result<Vec<String>> {
        Ok(self
            .intentions()?
            .into_iter()
            .filter(|(_, i)| i.team == *team)
            .map(|(_, i)| i.block)
            .collect())
    }
}
