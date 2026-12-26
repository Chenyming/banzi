-- 只标记首条任务消息，技能在实际投递前按实例及最新授权解析。
ALTER TABLE session_prompts ADD COLUMN preload_skills INTEGER NOT NULL DEFAULT 0;

-- 用户主动替换的实例与崩溃中断分开。保留旧会话、卡片和历史，不能被恢复流程重新排队。
CREATE TABLE role_reloads (
  session_id INTEGER PRIMARY KEY REFERENCES sessions(id),
  assignment_id INTEGER UNIQUE REFERENCES assignments(id),
  waiting INTEGER NOT NULL DEFAULT 1
);
DROP VIEW current_interruptions;
CREATE VIEW current_interruptions AS
SELECT c.task_id, a.id AS assignment_id FROM board_cards c
JOIN assignments a ON a.id=c.assignment_id
WHERE c.current=1 AND a.state='interrupted'
  AND NOT EXISTS(SELECT 1 FROM role_reloads r WHERE r.assignment_id=a.id);

-- 只冻结这个任务本轮的这个位置。等待指令期间不自动派发或为它补发摘要。
CREATE VIEW roles_awaiting_input AS
SELECT s.task_id,s.cycle,s.member FROM role_reloads r JOIN sessions s ON s.id=r.session_id
WHERE r.waiting AND s.task_id IS NOT NULL;
CREATE TRIGGER role_explicit_prompt AFTER INSERT ON session_prompts
WHEN json_extract(NEW.prompt,'$.source')='me' BEGIN
  UPDATE role_reloads SET waiting=0 WHERE waiting AND session_id IN (
    SELECT old.id FROM sessions old JOIN sessions target ON target.id=NEW.session_id
    WHERE old.task_id=target.task_id AND old.cycle=target.cycle AND old.member=target.member
      AND old.id<target.id);
END;
CREATE TRIGGER role_explicit_dispatch AFTER INSERT ON assignments
WHEN NEW.dispatch_method<>'target_hint' BEGIN
  UPDATE role_reloads SET waiting=0 WHERE waiting AND session_id IN (
    SELECT s.id FROM sessions s JOIN tasks t ON t.id=s.task_id
    WHERE s.task_id=NEW.task_id AND s.cycle=t.cycle AND s.member=NEW.member);
END;
