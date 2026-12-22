# banzi 运行诊断

出现问题时先记下发生时间、项目组和任务或会话 ID。在重启、重发、重载或重置熔断之前先保留现场。排障操作见 [banzi-debug](../skills/banzi-debug/SKILL.md)。

## 日志在哪里

`banzi serve` 取得数据目录的单实例锁后，向标准错误输出可读日志，同时向 `<数据目录>/logs/banzi.log` 追加 JSON Lines。命令行选项 `--data-dir` 优先于 `BANZI_DATA_DIR`，默认目录是 `~/.local/share/banzi`。普通 CLI、ACP、MCP 和独立配置编辑器不会写这个文件。不要将终端输出重定向到同一个文件。

| 记录 | 用途 | 保留方式 |
| --- | --- | --- |
| `logs/banzi.log` | 启动、请求、调度、进程、投递和轮次的时间关系 | 当前文件和 `.1` 到 `.4` 共五份，单份 20 MiB，按整行轮转，权限 `0600` |
| `teams/<组>/logs/agents/<成员>-<会话 ID>.log` | 成员进程实际写到 stderr 的错误 | 单份 10 MiB，另保留三份备份，权限 `0600` |
| `state.sqlite` | 业务事件、会话历史、投递状态与恢复依据 | 用 `tasks trace`、`tasks status` 和 `sessions log` 查询 |
| 会话 raw 和命令输出 | 核对引擎原始帧和已登记命令的完整输出 | 归档后的 raw 默认保留 90 天，详见[配置手册](configuration.md) |

默认级别为 `info`。在启动命令前加 `BANZI_LOG=debug` 查看更多请求和握手细节。日志级别在进程启动时读取，`banzi reload` 不改变它。配置加载失败可查 `daemon.failed` 前的阶段及错误码，具体错误查看终端。拿锁前的失败、Pi 安装子进程逐行进度及进程被强杀时的系统信息，优先查终端或进程托管器。

文件写入使用独立线程和 2,048 条记录的有界队列。队列满时丢弃新日志并在标准错误提示，写入恢复后用 `log.dropped.skipped` 记录丢失数量。文件无法打开或写入失败时保留标准错误输出。正常退出等待队列排空，强杀可能丢失尾部，重启时清理末尾不完整行。无法仅凭缺少日志断言请求未执行。

## 如何串起一次操作

每行有 UTC 时间 `ts`、级别 `level`、模块 `target`、本次启动的 `boot_id`。结构化诊断点用 `event` 标记，已有文本日志可按 `message` 查找。字段按实际上下文出现。

1. 先用 `task_id` 或 `assignment_id` 找到 `delivery.state`，记下 `session_id`、`generation` 和 `delivery_id`。独立对话可以直接按会话查。
2. 同一 `boot_id` 内，`request_id` 为宿主分配的请求序号，`origin` 区分本地与远程，`rpc_method` 表示已识别的操作。异步派发可能已脱离原请求。跨请求按投递 ID 追踪，跨轮次按会话及代次区分。
3. 投递进入 `in_flight` 后，按 `session_id` 与 `turn_id` 找到该轮的更新、工具、审批和终态。任务 ID 与轮次 ID 都可能形如 `t_7`，必须按字段区分。合批投递可能对应同一轮。
4. 日志只用于诊断。是否允许重发、是否已完成合并，应核对投递账本、业务事件及实际工作区。

| 事件 | 如何解释 |
| --- | --- |
| `daemon.start`、`daemon.startup`、`daemon.recovery`、`gateway.listening` | 查看 PID、版本、协议、正在执行的阶段、恢复数量以及本地和远程监听是否分别成功。安装自检期间尚不能连接 |
| `daemon.stop`、`daemon.failed`、`config.reload` | 正常返回、错误返回或重载结果。重载同时看 `ok`、`generation` 和 `broken_teams` |
| `rpc.received`、`rpc.completed`、`rpc.failed` | 常用操作的服务端处理边界。失败记录 `error_code`。其他请求成功时耗时达到一秒才记 INFO，较快的记 DEBUG。未列入操作名单的名称为 `other`。处理完成不能证明客户端已渲染 |
| `engine.launch`、`engine.launch_result`、`engine.exited` | 拉起实例、启动结果和退出。引擎未提供退出码时省略 `exit_code` |
| `prompt.received`、`delivery.state`、`prompt.submitted` | 路由入口、投递事务已提交、适配器调用已返回。提交成功只表示适配器接受调用，可能仍在内部队列中 |
| `turn.started`、`turn.first_update`、`turn.first_text` | 轮次开始、首个已记录的引擎更新、首段非空助手正文。首个更新的 `stage` 标明思考、正文、工具、计划、用量或设置。仅计引擎来源，不能据此断定已生成正文 |
| `tool.started`、`tool.completed` | 用 `start_seq` 配对同一轮的工具启动序号 `seq`。完成行的 `elapsed_ms` 从工具启动算起 |
| `attention.pending`、`attention.resolved` | 按会话卡片的 `attention_id` 查等待与解除。没有会话卡片的事项另查 `attention list` |
| `turn.completed` | `status` 区分完成、中断、超时、限额和错误。轮次耗时从开始事件计算，包含工具和人工等待，不代表供应商纯推理时间 |
| `gateway.lagged` | 连接落后，检查 `skipped` 和历史补发情况。该数字不等同于持久事件丢失数 |

## 调度没有推进

`scheduler.deferred` 在首次观测或等待原因改变时记录。一次完整调度扫描不再观察到该等待时，记录 `scheduler.cleared`。撤销、终止、进入其他等待阶段也会清除旧记录。确认实际进展要再查 `task.state`、`assignment.state` 和任务树。进程重启后重新建立去重状态。

| `reason_code` | 应核对的内容 |
| --- | --- |
| `team_unavailable` | 项目组配置。成员占用按任务检查，成员熔断按项目组检查 |
| `breaker_open`、`waiting_for_user`、`interrupted`、`recovery_pending` | 熔断、待处理、任务及恢复事件。限额导致的分派状态变更可查 `operation=LimitExceeded` |
| `board_paused`、`merging` | 任务暂停或正在合并 |
| `member_busy`、`turn_active` | 同成员其他分派、原会话尚未结束的轮次 |
| `lease_busy`、`worktree_setup` | 检出目录的使用者、工作树初始化命令和日志 |

检查是否达到任务卡上限时，查看 `tasks/get.task` 的 `card_count` 和 `max_cards`。这只限制新卡。按建议派发无效的原因见 `delegations[].reason`，派发方式见 `assignments[].dispatch_method`。

若卡片仍待分派，先查看 `tasks/get.delegations` 的 `requester`、`state` 和 `assignment`。尚未选人时没有执行分派。已有执行记录但报告尚未送达时，检查来源分派是否已结束本轮、是否在等待用户答复、重启恢复状态和投递账本。业务请求 ID 如 `c_1`，与传输层日志的请求序号分开核对。

文件日志只选取诊断字段，省略请求参数、模型正文、思考内容、工具输入输出和错误详情。项目组名、成员名和卡片标识本身也可能含内部信息。导出排障材料时只截取相关时间段并人工检查，尤其不要直接分享 raw、完整 stderr、配置文件、设备链接或数据库。
