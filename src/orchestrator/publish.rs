//! 发布与归档由用户显式发起。只写选择的公共文件，不移动或释放原工作树。
use super::{db::id, *};
use crate::{
    Error,
    records::redact,
    store::events::EventKind,
    workspace::{access, archive::digest, cleanup, shared, worktree},
};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

fn target_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    let mut file = match std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(Error::Denied(
            "发布路径必须是普通文件，不能是目录或链接".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

fn publication_target(public: &Path, name: &str) -> Result<PathBuf> {
    shared::relative_path(Path::new(name))?;
    let target = public.join(name);
    if !access::safe_path(&target) || redact::sensitive(name) {
        return Err(Error::Denied("发布路径不安全".into()));
    }
    for path in target
        .ancestors()
        .skip(1)
        .take_while(|path| *path != public)
    {
        if path.symlink_metadata().is_ok_and(|m| !m.is_dir()) {
            return Err(Error::Denied("发布目录包含链接或不是目录".into()));
        }
    }
    Ok(target)
}

impl Orchestrator {
    fn record_publication(
        &self,
        caller: &Caller,
        task: &TaskInfo,
        intent: i64,
        data: Value,
    ) -> Result<()> {
        self.mutate(
            self.event(caller, task, None, EventKind::OutcomePublished, data),
            |tx| {
                if tx.execute(
                    "DELETE FROM intents WHERE id=? AND kind='publish'",
                    [intent],
                )? != 1
                {
                    return Err(Error::InvalidState("发布记录已变化，请核对".into()));
                }
                Ok(())
            },
        )
    }

    /// 仅在用户显式核对档案时比对原目标。未落盘的操作不会补发，已落盘的只补事件。
    pub(super) fn check_publication(&self, caller: &Caller, task: &TaskId) -> Result<()> {
        let row: Option<(i64,String)>=self.store.conn().query_row(
            "SELECT id,data FROM intents WHERE kind='publish' AND json_extract(data,'$.task')=?",
            [task.as_str()],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((intent, raw)) = row else {
            return Ok(());
        };
        let info = self.task_info(task)?;
        let data: Value = serde_json::from_str(&raw)?;
        if data["cycle"] != info.cycle
            || !data["sha256"].is_string()
            || data.get("previous_sha256").is_none()
        {
            return Err(Error::InvalidState(
                "原发布请求与任务工作序号或版本不符".into(),
            ));
        }
        let config = self.config.current();
        crate::workspace::managed::verify_main(&self.dirs, config.team(&info.team)?)?;
        let public = access::check_public(&self.dirs, &info.team)?;
        let name = data["target"]
            .as_str()
            .ok_or_else(|| Error::InvalidState("发布目标缺失".into()))?;
        let path = publication_target(&public, name)?;
        let actual = json!(target_bytes(&path)?.as_deref().map(digest));
        if actual == data["sha256"] {
            self.record_publication(caller, &info, intent, data)
        } else if actual == data["previous_sha256"] {
            self.intent_done(intent)
        } else {
            Err(Error::InvalidState(format!(
                "发布中断后公共文件 {name} 已变化，请先核对原版本与发布版本"
            )))
        }
    }

    pub async fn publish_outcome(
        &self,
        caller: Caller,
        p: PublishOutcome,
        confirm: bool,
    ) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        let task = self.task_info(&p.task)?;
        task.check_cycle(p.expected_cycle)?;
        let config = self.config.current();
        let team = config.team(&task.team)?;
        crate::workspace::managed::verify_main(&self.dirs, team)?;
        let root = worktree::verify_task(&self.dirs, &task.team, &p.task).await?;
        self.verify_archive(&task)?;
        let public = access::check_public(&self.dirs, &task.team)?;
        let source = shared::delivery(&root, Path::new(&p.source))?;
        let target = publication_target(&public, &p.target)?;
        if source != root.join(&p.source) || redact::sensitive(&p.source) {
            return Err(Error::Denied("发布路径不安全".into()));
        }
        let parent = target
            .parent()
            .ok_or_else(|| Error::Denied("不能覆盖公共区目录".into()))?;
        let unfinished:Option<String>=self.store.conn().query_row(
            "SELECT 't_'||t.id FROM intents i JOIN tasks t ON 't_'||t.id=json_extract(i.data,'$.task')
             WHERE i.kind='publish' AND t.team=? AND (t.id=? OR json_extract(i.data,'$.target')=?) LIMIT 1",
            rusqlite::params![task.team.as_str(),id(task.id.as_str(),"t_")?,p.target],|r|r.get(0)).optional()?;
        if let Some(id) = unfinished {
            return Err(Error::InvalidState(format!(
                "请先核对任务 {id} 中断的发布操作"
            )));
        }
        let bytes = target_bytes(&source)?.ok_or_else(|| Error::NotFound("源文件不存在".into()))?;
        if redact::sensitive(&String::from_utf8_lossy(&bytes)) {
            return Err(Error::Denied("成果中含疑似凭据，请检查后再发布".into()));
        }
        let old = target_bytes(&target)?;
        let mut data = json!({"task":task.id,"cycle":task.cycle,"source":p.source,"target":p.target,"size":bytes.len(),
            "sha256":digest(&bytes),"previous_sha256":old.as_deref().map(digest),"overwrite":old.is_some()});
        let head =
            crate::workspace::git::run_ok(&self.dirs.team_repo(&task.team), &["rev-parse", "HEAD"])
                .await?;
        let preview = digest(&serde_json::to_vec(&(
            &data,
            &team.repo.branch,
            head.trim(),
        ))?);
        if !confirm {
            data["preview"] = json!(preview);
            if let Ok(text) = std::str::from_utf8(&bytes)
                && !text.contains('\0')
            {
                let end = text.floor_char_boundary(text.len().min(65536));
                data["content"] = json!(&text[..end]);
                data["truncated"] = json!(end != text.len());
            }
            return Ok(data);
        }
        if p.preview.as_deref() != Some(&preview) {
            return Err(Error::InvalidState("发布源或目标已变化，请重新预览".into()));
        }
        if old.as_ref() == Some(&bytes) {
            return Err(Error::InvalidState("目标已是相同内容".into()));
        }
        let parent = access::owned_dir(&self.dirs, parent, true)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        crate::workspace::managed::verify_main(&self.dirs, team)?;
        if crate::workspace::git::run_ok(&self.dirs.team_repo(&task.team), &["rev-parse", "HEAD"])
            .await?
            != head
            || !std::sync::Arc::ptr_eq(&config, &self.config.current())
            || access::check_public(&self.dirs, &task.team)? != public
            || access::owned_dir(&self.dirs, target.parent().unwrap_or(&public), false)?
                != target.parent().unwrap_or(&public)
            || worktree::task_root(&self.dirs, &task.team, &task.id)? != root
            || shared::delivery(&root, Path::new(&p.source))? != source
            || target_bytes(&target)? != old
            || target_bytes(&source)?.as_deref() != Some(&bytes)
        {
            return Err(Error::InvalidState("发布版本已变化，请重新预览".into()));
        }
        let intent = self.intent("publish", data.clone())?;
        let result = if old.is_some() {
            temp.persist(&target)
        } else {
            temp.persist_noclobber(&target)
        };
        if let Err(e) = result {
            self.intent_done(intent)?;
            return Err(e.error.into());
        }
        if let Err(error) = self.record_publication(&caller, &task, intent, data.clone()) {
            let message = format!("公共文件已写入，发布记录待核对：{error}");
            self.archive_error(&task.id, &message)?;
            return Err(Error::InvalidState(message));
        }
        data["archive"] = json!(self.task_info(&p.task)?.archive);
        Ok(data)
    }

    pub async fn archive_task(&self, caller: Caller, task: TaskId, export: bool) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        let info = self.task_info(&task)?;
        if !info.state.is_terminal() || info.archive.pending || self.store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM board_cards WHERE task_id=? AND curation_state IN ('queued','starting','running'))",
            [id(task.as_str(),"t_")?],|r|r.get::<_,bool>(0))? {
            return Err(Error::InvalidState("请在任务结束、整理完成并核对档案后归档".into()));
        }
        let root = worktree::verify_task(&self.dirs, &info.team, &task).await?;
        let manifest = self.verify_archive(&info)?;
        let path = tokio::task::spawn_blocking(move || {
            cleanup::archive_task(&root, info.cycle, export, manifest)
        })
        .await
        .map_err(anyhow::Error::from)??;
        Ok(json!({"path":path}))
    }
}
