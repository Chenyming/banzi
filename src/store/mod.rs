//! SQLite 存储(方向第 2 节“存储”;R-REC-1、R-REC0-2)。
//!
//! - 一个连接、一把同步锁、WAL。单用户系统的写入量很小,不需要连接池,也不需要异步驱动。
//!   调用都是毫秒级的本地操作,可以直接在异步任务里调;**不要在持锁期间 await**(`MutexGuard`
//!   不是 `Send`,编译器会拦住)。
//! - 这里只放“怎么存”,不放业务规则:状态能不能迁移由 `orchestrator` 判断,这里只读写行。
//! - 每个领域一个子模块(tasks、sessions、devices…),由各阶段按需添加;骨架只给出迁移和
//!   业务事件([`events`])的追加,作为写法示例。

use crate::error::Result;
pub mod devices;
pub mod events;

use chrono::Utc;
use events::BusinessEvent;
use rusqlite::{Connection, OptionalExtension as _, params};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

/// 按顺序执行;`PRAGMA user_version` 记录已执行到第几个。只追加,不修改已有项。
const MIGRATIONS: &[&str] = &[
    include_str!("schema.sql"),
    include_str!("sessions-v2.sql"),
    include_str!("orchestration-v3.sql"),
    include_str!("notifications-v4.sql"),
    include_str!("curation-v5.sql"),
    include_str!("resume-v6.sql"),
    include_str!("requests-v7.sql"),
    include_str!("session-model-v8.sql"),
    include_str!("turn-source-v9.sql"),
    include_str!("session-overrides-v10.sql"),
    include_str!("deliveries-v11.sql"),
];

#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        Self::init(conn)
    }

    /// 测试用。
    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let version: u32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", (index + 1) as u32)?;
        }
        tx.commit()?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// 各领域子模块通过它拿连接。需要多条语句原子生效时用 `conn.unchecked_transaction()`。
    pub fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    // ---- 业务事件(R-REC-3)----

    /// 追加一条业务事件,返回它的 seq(即 board / task / attention 资源的游标)。
    /// 状态变化和它的事件应在同一个事务里写入;骨架先给出单独追加的版本。
    pub fn append_event(&self, event: &BusinessEvent) -> Result<i64> {
        Self::append_event_on(&self.conn(), event)
    }

    pub fn append_event_on(conn: &Connection, event: &BusinessEvent) -> Result<i64> {
        conn.execute(
            "INSERT INTO events (ts, kind, actor, team, task_id, assignment_id, session_id, data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                Utc::now().to_rfc3339(),
                event.kind.as_str(),
                event.actor.as_str(),
                event.team.as_ref().map(|team| team.as_str()),
                event.task.as_ref().and_then(|id| seq_of(id.as_str())),
                event.assignment.as_ref().and_then(|id| seq_of(id.as_str())),
                event.session.as_ref().and_then(|id| seq_of(id.as_str())),
                event.data.to_string(),
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn last_event_seq(&self) -> Result<i64> {
        let seq: Option<i64> = self
            .conn()
            .query_row("SELECT MAX(seq) FROM events", [], |row| row.get(0))
            .optional()?
            .flatten();
        Ok(seq.unwrap_or(0))
    }
}

/// `t_12` → 12。ID 的数字部分就是表的自增主键。
pub fn seq_of(id: &str) -> Option<i64> {
    id.rsplit_once('_')?.1.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::events::{Actor, EventKind};
    use super::*;
    use crate::ids::TaskId;

    #[test]
    fn migrates_and_appends_events() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.last_event_seq().unwrap(), 0);
        let mut event = BusinessEvent::new(EventKind::TaskCreated, Actor::Me);
        event.task = Some(TaskId::from_seq(1));
        event.data = serde_json::json!({ "title": "改名同步" });
        assert_eq!(store.append_event(&event).unwrap(), 1);
        assert_eq!(store.last_event_seq().unwrap(), 1);
    }

    #[test]
    fn v8_replaces_legacy_streams_preserving_business_events_and_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("v7.sqlite");
        let conn = Connection::open(&path).unwrap();
        for sql in &MIGRATIONS[..7] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 7).unwrap();
        conn.execute_batch("INSERT INTO sessions(team,member,role,engine,cwd,created_at,updated_at,last_seq) VALUES('dev','agent','direct','fake','.','then','then',5);
            INSERT INTO snapshot_entries VALUES(1,5,'{}'); INSERT INTO session_events VALUES(1,5,'{}');").unwrap();
        Store::append_event_on(
            &conn,
            &BusinessEvent::new(EventKind::TaskCreated, Actor::Me),
        )
        .unwrap();
        drop(conn);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.last_event_seq().unwrap(), 1);
        let conn = store.conn();
        let rows:(i64,i64,i64)=conn.query_row("SELECT (SELECT count(*) FROM session_events),(SELECT count(*) FROM snapshot_entries),last_seq FROM sessions",[],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(rows, (0, 0, 5));
    }

    #[test]
    fn reopening_does_not_rerun_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        Store::open(&path).unwrap();
        Store::open(&path).unwrap();
    }
}
