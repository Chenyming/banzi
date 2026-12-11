ALTER TABLE sessions ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE session_prompts ADD COLUMN generation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE session_prompts ADD COLUMN assignment_id INTEGER REFERENCES assignments(id);
ALTER TABLE session_prompts ADD COLUMN turn_id TEXT;
ALTER TABLE session_prompts ADD COLUMN answer_to TEXT;
ALTER TABLE session_prompts ADD COLUMN reason TEXT;
ALTER TABLE session_prompts ADD COLUMN state TEXT NOT NULL DEFAULT 'queued'
 CHECK (state IN ('pending','queued','in_flight','acknowledged','uncertain','fenced'));
CREATE INDEX deliveries_ready ON session_prompts(session_id,generation,state,id);
CREATE TABLE delivery_history (
 seq INTEGER PRIMARY KEY,
 delivery_id INTEGER NOT NULL REFERENCES session_prompts(id),
 state TEXT NOT NULL, reason TEXT, turn_id TEXT, generation INTEGER NOT NULL, reviewed INTEGER NOT NULL DEFAULT 0,
 ts TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
);
CREATE TRIGGER delivery_created AFTER INSERT ON session_prompts BEGIN
 INSERT INTO delivery_history(delivery_id,state,reason,turn_id,generation)
 VALUES(NEW.id,NEW.state,NEW.reason,NEW.turn_id,NEW.generation);
END;
CREATE TRIGGER delivery_changed AFTER UPDATE OF state ON session_prompts
 WHEN OLD.state<>NEW.state BEGIN
 INSERT INTO delivery_history(delivery_id,state,reason,turn_id,generation)
 VALUES(NEW.id,NEW.state,NEW.reason,NEW.turn_id,NEW.generation);
END;
ALTER TABLE session_prompts ADD COLUMN batch_id INTEGER;
ALTER TABLE session_prompts ADD COLUMN batch_prompt TEXT;
ALTER TABLE capability_requests ADD COLUMN envelope TEXT;
CREATE TABLE operation_keys (
 task_id INTEGER NOT NULL REFERENCES tasks(id), operation TEXT NOT NULL,
 key TEXT NOT NULL, params TEXT NOT NULL, result_id TEXT NOT NULL,
 PRIMARY KEY(task_id,operation,key)
);
ALTER TABLE delivery_history ADD COLUMN published INTEGER NOT NULL DEFAULT 0;
CREATE INDEX unpublished_deliveries ON delivery_history(seq) WHERE published=0;
ALTER TABLE session_prompts ADD COLUMN retry_of INTEGER REFERENCES session_prompts(id);
ALTER TABLE session_prompts ADD COLUMN retry_allowed INTEGER NOT NULL DEFAULT 0;
CREATE UNIQUE INDEX delivery_retry ON session_prompts(retry_of) WHERE retry_of IS NOT NULL;
DROP INDEX snapshot_state;
ALTER TABLE snapshot_entries DROP COLUMN card_id;
ALTER TABLE snapshot_entries ADD COLUMN card_id TEXT GENERATED ALWAYS AS
 (coalesce(json_extract(event,'$.event.attention_id'),json_extract(event,'$.event.delivery_id'),json_extract(event,'$.event.request_id'))) VIRTUAL;
CREATE INDEX snapshot_state ON snapshot_entries(session_id,event_type,card_id,seq);
CREATE TRIGGER delivery_generation_changed AFTER UPDATE OF generation ON sessions
 WHEN NEW.generation<>OLD.generation BEGIN
 UPDATE session_prompts SET state='fenced',reason='目标实例已换代'
 WHERE session_id=NEW.id AND generation<>NEW.generation AND state IN ('pending','queued');
 UPDATE session_prompts SET state='uncertain',reason='目标实例已换代，原投递待核查'
 WHERE session_id=NEW.id AND generation<>NEW.generation AND state='in_flight';
END;
