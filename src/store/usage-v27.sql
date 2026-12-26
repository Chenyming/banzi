-- 跨轮次汇总互斥的 Token 计数，保留未上报和明确为零的区别。
ALTER TABLE tasks ADD COLUMN token_usage TEXT;
ALTER TABLE tasks ADD COLUMN cost_reported INTEGER NOT NULL DEFAULT 0;
UPDATE tasks SET cost_reported=1 WHERE cost_usd>0 OR EXISTS (
    SELECT 1 FROM events e WHERE e.task_id=tasks.id AND json_extract(e.data,'$.turn_cost_usd') IS NOT NULL
);
