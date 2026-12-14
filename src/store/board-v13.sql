ALTER TABLE capability_requests ADD COLUMN failure_reviewed INTEGER NOT NULL DEFAULT 0;
CREATE TABLE task_boards (
    task_id INTEGER PRIMARY KEY REFERENCES tasks(id),
    revision INTEGER NOT NULL DEFAULT 0,
    draft TEXT NOT NULL DEFAULT '[]',
    hold TEXT,
    reason TEXT
);
CREATE TABLE board_cards (
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    card TEXT NOT NULL,
    version INTEGER NOT NULL,
    spec TEXT NOT NULL,
    current INTEGER NOT NULL DEFAULT 1,
    assignment_id INTEGER REFERENCES assignments(id),
    decision_session INTEGER REFERENCES sessions(id),
    issue TEXT,
    basis TEXT,
    PRIMARY KEY(task_id,card,version)
);
CREATE UNIQUE INDEX current_card ON board_cards(task_id,card) WHERE current=1;
CREATE UNIQUE INDEX card_assignment ON board_cards(assignment_id) WHERE assignment_id IS NOT NULL;
CREATE TABLE board_drain (
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    assignment_id INTEGER NOT NULL REFERENCES assignments(id),
    PRIMARY KEY(task_id,assignment_id)
);
CREATE TABLE board_drain_requests (
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    request_id INTEGER NOT NULL REFERENCES capability_requests(id),
    PRIMARY KEY(task_id,request_id)
);

-- 尚未选人的协助卡也可依赖其他卡。沿已发布的前置关系找出收尾需要的卡片。
CREATE VIEW board_drain_cards AS
WITH RECURSIVE required(task_id,card) AS (
    SELECT c.task_id,c.card FROM board_cards c JOIN board_drain_requests r
      ON r.task_id=c.task_id AND json_extract(c.spec,'$.request_id')='c_'||r.request_id
    WHERE c.current=1
    UNION
    SELECT c.task_id,j.value FROM required r JOIN board_cards c
      ON c.task_id=r.task_id AND c.card=r.card AND c.current=1 AND c.assignment_id IS NULL
      JOIN json_each(c.spec,'$.after') j
) SELECT task_id,card FROM required;

CREATE VIEW board_held_sessions AS
SELECT s.id FROM sessions s JOIN task_boards b ON b.task_id=s.task_id
WHERE b.hold='failed' OR (b.hold='drain' AND NOT EXISTS(
    SELECT 1 FROM board_drain d JOIN assignments a ON a.id=d.assignment_id
    WHERE d.task_id=b.task_id AND a.session_id=s.id AND a.state IN ('running','waiting','blocked')
) AND NOT (s.role='dispatcher' AND EXISTS(
    SELECT 1 FROM board_cards c JOIN board_drain_cards r ON r.task_id=c.task_id AND r.card=c.card
    WHERE c.current=1 AND c.decision_session=s.id
)));

-- 历史分派保留原 ID。把已有执行与输入关系投影为第一版任务板，便于继续引用。
INSERT INTO task_boards(task_id,revision) SELECT id,1 FROM tasks;
INSERT INTO board_cards(task_id,card,version,spec,assignment_id,basis)
SELECT a.task_id,'assignment-'||a.id,1,json_object(
    'key','assignment-'||a.id,
    'brief',COALESCE(NULLIF(json_extract(a.params,'$.brief'),''),'分派 a_'||a.id),
    'done_criteria',COALESCE(NULLIF(json_extract(a.params,'$.done_criteria'),''),NULLIF(json_extract(a.params,'$.brief'),''),'分派已上报结果'),
    'member',a.member,
    'request_id',(SELECT 'c_'||c.id FROM capability_requests c WHERE c.assignment_id=a.id),
    'after',json((SELECT json_group_array(k) FROM (
        SELECT 'assignment-'||substr(j.value,3) k FROM json_each(a.params,'$.after') j
        UNION SELECT 'assignment-'||substr(json_extract(j.value,'$.from_assignment'),3) k FROM json_each(a.params,'$.inputs') j
    ))),
    'inputs',json((SELECT json_group_array(json_object('card','assignment-'||substr(json_extract(j.value,'$.from_assignment'),3),'artifact',json_extract(j.value,'$.artifact'))) FROM json_each(a.params,'$.inputs') j))
),a.id,'历史分派' FROM assignments a;

INSERT INTO board_cards(task_id,card,version,spec,issue)
SELECT task_id,'c_'||id,1,json_object(
    'key','c_'||id,'brief',COALESCE(json_extract(envelope,'$.brief'),'委派请求 c_'||id),
    'done_criteria',COALESCE(json_extract(envelope,'$.done_criteria'),'提交协助结果'),
    'request_id','c_'||id
),'升级前的待分派请求，等待用户发布或指定成员'
FROM capability_requests WHERE assignment_id IS NULL AND state='pending';
UPDATE task_boards SET draft=(SELECT json_group_array(json(spec)) FROM
    (SELECT spec FROM board_cards WHERE board_cards.task_id=task_boards.task_id AND current=1 ORDER BY rowid));
