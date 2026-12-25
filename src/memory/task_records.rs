//! 项目任务记录是受挂载范围约束的只读视图，随任务变化，不复制会话、派发依据或草稿。
use super::{Error, Memory, Result, TaskId, TeamId};
use crate::store::Store;
use rusqlite::{OptionalExtension, Row, params};
use std::time::SystemTime;

const FIELDS: &str =
    "SELECT id,title,state,summary,created_at,updated_at,ended_at FROM tasks WHERE team=?1";
pub(super) struct Record {
    pub path: String,
    pub title: String,
    pub text: String,
    pub updated: SystemTime,
}

fn field(text: &str, max: usize) -> String {
    if crate::records::redact::sensitive(text) {
        return "〔疑似密钥，已略〕".into();
    }
    if text.chars().nth(max).is_none() {
        text.into()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

fn record(row: &Row<'_>) -> rusqlite::Result<Record> {
    let id = TaskId::from_seq(row.get(0)?);
    let title = field(&row.get::<_, String>(1)?, 300);
    let state: String = row.get(2)?;
    let summary = field(&row.get::<_, Option<String>>(3)?.unwrap_or_default(), 16000);
    let created: String = row.get(4)?;
    let updated: String = row.get(5)?;
    let ended: Option<String> = row.get(6)?;
    let text = format!(
        "# {id} {title}\n\n状态 {state}\n创建 {created}\n更新 {updated}\n结束 {}\n\n## 总结或失败原因\n{summary}\n",
        ended.as_deref().unwrap_or("—")
    );
    let updated = chrono::DateTime::parse_from_rfc3339(&updated)
        .map(|date| SystemTime::from(date.with_timezone(&chrono::Utc)))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    Ok(Record {
        path: format!("{id}.md"),
        title,
        text,
        updated,
    })
}

impl Memory {
    pub fn with_task_records(mut self, store: Store) -> Self {
        self.store = Some(store);
        self
    }
    pub(super) fn task_store(&self) -> Result<&Store> {
        self.store
            .as_ref()
            .ok_or_else(|| Error::InvalidState("未接入任务记录".into()))
    }
    pub(super) fn read_task(&self, team: &TeamId, path: &str) -> Result<String> {
        let id = crate::ids::parse_seq(path.strip_suffix(".md").unwrap_or_default(), "t_")?;
        self.task_store()?
            .conn()
            .query_row(
                &format!("{FIELDS} AND id=?2"),
                params![team.as_str(), id],
                record,
            )
            .optional()?
            .map(|r| r.text)
            .ok_or_else(|| Error::NotFound(format!("任务记录 {path}")))
    }
    pub(super) fn task_records(&self, team: &TeamId) -> Result<Vec<Record>> {
        let conn = self.task_store()?.conn();
        let mut stmt = conn.prepare(FIELDS)?;
        Ok(stmt
            .query_map([team.as_str()], record)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }
}
