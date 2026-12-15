# banzi 编排与记忆异常路径复核

2026-12-14，复现基线为 `f54a67d` 加当时未提交工作区，客户端协议 v20，SQLite v17。接续[上轮 R1 至 R8](2026-12-13-post-refactor-review.md)。**R9 至 R16 共 8 项已落实。当前客户端协议 v21，SQLite v18，外置适配器协议 v4。** 各条保留修复前现象与验收条件，链接指向当前实现。修复与复核经过见[循环复核记录](#循环复核记录)。

本轮保留同任务同成员固定工作树、任务级产物、成员单实例及独立配置重载。未增加重试、执行快照或新的记忆存储。升级时同步更新 daemon、CLI 和 Web。使用现有数据库可顺序执行 [v18 迁移](../../src/store/decisions-v18.sql)。

修复前复用[任务流程测试环境](../../tests/task_flow.rs)，以 fake 引擎、真实 Git 和 SQLite 运行 9 个临时探针。重启由同一数据库重建服务并调用 `recover_on_start` 模拟。Git 写入失败通过在独立测试仓库中占用索引锁触发。探针运行成功表示观察到下列行为。未覆盖真实模型和操作系统断电。

## R9　P0　旧分派的提交意图会提交新版本的半成品

`audit_old_commit_after_redo`。A1 上报完成，在 `git add` 时遇到索引锁，调用返回失败。解除锁后中断 A1，修改卡片发布 A2，在同一工作树写入“A2 改了一半”。模拟重启，已进入历史的 A1 从 `Interrupted` 变为 `Done`，最新 Git 提交标题为“A1 第一次上报”，文件内容却来自 A2。当前 A2 为 `Interrupted`。

[上报](../../src/orchestrator/assign_flow.rs)在 Git 操作前登记意图，失败时保留。[启动核对](../../src/orchestrator/recovery.rs)在任务恢复确认前调用 [git add -A](../../src/workspace/worktree.rs)，只核对原会话等信息，未确认该执行仍在当前板上、工作树是否已被后续执行使用。[方案第 9 节](../design/banzi-03-方案设计与实现.md)对未完成提交的补做缺少边界。

**已确认**　保留同一任务同一成员的共享工作树。重启时一律不补做 Git 提交。已提交且归属明确时只补记事实，未提交时标记中断并保留现场。已撤销或替换的执行清除失效意图并保留历史。无法核实时通知用户。

运行中自动提交失败时暂停本任务推进，保留报告和未提交改动。用户手动处理后可确认完成或重新执行。禁止自动重试、回滚或新增文件快照。

- [x] 连续重启两次，旧意图不会提交新文件或把历史执行误标为完成。可确认的已完成提交只补记一次。

## R10　P0　归档失败后丢弃草稿仍会留下有效记忆

`audit_memory_commit_error`。批准一条全局草稿，在 Git 索引被占用时归档返回失败。释放锁后直接丢弃，返回成功且审核凭据为 `false`。正式正文仍可读取，索引内容进入记忆注入。重启后文件仍在，另有 1 条未结清的 `memory_decide` 意图。

[归档](../../src/memory.rs)先写正文与索引，再执行 Git。丢弃时[直接记凭据并删除草稿](../../src/memory.rs)。[决策入口](../../src/orchestrator/task_flow.rs)允许前一次失败未核对完便处理下一次决定。[启动核对](../../src/orchestrator/recovery.rs)遇到相反凭据只保留冲突。违反[未完成审核退回待审和丢弃不写正式条目](../memory-system.md)的约定。

**已确认**　采用方案 A。运行中失败和重启统一核对。已确认提交时只补齐凭据与完成记录。未完成时安全回退本次正文和索引写入，退回待审核并通知用户。无法安全回退时保留现场，依据归档意图隔离异常条目，暂停该条目的读取、检索和 prompt 注入，直到用户处理冲突。其余记忆、项目任务记录和派发历史照常可用。不增加审核快照或独立数据库。

- [x] 验证新建、修订、外部冲突和已提交未记凭据。未处理的归档副作用存在时不可报告丢弃成功。丢弃后和重启后均不得读取、检索或注入已丢弃的内容。

## R11　P1　恢复中断会解除已有人工暂停点

`audit_drain_crash`。A 运行，B 排队依赖 A。设暂停点，仅 A 属于收尾集合。停止 A 后 `hold` 从 `drain` 变为 `interrupted`。恢复 A 后 `hold=null`，收尾集合仍有 A。A 完成后 B 直接启动，用户尚未重新发布。

[中断处理](../../src/orchestrator/db.rs)覆盖已有暂停原因，[恢复操作](../../src/orchestrator/recovery.rs)清空中断标记。与[暂停点规则](../design/banzi-06-任务看板.md)不符。上一轮测试覆盖了 daemon 重启时保留暂停，单成员退出走另一条路径。

**已确认**　人工暂停、当前执行中断、失败待处理及重启待确认独立判定。保留原收尾集合，恢复异常只解除对应限制。仅用户明确继续推进才能解除人工暂停。收尾期间新增的必需协助由用户决定是否纳入。

- [x] 分别在 `drain` 和 `publish_only` 下验证成员退出和 daemon 重启。恢复后仍遵守原暂停范围，CLI 与 Web 显示一致。

## R12　P1　请求方中断期间取消协助，恢复后持续等待

`audit_cancel_help_during_interrupt`。A 在等 B，A 中断后用户取消 B。原样发布、恢复 A、再次发布并多次调度。A 仍为 `Waiting`，B 对应请求已 `Cancelled`，`hold=null`，`delivered=0` 且 `failure_reviewed=0`。

[取消判定](../../src/orchestrator/db.rs)仅考虑运行、等待、受阻的请求方。[发布](../../src/orchestrator/board.rs)只在 `hold=failed` 时确认失败。[回送](../../src/orchestrator/capabilities.rs)一直等待该确认。

**已确认**　采用方案 B。当前有效请求方中断时保留原协助清单和已到达结果。协助失败、超时或取消均暂停自动推进，即使用户主动取消也须重新发布任务板。协助执行中断时由用户恢复或重排。按请求独立记录待确认结果。

- [x] 取消协助后仅恢复请求方不得回送。用户重新发布、请求方恢复、结果收齐且其余限制解除后一次性汇总回送。覆盖先恢复和先发布两种顺序，移除请求方后禁止回送。

## R13　P1　恢复入口允许跳过尚未回答的问题

`audit_recover_question` 和 `audit_unanswered_after_restart`。superagent 调用 `ask_me` 后任务等待回答。直接调用 `tasks/recover` 返回 `Running`，新分派可启动，问题仍开放。重启后先新增排队项，仅确认重启恢复也会启动该项，旧问题仍未回答。

[恢复入口](../../src/orchestrator/recovery.rs)接受所有 `WaitingForMe`，[恢复写入](../../src/orchestrator/recovery.rs)清空等待原因。[Web](../../web/src/pages/task.tsx)对所有这类任务显示“恢复任务”。[任务状态机](../design/banzi-03-方案设计与实现.md)把多种等待归入同一状态，没有明确并存时的解除规则。

**已确认**　采用方案 A。superagent 的 `ask_me` 暂停整个任务的自动分派、排队启动和自动唤醒。已运行成员可收尾，用户可查看、编辑和主动干预。普通成员提问或受阻只限制相应分派。

提问由回答解除，合并确认由同意或拒绝解除，限额需调整后明确恢复。重启确认、superagent 退出恢复、人工暂停各自处理。`tasks/recover` 不得跳过提问或合并确认。

- [x] 分别验证先回答后恢复、先恢复后回答、多个未答问题及合并确认并存。仅当所有适用限制解除后才能自动推进。

## R14　P1　中断期间合并后，恢复产生的新提交无法再次合并

`audit_merge_recover`。A 已在成员分支提交第一轮文件，中断后用户合并，基准分支已包含该文件。恢复同一分派，写第二个文件并上报完成。成员分支有第二次提交，基准分支无该文件。再次合并返回“没有待合并的成员分支”。

[合并标记](../../src/orchestrator/merge_flow.rs)覆盖 `interrupted`，[恢复](../../src/orchestrator/recovery.rs)复用原记录并保留 `merged_at`，[分支选择](../../src/orchestrator/decision/mod.rs)因此跳过该成员。

**已确认**　按任务和成员分支支持多次增量合并。结合上次成功合并的提交与 Git 实际历史判断新增成果。每次独立记录成员、提交 ID、时间和检查结果。成员正在执行时禁止合并，失败、中断及任务终态仍可手动合并。

续接采用方案 A，允许 `continue_of` 指向已合并的分派。保留同任务、同成员和允许续接的执行状态要求，复用原工作树和分支，新建执行记录。此决定取代[上轮 R4](2026-12-13-post-refactor-review.md)中禁止续接已合并来源的限制。

- [x] 验证中断后合并再恢复、合并后续接两条路径。有新增提交可再次合并，无变化时不重复合并。检查失败仍可重新检查，同一批次内同一分支只处理一次。

## R15　P2　取消任务后提问和合并确认无法关闭

`audit_cancel_question` 和 `audit_cancel_merge`。分别在等待回答、等待合并确认时取消任务。两种待办仍在未处理列表，回答或拒绝均返回“任务已经结束”，待办仍然开放。

[终态清理](../../src/orchestrator/task_flow.rs)只筛选带取消选项的恢复待办，另行处理协助请求。[应答](../../src/orchestrator/task_flow.rs)拒绝已结束任务的提问与合并确认。

**已确认**　任务进入终态时，在同一事务内关闭失效业务待办，提交后通知客户端。涵盖提问、权限请求、协助、合并确认、任务恢复、任务限额及任务异常提醒。终止失效的权限请求，保留手动合并入口。重排时只关闭失效项。独立记忆审核和项目组级熔断继续保留。

关闭原因区分用户处理 `resolved`、任务结束 `task_ended`、操作被替换 `superseded`、会话结束导致请求失效 `session_ended`。保留历史和审计记录。

- [x] 验证应答与取消并发、移除问题来源卡片及再次重启。失效项不再出现在未处理列表，仍有效的待办不受影响。

## R16　P2　自动提交缺少任务和分派标识

`audit_merge_recover` 的第二次提交标题仅为“完成”。[需求 R-WS-3](../design/banzi-02-需求设计.md)要求带任务和分派标识，[方案](../design/banzi-03-方案设计与实现.md)给出具体格式。[正常上报](../../src/orchestrator/assign_flow.rs)和[恢复](../../src/orchestrator/recovery.rs)均只传入摘要。

**已确认**　仅规范 banzi 自动创建的提交。成员自行提交和历史提交保持原样。无文件变化时不创建空提交，完整执行报告保留在 SQLite。以下为确认的格式示例。

```text
banzi(t_12/a_35): 完成用户登录接口

Member: backend
Card: login-api
Card-Version: 3
Status: done
```

```text
banzi(t_12/a_36): 登录接口集成测试未通过

Member: backend
Card: login-api
Card-Version: 4
Status: failed
```

```text
merge(t_12/backend): 合并成员开发成果

Member: backend
Source-Commit: 8f32b1c...
```

- [x] 以相同摘要执行两次，Git 历史可区分来源。核对失败提交和增量合并元数据。R9 恢复核对同时检查执行归属及 Git 实际状态，禁止仅凭标题认定提交成功。

## 循环复核记录

2026-12-14。以下为修复后的验证，新增用例见[异常路径固定回归](../../tests/task_flow/recheck.rs)，原有用例见[任务流程测试](../../tests/task_flow.rs)。

| 轮次 | 检查范围 | 发现与处理 |
|---|---|---|
| 1 | 将原先 9 个探针改为断言修复后的行为 | 首次续接测试仍在等待 fake 的原轮次结束。测试关闭已完成的实例并单独等待该会话结束，再验证续接。旧恢复测试改为预先创建真实提交，核对启动时只补记一次 |
| 2 | 恢复与不同暂停原因交错，用户操作与进程退出并发 | 补查限额、主会话退出和未答问题并存、两种协助处理顺序、取消与回答竞争。任务恢复资格由后端返回，Web 不再根据提示文字猜测。定向 28 项通过 |
| 3 | 提交归属、记忆索引、合并状态在各入口的一致性 | 提交核对增加卡片版本和完整消息验证。正文修订及直接修订索引均可安全回退。任务查询、看板、单分派结果、交接摘要和整理材料共用 Git 合并状态核对。补查提问与合并确认并存、仅发布后成员退出。定向 5 项通过 |
| 4 | 浏览器实际发送 Diff 批注、分派取消及旧数据升级 | 批注曾提交分派 ID 和已移除的 `workdir`。改为发送当前卡片 key，重建含前端资源的 daemon 后实际发送并验收续接。取消受阻分派会使问题失效。旧版归档意图与丢弃凭据矛盾时，依据凭据定位并隔离残留内容，人工恢复正文和索引后再次核对。定向 3 项通过 |

### 验收依据

| 编号 | 当前实现与关键断言 | 代表测试 |
|---|---|---|
| R9 | [提交核对](../../src/orchestrator/commit.rs)仅在原上报路径写 Git。旧版本不接管新文件，无法核对时等待用户，工作树仍脏时拒绝结算 | `audit_old_commit_after_redo`、`audit_confirm_after_two_restarts`、`recovery_finishes_commit_and_memory_decision_exactly_once` |
| R10 | [归档恢复](../../src/memory/recovery.rs)核对 Git 内容与草稿。保留冲突现场，隐藏目标及索引链接。共享索引有未核对的修改时防止其他归档带入，其他内容可继续读取 | `audit_memory_commit_error`、`audit_memory_revision`、`revision_memory_partial_commit_and_conflict`、`audit_legacy_discard` |
| R11 | [恢复](../../src/orchestrator/recovery.rs)只解除相应限制，保留人工暂停和收尾集合 | `audit_drain_crash`、`audit_publish_only_exit`、`revision_restart_preserves_manual_pause_and_publish_only` |
| R12 | [发布](../../src/orchestrator/board.rs)按请求确认待处理结果。无论先恢复还是先发布，确认且收齐后只回送一次 | `audit_cancel_help_during_interrupt`、`revision_interrupted_requester`、`revision_remove_requester_keeps_running_helper` |
| R13 | [待办处理](../../src/orchestrator/task_flow.rs)在事务内重算任务级等待。仅恢复或仅回答一个问题不能解除其他限制 | `audit_recover_question`、`audit_unanswered_after_restart`、`revision_question_after_restart`、`audit_question_and_merge`、`audit_limit_recovery`、`audit_exit_while_question_open` |
| R14 | [增量合并](../../src/orchestrator/merge_flow.rs)以通过检查的源提交和基准分支历史判断。恢复和续接后有新增提交可合并。已包含但检查失败仍须检查 | `audit_merge_recover`、`revision_merge_notice_survives_failed_check`、`terminal_merge_stops_at_failed_check_without_reopening_task`、[浏览器批注续接](../../web/tests/daemon.e2e.mjs) |
| R15 | [待办清理](../../src/orchestrator/db.rs)与业务变更一起提交。终态失效、来源替换、会话结束、正常处理可区分，保留独立审核、熔断与历史 | `audit_cancel_question`、`audit_cancel_merge`、`audit_superseded_question`、`audit_cancel_blocked_assignment`、`audit_concurrent_cancel_answer` |
| R16 | [提交说明](../../src/orchestrator/decision/mod.rs)使用任务与执行标识。相同摘要的成功和失败提交可区分，合并注明成员和源提交 | `audit_merge_recover`、`recovery_finishes_commit_and_memory_decision_exactly_once` |

### 最后一轮复核

2026-12-14。再次核对任务板、Git、待办和记忆归档的交叉路径，**R9 至 R16 未发现新的可复现问题**。连续两次重启时，旧分派不提交新版本文件。人工暂停期间即使同一成员先退出、daemon 再重启，恢复后也只有原收尾集合可以推进。两项加强断言单独复跑通过，未重复计数。

| 检查项 | 结果 |
|---|---|
| `cargo test --offline --no-fail-fast -- --test-threads=5 --skip bundled_pi_processes_share_a_cold_cache_without_node_on_path` | 268 通过，0 失败，14 默认忽略，1 显式排除。含本轮新增 19 项 |
| `cargo clippy --offline --all-targets`、`cargo fmt --all -- --check`、`python3 script/check-layers.py`、`git diff --check` | 全部通过 |
| Web `npm test`、`npm run build` | 12 项通过，生产构建成功 |
| 重建 daemon 后运行 `npm run test:e2e`、`npm run test:config` | Chrome 与 daemon 联调通过，独立配置页通过 |

### 验证边界

- Rust 集成测试使用 fake 引擎、真实 Git 与 SQLite。重启通过重建服务并复用数据库模拟。另用含暂停、收尾集合、已处理和未处理待办的 v17 内存库执行 v18 迁移，核对人工暂停、未决事项、关闭原因和外键。
- 浏览器使用 Chrome 与本地 daemon。CLI 与 Web 共用服务端任务状态。浏览器联调覆盖发布、批注续接、终态合并、工作树清理和记忆审核，未逐个复演所有组合故障。
- 未模拟断电，未运行真实模型专项。按已有决定跳过[内置 Pi 冷缓存测试](2026-12-13-pi-cold-start.md)。专项验收仍按[原跟踪表](2026-12-13-orchestration-tracker.md#p2-3)独立记录。
