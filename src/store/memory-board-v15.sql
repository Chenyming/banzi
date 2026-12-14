-- 终态后用户发布的整理卡使用任务板版本，独立于业务分派和工作树清理。
ALTER TABLE board_cards ADD COLUMN curation_state TEXT CHECK(curation_state IN ('queued','starting','running','done','failed'));
ALTER TABLE board_cards ADD COLUMN curation_session INTEGER REFERENCES sessions(id);
ALTER TABLE board_cards ADD COLUMN curation_started TEXT;

-- 已有提炼记录也保留在板上。旧版可能先后使用不同的管理员，保留各次记录。
UPDATE task_boards SET revision=revision+1 WHERE task_id IN (SELECT task_id FROM curator_runs);
WITH RECURSIVE names(task_id,member,card) AS (
    SELECT task_id,member,'memory-'||length(member)||'-'||member FROM curator_runs
    UNION ALL
    SELECT n.task_id,n.member,n.card||'_' FROM names n
    WHERE EXISTS(SELECT 1 FROM board_cards b WHERE b.task_id=n.task_id AND b.card=n.card)
)
INSERT INTO board_cards(task_id,card,version,spec,basis,user_published,curation_state,curation_session,curation_started,issue)
SELECT r.task_id,n.card,b.revision,
       json_object('key',n.card,'member',r.member,'brief','整理任务记忆','done_criteria','完成提炼，有价值的经验提交草稿'),
       '用户请求记忆整理',1,r.state,r.session_id,r.started_at,r.error
FROM curator_runs r JOIN task_boards b ON b.task_id=r.task_id JOIN names n ON n.task_id=r.task_id AND n.member=r.member
WHERE NOT EXISTS(SELECT 1 FROM board_cards c WHERE c.task_id=n.task_id AND c.card=n.card);
DROP TABLE curator_runs;
CREATE INDEX board_curation_queue ON board_cards(curation_state,task_id) WHERE current=1 AND curation_state IS NOT NULL;
CREATE UNIQUE INDEX board_curation_session ON board_cards(curation_session) WHERE curation_session IS NOT NULL;
