-- 待处理项的投递记录,不替代业务审计事件。
CREATE TABLE attention_events (seq INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, item TEXT NOT NULL);
-- 迁移时保留已有待处理项的当前状态作为续传基线;之后每次变更保存快照。
ALTER TABLE sessions ADD COLUMN stop_reason TEXT;
ALTER TABLE sessions ADD COLUMN turn_error TEXT;
