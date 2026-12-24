//! 运行记录(方案第 8 节;R-REC-*)。首版三类存储:
//!
//! | 数据 | 存储 | 模块 |
//! |---|---|---|
//! | 会话快照 | SQLite `snapshot_entries` | `router::snapshot`(因为和重放、分页绑在一起) |
//! | 原始消息流 | `logs/sessions/<任务>/<会话>.ndjson[.zst]` | [`raw`] |
//! | 业务事件 | SQLite `events` | `store::events`(类型和写入放在一起) |
//!
//! 轮次、工具调用、费用统计不建索引表,由 [`trace`] 从消息流按需计算。

pub mod raw;
pub mod redact;
pub mod trace;
