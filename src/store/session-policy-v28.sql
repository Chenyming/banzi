-- 首次绑定时固定，之后修改成员策略不影响正在进行或等待恢复的分派。
ALTER TABLE sessions ADD COLUMN assignment_scoped INTEGER NOT NULL DEFAULT 0
    CHECK (assignment_scoped IN (0,1));
CREATE INDEX scoped_sessions ON sessions(id) WHERE assignment_scoped=1 AND user_closed=0;
CREATE INDEX assignments_session_state ON assignments(session_id,state);

-- 上报完成时工具应答和当前轮的用量仍可能在途。只有全部收尾才能释放。
CREATE VIEW releasable_member_sessions AS
SELECT s.id, s.assignment_scoped
FROM sessions s
WHERE s.role='member' AND s.user_closed=0 AND s.turn='idle'
  AND NOT EXISTS (
    SELECT 1 FROM assignments a WHERE a.session_id=s.id
      AND (a.state IN ('queued','running','waiting','blocked')
           OR (a.state='interrupted' AND EXISTS (
             SELECT 1 FROM current_interruptions i WHERE i.assignment_id=a.id))))
  AND NOT EXISTS (
    SELECT 1 FROM session_prompts p WHERE p.session_id=s.id AND p.state IN ('pending','queued','in_flight'))
  AND NOT EXISTS (
    SELECT 1 FROM attention n WHERE n.session_id=s.id AND n.resolved_at IS NULL AND n.kind IN ('permission','question'));
