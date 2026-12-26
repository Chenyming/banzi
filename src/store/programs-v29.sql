-- 执行快照只保存指纹和实际入口，不保存展开后的参数和环境。
ALTER TABLE tool_requests ADD COLUMN trigger TEXT;
ALTER TABLE tool_requests ADD COLUMN program TEXT;
ALTER TABLE tool_requests ADD COLUMN program_sha256 TEXT;
ALTER TABLE tool_requests ADD COLUMN error TEXT;
ALTER TABLE tool_requests ADD COLUMN result TEXT;
CREATE INDEX pending_programs ON tool_requests(assignment_id,trigger,id) WHERE state IN ('queued','running');

-- 完成检查和最终上报之间仍需阻止并发命令和重复完成请求。
ALTER TABLE assignments ADD COLUMN checking_done INTEGER NOT NULL DEFAULT 0 CHECK (checking_done IN (0,1));
CREATE VIEW busy_hook_sessions AS
SELECT DISTINCT a.session_id AS id FROM assignments a
WHERE a.session_id IS NOT NULL AND ((a.preparing AND a.state='queued') OR a.checking_done
    OR EXISTS (SELECT 1 FROM tool_requests r WHERE r.assignment_id=a.id AND r.trigger IS NOT NULL AND r.state IN ('queued','running')));
DROP VIEW releasable_member_sessions;
CREATE VIEW releasable_member_sessions AS
SELECT s.id, s.assignment_scoped
FROM sessions s
WHERE s.role='member' AND s.user_closed=0 AND s.turn='idle' AND NOT EXISTS(SELECT 1 FROM busy_hook_sessions h WHERE h.id=s.id)
  AND NOT EXISTS (
    SELECT 1 FROM assignments a WHERE a.session_id=s.id
      AND (a.state IN ('queued','running','waiting','blocked')
           OR (a.state='interrupted' AND EXISTS (
             SELECT 1 FROM current_interruptions i WHERE i.assignment_id=a.id))))
  AND NOT EXISTS (
    SELECT 1 FROM session_prompts p WHERE p.session_id=s.id AND p.state IN ('pending','queued','in_flight'))
  AND NOT EXISTS (
    SELECT 1 FROM attention n WHERE n.session_id=s.id AND n.resolved_at IS NULL AND n.kind IN ('permission','question'));
