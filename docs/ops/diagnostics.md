# banzi 运行诊断

出现异常时，先记录发生时间、项目组与任务/会话 ID，再保留现场进行排查。可配合仓库技能 [banzi-debug](../../skills/banzi-debug/SKILL.md) 使用。

---

## 1. 日志与状态存储位置

`banzi serve` 取得数据目录单实例锁后，向 stderr 输出可读日志，同时向 `<数据目录>/logs/banzi.log` 追加 JSON Lines（`--data-dir` 优先于 `BANZI_DATA_DIR`，默认 `~/.local/share/banzi`）。

| 记录源 | 用途 | 保留策略与查询方式 |
|---|---|---|
| `logs/banzi.log` | 启动、RPC、调度、进程、投递与轮次时间关系 | 单份 20 MiB × 5 份轮转，权限 `0600` |
| `teams/<组>/logs/agents/<成员>-<会话 ID>.log` | 成员进程 stderr 原始输出 | 单份 10 MiB × 4 份轮转，权限 `0600` |
| `state.sqlite` | 业务事件、会话历史、投递账本与恢复依据 | `banzi tasks trace` / `tasks status` / `sessions log` |
| `teams/<组>/logs/sessions/<任务>/<会话>.ndjson[.zst]` | 任务内引擎原始协议帧 | 压缩后的原始日志默认保留 90 天，由 `[records].raw_retention_days` 控制 |
| `teams/<组>/tasks/<任务>/.banzi/tools/` | 登记命令的已检查日志 | 按请求 ID 查找 `r_*.log` |
| `teams/<组>/tasks/<任务>/.banzi/conversations/` | 按成员保存的统一事件 | 按 `(session_id,seq)` 核对，随任务保留 |

当 `tasks status` 显示 `archive.error` 时，先保留现场，核对任务根、Git 公共目录、`HEAD` 与 `.banzi/`。使用 `banzi tasks check-archive t_1` 显式检查并补齐可验证的完整事件前缀和缺失快照。若末行残缺、文件被手改或 SQLite 历史不全，需先从可靠副本核对恢复，系统不会覆盖未知内容。已生效的重开或完成无需再执行。若提示发布中断，先保留当前公共文件。核对只按目标文件与确认前后两个版本的摘要决定是否补记发布，内容不符时保留待核对状态，不会重新复制成果。`archive.warning` 可提示某些流或日志因中断、超限等原因被遮盖，SQLite、stderr 和原始协议帧需要单独保护。

- 启动前设置 `BANZI_LOG=debug` 可输出详细请求与握手诊断（仅启动时读取）。
- 日志写入使用独立线程与 2048 条有界队列；队列满时丢弃新行并在恢复后记录 `log.dropped.skipped`。

---

## 2. 请求与轮次追踪方法

每条结构化日志包含 UTC 时间 `ts`、级别 `level`、模块 `target`、本次启动 `boot_id` 与结构化字段 `event`：

1. 用 `task_id` 或 `assignment_id` 定位 `delivery.state`，获取 `session_id`、`generation` 与 `delivery_id`。
2. 在同一 `boot_id` 内通过 `request_id`、`origin` 与 `rpc_method` 跟踪接口边界；投递进入 `in_flight` 后通过 `session_id` 与 `turn_id` 关联该轮次的事件、工具与终态。
3. **最终状态以数据库为准**：是否允许重发或已完成发布，须核对投递账本、业务事件及实际工作区。

### 关键结构化事件

| 事件名 | 诊断含义 |
|---|---|
| `daemon.start` / `daemon.startup` / `daemon.recovery` / `gateway.listening` | PID、协议版本、恢复计数以及本地/远程监听结果 |
| `daemon.stop` / `daemon.failed` / `config.reload` | 退出原因、配置重载 `ok` / `generation` / `broken_teams` |
| `rpc.received` / `rpc.completed` / `rpc.failed` | 服务端处理耗时与失败 `error_code` |
| `engine.launch` / `engine.launch_result` / `engine.exited` | 实例拉起结果与进程退出状态 |
| `prompt.received` / `delivery.state` / `prompt.submitted` | 路由接收、投递事务提交与适配器受理状态 |
| `turn.started` / `turn.first_update` / `turn.first_text` / `turn.completed` | 轮次阶段耗时与终态原因 |
| `tool.started` / `tool.completed` | 通过 `start_seq` 配对同一轮内的工具调用耗时 |
| `attention.pending` / `attention.resolved` | 待处理项 `attention_id` 的挂起与解除 |
| `gateway.lagged` | 客户端连接落后导致的跳过计数 |

---

## 3. 调度阻塞排查（`scheduler.deferred`）

调度器在首次观测到等待或等待原因变化时记录 `scheduler.deferred`，恢复推进或解除时记录 `scheduler.cleared`。

| `reason_code` | 核对目标 |
|---|---|
| `team_unavailable` | 项目组配置是否损坏、成员是否被占用或熔断 |
| `breaker_open` / `waiting_for_user` / `interrupted` / `recovery_pending` | 熔断列表、待处理项、中断状态与重启待确认状态 |
| `board_paused` | 任务看板的暂停范围 |
| `member_busy` / `turn_active` | 同任务同成员其他活动分派或尚未结束的对话轮次 |
| `lease_busy` | 成员执行占用或目录租约冲突 |

- **达卡片上限**：查看 `tasks/get` 中 `task.card_count` 与 `task.max_cards`。
- **建议派发未命中**：查看 `delegations[].reason` 与 `assignments[].dispatch_method`。
- **报告未送达**：核对来源分派是否仍在运行/等待提问、投递账本状态以及重启恢复状态。

> 导出诊断材料前须自行检查并剔除原始日志、配置文件、设备连接链接或数据库中的敏感凭据信息。
