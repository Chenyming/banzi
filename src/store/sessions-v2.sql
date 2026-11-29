-- 增量事件和合并快照分开,二者与 sessions.last_seq 在同一事务提交。
CREATE TABLE session_events (
 session_id INTEGER NOT NULL REFERENCES sessions(id), seq INTEGER NOT NULL, event TEXT NOT NULL,
 PRIMARY KEY(session_id, seq)
) WITHOUT ROWID;
ALTER TABLE sessions ADD COLUMN turn TEXT NOT NULL DEFAULT 'idle';
ALTER TABLE sessions ADD COLUMN merge_boundary INTEGER NOT NULL DEFAULT 1;
ALTER TABLE attention ADD COLUMN title TEXT NOT NULL DEFAULT '';
CREATE TABLE session_prompts (
 id INTEGER PRIMARY KEY AUTOINCREMENT, session_id INTEGER NOT NULL REFERENCES sessions(id), prompt TEXT NOT NULL
);
CREATE INDEX session_prompts_session ON session_prompts(session_id,id);
CREATE TABLE metadata (key TEXT PRIMARY KEY, value TEXT NOT NULL);
