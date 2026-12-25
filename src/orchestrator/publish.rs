//! 发布与归档由用户显式发起。只写选择的公共文件，不移动或释放原工作树。
use super::*;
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

/// 目标可能尚不存在，按路径分量统一写法。先校验原始输入，不能把目录改作文件。
fn publication_name(name: &str) -> Result<PathBuf> {
    let path = Path::new(name);
    shared::relative_path(path)?;
    if name.ends_with('/') || name.ends_with("/.") {
        return Err(Error::InvalidParams("发布目标必须指定文件名".into()));
    }
    if redact::sensitive(name) {
        return Err(Error::Denied("发布路径不安全".into()));
    }
    Ok(path.components().collect())
}

fn publication_target(public: &Path, name: &Path) -> Result<PathBuf> {
    let target = public.join(name);
    if !access::safe_path(&target) {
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

const SWAP_PREFIX: &str = ".banzi-publish-";

/// 原子交换保留在替换瞬间实际占用目标的文件。
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exchange(left: &Path, right: &Path) -> std::io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, left, CWD, right, RenameFlags::EXCHANGE)?)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exchange(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

fn changed_target() -> Error {
    Error::InvalidState("发布目标在写入时已变化，已保留外部修改，请重新预览".into())
}
fn retained_file(slot: &Path) -> Error {
    Error::InvalidState(format!(
        "发布期间文件发生变化，已保留同目录下的 {}。请核对两份文件后检查任务档案",
        slot.file_name().unwrap_or_default().to_string_lossy()
    ))
}

/// HFS+ 等不支持交换的卷先把原件移到意图已登记的保留位置。
/// 目标短暂空缺，新版写入和冲突还原都只能独占创建，不能覆盖抢先写入的内容。
fn replace_exclusive(
    staged: tempfile::NamedTempFile,
    target: &Path,
    expected: &[u8],
    published: &[u8],
) -> Result<()> {
    let mut next =
        tempfile::NamedTempFile::new_in(target.parent().ok_or_else(Error::unavailable)?)?;
    next.write_all(published)?;
    next.as_file().sync_all()?;
    let mut saved = staged.into_temp_path();
    std::fs::rename(target, &saved)?;
    saved.disable_cleanup(true);
    let error = if matches!(target_bytes(&saved), Ok(Some(bytes)) if bytes == expected) {
        match next.persist_noclobber(target) {
            Ok(_) => return Ok(saved.close()?),
            Err(e) => e.error.into(),
        }
    } else {
        changed_target()
    };
    saved
        .persist_noclobber(target)
        .map_err(|e| retained_file(&e.path))?;
    Err(error)
}

fn replace_checked(
    mut staged: tempfile::NamedTempFile,
    target: &Path,
    expected: &[u8],
    published: &[u8],
) -> Result<()> {
    let identity = staged.as_file().metadata()?;
    let is_staged = |path: &Path| {
        path.symlink_metadata()
            .is_ok_and(|m| m.dev() == identity.dev() && m.ino() == identity.ino())
            && matches!(target_bytes(path), Ok(Some(bytes)) if bytes == published)
    };
    if let Err(e) = exchange(staged.path(), target) {
        if e.kind() == std::io::ErrorKind::Unsupported
            || matches!(
                e.raw_os_error(),
                Some(libc::ENOTSUP | libc::ENOSYS | libc::EINVAL)
            )
        {
            return replace_exclusive(staged, target, expected, published);
        }
        return Err(e.into());
    }
    // 此刻临时路径指向被替换的原件。只有核对过的旧版或我们自己写入的新版允许删除。
    staged.disable_cleanup(true);
    let unchanged = matches!(target_bytes(staged.path()), Ok(Some(bytes)) if bytes == expected);
    if is_staged(target) {
        if unchanged {
            staged.close()?;
            return Ok(());
        }
        // 还原时也用交换。如果又有写入者抢先改了目标，保留两边的内容。
        if exchange(staged.path(), target).is_ok() && is_staged(staged.path()) {
            staged.close()?;
            return Err(changed_target());
        }
    }
    Err(retained_file(staged.path()))
}

impl Orchestrator {
    fn check_publication_conflicts(&self, task: &TaskInfo, name: &Path) -> Result<()> {
        let conn = self.store.conn();
        let mut query = conn.prepare(
            "SELECT 't_'||t.id, json_extract(i.data,'$.target')
             FROM intents i JOIN tasks t ON 't_'||t.id=json_extract(i.data,'$.task')
             WHERE i.kind='publish' AND t.team=?",
        )?;
        let mut rows = query.query([task.team.as_str()])?;
        while let Some(row) = rows.next()? {
            let owner: String = row.get(0)?;
            // 旧意图可能仍包含重复分隔符或内部的点，按路径分量比较。
            if owner == task.id.as_str() || Path::new(&row.get::<_, String>(1)?) == name {
                return Err(Error::InvalidState(format!(
                    "请先核对任务 {owner} 中断的发布操作"
                )));
            }
        }
        Ok(())
    }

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
        let mut data: Value = serde_json::from_str(&raw)?;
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
        let name = publication_name(name)?;
        let path = publication_target(&public, &name)?;
        if let Some(slot) = data.as_object_mut().and_then(|v| v.remove("swap_file")) {
            let file = slot
                .as_str()
                .filter(|s| s.starts_with(SWAP_PREFIX) && !s.contains('/'))
                .ok_or_else(|| Error::InvalidState("发布核对路径无效".into()))?;
            if !matches!(path.with_file_name(file).symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            {
                return Err(Error::InvalidState(format!(
                    "请先核对 {} 和同目录下的 {file}，备份并移出保留文件后重新检查档案",
                    name.display()
                )));
            }
        }
        let actual = json!(target_bytes(&path)?.as_deref().map(digest));
        if actual == data["sha256"] {
            data["target"] = json!(name);
            self.record_publication(caller, &info, intent, data)
        } else if actual == data["previous_sha256"] {
            self.intent_done(intent)
        } else {
            Err(Error::InvalidState(format!(
                "发布中断后公共文件 {} 已变化，请先核对原版本与发布版本",
                name.display()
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
        let name = publication_name(&p.target)?;
        let target = publication_target(&public, &name)?;
        if source != root.join(&p.source) || redact::sensitive(&p.source) {
            return Err(Error::Denied("发布路径不安全".into()));
        }
        let parent = target
            .parent()
            .ok_or_else(|| Error::Denied("不能覆盖公共区目录".into()))?;
        self.check_publication_conflicts(&task, &name)?;
        let bytes = target_bytes(&source)?.ok_or_else(|| Error::NotFound("源文件不存在".into()))?;
        if redact::sensitive(&String::from_utf8_lossy(&bytes)) {
            return Err(Error::Denied("成果中含疑似凭据，请检查后再发布".into()));
        }
        let old = target_bytes(&target)?;
        let mut data = json!({"task":task.id,"cycle":task.cycle,"source":p.source,"target":name,"size":bytes.len(),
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
        // 守卫先于临时文件创建，出错或取消时先移除临时文件，再从内向外撤回空目录。
        let pending = access::PendingDirs::create(&self.dirs, &public, parent)?;
        let mut temp = tempfile::Builder::new()
            .prefix(SWAP_PREFIX)
            .tempfile_in(parent)?;
        temp.write_all(&bytes)?;
        temp.as_file().sync_all()?;
        crate::workspace::managed::verify_main(&self.dirs, team)?;
        if crate::workspace::git::run_ok(&self.dirs.team_repo(&task.team), &["rev-parse", "HEAD"])
            .await?
            != head
            || !std::sync::Arc::ptr_eq(&config, &self.config.current())
            || access::check_public(&self.dirs, &task.team)? != public
            || access::owned_dir(&self.dirs, parent, false)? != parent
            || worktree::task_root(&self.dirs, &task.team, &task.id)? != root
            || shared::delivery(&root, Path::new(&p.source))? != source
            || target_bytes(&target)? != old
            || target_bytes(&source)?.as_deref() != Some(&bytes)
        {
            return Err(Error::InvalidState("发布版本已变化，请重新预览".into()));
        }
        let mut intent_data = data.clone();
        let stage = temp.path().to_owned();
        if old.is_some() {
            intent_data["swap_file"] = json!(stage.file_name().and_then(|v| v.to_str()));
        }
        let intent = self.intent("publish", intent_data)?;
        let result = if let Some(old) = &old {
            replace_checked(temp, &target, old, &bytes)
        } else {
            temp.persist_noclobber(&target)
                .map(|_| ())
                .map_err(|e| e.error.into())
        };
        if let Err(e) = result {
            if old.is_some()
                && !matches!(stage.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
            {
                self.archive_error(&task.id, &e.to_string())?;
            } else {
                self.intent_done(intent)?;
            }
            return Err(e);
        }
        pending.keep();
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
        if !info.state.is_terminal() || info.archive.pending {
            return Err(Error::InvalidState("请在任务结束并核对档案后归档".into()));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_checks_the_actual_displaced_version_and_preserves_external_edits() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("report");
        let stage = || {
            let mut file = tempfile::NamedTempFile::new_in(tmp.path()).unwrap();
            file.write_all(b"approved").unwrap();
            file
        };
        std::fs::write(&target, b"external").unwrap();
        let err = replace_checked(stage(), &target, b"preview", b"approved").unwrap_err();
        assert!(err.to_string().contains("重新预览"), "{err:?}");
        assert_eq!(std::fs::read(&target).unwrap(), b"external");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
        replace_checked(stage(), &target, b"external", b"approved").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"approved");
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 1);
        std::fs::remove_file(&target).unwrap();
        assert!(replace_checked(stage(), &target, b"approved", b"new").is_err());
        assert!(!target.exists());
    }

    #[test]
    fn publication_names_keep_file_names_and_reject_non_file_paths() {
        for name in ["报告/结果 #1.md", "报告//结果 #1.md", "报告/./结果 #1.md"] {
            assert_eq!(
                publication_name(name).unwrap().as_os_str(),
                "报告/结果 #1.md"
            );
        }
        for name in ["", ".", "./file", "/file", "dir/../file", "dir/", "dir/."] {
            assert!(publication_name(name).is_err(), "{name}");
        }
    }
}
