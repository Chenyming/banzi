# banzi 编排重构后复评

2026-12-13，基线为 `f54a67d` 加当时未提交的工作区，客户端协议 v19，SQLite v16。对照[原跟踪表](2026-12-13-orchestration-tracker.md)、[需求](../design/banzi-02-需求设计.md)、[方案](../design/banzi-03-方案设计与实现.md)、[编排设计](../design/banzi-06-任务编排.md)和[记忆设计](../memory-system.md)。

**2026-12-14 已落实 R1 至 R8 的代码和文档变更，客户端协议 v20，SQLite v17。** P0 共 1 项，P1 共 4 项，P2 共 3 项。各条先记录复评时观察到的行为，再列出确认后的验收条件。R4 改为允许续接已取消的分派，R6 降至 P2。

保留现有任务板、成员单实例、同任务同成员固定工作树、失败成果可合并、配置独立重载及任务级产物。优先修正恢复与协助的状态转换。当前普通待办、重启确认和任务板暂停可同时存在，解除其中一项时需要保留其余约束。

## 验证范围

复用 `tests/task_flow.rs` 的测试环境，使用 fake 引擎、临时 Git 仓库和 SQLite 运行了 9 个临时探针。重启场景使用同一数据库构建新服务并调用 `recover_on_start`，未模拟操作系统杀进程。原探针用于记录修改前的现象。修复后的固定回归见文末，复评与修复的验收结果分别记录。此前的 [Pi 冷启动](2026-12-13-pi-cold-start.md)仍单独跟踪。

## P0

### R1　回答旧提问可以绕过重启恢复确认

`question_after_restart` 中，同一成员有一条运行、一条排队，superagent 提问后模拟重启。仅回答旧问题并调度，任务从 `WaitingForMe` 变为 `Running`，两条分派为 `[Interrupted, Running]`，superagent 未运行。此时显式恢复报“任务不是等待恢复状态”。下一条执行已能写入同一个工作树。

[重启处理](../../src/orchestrator/recovery.rs#L50)和[回答待办](../../src/orchestrator/task_flow.rs#L1029)共用 `WaitingForMe`，后者未校验等待原因。`MergeConfirm` 使用同一分支，仅静态核对。

- [x] daemon 重启后，所有未结束的业务任务持久化独立的 `recovery_pending` 标记。用户可查看现场、回答旧问题、编辑和发布任务板、新增排队分派或取消任务。回答只记录，暂缓投递。禁止启动业务成员、自动唤醒 superagent 或自动回送协助结果。
- [x] 用户显式恢复时只处理当前发布卡片。优先恢复原会话，新建会话须经用户明确同意。解除重启限制后，重启前已有的人工暂停仍然有效。

## P1

### R2　原样发布丢失中断恢复入口

`republish_loses_recover` 中，A 中断，B 等待 A。原样发布后 `hold=None`，A 仍为 `Interrupted`，B 仍为 `Queued`，显式恢复被拒绝。`probe_interrupted_helper` 中，协助成员中断后原样发布，请求方仍为 `Waiting`，协助请求为 `Interrupted`，同样无法恢复。

原[发布逻辑](../../src/orchestrator/board.rs#L818)仅在 `failed` 时标记已审核失败，随后清除所有暂停原因。[恢复入口](../../src/orchestrator/recovery.rs#L279)却依赖 `interrupted` 暂停标志。[编排设计](../design/banzi-06-任务编排.md#L76)对普通中断与协助中断还分别规定了恢复和失败汇总两种行为，修复后的选择条件见下文。

- [x] 采用方案 A。发布后按当前发布卡片重新计算待处理中断。只要有一项未处理，整个任务保持暂停，包括无依赖的独立卡。已运行的成员可收尾。
- [x] “仅发布”保留暂停和未变卡片的恢复入口。“发布并恢复”显式恢复保留的中断执行。原会话不可恢复时按 R8 请求许可。取消任务时保留现场。
- [x] 修改中断卡片时保留旧分派历史，新版本重新排队。删除卡片即放弃该执行，保留工作树和历史。明确重做时沿用原工作树，新建执行记录和会话。已移除或替换的分派不再参与恢复。

### R3　请求方中断会取消仍在执行的协助成员

`probe_interrupted_requester` 中，A 等待 B，B 正在运行。停止 A 的实例后调度，A 变为 `Interrupted`，B 和请求均变为 `Cancelled`。

[分派状态](../../src/orchestrator/assignment.rs#L33)将中断计为终态。[协助核对](../../src/orchestrator/capabilities.rs#L530)据此判定请求方已结束，并[停止协助成员](../../src/orchestrator/capabilities.rs#L716)。与[允许在途成员收尾](../design/banzi-03-方案设计与实现.md#L890)冲突。

- [x] 请求方中断时保留协助关系。未派发请求和排队项原地等待，运行中的协助成员允许收尾。保留已完成结果，暂缓回送。失败交用户处理。
- [x] 恢复请求方时沿用原等待关系。经用户同意使用新会话恢复时提供必要上下文。结果齐全且满足回送条件后只投递一次。
- [x] 重做或删除请求方时结束旧请求，解除等待关系，停止旧结果回送。仅服务于旧请求且尚未启动的协助卡随之撤销，发布前在影响预览中展示。保留已执行的协助卡、记录、工作树及产物。新版可通过 `inputs` 引用成果，不自动重发请求或判断成果适用性。取消整个任务时停止所有在途成员。

### R4　统一续接规则，允许续接已取消的分派

`invalid_continue` 中，取消 A，添加续接 A 的 B 和独立的 C。预检返回 `valid=true`、`errors=[]`，发布成功，B 在派发时才报错，C 已产生排队分派。

[预检](../../src/orchestrator/board.rs#L609)检查成员和合并状态，[派发解析](../../src/orchestrator/dispatch_role.rs#L47)检查终态，[实际分派](../../src/orchestrator/assign_flow.rs#L258)只接受已完成或失败的来源。

- [x] 采用方案 A。预检、正式发布和派发共用 `continue_of` 判定。允许续接 `Done`、`Failed` 和 `Cancelled`。原复现场景中 B 应能正常续接 A，A 的取消记录不变。
- [x] 任务板可规划尚未分派或仍在排队、运行、等待、阻塞的来源，续接须等来源结束。遇到 `Interrupted` 先按 R2 处理中断。~~已合并的来源禁止续接。~~ 此限制已由 [R14](2026-12-14-orchestration-recheck.md) 撤销。
- [x] 续接限同一任务、同一成员，复用工作树并新建分派记录。以成员不匹配的来源验证静态错误整批拒绝，保留草稿，不新增发布版本或分派。

### R5　恢复记忆审核时可能归档审核后改动的内容

`memory_replay_edited_draft` 通过故障注入模拟批准意图已落库、尚未写入正式记忆时崩溃。手动修改测试草稿的 `content.md` 后重启，审核凭据为 `Some(true)`，正式记忆包含修改后的正文。触发需在该窗口内改变草稿，本次未观察到普通审核会自行修改内容。

[审阅意图](../../src/orchestrator/task_flow.rs#L1173)仅记录提议 ID 和决定。[恢复](../../src/orchestrator/recovery.rs#L106)未找到凭据时重新[读取当前草稿](../../src/memory.rs#L644)。原文冲突检查无法证明候选内容仍与用户审阅时一致。

- [x] 审核未完成时退回待审核，保留草稿并通知用户重新审核。即使草稿未变也不得自动继续归档。不新增审核内容快照或摘要机制。
- [x] 已部分写入但尚未提交时，仅安全回退本次写入。外部修改导致冲突时保留现场并提示用户。已确认 Git 提交成功时只补齐完成记录，避免重复提交。

## P2

### R6　手动清理会移除 Git 忽略文件

`probe_ignored_files` 在成员工作树创建被 `.gitignore` 忽略的 `local-note.txt`。任务结束后文件仍在，用户执行清理后返回成功，文件消失。只涉及主动清理，未发现终态自动删除。

[干净检查](../../src/workspace/git.rs#L56)使用 `git status --porcelain`，[清理](../../src/workspace/cleanup.rs#L53)直接移除工作树。[Web 提示](../../web/src/pages/task.tsx#L295)承诺保留未提交改动，用户可能据此认为本地忽略文件也会保留。

- [x] 采用方案 A。沿用 Git 干净判定，不增加忽略文件扫描、备份或二次确认。清理前明确提示工作树中的 Git 忽略文件也会被永久删除，包括环境配置和构建缓存。
- [x] 跳过包含未提交修改或未跟踪且未忽略文件的工作树。保留成员分支、提交历史、任务记录和任务产物。

### R7　重排后同键同参重试被判冲突

`replay_after_redo` 中，直接分派 B 引用 A 的产物，得到排队分派。重做 A 后以原始参数和相同幂等键重试 B，返回“幂等键已用于不同参数”。未观察到重复创建。

[直接分派](../../src/orchestrator/assign_flow.rs#L25)先解析当前卡片，再用[绑定后的参数](../../src/orchestrator/assign_flow.rs#L161)匹配幂等键，导致相同请求随板上版本变化而改变。

- [x] 采用方案 A。在解析任务卡引用前，按规范化的原始业务请求匹配幂等键。同键同参按[协议](../api/README.md#L153)返回首次创建的分派 ID，即使该分派已取消并重新绑定。最新执行通过任务板查询。
- [x] 同键异参拒绝，不同键或无键按新请求处理。实际绑定另行保留。明确标注[协议](../api/README.md#L151)的 `from_assignment` 仅用于执行记录。

### R8　所有待办按处理结果关闭

`probe_taskwaiting_early_resolve` 中，重启后从待办选择恢复，原 superagent 会话无法恢复，服务要求确认新会话。任务仍为 `WaitingForMe`，原待办已从未处理列表消失。任务级恢复接口仍可用。

- [x] [处理待办](../../src/orchestrator/task_flow.rs#L940)时，对需要执行外部操作的待办标记“处理中”，防止重复执行。失败时保留原待办并显示原因，不自动重试。需要进一步确认时更新原待办。
- [x] [恢复操作](../../src/orchestrator/task_flow.rs#L1006)无法续用原会话时，说明已保留工作树和执行记录，提供“新建会话继续”“查看任务编排”“取消任务”。仅查看编排时保留待办。
- [x] 逐类验证下表中的关闭条件。并发操作同一待办只生效一次。

| 待办类型 | 关闭条件 |
|---|---|
| 任务恢复 | 恢复成功或任务终止 |
| 合并确认 | 合并成功或用户明确拒绝 |
| 记忆审核 | 审核成功或明确丢弃，中断按 R5 处理 |
| 权限请求 | 授权决定成功记录 |
| Agent 提问 | 回答成功记录，仍受 R1 投递限制 |
| 异常处理 | 异常已处理或用户明确忽略 |

## 修复与验证记录

[任务流程集成测试](../../tests/task_flow.rs)使用 fake 引擎及独立 Git 仓库。以下用例名统一省略 `revision_` 前缀。勾选表示已落实相应规则并完成主要回归，真实引擎仍需单独验收。

| 编号 | 固定回归 | 核对内容 |
|---|---|---|
| R1 | `question_after_restart`、`restart_preserves_manual_pause_and_publish_only` | 旧回答延后投递、排队不启动、人工暂停独立 |
| R2 | `republish_keeps_recovery`、`interrupted_helper` | 原样发布后仍能恢复，协助中断不丢失 |
| R3 | `interrupted_requester`、`remove_requester_previews_pending_help`、`remove_requester_keeps_running_helper` | 在途协助可收尾，结果暂存，未启动的孤立协助随旧请求撤销 |
| R4 | `cancelled_source_can_continue` | 成员不匹配时整批拒绝并保留草稿，修正后可续接已取消来源。另有续接状态与分支规则单元测试 |
| R5 | `memory_replay_edited_draft`、`memory_partial_commit_and_conflict` | 变更后的草稿须重审，回退暂存内容，识别已有提交，保留外部修改 |
| R6 | `ignored_files`、[Web 联调](../../web/tests/daemon.e2e.mjs) | 终态保留目录，主动清理提示忽略文件会被删除 |
| R7 | `replay_after_redo` | 换绑后同键同参返回首次分派，异参冲突 |
| R8 | `taskwaiting_early_resolve`、`merge_notice_survives_failed_check` | 恢复失败后原待办提供新会话选项，并发回答仅一次生效，合并检查失败后仍可拒绝 |

### 2026-12-14 验收结果

- `cargo test --offline --no-fail-fast -- --test-threads=5 --skip bundled_pi_processes_share_a_cold_cache_without_node_on_path` 通过 249 项，失败 0 项，默认忽略 14 项。仅主动排除[单独跟踪的 Pi 冷缓存用例](2026-12-13-pi-cold-start.md)。
- `cargo test --offline --test task_flow revision_ -- --test-threads=5` 单独复跑上述 14 项，全部通过。包含 R4 补充的成员不匹配、整批拒绝及修正后发布断言。定向测试未重复计入总数。
- `cargo clippy --offline --all-targets`、`cargo fmt --all -- --check`、`python3 script/check-layers.py`、`git diff --check` 均通过。
- Web 的 `npm test` 通过 12 项，`npm run build` 通过。`npm run test:e2e` 使用本机 Chrome 与真实 daemon 联调通过，覆盖手动清理时的 Git 忽略文件提示。

用户确认恢复仅适用于当前发布卡片。原工作树、分支及历史仍按任务和成员管理。测试中的 daemon 重启通过重建服务验证，不覆盖操作系统异常断电或真实引擎会话恢复。
