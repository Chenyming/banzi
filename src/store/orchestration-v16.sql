-- 只有用户明确允许，才能在原会话无法恢复时启动空上下文。
ALTER TABLE assignments ADD COLUMN allow_fresh INTEGER NOT NULL DEFAULT 0;
ALTER TABLE task_boards ADD COLUMN merging INTEGER NOT NULL DEFAULT 0;
DROP VIEW board_held_sessions;
CREATE VIEW board_held_sessions AS
SELECT s.id FROM sessions s JOIN task_boards b ON b.task_id=s.task_id
WHERE b.hold IN ('failed','interrupted') OR (b.hold='drain' AND NOT EXISTS(
    SELECT 1 FROM board_drain d JOIN assignments a ON a.id=d.assignment_id
    WHERE d.task_id=b.task_id AND a.session_id=s.id AND a.state IN ('running','waiting','blocked')
) AND NOT (s.role='dispatcher' AND EXISTS(
    SELECT 1 FROM board_cards c JOIN board_drain_cards r ON r.task_id=c.task_id AND r.card=c.card
    WHERE c.current=1 AND c.decision_session=s.id
)));
