-- 管理员位置没有任务外键，不保留可恢复的历史。批次进度只在活动会话的内存里。
CREATE UNIQUE INDEX current_memory_curator ON sessions(team)
  WHERE role='memory_curator' AND closed_at IS NULL;
ALTER TABLE tasks ADD COLUMN template_memory TEXT;
ALTER TABLE tasks ADD COLUMN rendered_template INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tasks ADD COLUMN creation_key TEXT;
ALTER TABLE tasks ADD COLUMN creation_fingerprint TEXT;
CREATE UNIQUE INDEX task_creation_key ON tasks(team,creation_key) WHERE creation_key IS NOT NULL;

-- 任务外会话逐条核对。关闭清理不能先于内容验证。
CREATE TABLE conversation_archives(
  session_id INTEGER PRIMARY KEY REFERENCES sessions(id), saved INTEGER NOT NULL DEFAULT 0,
  fingerprint TEXT, error TEXT, retired INTEGER NOT NULL DEFAULT 0
);
CREATE TRIGGER conversation_created AFTER INSERT ON sessions WHEN NEW.task_id IS NULL BEGIN
  INSERT INTO conversation_archives(session_id) VALUES(NEW.id);
END;
DROP TABLE memory_schedules;
