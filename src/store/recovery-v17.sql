-- 重启确认独立于人工暂停，旧问题的答案保留到目标会话恢复。
ALTER TABLE tasks ADD COLUMN recovery_pending INTEGER NOT NULL DEFAULT 0;
ALTER TABLE attention ADD COLUMN deferred INTEGER NOT NULL DEFAULT 0;
CREATE VIEW current_interruptions AS
SELECT c.task_id, a.id AS assignment_id FROM board_cards c
JOIN assignments a ON a.id=c.assignment_id
WHERE c.current=1 AND a.state='interrupted';
DROP VIEW board_held_sessions;
CREATE VIEW board_held_sessions AS
SELECT s.id FROM sessions s JOIN task_boards b ON b.task_id=s.task_id
JOIN tasks t ON t.id=s.task_id
WHERE t.recovery_pending=1 OR EXISTS(SELECT 1 FROM current_interruptions i WHERE i.task_id=t.id)
OR b.hold IN ('failed','interrupted','paused') OR (b.hold='drain' AND NOT EXISTS(
    SELECT 1 FROM board_drain d JOIN assignments a ON a.id=d.assignment_id
    WHERE d.task_id=b.task_id AND a.session_id=s.id AND a.state IN ('running','waiting','blocked')
) AND NOT (s.role='dispatcher' AND EXISTS(
    SELECT 1 FROM board_cards c JOIN board_drain_cards r ON r.task_id=c.task_id AND r.card=c.card
    WHERE c.current=1 AND c.decision_session=s.id
)));
