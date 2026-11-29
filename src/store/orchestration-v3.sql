-- 直接写入审阅检查点、命令执行快照。追加迁移,保持现有数据库可升级。
ALTER TABLE assignments ADD COLUMN checkpoint_start TEXT;
ALTER TABLE assignments ADD COLUMN checkpoint_end TEXT;
ALTER TABLE tool_requests ADD COLUMN execution TEXT NOT NULL DEFAULT '{}';
