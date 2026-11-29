# Codex 0.156.0 协议实测证据

2026-11-13,macOS arm64,真实 `codex app-server --stdio`,模型固定 `gpt-5.6-luna`。这些是使用官方程序的录制,不是 fake 输出,也不是已经实现 banzi 适配器的证明。结论与待测项以[方案第 13 节](../../../../docs/design/banzi-03-方案设计与实现.md#13-实测清单阶段-1)为准。

| 文件 | 场景 |
|---|---|
| `initial.ndjson` | 握手、创建线程、Luna 文本响应、token 用量 |
| `controls.ndjson` | 审批等待 15 秒及期间读取线程、允许/拒绝、内带工具调用、等待审批/工具时取消、取消后继续对话、迟到工具应答 |
| `extra.ndjson` | 修改审批策略/推理强度、设置通知、写入口令上下文;请求计划工具但未产生计划事件 |
| `resume.ndjson` | 新进程恢复线程并回忆口令 |
| `boundaries.ndjson` | 只读拒绝写入;长命令返回后台会话,当前轮次先结束。驱动等待 outputDelta 超时,此案例不是取消成功证据 |
| `boundaries-retry.ndjson` | 再次验证只读禁写;批准长命令 0.5 秒后取消轮次;Plan 模式提问及答案回填 |
| 同名 `.stderr` | 原进程诊断日志,包含模型目录刷新超时与沙箱拒绝信息 |
| `SHA256SUMS` | 脱敏后的证据文件校验值 |

每行结构为 `{"direction":"send 或 recv","time":Unix秒,"message":原协议消息}`。保留 ID、顺序和时间;绝对路径换成 `<WORKSPACE>` / `<USER_HOME>`。排除了账户/额度/主机状态、MCP 启动状态、moderation metadata 和整份模型目录,其余协议消息保留。RPC 消息本身是 NDJSON,没有 Content-Length 头。原始录制、生成的 schema 和一次性 Python 驱动留在工作区 `tmp/banzi-codex-probe/`,不纳入生产代码。

## 复测方式

在工作区根目录创建 `tmp/banzi-codex-probe/`、`docs/tmp/`,为测试建立独立 CODEX_HOME,只将既有 `auth.json` 链接进去,不要复制凭据或把凭据放进录制。临时目录环境设为工作区 `docs/tmp`。本次配置只指定 Luna、low 推理,关闭 code_mode 和 multi_agent,线程设置 `config.project_doc_max_bytes = 0`。这不等于已经证明完整技能/记忆隔离。

使用 `codex app-server generate-json-schema --experimental --out tmp/banzi-codex-probe/schema` 生成当前版本 schema。启动 `codex app-server --stdio`,按录制中的 send 消息交互,用本次实际返回的线程/轮次/请求 ID 替换录制 ID;不能盲目重放旧 ID。握手开启 `capabilities.experimentalApi`,每次建线程固定模型且 `allowProviderModelFallback: false`。权限测试命令只打印测试口令,仅对该测试请求回答 accept;拒绝分支回答 decline。工具结果回填独特口令,用模型最终回复验证其确实读到结果。

本次驱动对每个等待设 90 秒上限;关闭 stdin 后等待至多 10 秒退出,本批运行均正常返回 0。用量以通知为准,未从账户余额推断费用。取消后的操作系统进程树没有独立核验,后代进程清理仍待测。

## 已核验的行为断言

- 允许命令退出码 0 且输出口令;拒绝命令状态 declined 且没有 processId。
- 内带工具结果 `BANZI_TOOL_REPLY_7341` 被模型原样回复。
- 两种等待态取消都得到 interrupted,新轮次分别回复 AFTER_INTERRUPT、CANCEL_RECOVERED。
- 新进程恢复后回复 BANZI_MEMORY_8264。
- 提问回填 Blue 后模型回复 Blue。
- read-only + never 的写入目标未落盘,stderr 报 patch rejected。

这些断言已对本批录制执行。首批时未编写 Rust 契约测试;后续已补两项,见下文。

## 2026-11-14 补测

- `remaining.ndjson` / `remaining-results.json`:活动命令时关闭 stdin,app-server 退出 0;记录中的测试子进程 PID 随后不存在。
- `isolation.ndjson`:独立运行目录、关闭技能说明仍发现用户技能;不能据此宣称隔离。
- `skills-disabled.ndjson`:按路径禁用所有非允许技能后,skills/list 启用列表为空,Luna 回复 NONE。
- `files-mcp.ndjson`:stdio MCP 首次调用触发 `mcpServer/elicitation/request`,允许后返回验证口令;workspaceWrite 的附加目录写入成功;readOnly 外部文件 patch 触发文件审批,批准后成功落盘。

新增两项 Rust 翻译契约测试覆盖流式去重和审批路径提取。上述子进程结论限本次 macOS 命令,不推广到 Linux、强杀或任意后台程序;原生记忆的 canary 隔离尚未验证。


## Rust 与最小任务验收

`rust-live-number.log` 为真实Rust适配器测试输出;`rust-compare.ndjson`保留特殊口令空回复,`rust-compare-number.ndjson`为Python普通计算结果成功读回。`luna-tasks-first/second/third.log`保留最小任务的两次失败与第三次成功。测试源码为 `tests/codex_live.rs` 与 `tests/task_flow.rs` 的 ignored 用例。显式运行时先在工作区设 TMPDIR/TEMP/TMP,需要已登录 Codex;常规 cargo test 不调用模型。


## 完整并行与恢复验收(2026-11-14)

- `luna-parallel-first.log`:首次多只读动作数组触发审批,失败。
- `luna-parallel-pass.log`:补适配器数组映射后,并行实现/异步 check/只读审查/续接修改/合并通过(61.04秒)。
- `rust-final-before-rotation.log`:此前 Rust 适配器与最小任务复测通过(23.46/54.07秒)。
- `live-v4-failed.log`:加入 stderr 轮转后,低层真实适配器通过(21.90秒);两项任务因不同复杂只读 shell 停在审批,失败。
- `luna-parallel-v4-redirection.log`:补受限 rg --files 组合后,重定向命令仍需审批,失败。
- `luna-guided.log`:补成员操作指引,保持严格的无人工批准断言;完整并行用例与最小三任务均通过,串行执行合计116.40秒。

复测命令(在项目目录,临时目录设为工作区目录):

```sh
cargo test --test codex_live -- --ignored --nocapture
cargo test --test task_flow luna_ -- --ignored --nocapture --test-threads=1
```

失败录制和通过录制必须一起保留。只读命令指引减少无谓审批,并不替代策略校验,也不能据此保证任意模型输出都免审批。详细机制和结论见方案第13.4节。

## 规则文件权限 profile 的部分实测(2026-11-14)

`rules-profile.ndjson` / `.log`:固定 0.156.0,命名 profile 继承 `:workspace`,把 workspace 根下 AGENTS.md 和 CLAUDE.md 设为 read。确定性的 command/exec 写普通文件成功,写两份规则文件均失败(Operation not permitted),内容保留。随后指定 gpt-5.6-luna 且禁止回退,thread/start 成功,turn/start 后上游报 failed to load workspace requirements,轮次 failed,没有执行模型文件工具。

`rules-profile-baseline.ndjson` / `.log`:相同进程配置、无命名 profile 的 read-only 最小文本轮次也遇到同一上游错误。因此本次不能完成文件工具/resume/换模式或原生记忆 canary 验收,不能把 shell 检查通过推广为完整保护。两次 app-server 均退出 0,测试认证软链接已删除。生产适配器未切换权限 profile。

## P0/P1 复测与旧结论更正(2026-11-15)

13.5 的失败不是已证实的上游故障:旧探针缺少 `default_permissions`,stderr 报配置无效;补齐后最小基线成功。旧失败保留,以方案13.6和以下证据为最新判断。

| 证据 | 结果 |
|---|---|
| `p0-baseline-20261115.*` / `p0-baseline-valid-config-20261115.*` | 同模型,漏配失败/补齐成功 |
| `p0-rules-valid-20261115.*` | never 策略下普通文件可写,根规则文件保留 |
| `p0-rules-approved-20261115.*` | 接受提权审批后,shell/文件工具能改写 profile 保护的规则文件 |
| `p0-rules-nested-20261115.*` | read 文件名 glob 配置被拒,不是通过 |
| `p0-rules-exact-nested-20261115.*` | 精确嵌套路径、符号链接、删除/父目录重命名被保护;未列出的新目录仍可写 |
| `p0-rename-20261115.*` | apply_patch 移动文件真实字段 kind.move_path |
| `p0-memory-v1-*`、`p0-memory-v2-*` | 开启均读出版本对应 canary,关闭均 UNKNOWN |
| `p0-memory-override-v1-False-20261115.*` | home 关闭记忆仍可被 thread options 重新开启,已据此修复 |
| `p0-memory-generation-state.json` | 5个探针线程的 memory_mode 都是 disabled |
| `banzi-p0-*.log` | 上述探针结果及 Rust 隔离测试输出(含 resume/换模式,33.15秒通过) |

仍未接入不完整的权限 profile。生产新增文件审批兜底,不宣称 shell/外部工具完整禁写。原生记忆隔离已实测,不再标为等待上游恢复。原生记忆正对照仅启用读取,提炼始终关闭。探针仍按原约定清除账户/额度/远程主机/MCP 启动状态和 moderation 元数据,替换工作区/用户绝对路径;不归档认证文件。

本批最终真实回归:`banzi-p1-luna-tasks.log` 两项任务复测通过(172.36秒),`banzi-p1-luna-adapter.log` 工具/权限/设置/取消/resume 通过(36.72秒)。与原生记忆专项一起共4项真实Luna用例通过。
