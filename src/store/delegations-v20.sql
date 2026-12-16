-- 统一委派。消息内容和协助方式由同一份信封提供。
DROP VIEW capability_status;
ALTER TABLE capability_requests RENAME TO delegations;
ALTER TABLE delegations DROP COLUMN capability;
ALTER TABLE delegations DROP COLUMN args;
ALTER TABLE delegations DROP COLUMN result_schema;
ALTER TABLE delegations DROP COLUMN deadline;
ALTER TABLE delegations DROP COLUMN replay_basis;
ALTER TABLE delegations ADD COLUMN mode TEXT GENERATED ALWAYS AS (coalesce(json_extract(envelope,'$.mode'),'assist')) VIRTUAL;
CREATE VIEW delegation_status AS
SELECT c.*, CASE
    WHEN c.state <> 'assigned' THEN c.state
    WHEN a.state IN ('done','failed','cancelled','interrupted') THEN a.state
    ELSE 'assigned'
END AS status, a.report, a.wait_reason, a.ended_at
FROM delegations c LEFT JOIN assignments a ON a.id = c.assignment_id;
DROP TABLE snapshot_verifications;
DROP TABLE worktree_snapshots;
ALTER TABLE task_boards DROP COLUMN session_policy;
