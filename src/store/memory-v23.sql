ALTER TABLE tasks ADD COLUMN memory TEXT;

-- 分支、权威来源和项目组分别隔离。复核记录保留历史，最新一次失败不覆盖核实时间。
CREATE TABLE memory_reviews (
  id INTEGER PRIMARY KEY,
  team TEXT NOT NULL, block TEXT NOT NULL, binding TEXT NOT NULL, entry TEXT NOT NULL,
  fingerprint TEXT, checked TEXT NOT NULL, verified TEXT, result TEXT NOT NULL
);
CREATE INDEX memory_reviews_entry ON memory_reviews(team,block,binding,entry,id);
CREATE TABLE memory_schedules (binding TEXT PRIMARY KEY, started INTEGER NOT NULL);
ALTER TABLE board_cards ADD COLUMN memory_block TEXT;
ALTER TABLE board_cards ADD COLUMN memory_review TEXT;
