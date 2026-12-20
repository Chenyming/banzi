//! 未完成的审阅只核对已发生的效果，不替用户批准草稿。
use super::*;

impl Memory {
    pub(crate) fn review_target(&self, p: &Proposal) -> Result<PathBuf> {
        let root = self.proposal_root(p)?;
        Ok(root
            .canonicalize()
            .or_else(|_| std::path::absolute(&root))?
            .join(&p.path))
    }

    /// 旧凭据与意图互相矛盾时，不凭文件名删除内容。用户恢复原文后才解除隔离。
    pub(crate) async fn discard_verified(&self, proposal: &Proposal) -> Result<bool> {
        let root = self.proposal_root(proposal)?;
        let _source_guard = proposal
            .target
            .as_ref()
            .and_then(|target| target.binding.as_ref())
            .map(|source| self.source_guard(source));
        let _source_guard = match _source_guard {
            Some(guard) => Some(guard.await),
            None => None,
        };
        let _write = self.writes.lock().await;
        check_target(&root, &proposal.path, false)?;
        check_target(&root, "_index.md", false)?;
        if git::run(&root, &["rev-parse", "--verify", "--quiet", "HEAD"])
            .await?
            .success
        {
            return Ok(git::run_ok(
                &root,
                &[
                    "status",
                    "--porcelain",
                    "--ignored",
                    "--untracked-files=all",
                    "--",
                    &proposal.path,
                    "_index.md",
                ],
            )
            .await?
            .is_empty());
        }
        Ok(!root.join(&proposal.path).try_exists()?
            && std::fs::read_to_string(root.join("_index.md"))? == INITIAL_INDEX
            && git::run(
                &root,
                &[
                    "diff",
                    "--cached",
                    "--quiet",
                    "--",
                    &proposal.path,
                    "_index.md",
                ],
            )
            .await?
            .success)
    }

    pub(super) fn unsettled(&self) -> Result<Vec<PathBuf>> {
        let Some(store) = &self.store else {
            return Ok(Vec::new());
        };
        let conn = store.conn();
        Ok(conn
            .prepare(
                "SELECT json_extract(data,'$.target') FROM intents WHERE kind='memory_decide'
            AND json_extract(data,'$.accept')=1 AND json_extract(data,'$.target') IS NOT NULL",
            )?
            .query_map([], |r| Ok(PathBuf::from(r.get::<_, String>(0)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) async fn check_archive_target(&self, draft: &Proposal) -> Result<()> {
        self.check_binding(draft).await?;
        let root = self.proposal_root(draft)?.canonicalize()?;
        let hidden = self.unsettled()?;
        if hidden.contains(&root.join(&draft.path)) {
            return Err(Error::InvalidState("此条目有未处理的归档".into()));
        }
        if hidden.iter().any(|p| p.starts_with(&root))
            && (hidden.contains(&root.join("_index.md"))
                || !git::run_ok(
                    &root,
                    &["status", "--porcelain", "--", "_index.md", ".gitignore"],
                )
                .await?
                .is_empty())
        {
            return Err(Error::InvalidState(
                "该记忆库的共享索引有未处理的归档，请先核对".into(),
            ));
        }
        Ok(())
    }

    /// 正式条目和索引中对应的自动链接同时隔离。自定义挂载也用实际路径判断。
    pub(super) fn published_text(&self, path: &Path, hidden: &[PathBuf]) -> Result<Option<String>> {
        if hidden.iter().any(|p| p == path) {
            return Ok(None);
        }
        let mut text = std::fs::read_to_string(path)?;
        if path.file_name().is_some_and(|n| n == "_index.md")
            && let Some(root) = path.parent()
        {
            for target in hidden {
                if let Ok(relative) = target.strip_prefix(root) {
                    let link =
                        format!("[[{}]]", relative.to_string_lossy().trim_end_matches(".md"));
                    text = text
                        .split_inclusive('\n')
                        .filter(|line| !line.contains(&link))
                        .collect();
                }
            }
        }
        Ok(Some(text))
    }

    pub(crate) fn refresh_review_diff(&self, proposal: &mut Proposal) -> Result<()> {
        valid_component(&proposal.id)?;
        let dir = self.dirs.global_memory().join("_inbox").join(&proposal.id);
        let previous = read_optional(&dir.join("previous.md"))?;
        let content = std::fs::read_to_string(dir.join("content.md"))?;
        proposal.diff = proposal_diff(&proposal.path, previous.as_deref(), &content);
        Ok(())
    }

    /// 返回 true 表示已查到本次归档提交，可补记完成事件。
    pub(crate) async fn reconcile_review(&self, proposal: &Proposal) -> Result<bool> {
        valid_component(&proposal.id)?;
        let root = self.proposal_root(proposal)?;
        let _source_guard = proposal
            .target
            .as_ref()
            .and_then(|target| target.binding.as_ref())
            .map(|source| self.source_guard(source));
        let _source_guard = match _source_guard {
            Some(guard) => Some(guard.await),
            None => None,
        };
        let _write = self.writes.lock().await;
        let external = proposal.target.as_ref().and_then(|t| t.binding.as_ref());
        if let Some(source) = external {
            source.verify(&self.dirs).await?;
        }
        if external.is_none()
            && proposal.layer == Layer::Team
            && let Some(team) = &proposal.team
        {
            self.check_team_memory(team)?;
        }
        let dir = self.dirs.global_memory().join("_inbox").join(&proposal.id);
        let path = &proposal.path;
        check_target(&root, path, false)?;
        check_target(&root, "_index.md", false)?;
        let head = git::run(&root, &["rev-parse", "--verify", "--quiet", "HEAD"])
            .await?
            .success;
        if head {
            let marker = format!("记忆:{};来源:", proposal.id);
            let entry = git::run_ok(
                &root,
                &[
                    "log",
                    "-1",
                    "--format=%H %s",
                    "--fixed-strings",
                    "--grep",
                    &marker,
                    "--",
                    path,
                    "_index.md",
                    ".gitignore",
                ],
            )
            .await?;
            if let Some((sha, subject)) = entry.split_once(' ')
                && subject.starts_with(&marker)
            {
                let archived = git::run_ok(&root, &["show", &format!("{sha}:./{path}")]).await?;
                if archived != std::fs::read_to_string(dir.join("content.md"))? {
                    return Err(Error::InvalidState(
                        "归档提交与草稿不符，保留现场，请先核对".into(),
                    ));
                }
                self.record_decision(proposal, true, &dir)?;
                return Ok(true);
            }
        }
        let previous = read_optional(&dir.join("previous.md"))?;
        let current = read_optional(&root.join(path))?;
        let content = std::fs::read_to_string(dir.join("content.md"))?;
        if current != previous && current.as_ref() != Some(&content) {
            return Err(Error::InvalidState(
                "目标记忆另有修改，保留现场，请先核对".into(),
            ));
        }
        // 只回退可由原文和草稿重建且逐字一致的写入。无法确认的编辑交给用户。
        if external.is_some() {
            // 独立仓库只写入目标条目，绝不操作其他块的索引。
            let staged = git::run(
                &root,
                &[
                    "--literal-pathspecs",
                    "diff",
                    "--cached",
                    "--quiet",
                    "--",
                    path,
                ],
            )
            .await?;
            if !staged.success {
                if git::run_ok(&root, &["show", &format!(":./{path}")]).await? != content {
                    return Err(Error::InvalidState("暂存区另有修改，保留现场".into()));
                }
                git::run_ok(
                    &root,
                    &["--literal-pathspecs", "reset", "--quiet", "--", path],
                )
                .await?;
            }
            if current != previous {
                match previous {
                    Some(text) => atomic_write(&root.join(path), text.as_bytes())?,
                    None => std::fs::remove_file(root.join(path))?,
                }
            }
            return Ok(false);
        }
        let index = root.join("_index.md");
        let before = if path == "_index.md" {
            previous.clone()
        } else if head {
            let original = git::run(&root, &["show", "HEAD:./_index.md"]).await?;
            original.success.then_some(original.stdout)
        } else {
            None
        }
        .unwrap_or_else(|| INITIAL_INDEX.to_owned());
        let after = if path == "_index.md" {
            content.clone()
        } else {
            updated_index(&before, path, previous.as_deref(), &content)
        };
        let now = std::fs::read_to_string(&index)?;
        if now != before && now != after {
            return Err(Error::InvalidState(
                "记忆索引另有修改，保留现场，请先核对".into(),
            ));
        }
        let mut staged = vec![];
        for (name, expected) in [
            (path.as_str(), content.as_str()),
            ("_index.md", &after),
            (".gitignore", INITIAL_IGNORE),
        ] {
            if !git::run(&root, &["diff", "--cached", "--quiet", "--", name])
                .await?
                .success
            {
                let value = git::run_ok(&root, &["show", &format!(":./{name}")]).await?;
                if value != expected {
                    return Err(Error::InvalidState(format!(
                        "{name} 暂存区另有修改，保留现场，请先核对"
                    )));
                }
                staged.push(name);
            }
        }
        if !staged.is_empty() {
            let mut args = vec!["reset", "--quiet", "--"];
            args.extend(staged);
            git::run_ok(&root, &args).await?;
        }
        if now != before {
            atomic_write(&index, before.as_bytes())?;
        }
        if current != previous && path != "_index.md" {
            match previous {
                Some(text) => atomic_write(&root.join(path), text.as_bytes())?,
                None => std::fs::remove_file(root.join(path))?,
            }
        }
        Ok(false)
    }
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
