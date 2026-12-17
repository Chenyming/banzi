ALTER TABLE task_boards ADD COLUMN paused INTEGER NOT NULL DEFAULT 0;
-- 使用稳定的卡片键，委派在绑定执行人前后共用一条记录。
CREATE TABLE card_controls (
  task_id INTEGER NOT NULL REFERENCES tasks(id), card TEXT NOT NULL,
  paused INTEGER NOT NULL DEFAULT 0, released INTEGER NOT NULL DEFAULT 0,
  brief TEXT, criteria TEXT, changed_at TEXT,
  PRIMARY KEY(task_id,card)
);
CREATE TABLE card_phases (
  task_id INTEGER NOT NULL REFERENCES tasks(id), card TEXT NOT NULL,
  state TEXT NOT NULL, at TEXT NOT NULL
);
CREATE INDEX card_phases_task ON card_phases(task_id,card);
ALTER TABLE assignments ADD COLUMN preparing INTEGER NOT NULL DEFAULT 0;

-- 正在输出的轮次按原始投递结算，即使执行者已在该轮中上报完成。
CREATE VIEW session_binding AS
SELECT s.id, CASE WHEN s.turn_id IS NOT NULL THEN
  (SELECT p.assignment_id FROM session_prompts p WHERE p.session_id=s.id AND p.generation=s.generation AND p.turn_id=s.turn_id ORDER BY p.id LIMIT 1)
ELSE (SELECT a.id FROM assignments a WHERE a.session_id=s.id AND a.state IN ('queued','running','waiting','blocked') ORDER BY a.id DESC LIMIT 1)
END AS assignment_id FROM sessions s;
