# banzi 源码说明

本文对应客户端协议 v44 与 SQLite v29。运行数据目录见[工作区与任务档案](../architecture/workspace-and-records.md)，系统总览见[设计总览](../README.md)。

## 角色与技能相关的源码位置

[项目角色与技能库](../architecture/config-and-skills.md#roles)贯穿配置、编排、会话启动和客户端。字段和示例见[配置手册](configuration.md#role-settings)。

| 核对范围 | 入口 | 职责 |
|---|---|---|
| 配置与模板 | `src/config/{global,team,validate,mod}.rs`、`src/config/editor/` | 全局登记资源，各项目角色直接选引擎、运行参数、提示词、技能及适用的 MCP。在线与独立编辑器共用校验 |
| 预览和启动 | `src/orchestrator/{prompts,preview}.rs`、`src/host/{spec,snapshot}.rs` | 预览与启动共用完整提示词组装，区分系统提示词、首条任务消息及实际能力 |
| 只读技能库 | `src/skills.rs`、`src/skills/import.rs`、`src/orchestrator/skills_flow.rs`、`src/tools/` | 导入、更新、查看及按角色选用。按实例固定版本，只读访问来源 |
| 主动重载 | `src/orchestrator/{roles,role_config}.rs`、`src/router/`、`src/host/` | 预检后替换选中实例，建立全新会话。保留任务和文件，清空上下文，不转投旧消息 |
| 用户入口 | `web/src/config/`、`web/src/components/`、`src/api/` | [项目角色和技能库](../ui/gui-spec.md#role-management)与[角色接口](../api/README.md#role-api) |

## 仓库入口

| 路径 | 职责 |
| --- | --- |
| [`src/`](../../src) | Rust 单 crate，包含 daemon、CLI、ACP 桥接、编排、存储和引擎接入。 |
| [`web/`](../../web) | React/TypeScript 工作台和配置编辑器，两者共享一次 Vite 构建。 |
| [`adapters/`](../../adapters) | 独立适配器工程，当前包含 Pi SDK 适配器。 |
| [`tests/`](../../tests) | Rust 集成测试、真实引擎专项测试和录制样本。 |
| [`config.example/`](../../config.example) | 配置样本。最小示例见[配置手册](configuration.md#最小示例)。 |
| [`script/`](../../script) | 模块分层检查、工作区与编排验收脚本、可选的进程托管配置。 |
| [`.github/`](../../.github) | GitHub 仓库自动化配置。 |
| [`docs/`](..) | 系统总览、架构设计、适配器、记忆、协议、UI 与运维文档。 |
| [`Cargo.toml`](../../Cargo.toml) | Rust 包版本、库与二进制入口、依赖和发布构建选项。 |
| [`Cargo.lock`](../../Cargo.lock) | Rust 依赖的锁定版本和校验信息。 |
| [`build.rs`](../../build.rs) | Cargo 构建脚本，构建 Web 页面并按目标平台打包 Pi 运行环境，两类产物均输出到 `OUT_DIR`。 |
| [`README.md`](../../README.md) | 编译、安装、配置、启动和访问方式。 |
| [`AGENTS.md`](../../AGENTS.md) | 仓库开发约定、必读文档和提交前检查。 |
| [`LICENSE`](../../LICENSE) | 项目许可证。 |
| [`.gitignore`](../../.gitignore) | 排除构建产物、依赖目录、本地数据库和 `tmp/` 等文件。 |

## 按运行流程阅读

| 要追踪的行为 | 入口和后续落点 |
| --- | --- |
| 启动服务 | `main.rs` → `cli/mod.rs` → `daemon.rs`。daemon 装配配置、数据库、引擎、Host、Router 和 Orchestrator，再启动 `gateway/` 的监听。 |
| 发送消息并收到流式回复 | Web 的 `protocol/connection.ts` 或 CLI 的 `api/client.rs` → `gateway/` → `api/dispatch.rs` → `Orchestrator::user_prompt` → `Router::prompt` → `Host::prompt` → 适配器。引擎事件经 Host 和 `daemon::EventWiring` 回到 Router 编序、持久化和推送。 |
| 处理权限请求或提问 | 适配器将请求转成 `EngineEvent` → `orchestrator/sessions.rs` 和 `orchestrator/policy.rs` → 需要人工处理时由 `router/attention.rs` 登记。应答回到编排层，再经适配器写回引擎。 |
| 分派和回送 | `api/dispatch.rs` 或 `tools/mod.rs` → `orchestrator/assign_flow.rs` 登记卡片并排队。成员投递委派后，`delegation.rs` 跟踪执行并向来源会话回送结果 |
| 按任务预览提交与发布 | `orchestrator/commit.rs` 和 `orchestrator/publish.rs` 校验用户选择，`workspace/worktree.rs` 创建临时索引和确认后提交 |
| 记忆查阅与草稿 | `orchestrator/memory_flow.rs` 组装实际接收位置的参考区，`memory_tools.rs` 处理 Agent 工具。入箱与归档分别见 `memory/drafts.rs` 和 `memory/publication.rs`。 |
| 离线或在线编辑配置 | 独立命令 `banzi config` 或主 SPA `#/config` 共用 `src/config/editor/`（文件索引、路径校验、TOML 补丁与并发保存），运行中的服务通过 `daemon/reload` 热重载磁盘配置。 |

依赖顺序以 [`src/lib.rs`](../../src/lib.rs) 为准，由 [`script/check-layers.py`](../../script/check-layers.py) 检查。任务、分派、授权等业务决定及业务事件集中在 `orchestrator/`。Router 管理会话流和待处理项，Host 托管实例，Engine 把引擎协议转换为统一接口。CLI、API 和工具层调用同一组编排操作。

<a id="memory-target"></a>

### Memory 实现索引

[模块职责](../memory/design.md#implementation)按以下入口查阅。

- **位置识别**　`host/spec.rs`、`orchestrator/curation.rs`、`tools/catalog.rs` 分别约束独立管理员的启动参数、生命周期和工具表。管理员使用 `MemoryCurator`，与直接对话及任务成员分开。
- **输入和归档**　`router/delivery.rs` 在实际投递前准备记忆参考，`memory/recall.rs` 裁剪预算并合并来源，`orchestrator/conversations.rs` 核对任务外会话的连续事件。三类对话都通过 `records/redact.rs` 过滤草稿工具和敏感片段。
- **任务边界**　`orchestrator/curation/preview.rs` 核对材料与范围，`curation/dreaming.rs` 管理活动实例中的批次。调查建议由用户确认后创建普通任务，`memory_desk.rs` 只把必要的投稿与审阅事件写回原工作轮次。

## `src/` Rust 后端与客户端

| 文件 | 职责 |
| --- | --- |
| `main.rs` | 解析命令行、执行子命令，将错误写到 stderr 并返回退出码。 |
| `lib.rs` | 声明 crate 模块、导出公用错误类型，记录模块依赖方向。 |
| `daemon.rs`、`daemon/log.rs` | 实现 `banzi serve`，装配服务和引擎事件接线，处理单实例锁、后台维护、drain、结构化日志异步写入及关闭 WAL checkpoint。 |
| `acp_bridge.rs` | 实现 `banzi acp`，把 banzi 会话投影为编辑器使用的 ACP v1 stdio 接口，处理编辑器请求、会话流、审批和断线恢复。 |
| `error.rs` | 公共错误枚举、JSON-RPC 错误转换和未实现功能的 `nyi` 构造函数。 |
| `ids.rs` | 任务、分派、会话、项目组和实例等强类型标识，以及外部 ID 和内部序号之间的转换。 |
| `paths.rs` | 配置、数据、socket、项目仓库、任务目录和实例目录等路径的统一构造与解析。 |
| `wire.rs` | 有大小上限的 NDJSON 输入读取，处理未结束的行及异步取消后续读。 |
| `event.rs` | 统一会话事件和引擎控制类型，包括 prompt 内容块、事件信封、投递状态、工具、提问、权限与轮次结果。`UsageStats` 保留原始统计，`TokenUsage` 将计数按统一参考价折算。 |
| `memory.rs`、`memory/{blocks,catalog,reference,recall,task_records}.rs` | 正式来源、任务摘要投影、双向关联、语法解析、检索与参考预算。 |
| `memory/{drafts,publication,recovery,git_source,review}.rs` | 本组收件箱、留存及基线、发布意图与回执、Git 分支同步、手动快照核实。 |
| `skills.rs`、`skills/import.rs` | 显式读取 Git 来源、校验并原子发布包快照，列举、分页读取、按实例固定和回收版本。 |
| `notify.rs` | 根据通知配置向 ntfy 发送人工待处理等通知。 |

### `src/config/` 配置加载与生效

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 加载全局和项目组 TOML，合并独立模板文件，查找项目角色并读取项目规则。 |
| `global.rs`、`sources.rs` | 定义服务、引擎、外部 MCP、技能来源、限额和记忆块，校验来源与路径。 |
| `team.rs` | 定义项目组仓库、外部目录、角色运行参数及各位置的授权、命令工具和任务模板。 |
| `programs.rs` | 统一检查工具和钩子的运行配置、角色环境和变量，按上下文展开参数。 |
| `validate.rs` | 校验名称、引用、路径、技能来源与访问范围，检查目录权限、命令工具和模板之间的约束。 |
| `watch.rs` | 加载、持有和发布配置快照，显式重载成功后切换生效版本，供运行中组件订阅。 |
| `editor.rs`、`editor/{document,files}.rs` | 共享配置编辑后端：跨进程文件锁、白名单枚举、路径化 TOML 渲染、乐观并发保存与磁盘检查。 |

### `src/store/` SQLite 和数据库迁移

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 打开数据库、配置连接与 WAL、按顺序应用迁移，提供连接锁和事务入口。 |
| `devices.rs` | 生成并验证设备令牌，保存令牌摘要与持久服务器标识，支持设备查询和吊销。 |
| `events.rs` | 定义业务事件的种类、操作者、序号和持久化读写。 |
| `schema.sql`、`*-v*.sql` | 初始结构和按版本追加的迁移。顺序见 [`MIGRATIONS`](../../src/store/mod.rs)。核对当前状态时需考虑后续迁移 |
| `sessions-v2.sql`、`session-model-v8.sql`、`deliveries-v11.sql` | 会话事件与快照、轮次标识、投递账本和幂等键 |
| `board-v13.sql`、`memory-board-v15.sql`、`delegations-v20.sql`、`desk-v22.sql` | 看板版本、历史数据、委派回送、暂停与放行 |
| `memory-v23.sql` | 任务记忆选择与块核实记录的初始表结构 |
| `workspace-v24.sql` | 工作序号与完成历史、补充需求、归档顺序、工具及投递归属 |
| `memory-v25.sql` | 管理员唯一活动会话、模板范围、创建任务幂等、任务外对话写档游标，移除定时复核调度 |
| `roles-v26.sql` | 记录主动重载的会话和分派、首条消息的预加载标记以及等待主动输入的实例 |
| `usage-v27.sql` | `tasks.token_usage` 保存累计 Token 和折算费用。`cost_reported` 区分未知费用和明确上报的零费用 |
| `session-policy-v28.sql` | 保存分派首次绑定时采用的会话策略，供同一分派恢复时使用。 |
| `programs-v29.sql` | 记录触发时机、程序入口和摘要、错误与结构化结果。 |

### `src/engine/` 引擎适配器

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 定义 `EngineAdapter`、`EngineSession`、能力、会话启动参数和工具投递方式，并根据配置构造适配器。 |
| `codex.rs` | Codex app-server 适配器，负责版本和模型探测、实例 home、线程启动或恢复、会话控制、审批、提问及内带工具。 |
| `agy.rs` | Antigravity CLI headless 适配器，负责参数和设置映射、模型查询、会话恢复、取消及工具转接配置。 |
| `claude.rs` | Claude Code headless 适配器草案，已有参数、工具动作和权限应答映射。运行目录准备和会话启动仍返回 `nyi`。 |
| `external.rs` | 外置适配器协议客户端，启动子进程、握手探测、管理并发 JSON-RPC、转发控制请求并解析统一事件。 |
| `fake.rs` | 内置确定性测试引擎，按脚本发出事件、权限请求、提问和工具调用，支持取消与结束轮次。 |
| `pi_runtime.rs` | 按构建时生成的摘要定位共享缓存，原子解压内置 Pi 运行包，并用包内 Node.js 执行适配器。 |
| `process.rs` | 适配器共用的子进程托管、进程组、stdio 读写与退出清理。 |
| `log.rs` | 异步收集子进程 stderr，按大小轮转实例日志。 |
| `mcp_frame.rs` | 解析工具相关 MCP 帧，生成工具目录、调用应答和目录变化通知。 |

#### `src/engine/codex/` app-server 传输与翻译

| 文件 | 职责 |
| --- | --- |
| `transport.rs` | 启动并维持双向 stdio JSON-RPC，关联请求和应答，处理连接关闭后的未完成请求。 |
| `translate.rs` | 把 app-server 通知、工具输入、文件变更和用量映射为 banzi 事件及统一权限动作。 |

#### `src/engine/agy/` headless 传输与翻译

| 文件 | 职责 |
| --- | --- |
| `transport.rs` | 连接 headless 子进程的 NDJSON 输入输出，管理进程退出和原始流。 |
| `translate.rs` | 将 agy 的步骤、结果、会话 ID 和停止原因翻译为统一事件。 |

#### `src/engine/fake/` 脚本格式

| 文件 | 职责 |
| --- | --- |
| `script.rs` | 定义并校验 fake 脚本的版本、轮次、步骤和应答分支。 |

### `src/records/` 运行记录

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 声明原始消息和可读任务记录子模块，说明各类记录的存储位置。 |
| `raw.rs` | 顺序追加会话原始 NDJSON，处理刷新、断尾修复、压缩和恢复追加。 |
| `trace.rs` | 按工作序号关联任务时间线、轮次、命令调用和用量统计。 |
| `redact.rs` | 在内存里检查结构化内容和按轮次或调用重建的输出流，保留事件顺序。 |

### `src/workspace/` 文件系统与 Git

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 声明工作区操作模块，说明文件系统与 Git 操作的职责边界。 |
| `managed.rs` | 初始化并核验组内数据仓库 `main/`、`public/`、`tools/` 与独立资料分支 `meta/`。 |
| `git.rs` | 封装对命令行 Git 的调用和错误转换。 |
| `worktree.rs` | 建立独立的任务分支和工作树，核验归属，按所选文件准备候选树和手动提交。 |
| `index.rs` | 隔离预览索引和提交时的暂存项，不创建或清理外部仓库的 Git 引用。 |
| `shared.rs` | 核验任务入口与 `shared/` 交付引用。 |
| `access.rs`、`files.rs` | 组装目录授权，验证路径边界，按允许范围列目录与分页读文件。 |
| `archive.rs` | 比对文件清单、快照与完整事件前缀，再原子替换或追加。 |
| `programs.rs` | 检查项目工具文件，解析程序路径和摘要，处理工具目录的文件读写。 |
| `command.rs` | 执行登记的命令，准备参数和工作目录，收集有限输出，并提供命令进程回收。 |
| `cleanup.rs` | 淘汰空闲缓存，将终态任务打包到原目录旁并保留工作文件。 |

### `src/host/` 实例托管

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 启停并跟踪 agent 实例，维护实例端口、会话恢复签名、引擎事件泵、工具表刷新、空闲回收和孤儿进程清理。 |
| `spec.rs`、`snapshot.rs` | 从本组角色与启动请求组装 `SessionSpec`，强制位置限制，固定启动时的配置、技能和差异比较依据。 |

### `src/router/` 会话流与客户端推送

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 登记会话、安排 prompt 入队与发送、跟踪轮次、发布并持久化会话事件，处理资源订阅和历史读取。 |
| `snapshot.rs` | 将流式事件合并成可浏览的历史快照，按轮次和工具调用更新对应记录，汇总当前会话已结束轮次的 Token 和已知金额。 |
| `attention.rs` | 登记、读取和解决待处理项，保证并发回答时首个有效应答生效，并维护可续传的通知流。 |
| `delivery.rs` | 读取投递账本和快照，在同一事务内记录投递状态变化及其可回放历史。 |

### `src/orchestrator/` 编排与业务规则

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 声明 `Orchestrator`、运行时状态和公共业务操作，统一处理配置重载、权限、引擎事件及待处理项应答。 |
| `ops.rs` | 定义 CLI、协议和工具共享的编排参数、结果和调用者身份。 |
| `db.rs` | 读写任务、分派、投递、幂等键和恢复意图，封装授权查询及业务状态和事件的同事务更新。 |
| `task.rs` | 定义任务状态、驱动方和合法状态转换。 |
| `task_flow.rs` | 创建与结束任务、带队人对话、驱动切换和任务记忆范围。 |
| `worktrees.rs` | 项目工作树总览、任务分页、逐项 Git 状态核对。 |
| `assignment.rs` | 定义分派和工具请求的状态与终态规则，以及分派状态转换。 |
| `board.rs` | 读取任务看板，登记卡片，校验修订号、排队编辑与启动条件 |
| `schedule_log.rs` | 记录调度等待原因及其解除 |
| `wait_graph.rs` | 按在途协助、成员占用和检出目录租约检查循环等待 |
| `assign_flow.rs` | 校验并派发卡片、排队和启动成员，准备执行目录，处理上报和共享引用 |
| `delegation.rs` | 登记成员委派，校验投卡权限与材料引用，处理待办、独立移交和协助回送 |
| `programs.rs` | 核对成员授权、执行配置和工作目录，生成程序指纹、环境和参数，校验交付结果。 |
| `hooks.rs` | 排队并按分派触发条件串行运行成员选用的钩子。 |
| `commands.rs` | 受理和串行调度命令工具，管理单请求取消、进程回收、结果唤醒和命令失败统计。 |
| `commit.rs` | 预览改动，复核内容并执行用户确认的提交 |
| `archive.rs` | 从 SQLite 投影任务入口、任务快照、业务事件、成员对话和命令日志。 |
| `reopen.rs` | 核对工作序号、在途操作和额度，保留历次完成记录，处理重开与补充需求。 |
| `publish.rs` | 预览并确认公共区发布，处理非破坏性打包。 |
| `inspection.rs` | 为带队人提供独立的只读目录与文件检查。 |
| `sessions.rs` | 管理普通直接对话的创建、恢复、关闭与重开，处理权限请求、提问和会话结束。 |
| `policy.rs` | 将统一工具动作归类，并按角色、路径、登记命令和配置判定放行、拒绝或询问。 |
| `prompts.rs` | 组装成员和 superagent 的系统提示词、分派首条消息以及恢复时的上下文。 |
| `wake.rs` | 定义唤醒消息及其格式，将同批待投递消息合并。 |
| `wake_flow.rs` | 记录和调度驱动方唤醒，结算轮次限额和任务用量，处理不确定投递的人工核查及显式重发。 |
| `limits.rs` | 检查新建卡片数量，计算分派实际采用的轮次上限。折算费用仅用于统计。 |
| `breaker.rs` | 判断故障窗口是否达到熔断阈值，读取或记录成员熔断状态。 |
| `template.rs` | 渲染模板参数，从分派记录生成分工示例 |
| `recovery.rs` | 启动时核对中断状态和未完成意图，处理显式任务恢复、周期维护和记录清理。 |
| `curation.rs`、`curation/{preview,dreaming}.rs`、`conversations.rs` | 项目组管理员、材料预检、手动检查、未绑定任务的对话档案。 |
| `member_sessions.rs` | 选择分派会话，按首次绑定时的策略在最后一轮结束后封存并释放实例。 |
| `member_chat.rs` | 处理任务内休眠成员唤醒、无活动分派的用户对话与上下文恢复确认。 |
| `memory_desk.rs`、`memory_flow.rs`、`memory_tools.rs`、`memory_review.rs` | 用户操作与发布、逐轮参考、工具来源验证、快照与核实记录。 |
| `skills_flow.rs` | 按启动快照与当前授权读取技能。 |
| `preview.rs`、`role_config.rs`、`roles.rs` | 预览角色提示词，校验角色引用，比较运行实例，预检并替换指定实例。 |
| `devices.rs` | 校验外部连接地址，注册设备并返回设备令牌及包含该令牌的连接链接。 |

### `src/tools/` 提供给 agent 的工具

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 解析会话身份，将适配器内带工具和 MCP 转接请求分发到同一组编排操作，并管理转接凭据。 |
| `catalog.rs` | 按会话角色和分派授权生成工具表，从共享参数类型生成 JSON Schema。 |

### `src/api/` banzi 客户端协议

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 定义 JSON-RPC 收发结构、应答格式和客户端协议版本。 |
| `methods.rs` | 声明请求方法名和服务端通知名。 |
| `types.rs` | 定义握手、资源、游标、分页及其他接口参数和返回类型。 |
| `dispatch.rs` | 实现握手和连接身份，按方法将请求转交给编排、路由等组件，按订阅过滤通知并补发历史。 |
| `files.rs` | 提供允许范围内的目录浏览、分页读取和导出内容扫描。 |
| `client.rs` | 提供 CLI 和 ACP 桥接共用的本机 socket 客户端，处理握手、请求、响应和列表分页。 |

### `src/gateway/` 网络传输

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 监听本机 Unix socket，处理 NDJSON 帧和连接推送，提供远程监听的入口。 |
| `remote.rs` | 处理 HTTP 与 WebSocket 接入、设备认证、心跳、认证失败限流、令牌吊销检查和订阅补发。 |
| `web.rs` | 从二进制内嵌的 Vite 产物提供工作台静态文件，并应答 `/health`。 |

### `src/cli/` 命令行及辅助进程

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 声明和分发子命令，执行离线配置检查，将在线操作转换成 banzi 协议调用。 |
| `client.rs` | 在 CLI 内复用 `api::Client`。 |
| `output.rs` | 将协议结果渲染为可读文本、列表或任务树，支持 `--json` 保留结构化结果。 |
| `relay.rs` | 实现 `banzi mcp`，将 stdio MCP 工具请求通过本机 socket 转发到 daemon。 |
| `fake_agent.rs` | 实现 `banzi fake-agent`，作为外置适配器协议参考程序，对外演示流式响应和双向控制。 |
| `adapter_check.rs` | 实现 `banzi adapter-check`，将外置适配器声明的能力与实际协议交互结果对照。 |

#### `src/cli/config_editor/` 独立配置编辑器服务

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 启动回环 HTTP 服务，提供内置配置页面、访问令牌检查与接口分发，底层委托给 `config::editor` 与引擎目录服务。 |

## `web/` 浏览器工作台和配置编辑器

| 文件 | 职责 |
| --- | --- |
| `index.html` | 工作台的 HTML 入口，加载 `src/main.tsx`。 |
| `config.html` | 独立配置编辑器的 HTML 入口，加载 `src/config-main.tsx`。 |
| `package.json` | 声明前端依赖、Vite 构建和测试命令。 |
| `package-lock.json` | 锁定前端依赖版本与完整性信息。 |
| `tsconfig.json` | 设置 TypeScript、浏览器环境和 React JSX 编译选项。 |
| `vite.config.ts` | 配置双页面构建、Tailwind、静态分包和开发时的 WebSocket 代理。 |

### `web/src/` 前端入口

| 文件 | 职责 |
| --- | --- |
| `main.tsx` | 挂载工作台 React 根组件并加载公共样式。 |
| `App.tsx` | 组织工作台路由、主题、侧栏、搜索、连接状态和当前视图。 |
| `config-main.tsx` | 挂载配置编辑器 React 根组件并加载对应样式。 |

### `web/src/pages/` 工作台页面

| 文件 | 职责 |
| --- | --- |
| `login.tsx` | 输入设备连接链接，展示连接结果并进入工作台。 |
| `board.tsx`、`project-workspace.tsx` | 总览、项目、任务入口及[项目工作区](../ui/gui-spec.md#project-workspace)的工作树总览和文件浏览。 |
| `task-overview.tsx` | 展示任务概览（Agent 状态区与「未开始 / 执行中 / 已完成」固定三栏任务进度）。 |
| `task-kanban.tsx` | 按请求 ID 合并卡片与执行信息，展示看板与详情，处理暂停、仅此卡继续与编辑排队卡。 |
| `task-cycles.tsx` | 展示工作历史、重开确认、限额、档案状态与首条消息。 |
| `memory.tsx`、`../memory/` | 项目组工作台和专用组件。按组保留阅读与编辑，支持管理员对话、Dreaming、审阅和 Git 确认。 |
| `workspace.tsx` | 工作台文件与会话分区、成员聚焦、侧栏和全屏操作 |
| `task.tsx` | 显示任务详情、执行树、时间线和任务级操作，组织会话、差异与文件视图。 |
| `forms.tsx` | 提供创建任务、建立直接会话和分派成员的表单。 |

### `web/src/components/` 工作台组件

| 文件 | 职责 |
| --- | --- |
| `ui.tsx` | 提供按钮、对话框、选择器、状态标签、空态与格式化等通用组件和函数。 |
| `attention.tsx` | 渲染待处理项和选项，提交权限与提问应答。 |
| `session-policy.tsx` | 从成员会话切换后续分派的会话策略，检查配置冲突并重读。 |
| `session.tsx` | 呈现会话事件、会话设置和成员会话列表，管理输入草稿、发送、取消和历史滚动。 |
| `usage.tsx` | 展示普通与管理员会话的折算费用、原始 Token 明细和窗口占用。 |
| `delivery.tsx` | 展示会话投递账本，提供不确定投递的核查及适用时的重发操作。 |
| `project-tools.tsx` | 列出、导入和编辑项目工具，修改执行位，处理冲突并单独提交。 |
| `changes.tsx` | 展示任务差异和本地提交，预览公共发布、资料分支和工具目录的提交。 |
| `files.tsx` | 浏览可访问的工作区目录，按需展开目录并分页读取文件。 |
| `content.tsx` | 渲染 Markdown、代码高亮和可导航的文件路径等会话与文件内容。 |
| `drivers.ts` | 提供任务驱动方式标识映射。 |
| `team-settings.tsx`、`role-instances.tsx` | 引擎检查、项目规则编辑，比较实例差异、主动重载并逐项显示结果。 |

### `web/src/protocol/` 协议与数据变换

| 文件 | 职责 |
| --- | --- |
| `programs.ts` | 项目工具文件类型、分派钩子的触发名称和标签。 |
| `connection.ts` | 解析并保存设备连接信息，处理 WebSocket 握手、请求应答、超时和重连。 |
| `types.ts` | 定义前端收到的项目组、任务、会话、待处理项、投递、差异、文件等协议数据。 |
| `transcript.ts` | 将历史快照与实时会话事件合并到时间线，处理游标去重、流式文本和工具卡片更新。 |
| `usage.ts` | 格式化小额折算费用、合计已加载任务用量，选择同一快照中的窗口占用和上限。 |
| `task-desk.ts` | 合并任务看板与未绑定委派，提取完整短描述与真实起止时间，按固定三栏与看板列表归组。 |
| `diff.ts` | 解析 Git unified diff 的文件和行号，定位分支对应的分派。 |

### `web/src/store/` 工作台状态

| 文件 | 职责 |
| --- | --- |
| `index.ts` | 维护共享客户端状态、资源订阅与游标、刷新队列、会话历史和待处理项，衔接连接通知与界面。 |

### `web/src/styles/` 工作台样式

| 文件 | 职责 |
| --- | --- |
| `main.css` | 前端公共样式入口，加载 Tailwind 和工作台基础样式。 |
| `app.css` | 工作台色彩主题、布局、通用组件和响应式样式。 |
| `desk.css`、`memory.css`、`workspace.css` | 任务概览/看板、记忆工作台与工作台分屏的专用样式。 |

## `web/src/config/` 工作台与独立配置编辑器的共用界面

| 文件 | 职责 |
| --- | --- |
| `App.tsx` | 管理配置文件导航、主题、草稿、校验、预览和保存，通过工作台 WebSocket 或独立编辑器本机 HTTP 接口请求数据。 |
| `model.ts` | 定义配置编辑的数据类型、默认值、文件分类、模型查询缓存及路径化编辑和 TOML 字面量转换。 |
| `controls.tsx` | 提供表单分区、数值、文本、布尔、枚举、列表、键值和 JSON 编辑控件。 |
| `global-form.tsx`、`skill-library.tsx` | 编辑全局资源与运行策略，查看只读技能库。 |
| `program-form.tsx` | 配置 Tool 和 Hook 程序、参数与环境，维护成员选用的工具和钩子顺序。 |
| `roles.ts`、`role-form.tsx`、`role-engine.tsx`、`role-preview.tsx` | 编辑项目角色，按引擎选择模型与运行参数，预览提示词。 |
| `team-form.tsx` | 编辑项目组仓库、目录、成员、工具、能力和模板等配置。 |
| `template-form.tsx` | 编辑任务模板的目标、驱动方、成员范围和分工示例 |
| `config.css` | 配置编辑器的主题、导航、表单与响应式布局样式。 |

### `web/public/` 静态资源

| 文件 | 职责 |
| --- | --- |
| `manifest.webmanifest` | 声明工作台 PWA 的名称、入口、显示方式和图标。 |
| `banzi.svg` | 可缩放的 banzi 图标。 |
| `banzi-192.png`、`banzi-512.png` | PWA 使用的两种尺寸的位图图标。 |

### `web/tests/` 前端回归

| 文件 | 职责 |
| --- | --- |
| `protocol.test.ts` | 检查连接与重连、快照游标、流式事件合并、工具卡和 Git diff 解析。 |
| `config-model.test.ts` | 检查 TOML 字面量、配置路径编辑、数组操作和文件分类。 |
| `daemon.e2e.mjs` | 使用 Playwright、真实 daemon 和测试引擎验证工作台的端到端流程。 |
| `config-editor.e2e.mjs` | 启动 `banzi config`，用浏览器验证独立配置编辑、校验和保存流程。 |

## `adapters/banzi-pi/` Pi SDK 适配器

`adapters/` 存放独立适配器工程。Pi 通过 `banzi pi` 子进程运行，与 Rust 的 `external.rs` 使用同一套外置适配器协议。详细配置见 [Pi 适配器说明](../adapter/pi.md)。

| 文件 | 职责 |
| --- | --- |
| `package.json` | 声明 Pi SDK、构建和测试命令及 Node.js 要求。 |
| `package-lock.json` | 锁定适配器及 SDK 的依赖。 |
| `tsconfig.json` | 设置适配器 TypeScript 编译及 JS 输出。 |
| `package-runtime.py` | 按目标平台下载和校验运行时依赖，打包适配器、Node.js、搜索工具及相关运行库，生成归档和摘要。 |

### `adapters/banzi-pi/src/` 适配器实现

| 文件 | 职责 |
| --- | --- |
| `index.ts` | 解析子进程参数，启动 stdio 协议服务。 |
| `bridge.ts` | 分发握手、模型列表、会话启动和控制等适配器协议方法，连接会话实例与协议传输。 |
| `protocol.ts` | 实现有界 NDJSON、双向 JSON-RPC、并发请求匹配、取消与关闭。 |
| `types.ts` | 定义协议版本、事件、启动参数、工具动作和错误等共享类型。 |
| `normalize.ts` | 校验启动设置、prompt 和工具 schema，将 Pi 工具调用归一为权限动作，计算会话可用工具。 |
| `session.ts` | 创建、续接或分叉 SDK 会话，解析模型和思考强度，组装 prompt，管理轮次和取消。 |
| `extension.ts` | 通过 SDK 工具钩子发起授权请求，承接内带 banzi 工具并返回结果。 |
| `translate.ts` | 将 SDK 的文本、工具输出、差异、错误和用量翻译为 banzi 会话事件。 |

### `adapters/banzi-pi/test/` 适配器回归

| 文件 | 职责 |
| --- | --- |
| `protocol.test.mjs` | 验证逐行分帧、Unicode、大小上限、并发应答和断开处理。 |
| `normalize.test.mjs` | 验证路径和工具动作归一、权限限制优先级及参数校验。 |
| `translate.test.mjs` | 验证输出增量、补丁、拒绝和取消事件，以及费用字段的映射。 |
| `mock-agent.mjs` | 为测试装配模拟模型与固定工具交互，驱动 SDK 运行。 |
| `integration.test.mjs` | 用真实 SDK 与模拟模型验证协议、授权、技能、附件、动态工具、取消和会话续接。 |
| `daemon-e2e.mjs` | 用真实 daemon、内置 Pi 运行包和本地模拟供应商验证完整调用链路。 |

### `adapters/banzi-pi/licenses/` 运行包依赖许可证

| 文件 | 职责 |
| --- | --- |
| `GCC-COPYING.RUNTIME` | GCC Runtime Library Exception 许可证文本。 |
| `musl-COPYRIGHT` | musl 运行库版权与许可声明。 |

## `tests/` Rust 集成测试与录制样本

| 文件 | 职责 |
| --- | --- |
| `walking_skeleton.rs` | 从 daemon 装配到本机 socket 的基础集成测试，覆盖握手、方法分发、列表分页、文件访问和订阅回放。 |
| `session_flow.rs` | 验证会话排队、权限和提问、设置、设备鉴权、ACP 断线恢复、工作树续接和 drain。 |
| `task_flow/programs.rs` | 验证工具文件管理、参数与环境、交付检查、分派钩子顺序、取消和异常恢复。 |
| `task_flow/session_policy.rs` | 验证按分派新建会话、跨轮次收尾、策略切换、休眠和重启恢复。 |
| `task_flow/kanban.rs` | 验证委派回送、多成员接力、排队编辑和未提交文件的交接 |
| `task_flow/board_review.rs` | 验证看板、会话策略、手动提交与快照校验 |
| `task_flow/recheck.rs` | 验证恢复和记忆的异常及并发路径 |
| `task_flow.rs` | 验证任务、分派、会话、限额、命令、交付、投递与重启恢复。 |
| `task_flow/workspace.rs` | 验证工作树、工作序号、配额、会话归属、授权、档案重放与历史投递。 |
| `storage_features.rs` | 验证记忆审阅与归档、导出内容扫描、原始日志刷新压缩和半行修复。 |
| `memory_blocks.rs` | 真实 Git 来源、挂载范围、分叉与推送、缓存和绑定。 |
| `storage_features/memory.rs`、`task_flow/memory.rs` | 版本与留存、管理员和成员授权、逐轮参考、批次停止及中断核对。 |
| `web/tests/memory.e2e.mjs` | 隔离 daemon、多项目组、多窗口和手机布局，核对草稿与 Git 全流程。 |
| `config_safety.rs` | 验证离线配置检查、路径边界、显式重载、资料分支、规则和记忆挂载。 |
| `fake_script.rs` | 验证 fake 脚本解析、顺序输出、工具应答分支、会话隔离、取消和终态竞争。 |
| `external_adapter.rs` | 用参考进程验证外置适配器协议、控制、模型查询、会话恢复和流大小限制，也含 Pi 共享缓存专项用例。 |
| `codex_live.rs` | 真实 Codex 专项，验证权限、设置、工具、流式计划和思考、取消续接及原生记忆隔离。 |
| `agy_live.rs` | 真实 agy 专项，验证能力声明、实例目录准备及修改模型设置后的会话恢复。 |

### `tests/support/` 公用测试辅助

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 在指定路径创建带初始提交的本地 Git 测试仓库。 |

### `tests/fixtures/` 测试输入和验收证据

| 目录 | 文件与职责 |
| --- | --- |
| `fake/` | `session.json` 是覆盖流式事件、权限应答及工具分支的 fake 脚本样本。 |
| `acp/` | `tool-wait/` 保存 ACP 工具等待测试的辅助程序，`tool-wait/git` 拦截测试进程的 Git 调用并构造等待场景。 |
| `faults/` | `banzi-p1-enospc-flush-before.log` 和 `banzi-p1-enospc-flush-after.log` 记录修复前后的磁盘写满日志刷新实验，`SHA256SUMS` 保存证据校验值。 |
| [`agy/1.5.20/`](../../tests/fixtures/agy/1.5.20/README.md) | headless 协议录制、续接、MCP 转接、取消与退出 |
| [`codex/0.156.0/`](../../tests/fixtures/codex/0.156.0/README.md) | app-server 实测记录、复测说明、原生记忆隔离和 P0/P1 回归证据。目录中的 `SHA256SUMS` 用于核对已归档文件 |

## 配置示例、脚本与 CI

| 目录 | 文件与职责 |
| --- | --- |
| `config.example/` | `config.toml` 演示全局引擎、凭据来源和运行策略。 |
| `config.example/teams/` | `zed.toml` 演示项目仓库、外部目录、不同职责的成员、命令工具和能力。 |
| `script/` | `check-layers.py` 检查 Rust 模块依赖方向。 |
| `script/` | `workspace-acceptance.py` 以 README 的 fake 配置启动本地 daemon，验收 CLI、提交、发布、重启、重开和归档。`orchestration-acceptance.py` 生成含外部代码和登记工具的看板验收目录。 |
| `script/` | `supervise.py` 提供进程监护和故障通知，也可仅发送通知。 |
| `script/` | `banzi.service` 是启动并有限重启 banzi 的 systemd 用户服务模板。 |
| `script/` | `banzi-failed.service` 是 systemd 故障通知单元，调用 `supervise.py --notify-only`。 |
| `script/` | `dev.banzi.plist` 是 macOS launchd 用户服务模板。 |
| `.github/workflows/` | `check.yml` 在 Linux 和 macOS 检查 Rust 格式、测试、Clippy、分层、工作区 CLI、Web 单元测试和 Pi 适配器，并在 Linux 回归工作台和独立配置页。 |

更多入口见 [文档索引](../README.md) 和[仓库技能](../../skills/)。
