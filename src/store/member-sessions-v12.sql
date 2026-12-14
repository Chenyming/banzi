-- 旧任务继续进入执行阶段。保留已经落盘的用户文件和业务历史。
UPDATE tasks SET state='running',wait_reason=NULL WHERE state IN ('planning','awaiting_plan');
UPDATE attention SET resolved_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),resolved_by='system',
    answer='{"option":"obsolete"}' WHERE kind IN ('plan_approval','plan_tampered') AND resolved_at IS NULL;
DELETE FROM intents WHERE kind='plan_write';
ALTER TABLE tasks DROP COLUMN plan_approval;
ALTER TABLE tasks DROP COLUMN plan_approved;
ALTER TABLE sessions ADD COLUMN user_closed INTEGER NOT NULL DEFAULT 0;
CREATE INDEX assignments_member_state ON assignments(member,state,task_id);
CREATE VIEW members_with_unfinished_assignments AS
    SELECT DISTINCT t.team,a.member FROM assignments a JOIN tasks t ON t.id=a.task_id
    WHERE a.state IN ('queued','running','waiting','blocked');
CREATE TABLE member_port_slots (
    team TEXT NOT NULL,
    member TEXT NOT NULL,
    slot INTEGER NOT NULL UNIQUE CHECK(slot BETWEEN 0 AND 454),
    PRIMARY KEY(team,member)
) WITHOUT ROWID;
