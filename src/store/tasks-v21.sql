ALTER TABLE tasks ADD COLUMN max_cards INTEGER NOT NULL DEFAULT 20 CHECK(max_cards>0);
ALTER TABLE tasks ADD COLUMN max_turns INTEGER NOT NULL DEFAULT 50 CHECK(max_turns>0);
ALTER TABLE tasks ADD COLUMN hint_dispatch INTEGER NOT NULL DEFAULT 0;
ALTER TABLE assignments ADD COLUMN dispatch_method TEXT NOT NULL DEFAULT 'explicit';
CREATE INDEX delegation_task_binding ON delegations(task_id, assignment_id);
CREATE VIEW card_counts AS SELECT t.id,
 (SELECT count(*) FROM assignments a WHERE a.task_id=t.id) +
 (SELECT count(*) FROM delegations d WHERE d.task_id=t.id AND d.assignment_id IS NULL)
 AS used FROM tasks t;
