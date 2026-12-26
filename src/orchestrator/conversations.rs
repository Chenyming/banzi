//! 任务外的会话各自核对原始序号和脱敏后的连续前缀。确认档案后才能清理管理员上下文。
use super::db::id;
use super::*;
use crate::{
    error::Error, host::SessionRole, records::redact, router::SessionInfo, workspace::access,
};
use rusqlite::params;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, io::Write, os::unix::fs::PermissionsExt};

fn fingerprint(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn damaged() -> Error {
    Error::InvalidState("会话档案与连续事件不一致，已保留现场，请核对".into())
}

impl Orchestrator {
    pub(super) fn archive_conversation(&self, s: &SessionId, retire: bool) -> Result<()> {
        let _guard = self
            .recording
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let seq = id(s.as_str(), "s_")?;
        let result = self.write_conversation(s, seq, retire);
        if let Err(error) = &result {
            self.store.conn().execute(
                "UPDATE conversation_archives SET error=? WHERE session_id=?",
                params![error.to_string(), seq],
            )?;
        }
        result
    }

    fn write_conversation(&self, s: &SessionId, seq: i64, retire: bool) -> Result<()> {
        let info = self.router.get_session(s)?;
        if info.task.is_some()
            || retire && (info.role != SessionRole::MemoryCurator || self.host.is_running(s))
        {
            return Err(Error::InvalidState("会话尚未停止或需要任务档案".into()));
        }
        let path = if info.role == SessionRole::MemoryCurator {
            self.dirs.curator_conversation(&info.team, s)
        } else {
            self.dirs.direct_conversation(s)
        };
        let parent = access::owned_dir(&self.dirs, path.parent().ok_or_else(damaged)?, true)?;
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700))?;
        let path = parent.join(path.file_name().ok_or_else(damaged)?);
        let (rows, boundaries, saved, prior, last) = {
            let conn = self.store.conn();
            let (saved,prior,retired,last,closed):(i64,Option<String>,bool,i64,bool)=conn.query_row(
                "SELECT a.saved,a.fingerprint,a.retired,s.last_seq,s.closed_at IS NOT NULL FROM conversation_archives a
                    JOIN sessions s ON s.id=a.session_id WHERE s.id=?",[seq],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
            let (saved, last) = (saved as usize, last as usize);
            if retire && !closed {
                return Err(damaged());
            }
            if retired {
                drop(conn);
                if !retire || info.cwd.as_os_str().is_empty() {
                    return Ok(());
                }
                // 上次已提交档案，原事件已清理。用户再次核对时只验证档案并完成待清理目录。
                if saved != last
                    || !path.symlink_metadata()?.is_file()
                    || prior != Some(fingerprint(&fs::read(&path)?))
                {
                    return Err(damaged());
                }
                return self.finish_retirement(&info, seq);
            }
            let mut boundaries = HashSet::new();
            if closed {
                boundaries.insert((s.to_string(), last as i64));
            }
            let mut query = conn
                .prepare("SELECT seq,event FROM session_events WHERE session_id=? ORDER BY seq")?;
            let mut stream = query.query([seq])?;
            let mut rows = vec![];
            while let Some(row) = stream.next()? {
                let n = row.get::<_, i64>(0)? as usize;
                let mut value: Value = serde_json::from_str(&row.get::<_, String>(1)?)?;
                if n != rows.len() + 1 || value["session"] != s.as_str() || value["seq"] != n {
                    return Err(damaged());
                }
                let o = value.as_object_mut().ok_or_else(damaged)?;
                o.remove("session");
                o.insert("session_id".into(), s.to_string().into());
                rows.push(value);
            }
            if rows.len() != last {
                return Err(damaged());
            }
            (rows, boundaries, saved, prior, last)
        };
        let projected = redact::conversation(rows, &boundaries)?;
        if saved > projected.rows.len()
            || (retire && (projected.pending || projected.rows.len() != last))
        {
            return Err(damaged());
        }
        let mut bytes = Vec::new();
        let mut prefix = 0;
        for (i, row) in projected.rows.iter().enumerate() {
            serde_json::to_writer(&mut bytes, row)?;
            bytes.push(b'\n');
            if i + 1 == saved {
                prefix = bytes.len()
            }
        }
        let existing = match path.symlink_metadata() {
            Ok(m) if m.is_file() => Some(fs::read(&path)?),
            Ok(_) => return Err(damaged()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if let Some(hash) = prior
            && hash != fingerprint(&bytes[..prefix])
        {
            return Err(damaged());
        }
        if existing.as_deref() != Some(bytes.as_slice()) {
            // 上次若已完成原子替换但尚未推进游标，完整的更长前缀也可以直接核实。
            if let Some(prior) = &existing {
                if prior.len() < prefix
                    || !bytes.starts_with(prior)
                    || !prior.is_empty() && !prior.ends_with(b"\n")
                {
                    return Err(damaged());
                }
            } else if saved > 0 {
                return Err(damaged());
            }
            let mut file = tempfile::NamedTempFile::new_in(&parent)?;
            file.write_all(&bytes)?;
            file.as_file().sync_all()?;
            file.persist(&path).map_err(|e| e.error)?;
            fs::File::open(&parent)?.sync_all()?;
        }
        if fs::read(&path)? != bytes {
            return Err(damaged());
        }
        // 事务提交前只核对目录。已封存但仍有 cwd 的会话需要完成清理，期间阻止新建管理员。
        let cleanup = retire && !info.cwd.as_os_str().is_empty();
        if cleanup {
            self.curator_directory(&info)?;
        }
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        if tx.execute(
            "UPDATE conversation_archives SET saved=?,fingerprint=?,error=?,retired=?
            WHERE session_id=? AND retired=0 AND (?=0 OR (SELECT last_seq FROM sessions WHERE id=? AND closed_at IS NOT NULL)=?)",
            params![
                projected.rows.len() as i64,
                fingerprint(&bytes),
                cleanup.then_some("管理员档案已核对，临时目录待清理"),
                retire,
                seq,
                retire,
                seq,
                last as i64
            ],
        )? != 1
        {
            return Err(damaged());
        }
        if retire {
            tx.execute("DELETE FROM snapshot_entries WHERE session_id=?", [seq])?;
            tx.execute("DELETE FROM session_events WHERE session_id=?", [seq])?;
            tx.execute("DELETE FROM delivery_history WHERE delivery_id IN (SELECT id FROM session_prompts WHERE session_id=?)",[seq])?;
            tx.execute("DELETE FROM session_prompts WHERE session_id=?", [seq])?;
            tx.execute("DELETE FROM instances WHERE session_id=?", [seq])?;
            tx.execute("UPDATE sessions SET engine_session_id=NULL,mcp_token_hash=NULL,activity=NULL,turn_error=NULL,
                turn_id=NULL,turn_source=NULL,settings='{}',setting_overrides='{}',user_closed=1 WHERE id=?",[seq])?;
        }
        tx.commit()?;
        drop(conn);
        if cleanup {
            self.finish_retirement(&info, seq)?;
        }
        Ok(())
    }

    fn curator_directory(&self, info: &SessionInfo) -> Result<Option<std::path::PathBuf>> {
        let cwd = self.dirs.curation_work(&info.team, &info.member, &info.id);
        let root = cwd.parent().ok_or_else(damaged)?;
        match root.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
            Ok(_) => (),
        }
        let dir = access::owned_dir(&self.dirs, root, false)?;
        if dir.join("work") != info.cwd {
            return Err(damaged());
        }
        Ok(Some(dir))
    }

    fn finish_retirement(&self, info: &SessionInfo, seq: i64) -> Result<()> {
        if let Some(dir) = self.curator_directory(info)? {
            fs::remove_dir_all(dir)?;
        }
        let conn = self.store.conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute("UPDATE sessions SET cwd='' WHERE id=?", [seq])?;
        tx.execute(
            "UPDATE conversation_archives SET error=NULL WHERE session_id=? AND retired=1",
            [seq],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(super) fn flush_conversations(&self) -> Result<()> {
        let ids=self.store.conn().prepare("SELECT a.session_id FROM conversation_archives a JOIN sessions s ON s.id=a.session_id
            WHERE a.retired=0 AND a.error IS NULL AND s.last_seq>a.saved AND s.turn='idle'")?
            .query_map([],|row|row.get::<_,i64>(0).map(SessionId::from_seq))?.collect::<rusqlite::Result<Vec<_>>>()?;
        for session in ids {
            if let Err(error) = self.archive_conversation(&session, false) {
                tracing::warn!(%session,code=error.code(),"会话档案需核对");
            }
        }
        Ok(())
    }
}
