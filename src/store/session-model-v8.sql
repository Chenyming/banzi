-- v7 会话协议替换了快照及精确重放格式；保留原始记录、业务历史和单调游标。
DELETE FROM snapshot_entries;
DELETE FROM session_events;
ALTER TABLE sessions ADD COLUMN turn_id TEXT;
ALTER TABLE sessions ADD COLUMN settings TEXT NOT NULL DEFAULT '{}';
ALTER TABLE snapshot_entries ADD COLUMN event_type TEXT GENERATED ALWAYS AS (json_extract(event,'$.event.type')) VIRTUAL;
ALTER TABLE snapshot_entries ADD COLUMN call_id TEXT GENERATED ALWAYS AS (json_extract(event,'$.event.call_id')) VIRTUAL;
ALTER TABLE snapshot_entries ADD COLUMN turn_id TEXT GENERATED ALWAYS AS (json_extract(event,'$.turn_id')) VIRTUAL;
ALTER TABLE snapshot_entries ADD COLUMN card_id TEXT GENERATED ALWAYS AS (coalesce(json_extract(event,'$.event.attention_id'),json_extract(event,'$.event.request_id'))) VIRTUAL;
CREATE INDEX snapshot_tool ON snapshot_entries(session_id, turn_id, call_id, seq) WHERE call_id IS NOT NULL;
CREATE INDEX snapshot_state ON snapshot_entries(session_id, event_type, card_id, seq);
