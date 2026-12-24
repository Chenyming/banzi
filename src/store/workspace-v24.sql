-- 旧工作树不自动迁移。历史任务保留第 1 次工作的真实字段。
ALTER TABLE tasks ADD COLUMN workspace_mode TEXT NOT NULL DEFAULT 'legacy';
ALTER TABLE tasks ADD COLUMN cycle INTEGER NOT NULL DEFAULT 1 CHECK(cycle>0);
ALTER TABLE tasks ADD COLUMN cycle_started_at TEXT;
UPDATE tasks SET cycle_started_at=created_at;
ALTER TABLE assignments ADD COLUMN cycle INTEGER NOT NULL DEFAULT 1;
ALTER TABLE delegations ADD COLUMN cycle INTEGER NOT NULL DEFAULT 1;
ALTER TABLE board_cards ADD COLUMN cycle INTEGER NOT NULL DEFAULT 1;
ALTER TABLE sessions ADD COLUMN cycle INTEGER;
UPDATE sessions SET cycle=1 WHERE task_id IS NOT NULL;
ALTER TABLE events ADD COLUMN cycle INTEGER;
UPDATE events SET cycle=1 WHERE task_id IS NOT NULL;
-- 只存完整检查后的文本或安全占位符，可在显式核对时重建命令档案。
ALTER TABLE tool_requests ADD COLUMN checked_output TEXT;
ALTER TABLE tool_requests ADD COLUMN origin_turn TEXT;
ALTER TABLE tool_requests ADD COLUMN origin_generation INTEGER;

CREATE TABLE task_completions (
  task_id INTEGER NOT NULL REFERENCES tasks(id), cycle INTEGER NOT NULL,
  started_at TEXT NOT NULL, ended_at TEXT, summary TEXT, event_seq INTEGER REFERENCES events(seq),
  deliverables TEXT NOT NULL, PRIMARY KEY(task_id,cycle)
);
INSERT INTO task_completions
SELECT t.id,1,t.created_at,t.ended_at,t.summary,
  (SELECT MAX(seq) FROM events WHERE task_id=t.id AND kind='task_state_changed' AND json_extract(data,'$.state')='done'),
  (SELECT json_group_array(f.value) FROM assignments a,json_each(a.report,'$.artifacts') f WHERE a.task_id=t.id)
FROM tasks t WHERE t.state='done';
UPDATE session_prompts SET retry_allowed=0 WHERE session_id IN (
 SELECT s.id FROM sessions s JOIN tasks t ON t.id=s.task_id WHERE s.closed_at IS NOT NULL OR t.ended_at IS NOT NULL
);
CREATE TABLE task_requirements (
  id INTEGER PRIMARY KEY, task_id INTEGER NOT NULL REFERENCES tasks(id), cycle INTEGER NOT NULL,
  text TEXT NOT NULL, done_criteria TEXT, created_at TEXT NOT NULL
);
CREATE TABLE task_archives (
  task_id INTEGER PRIMARY KEY REFERENCES tasks(id),
  revision INTEGER NOT NULL DEFAULT 1, saved INTEGER NOT NULL DEFAULT 0,
  manifest TEXT NOT NULL DEFAULT '{}', planned TEXT NOT NULL DEFAULT '{}', writing INTEGER NOT NULL DEFAULT 0,
  error TEXT, warning TEXT, pending INTEGER NOT NULL DEFAULT 0
);
-- 仅保存追加顺序和来源键，载荷只从原始 session_events 读取。
CREATE TABLE archive_order (
  id INTEGER PRIMARY KEY, task_id INTEGER NOT NULL REFERENCES tasks(id),
  session_id INTEGER NOT NULL, seq INTEGER NOT NULL, boundary INTEGER NOT NULL DEFAULT 0, UNIQUE(session_id,seq)
);
CREATE INDEX archive_order_task ON archive_order(task_id,id);
CREATE TRIGGER task_workspace AFTER INSERT ON tasks WHEN NEW.workspace_mode='independent' BEGIN
  INSERT INTO task_archives(task_id) VALUES(NEW.id);
END;
CREATE TRIGGER assignment_cycle AFTER INSERT ON assignments BEGIN
  UPDATE assignments SET cycle=(SELECT cycle FROM tasks WHERE id=NEW.task_id) WHERE id=NEW.id;
END;
CREATE TRIGGER delegation_cycle AFTER INSERT ON delegations BEGIN
  UPDATE delegations SET cycle=(SELECT cycle FROM tasks WHERE id=NEW.task_id) WHERE id=NEW.id;
END;
CREATE TRIGGER board_card_cycle AFTER INSERT ON board_cards BEGIN
  UPDATE board_cards SET cycle=(SELECT cycle FROM tasks WHERE id=NEW.task_id) WHERE rowid=NEW.rowid;
END;
CREATE TRIGGER session_cycle AFTER INSERT ON sessions WHEN NEW.task_id IS NOT NULL BEGIN
  UPDATE sessions SET cycle=(SELECT cycle FROM tasks WHERE id=NEW.task_id) WHERE id=NEW.id;
  UPDATE task_archives SET revision=revision+1 WHERE task_id=NEW.task_id;
END;
CREATE TRIGGER session_archive AFTER INSERT ON session_events
WHEN EXISTS(SELECT 1 FROM sessions s JOIN task_archives a ON s.task_id=a.task_id WHERE s.id=NEW.session_id)
BEGIN
  INSERT INTO archive_order(task_id,session_id,seq)
    SELECT task_id,id,NEW.seq FROM sessions WHERE id=NEW.session_id;
  UPDATE task_archives SET revision=revision+1 WHERE task_id=(SELECT task_id FROM sessions WHERE id=NEW.session_id);
END;
CREATE TRIGGER session_closed_archive AFTER UPDATE OF closed_at ON sessions
WHEN NEW.task_id IS NOT NULL AND OLD.closed_at IS NOT NEW.closed_at BEGIN
  -- 同一会话恢复后仍要保留上次中断位置，不可事后放行当时缺少结束事件的输出。
  UPDATE archive_order SET boundary=1 WHERE NEW.closed_at IS NOT NULL
    AND session_id=NEW.id AND seq=NEW.last_seq;
  UPDATE task_archives SET revision=revision+1 WHERE task_id=NEW.task_id;
END;
CREATE TRIGGER event_cycle AFTER INSERT ON events WHEN NEW.task_id IS NOT NULL BEGIN
  UPDATE events SET cycle=coalesce(
    (SELECT cycle FROM sessions WHERE id=NEW.session_id),
    (SELECT cycle FROM assignments WHERE id=NEW.assignment_id),
    -- 无卡的整理草稿可能在后续轮次才审阅，归属取自原提议。
    CASE WHEN NEW.kind='memory_decided' THEN (
      SELECT cycle FROM events WHERE kind='memory_proposed' AND task_id=NEW.task_id
        AND json_extract(data,'$.id')=json_extract(NEW.data,'$.proposal') ORDER BY seq LIMIT 1
    ) END,
    (SELECT cycle FROM tasks WHERE id=NEW.task_id)
  ) WHERE seq=NEW.seq;
  UPDATE task_archives SET revision=revision+1 WHERE task_id=NEW.task_id;
END;

-- 手动提交只记入本地操作记录，不触发被提交档案的再次写入。
CREATE TABLE task_commits (
  task_id INTEGER NOT NULL REFERENCES tasks(id), cycle INTEGER NOT NULL,
  preview TEXT NOT NULL, paths TEXT NOT NULL, message TEXT NOT NULL, oid TEXT NOT NULL,
  created_at TEXT NOT NULL, PRIMARY KEY(task_id,cycle,preview)
);

-- 重发只能回到原会话原执行，实时判定，不能仅依赖旧版存储的 retry_allowed。
CREATE VIEW live_task_deliveries AS
SELECT p.id FROM session_prompts p
JOIN sessions s ON s.id=p.session_id JOIN tasks t ON t.id=s.task_id
LEFT JOIN assignments a ON a.id=p.assignment_id
WHERE s.cycle=t.cycle AND s.closed_at IS NULL AND NOT s.user_closed
  AND s.generation=p.generation AND t.ended_at IS NULL AND p.answer_to IS NULL
  AND (p.assignment_id IS NULL OR (a.session_id=s.id AND a.cycle=t.cycle AND a.state IN ('running','waiting','blocked')))
  AND NOT (s.role='superagent' AND t.driver='me' AND json_extract(p.prompt,'$.source')='system');

-- 启动失败也要保留首条输入。只有显式重试原请求时才消费，不参与调度与恢复。
CREATE TABLE member_inputs (
 task_id INTEGER NOT NULL REFERENCES tasks(id), cycle INTEGER NOT NULL, key TEXT NOT NULL,
 params TEXT NOT NULL, PRIMARY KEY(task_id,cycle,key)
);
