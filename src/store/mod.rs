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
    include_str!("member-sessions-v12.sql"),
    include_str!("board-v13.sql"),
    include_str!("task-scope-v14.sql"),
    include_str!("memory-board-v15.sql"),
    include_str!("orchestration-v16.sql"),
    include_str!("recovery-v17.sql"),
    include_str!("decisions-v18.sql"),
    include_str!("board-review-v19.sql"),
    include_str!("delegations-v20.sql"),
    include_str!("tasks-v21.sql"),
    include_str!("desk-v22.sql"),
    include_str!("memory-v23.sql"),
    include_str!("workspace-v24.sql"),
    include_str!("memory-v25.sql"),
    include_str!("roles-v26.sql"),
    include_str!("usage-v27.sql"),
    include_str!("session-policy-v28.sql"),
    include_str!("programs-v29.sql"),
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
    fn v12_retires_plan_approvals_without_renumbering_assignments() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..11] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 11).unwrap();
        conn.execute_batch(
            "INSERT INTO tasks(id,team,title,prompt,driver,state,plan_approval,created_at,updated_at)
             VALUES(1,'demo','legacy','goal','collab','awaiting_plan',1,'before','before');
             INSERT INTO assignments(id,task_id,member,created_by,state,params,created_at)
             VALUES(41,1,'dev','me','queued','{}','before');
             INSERT INTO attention(kind,team,task_id,payload,options,created_at)
             VALUES('plan_approval','demo',1,'{}','[]','before');",
        ).unwrap();
        let store = Store::init(conn).unwrap();
        let conn = store.conn();
        let state: String = conn
            .query_row("SELECT state FROM tasks WHERE id=1", [], |row| row.get(0))
            .unwrap();
        assert_eq!(state, "running");
        assert_eq!(
            conn.query_row(
                "SELECT count(*) FROM attention WHERE resolved_at IS NULL",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(
            conn.query_row("SELECT id FROM assignments", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            41
        );
        assert_eq!(
            conn.query_row(
                "SELECT member FROM members_with_unfinished_assignments WHERE team='demo'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            "dev"
        );
    }

    #[test]
    fn v13_projects_historical_dependencies_and_unassigned_requests() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..12] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 12).unwrap();
        conn.execute_batch(r#"INSERT INTO tasks(id,team,title,prompt,driver,state,created_at,updated_at)
            VALUES(7,'demo','旧需求','目标','me','running','before','before');
            INSERT INTO assignments(id,task_id,member,created_by,state,params,created_at) VALUES
            (40,7,'build','me','done','{"brief":"构建"}','before'),
            (42,7,'review','me','running','{"after":["a_40"],"inputs":[{"from_assignment":"a_40","artifact":"build.log"}]}','before');
            INSERT INTO capability_requests(id,task_id,requester_id,capability,args,result_schema,created_at)
            VALUES(3,7,42,'verify','{}','{}','before');"#).unwrap();
        let store = Store::init(conn).unwrap();
        let db = store.conn();
        let draft: String = db
            .query_row("SELECT draft FROM task_boards WHERE task_id=7", [], |r| {
                r.get(0)
            })
            .unwrap();
        let cards: Vec<serde_json::Value> = serde_json::from_str(&draft).unwrap();
        assert_eq!(cards.len(), 3);
        assert_eq!(cards[1]["after"], serde_json::json!(["assignment-40"]));
        assert_eq!(
            cards[1]["inputs"],
            serde_json::json!([{"card":"assignment-40","artifact":"build.log"}])
        );
        assert_eq!(cards[2]["request_id"], "c_3");
        let bound: i64 = db
            .query_row(
                "SELECT assignment_id FROM board_cards WHERE card='assignment-42'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(bound, 42);
    }

    #[test]
    fn v15_migrates_queued_memory_without_overwriting_business_cards() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..14] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 14).unwrap();
        conn.execute_batch(
            "INSERT INTO tasks(id,team,title,prompt,driver,state,created_at,updated_at)
            VALUES(7,'demo','验收','目标','me','done','before','before');
            INSERT INTO task_boards(task_id,revision) VALUES(7,3);
            INSERT INTO board_cards(task_id,version,card,spec) VALUES(7,3,'memory-3-bot','{}');
            INSERT INTO curator_runs(task_id,member) VALUES(7,'bot');",
        )
        .unwrap();
        let store = Store::init(conn).unwrap();
        let db = store.conn();
        let n:i64=db.query_row("SELECT count(*) FROM board_cards WHERE task_id=7 AND ((card='memory-3-bot' AND version=3)
            OR (card='memory-3-bot_' AND version=4 AND curation_state='queued'))",[],|r|r.get(0)).unwrap();
        assert_eq!(n, 2);
    }

    #[test]
    fn v24_keeps_legacy_conclusions_and_does_not_imply_a_worktree_conversion() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..23] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 23).unwrap();
        conn.execute_batch(r#"
          INSERT INTO tasks(id,team,title,prompt,driver,state,created_at,updated_at,summary,ended_at)
          VALUES(7,'demo','旧任务','需求','me','done','start','end','旧结论','end'),
                (8,'demo','字段缺失','详情','me','done','start','start',NULL,NULL),
                (9,'demo','失败','测试','me','failed','start','end','中止','end');
          INSERT INTO events(ts,kind,actor,team,task_id,data)
          VALUES('end','task_state_changed','me','demo',7,'{"state":"done"}');
        "#).unwrap();
        let store = Store::init(conn).unwrap();
        let conn = store.conn();
        let count = |sql| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!(
            count(
                "SELECT count(*) FROM tasks WHERE cycle=1 AND workspace_mode='legacy' AND cycle_started_at='start'"
            ),
            3
        );
        assert_eq!(count("SELECT count(*) FROM task_completions"), 2);
        assert_eq!(
            count(
                "SELECT count(*) FROM task_completions WHERE task_id=7 AND summary='旧结论' AND ended_at='end' AND event_seq=1"
            ),
            1
        );
        assert_eq!(
            count(
                "SELECT count(*) FROM task_completions WHERE task_id=8 AND summary IS NULL AND ended_at IS NULL AND event_seq IS NULL"
            ),
            1
        );
        assert_eq!(count("SELECT count(*) FROM task_archives"), 0);
    }

    #[test]
    fn v27_preserves_reported_cost_without_fabricating_tokens() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..26] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 26).unwrap();
        conn.execute_batch(
            r#"
            INSERT INTO tasks(id,team,title,prompt,driver,state,created_at,updated_at,cost_usd)
            VALUES(1,'demo','未知','需求','me','running','start','start',0),
                  (2,'demo','明确为零','需求','me','running','start','start',0),
                  (3,'demo','已上报','需求','me','running','start','start',1.25);
            INSERT INTO events(ts,kind,actor,team,task_id,data)
            VALUES('start','task_state_changed','system','demo',2,'{"turn_cost_usd":0}');
        "#,
        )
        .unwrap();
        let store = Store::init(conn).unwrap();
        let conn = store.conn();
        let mut stmt = conn
            .prepare("SELECT cost_reported, cost_usd, token_usage FROM tasks ORDER BY id")
            .unwrap();
        let rows: Vec<(bool, f64, Option<String>)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            [(false, 0.0, None), (true, 0.0, None), (true, 1.25, None)]
        );
    }

    #[test]
    fn v28_keeps_existing_member_sessions_reusable() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..27] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 27).unwrap();
        conn.execute_batch(
            "INSERT INTO tasks(id,team,title,prompt,driver,state,created_at,updated_at)
             VALUES(1,'demo','下载','需求','me','running','start','start');
             INSERT INTO sessions(task_id,team,member,role,engine,cwd,created_at,updated_at,generation)
             VALUES(1,'demo','downloader','member','fake','.','start','start',1);",
        )
        .unwrap();
        let store = Store::init(conn).unwrap();
        let scoped: bool = store
            .conn()
            .query_row(
                "SELECT assignment_scoped FROM releasable_member_sessions WHERE id=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!scoped);
    }

    #[test]
    fn reopening_does_not_rerun_migrations() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sqlite");
        Store::open(&path).unwrap();
        Store::open(&path).unwrap();
    }
}
