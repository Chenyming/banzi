# banzi 运行诊断

出现异常时，先记录发生时间、项目组与任务/会话 ID，再保留现场进行排查。可配合仓库技能 [banzi-debug](../../skills/banzi-debug/SKILL.md) 使用。

---

## 1. 日志与状态存储位置

`banzi serve` 取得数据目录单实例锁后，向 stderr 输出可读日志，同时向 `<数据目录>/logs/banzi.log` 追加 JSON Lines（`--data-dir` 优先于 `BANZI_DATA_DIR`，默认 `~/.local/share/banzi`）。

| 记录源 | 用途 | 保留策略与查询方式 |
|---|---|---|
| `logs/banzi.log` | 启动、RPC、调度、进程、投递与轮次时间关系 | 单份 20 MiB × 5 份轮转，权限 `0600` |
| `teams/<组>/logs/agents/<成员>-<会话 ID>.log` | 带队人进程 stderr，普通成员、直接对话与管理员禁用独立 stderr 文件 | 单份 10 MiB × 4 份轮转，权限 `0600` |
| `state.sqlite` | 业务事件、会话历史、投递账本与恢复依据 | `banzi tasks trace` / `tasks status` / `sessions log` |
| `teams/<组>/logs/sessions/<任务>/<会话>.ndjson[.zst]` | 带队人的原始协议帧，普通成员仅保存协议定位 | 压缩后的原始日志默认保留 90 天，由 `[records].raw_retention_days` 控制 |
| `sessions/<会话>/raw.ndjson[.zst]` | 普通任务外直接对话的协议定位 | 仅可识别的帧类型、方法与数字 ID，按原始日志策略清理 |
| `sessions/<会话>/conversation.ndjson` | 普通任务外直接对话的脱敏会话事件 | 独立核对序号与已写前缀，清理诊断帧不影响本档案 |
| `teams/<组>/memory/conversations/<会话>.ndjson` | 本组管理员的脱敏会话事件 | 无 raw 文件，无历史续接，写档失败先核对已有文件 |
| `teams/<组>/tasks/<任务>/.banzi/tools/` | 登记命令的已检查日志 | 按请求 ID 查找 `r_*.log` |
| `teams/<组>/tasks/<任务>/.banzi/conversations/` | 按成员保存的统一事件 | 按 `(session_id,seq)` 核对，随任务保留 |
| `skill-sources/<来源>/` | 全局导入的 Git 来源 | 核对来源绑定和上次成功导入的提交，保留当前发布版本 |
| `teams/<组>/runtime/<成员>/synced-skills/<快照标识>/` | 按技能短名存放[实例固定的副本](../architecture/workspace-and-records.md#skill-snapshots) | 从实例清单核对版本，不按目录时间猜测。确认已无引用后方可回收 |

按[草稿工具归档规则](../api/event-model.md#memory-reference)，草稿调用的参数、结果、错误和增量不进入对话档案或诊断日志。核查本组收件箱与业务事件时使用 `proposal_id` 和修订号。诊断文件缺少载荷并不能说明调用未发生。

### 任务档案异常

- `archive.error` 出现时保留任务根、Git 公共目录、`HEAD`、`.banzi/` 和相关公共文件。运行 `banzi tasks check-archive t_1` 补齐可验证的事件与快照。末行残缺、文件改动或 SQLite 历史不全时，先从可靠副本核对。
- 发布中断后，核对命令只比对已确认的版本并补记可验证结果。遇到冲突保留现场，不再次复制成果，也无需重做已生效的完成或重开。
- `archive.warning` 可提示部分流或日志因中断、超限而被遮盖。参照[档案脱敏](../api/event-model.md#archive-redaction)判断影响。SQLite、stderr 和原始协议帧需要单独保护。

### 日志开关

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

<a id="memory"></a>

## 4. 记忆查阅、归档与对话

### 先核对范围与来源

先用只读命令核对本组挂载、块同步状态和条目。下例假设项目组 `demo` 已挂载 `release`，其中有 `checklist.md`。按实际名称替换。

```sh
banzi memory blocks demo
banzi memory search demo "发布" --block release
banzi memory read demo release checklist
```

- **用户查得到，成员看不到**　依次检查[项目组、岗位、模板与任务的范围](configuration.md#记忆-memory)，再核对分派引用。组级 CLI 查询不能代表具体会话的权限。检查是否已废弃、隔离、来源离线或索引超限。`search_only` 默认只提供简介。
- **收件箱与正式版本不同**　草稿不进入正式检索。用 `banzi memory list demo` 和 `banzi memory draft demo <草稿ID>` 检查本组候选、目标和基线。共享条目只发布预览中的内容。

### 核对工作台状态

| 现象 | 核对方法 |
|---|---|
| 引用未展开或重复 | 按[记忆参考事件](../api/event-model.md#memory-reference)对照线上 `(session, seq)` 与档案 `(session_id, seq)`，检查轮次、`call_id`、条目版本和覆盖范围。区分候选、同轮合并与主动重读。向适配器投递后的送达结果另查账本 |
| 管理员找不到草稿 | 核对本组 `inbox/`、有效块、目标和来源任务的 `cycle`。已关闭的稿由本组用户从正式版本查[采纳来源](../memory/design.md#draft-lifecycle)，已丢弃的稿只留操作记录。其他挂载组只能查阅正式内容 |
| 草稿已过期 | 先核对草稿修订和正式版本。普通编辑只改候选。通过[三方合并预览](../memory/design.md#baseline)核对冲突，明确更新基线后再预览归档。目标卸载时保留原稿，可另选可写目标 |
| 发布中断，归档尚待核对 | 运行 `banzi memory request reconcile '{"team":"demo"}'`，按报告核对记忆块、分支、提交和每个文件。先备份其他改动，再分别用 `git diff <提交> -- <路径>` 和 `git diff --cached <提交> -- <路径>` 对照工作树和暂存区。人工核实并处理差异后重新核对归档。不要整库重置或再次发布 |
| 归档已生效，远端未更新 | 分开检查 `archived`、`push_state` 和 `sync_state`。用户获取远端后，分叉按[分支合并流程](../memory/blocks-and-git.md#git-merge)处理，合并后另行推送。远端包含待推提交才可清除待推状态，不重复归档 |
| Dreaming 中断 | 仍在运行时重订当前会话查看覆盖范围。结束或重启后查本组已入箱草稿，用户重新选择范围。无独立进度清单，不从 NDJSON 重放 |
| 管理员对话已结束 | 按[会话类别](../architecture/workspace-and-records.md#conversation-archives)定位脱敏档案，核对末行完整性和序号。原生诊断流的保留期与任务的 `check-archive` 不适用于无任务档案。管理员关闭后不恢复、不重放，检查已保存的本组草稿和回执 |
| 管理员档案写入失败 | 保留原文件和 SQLite 数据。修复路径或文件后在管理员栏选择「重新核对档案」，也可运行 `banzi memory request reconcile '{"team":"demo"}'`，不会重发消息 |

<a id="role-reload"></a>
<a id="role-diagnostics"></a>

## 5. 角色与技能变更

先核对目标项目、成员 ID、任务或直接对话、变更前后的会话 ID。磁盘配置、daemon 已生效配置和实例启动快照可能不同。详见[检查与重载](configuration.md#检查与重载)及[只读技能库](configuration.md#skills-library)。

| 现象 | 核对方法 |
|---|---|
| 项目显示配置异常 | [项目进入 `broken_teams`](../architecture/config-and-skills.md#broken-teams) 后，实例可查看、可停止，不能启动或重载。差异未知时不得当作已生效。修复并成功重读后，再比较实例启动快照 |
| 保存后实例仍使用旧模型或提示词 | 检查保存结果、`config.reload` 和 `broken_teams`。独立编辑器保存后须执行 `banzi reload`。查看运行实例的配置差异，需要替换时主动重载角色 |
| 更新来源后没有变化 | 检查仓库、分支、包根目录、已提交版本及导入结果。只改其他包或只变提交号不会触发提示。更换来源绑定后须重新导入 |
| 角色显示技能缺失 | 检查已选 `source/name` 是否改名或已删除。改选或移除，并核对预加载项。原实例仍保留旧副本 |
| 直接对话看不到技能 | 查看[有效通道](../architecture/sessions-and-prompts.md#skill-access)。引擎没有原生技能也不能接收 Banzi 工具时，只能使用显式预加载的正文 |
| 取消授权后仍能看到旧正文 | 检查角色配置是否生效，并核对后续读取和新注入是否被拦截。已进入上下文的正文和已挂载目录可能留在原实例内，需停止或重载该实例 |
| 重载被拒绝 `rejected` | 本次未停止目标。若错误为 `stale_target`，重新查询实例及差异，防止误停已替换的会话 |
| 旧实例已停止 `start_failed` | 没有新活动会话。按实例核对错误、档案和工作文件。管理员出现 `archive_error` 时保留唯一数据与临时目录，修复后选择「重新核对档案」，成功后再手动启动 |
| 重载后原分派未继续 | 这是主动重载的预期结果。核对中断记录及外部操作实际结果。旧消息和审批不转投。任务内可重新发消息或明确派卡，直接对话和管理员只接受用户发起的新操作 |

### 追踪来源刷新和实例重载

沿用[结构化日志](#2-请求与轮次追踪方法)的 `boot_id`、`request_id` 与 `rpc_method` 串联请求。按事件名筛选刷新与重载日志。排查批量重载时逐项核对，不以一次 RPC 成功推断各实例均已重载。

| 方法与日志事件 | 诊断信息 |
|---|---|
| `skills/refresh` / `skills.refresh` | 来源名、刷新前后提交、增删改数量、耗时、结果和失败代码。失败时注明是否保留同一绑定的上次快照 |
| `roles/reload` / `role.reload` | 项目、成员、原会话及适用的任务与 `cycle`、逐项结果、耗时。成功关联新会话，失败注明阶段和错误代码 |

不记录凭据、带认证信息的仓库地址、`expected`、规则和技能正文、管理员对话或未脱敏的工具参数。

> 导出诊断材料前检查原始日志、配置文件、设备连接链接与数据库。排除凭据、草稿、私有依据、管理员对话和其他无关资料。已脱敏的档案仍可能含项目私有内容。
