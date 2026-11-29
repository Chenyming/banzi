ALTER TABLE tasks ADD COLUMN assignment_replay INTEGER NOT NULL DEFAULT 0;
ALTER TABLE tasks ADD COLUMN replay_template TEXT;

CREATE TABLE capability_requests (
    id INTEGER PRIMARY KEY,
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    requester_id INTEGER NOT NULL REFERENCES assignments(id),
    assignment_id INTEGER UNIQUE REFERENCES assignments(id),
    capability TEXT NOT NULL,
    args TEXT NOT NULL,
    result_schema TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending',
    deadline INTEGER,
    replay_basis TEXT,
    reason TEXT,
    notified_driver TEXT,
    delivered INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL
);
CREATE INDEX capability_requests_task ON capability_requests(task_id, id);

CREATE VIEW capability_status AS
SELECT c.*, CASE
    WHEN c.state <> 'assigned' THEN c.state
    WHEN a.state IN ('done','failed','cancelled','interrupted') THEN a.state
    ELSE 'assigned'
END AS status, a.report, a.wait_reason, a.ended_at
FROM capability_requests c LEFT JOIN assignments a ON a.id = c.assignment_id;
