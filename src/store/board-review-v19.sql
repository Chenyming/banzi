ALTER TABLE task_boards ADD COLUMN session_policy TEXT NOT NULL DEFAULT 'reuse';
UPDATE board_cards SET user_published=1 WHERE current=1 AND assignment_id IN
 (SELECT id FROM assignments WHERE created_by='me' OR state IN ('running','waiting','blocked','interrupted','done','failed'));
-- 旧版未获用户发布的排队卡只能留待审核。已经开始的执行保留历史。
UPDATE assignments SET state='cancelled',ended_at=datetime('now'),wait_reason='升级后等待用户审核'
 WHERE state='queued' AND id IN (SELECT assignment_id FROM board_cards WHERE current=1 AND user_published=0);
UPDATE board_cards SET current=0 WHERE current=1 AND user_published=0 AND
 (assignment_id IS NULL OR assignment_id IN (SELECT id FROM assignments WHERE state='cancelled'));
UPDATE task_boards SET hold='paused',manual_hold='paused',reason='升级后等待用户审核',manual_reason='升级后等待用户审核'
 WHERE hold IS NULL AND EXISTS(SELECT 1 FROM tasks WHERE id=task_boards.task_id AND ended_at IS NULL);
CREATE TABLE board_choices (
 task_id INTEGER NOT NULL REFERENCES tasks(id), revision INTEGER NOT NULL, card TEXT NOT NULL,
 session_id INTEGER NOT NULL REFERENCES sessions(id), member TEXT, reason TEXT,
 PRIMARY KEY(task_id,revision,card)
);
ALTER TABLE sessions ADD COLUMN mode_reason TEXT;
CREATE VIEW busy_member_sessions AS
SELECT DISTINCT t.team,a.member FROM assignments a JOIN tasks t ON t.id=a.task_id
WHERE a.state IN ('running','waiting','blocked','interrupted') OR (a.state='queued' AND a.session_id IS NOT NULL);

CREATE TABLE worktree_snapshots (
 id INTEGER PRIMARY KEY AUTOINCREMENT, task_id INTEGER NOT NULL REFERENCES tasks(id),
 assignment_id INTEGER NOT NULL REFERENCES assignments(id), head TEXT NOT NULL, tree TEXT NOT NULL, paths TEXT NOT NULL
);
CREATE TABLE snapshot_verifications (
 snapshot_id INTEGER NOT NULL REFERENCES worktree_snapshots(id), assignment_id INTEGER PRIMARY KEY REFERENCES assignments(id)
);

ALTER TABLE board_cards ADD COLUMN replay_basis TEXT;
