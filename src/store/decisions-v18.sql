-- 异常遮住人工暂停时保留原收尾边界。重启确认和待回答问题独立存在。
ALTER TABLE task_boards ADD COLUMN manual_hold TEXT;
ALTER TABLE task_boards ADD COLUMN manual_reason TEXT;
UPDATE task_boards SET manual_hold=hold,manual_reason=reason WHERE hold IN ('paused','drain');
UPDATE task_boards SET manual_hold='drain' WHERE hold='interrupted'
    AND EXISTS(SELECT 1 FROM board_drain d WHERE d.task_id=task_boards.task_id);
ALTER TABLE attention ADD COLUMN close_reason TEXT;
UPDATE attention SET close_reason='resolved' WHERE resolved_at IS NOT NULL;
CREATE INDEX open_task_attention ON attention(task_id,kind) WHERE resolved_at IS NULL;
CREATE VIEW pending_task_decisions AS
SELECT task_id, CASE WHEN kind='question' THEN '等待回答' ELSE '等待合并确认' END AS reason,id
FROM attention WHERE resolved_at IS NULL AND (kind='merge_confirm'
 OR (kind='question' AND session_id IS NULL AND assignment_id IS NULL));
-- 成员分支上一次通过检查的源提交。每次尝试另记入业务事件。
CREATE TABLE branch_merges (
 task_id INTEGER NOT NULL REFERENCES tasks(id), branch TEXT NOT NULL,
 source_commit TEXT NOT NULL, PRIMARY KEY(task_id,branch)
);
DROP VIEW board_held_sessions;
CREATE VIEW board_held_sessions AS
SELECT s.id FROM sessions s JOIN task_boards b ON b.task_id=s.task_id
JOIN tasks t ON t.id=s.task_id
WHERE t.state='waiting_for_me' OR t.recovery_pending=1 OR EXISTS(SELECT 1 FROM current_interruptions i WHERE i.task_id=t.id)
OR b.hold IN ('failed','interrupted','paused') OR (b.hold='drain' AND NOT EXISTS(
    SELECT 1 FROM board_drain d JOIN assignments a ON a.id=d.assignment_id
    WHERE d.task_id=b.task_id AND a.session_id=s.id AND a.state IN ('running','waiting','blocked')
) AND NOT (s.role='dispatcher' AND EXISTS(
    SELECT 1 FROM board_cards c JOIN board_drain_cards r ON r.task_id=c.task_id AND r.card=c.card
    WHERE c.current=1 AND c.decision_session=s.id
)));
