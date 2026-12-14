-- 手动驱动的运行中协助需要用户发布。既有未绑定信封按未授权处理。
ALTER TABLE board_cards ADD COLUMN user_published INTEGER NOT NULL DEFAULT 0;
-- 旧任务保留原产物路径，避免移动已交付的文件或修改历史消息。
ALTER TABLE tasks ADD COLUMN legacy_artifacts INTEGER NOT NULL DEFAULT 0;
UPDATE tasks SET legacy_artifacts=1;
CREATE INDEX board_decision ON board_cards(decision_session,card) WHERE decision_session IS NOT NULL;

-- 收尾时把审查和续接的前置工作一并纳入。
DROP VIEW board_drain_cards;
CREATE VIEW board_drain_cards AS
WITH RECURSIVE edges(task_id,card,dep) AS (
    SELECT c.task_id,c.card,j.value FROM board_cards c,json_each(c.spec,'$.after') j
    WHERE c.current=1 AND c.assignment_id IS NULL
    UNION ALL
    SELECT c.task_id,c.card,j.value FROM board_cards c,json_each(c.spec,'$.review_of') j
    WHERE c.current=1 AND c.assignment_id IS NULL
    UNION ALL
    SELECT task_id,card,json_extract(spec,'$.continue_of') FROM board_cards
    WHERE current=1 AND assignment_id IS NULL AND json_extract(spec,'$.continue_of') IS NOT NULL
), required(task_id,card) AS (
    SELECT c.task_id,c.card FROM board_cards c JOIN board_drain_requests r
      ON r.task_id=c.task_id AND json_extract(c.spec,'$.request_id')='c_'||r.request_id
    WHERE c.current=1
    UNION
    SELECT r.task_id,e.dep FROM required r JOIN edges e ON e.task_id=r.task_id AND e.card=r.card
) SELECT task_id,card FROM required;

CREATE INDEX assignment_creation_events ON events(assignment_id,seq) WHERE kind='assignment_created';
