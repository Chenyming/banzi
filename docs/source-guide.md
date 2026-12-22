# banzi 源码说明

本文对应客户端协议 v27 的源码，按仓库目录逐项说明文件职责。表中的短文件名相对于最近一级目录标题。测试录制按场景合并列出。运行数据目录见 [工作区布局](workspace-layout.md)，实现与验收进度见 [开发交接](HANDOFF.md)。

## 仓库入口

| 路径 | 职责 |
| --- | --- |
| [`src/`](../src) | Rust 单 crate，包含 daemon、CLI、ACP 桥接、编排、存储和引擎接入。 |
| [`web/`](../web) | React/TypeScript 工作台和独立配置编辑器，两者共享一次 Vite 构建。 |
| [`adapters/`](../adapters) | 独立适配器工程，当前包含 Pi SDK 适配器。 |
| [`tests/`](../tests) | Rust 集成测试、真实引擎专项测试和录制样本。 |
| [`config.example/`](../config.example) | 全局配置、项目组配置和 superagent 提示词示例。 |
| [`script/`](../script) | 模块分层检查和可选的进程托管配置。 |
| [`.github/`](../.github) | GitHub 仓库自动化配置。 |
| [`docs/`](.) | 使用、设计、协议、验收和评审文档。 |
| [`Cargo.toml`](../Cargo.toml) | Rust 包版本、库与二进制入口、依赖和发布构建选项。 |
| [`Cargo.lock`](../Cargo.lock) | Rust 依赖的锁定版本和校验信息。 |
| [`build.rs`](../build.rs) | Cargo 构建脚本，构建两个 Web 页面并按目标平台打包 Pi 运行环境，两类产物均输出到 `OUT_DIR`。 |
| [`README.md`](../README.md) | 编译、安装、配置、启动和访问方式。 |
| [`AGENTS.md`](../AGENTS.md) | 仓库开发约定、必读文档和提交前检查。 |
| [`LICENSE`](../LICENSE) | 项目许可证。 |
| [`.gitignore`](../.gitignore) | 排除构建产物、依赖目录、本地数据库和 `tmp/` 等文件。 |

## 按运行流程阅读

| 要追踪的行为 | 入口和后续落点 |
| --- | --- |
| 启动服务 | `main.rs` → `cli/mod.rs` → `daemon.rs`。daemon 装配配置、数据库、引擎、Host、Router 和 Orchestrator，再启动 `gateway/` 的监听。 |
| 发送消息并收到流式回复 | Web 的 `protocol/connection.ts` 或 CLI 的 `api/client.rs` → `gateway/` → `api/dispatch.rs` → `Orchestrator::user_prompt` → `Router::prompt` → `Host::prompt` → 适配器。引擎事件经 Host 和 `daemon::EventWiring` 回到 Router 编序、持久化和推送。 |
| 处理权限请求或提问 | 适配器将请求转成 `EngineEvent` → `orchestrator/sessions.rs` 和 `orchestrator/policy.rs` → 需要人工处理时由 `router/attention.rs` 登记。应答回到编排层，再经适配器写回引擎。 |
| 分派和回送 | `api/dispatch.rs` 或 `tools/mod.rs` → `orchestrator/assign_flow.rs` 登记卡片并排队。成员投递委派后，`delegation.rs` 跟踪执行并向来源会话回送结果 |
| 读差异并合并成员分支 | `orchestrator/decision/` 判断恢复、合并与结束条件，`orchestrator/merge_flow.rs` 检查分支和工作区 |
| 离线编辑配置 | `banzi config` → `src/cli/config_editor/` 启动本机 HTTP 服务 → `web/src/config/` 编辑并提交 TOML 改动。运行中的服务通过 `daemon/reload` 重新读取磁盘配置。 |

依赖顺序以 [`src/lib.rs`](../src/lib.rs) 为准，由 [`script/check-layers.py`](../script/check-layers.py) 检查。任务、分派、授权等业务决定及业务事件集中在 `orchestrator/`。Router 管理会话流和待处理项，Host 托管实例，Engine 把引擎协议转换为统一接口。CLI、API 和工具层调用同一组编排操作。

## `src/` Rust 后端与客户端

| 文件 | 职责 |
| --- | --- |
| `main.rs` | 解析命令行、执行子命令，将错误写到 stderr 并返回退出码。 |
| `lib.rs` | 声明 crate 模块、导出公用错误类型，记录模块依赖方向。 |
| `daemon.rs` | 实现 `banzi serve`，装配服务和引擎事件接线，处理单实例锁、后台维护、drain、日志落盘和关闭时的 WAL checkpoint。 |
| `acp_bridge.rs` | 实现 `banzi acp`，把 banzi 会话投影为编辑器使用的 ACP v1 stdio 接口，处理编辑器请求、会话流、审批和断线恢复。 |
| `error.rs` | 公共错误枚举、JSON-RPC 错误转换和未实现功能的 `nyi` 构造函数。 |
| `ids.rs` | 任务、分派、会话、项目组和实例等强类型标识，以及外部 ID 和内部序号之间的转换。 |
| `paths.rs` | 配置、数据、socket、项目仓库、任务目录和实例目录等路径的统一构造与解析。 |
| `wire.rs` | 有大小上限的 NDJSON 输入读取，处理未结束的行及异步取消后续读。 |
| `event.rs` | 统一会话事件和引擎控制类型，包括 prompt 内容块、事件信封、投递状态、工具、提问、权限与轮次结果。 |
| `memory/recovery.rs` | 核对记忆归档提交，安全回退未完成的写入，遇到外部修改则保留现场。 |
| `memory/task_records.rs` | 按项目组读取 SQLite 任务记录，生成只读任务 Block。 |
| `memory.rs` | 管理全局和项目组 Markdown/Git 记忆、记忆块挂载与检索、草稿提议和审阅入库。 |
| `skills.rs` | 解析成员显式选择的技能，按项目技能优先、skit 补齐的顺序同步到私有技能目录，发布版本清单供会话加载。 |
| `notify.rs` | 根据通知配置向 ntfy 发送人工待处理等通知。 |

### `src/config/` 配置加载与生效

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 加载全局和各项目组 TOML，合并独立模板文件，解析提示词、规则文件和 agent 定义引用，汇总配置结果。 |
| `global.rs` | 定义服务监听、引擎、agent、默认 superagent、技能、凭据、限额、策略、记录和记忆等全局配置。 |
| `team.rs` | 定义项目组受管仓库、外部目录、superagent 位置、成员位置、附加目录权限、命令工具、能力和任务模板。 |
| `validate.rs` | 校验名称、引用、路径和访问范围，检查目录权限、命令工具、能力和模板之间的约束。 |
| `watch.rs` | 加载、持有和发布配置快照，显式重载成功后切换生效版本，供运行中组件订阅。 |

### `src/store/` SQLite 和数据库迁移

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 打开数据库、配置连接与 WAL、按顺序应用迁移，提供连接锁和事务入口。 |
| `devices.rs` | 生成并验证设备令牌，保存令牌摘要与持久服务器标识，支持设备查询和吊销。 |
| `events.rs` | 定义业务事件的种类、操作者、序号和持久化读写。 |
| `schema.sql` | v1 基线，创建任务、会话、分派、工具请求、待处理项、设备、实例、租约、熔断及恢复意图等表。 |
| `sessions-v2.sql` | 增加精确回放的会话事件、待发送 prompt、会话轮次状态和全局元数据。 |
| `orchestration-v3.sql` | 增加分派的开始与结束检查点，以及命令请求的执行数据。 |
| `notifications-v4.sql` | 增加独立的待处理项事件流，以及会话停止原因和轮次错误。 |
| `curation-v5.sql` | 增加任务结束后的记忆整理运行记录。 |
| `resume-v6.sql` | 保存会话启动签名和工具 schema，供恢复时核对。 |
| `requests-v7.sql` | 增加能力请求、任务级历史代分派开关和模板快照引用。 |
| `session-model-v8.sql` | 保存会话轮次 ID 和设置，增加按事件、工具调用和卡片定位快照的索引。 |
| `turn-source-v9.sql` | 保存当前轮次的来源。 |
| `session-overrides-v10.sql` | 保存用户为单个会话设置的覆盖值。 |
| `deliveries-v11.sql` | 增加会话代次、投递状态、历史、核查与重发关联，保存委派信封和幂等键，扩展卡片快照索引。 |
| `orchestration-v16.sql` | 保存显式恢复许可、任务合并状态和中断时的会话暂停规则。 |
| `board-review-v19.sql` | 任务级会话策略、执行会话占用、工作树快照和验证记录。下列迁移按历史版本说明建表用途，现行派发逻辑见 `orchestrator/` |
| `tasks-v21.sql` | 任务设置、派发方式和按任务计卡的视图 |
| `delegations-v20.sql` | 统一委派和回送状态，移除业务能力字段、源码快照表、验证记录和会话策略 |
| `decisions-v18.sql` | 独立保存人工暂停，记录待办关闭原因和成员分支最近通过检查的源提交，汇总待回答或确认的请求。 |
| `recovery-v17.sql` | 独立保存重启待确认标记和暂缓投递的回答，按当前发布卡片确定中断执行。 |
| `memory-board-v15.sql` | 将整理队列迁入任务板，保存整理状态和会话。 |
| `task-scope-v14.sql` | 记录用户发布、产物目录布局，扩展收尾依赖与派发事件索引。 |
| `board-v13.sql` | 建立草稿、发布版本和暂停点集合，将历史分派与待处理委派信封映射为任务卡。 |
| `member-sessions-v12.sql` | 移除旧任务计划状态与字段，增加显式关闭标记、按成员查询未终态分派的视图和固定端口段。 |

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
| `trace.rs` | 从数据库生成任务时间线及轮次、命令调用和费用统计，输出供追溯的 `transcript.md`。 |

### `src/workspace/` 文件系统与 Git

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 声明工作区操作模块，说明文件系统与 Git 操作的职责边界。 |
| `managed.rs` | 准备和核验项目组业务仓库 `repo/` 与资料分支工作树 `meta/`，刷新生成的项目规则。 |
| `git.rs` | 封装对命令行 Git 的调用和错误转换。 |
| `worktree.rs` | 创建分支或 detached 工作树、验证恢复目录、手动提交、读取差异和清理工作树 |
| `direct.rs` | 给原地写入的 Git 目录建立检查点，使用独立索引，并清理过期检查点引用。 |
| `shared.rs` | 初始化任务目录，校验交付相对路径并按分派和报告归档附件 |
| `command.rs` | 执行登记的命令，准备参数和工作目录，收集有限输出，并提供命令进程回收。 |
| `merge.rs` | 按给定顺序执行 `git merge --no-ff`，每步运行配置的检查命令，出现冲突或检查失败时停在当前步骤。 |
| `cleanup.rs` | 淘汰缓存、手动清理终态任务的干净工作树、归档任务，保留有未提交改动的工作树现场。 |

### `src/host/` 实例托管

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 启停并跟踪 agent 实例，维护实例端口、会话恢复签名、引擎事件泵、工具表刷新、空闲回收和孤儿进程清理。 |
| `spec.rs` | 将 agent 定义、成员位置和启动请求合成 `SessionSpec`，注入工作目录、实例环境与角色要求。 |

### `src/router/` 会话流与客户端推送

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 登记会话、安排 prompt 入队与发送、跟踪轮次、发布并持久化会话事件，处理资源订阅和历史读取。 |
| `snapshot.rs` | 将流式事件合并成可浏览的历史快照，按轮次和工具调用更新对应记录。 |
| `attention.rs` | 登记、读取和解决待处理项，保证并发回答时首个有效应答生效，并维护可续传的通知流。 |
| `delivery.rs` | 读取投递账本和快照，在同一事务内记录投递状态变化及其可回放历史。 |

### `src/orchestrator/` 编排与业务规则

| 文件 | 职责 |
| --- | --- |
| `mod.rs` | 声明 `Orchestrator`、运行时状态和公共业务操作，统一处理配置重载、权限、引擎事件及待处理项应答。 |
| `ops.rs` | 定义 CLI、协议和工具共享的编排参数、结果和调用者身份。 |
| `db.rs` | 读写任务、分派、投递、幂等键和恢复意图，封装授权查询及业务状态和事件的同事务更新。 |
| `task.rs` | 定义任务状态、驱动方和合法状态转换。 |
| `task_flow.rs` | 创建和结束任务，管理与 superagent 的对话、驱动方切换、总览、技能同步和记忆审阅等流程。 |
| `assignment.rs` | 定义分派和工具请求的状态与终态规则，以及分派状态转换。 |
| `board.rs` | 读取任务看板，登记卡片，校验修订号、排队编辑与启动条件 |
| `schedule_log.rs` | 记录调度等待原因及其解除 |
| `wait_graph.rs` | 按在途协助、成员占用和检出目录租约检查循环等待 |
| `assign_flow.rs` | 校验并派发卡片、排队和启动成员，准备执行目录，处理上报和附件归档 |
| `delegation.rs` | 登记成员委派，校验投卡权限与材料引用，处理待办、独立移交和协助回送 |
| `commands.rs` | 受理和串行调度命令工具，管理单请求取消、进程回收、结果唤醒和命令失败统计。 |
| `commit.rs` | 预览改动，复核内容并执行用户确认的提交 |
| `merge_flow.rs` | 校验分派执行结果、读取差异、处理合并确认并调用工作区合并，记录各步结果。 |
| `worktree_setup.rs` | 启动和追踪新工作树的初始化命令，管理任务内成员占用、完成状态和取消。 |
| `sessions.rs` | 创建和恢复直接会话，处理成员会话的关闭和重开、会话级控制权、权限请求及提问。 |
| `policy.rs` | 将统一工具动作归类，并按角色、路径、登记命令和配置判定放行、拒绝或询问。 |
| `prompts.rs` | 组装成员和 superagent 的系统提示词、分派首条消息以及恢复时的上下文。 |
| `wake.rs` | 定义唤醒消息及其格式，将同批待投递消息合并。 |
| `wake_flow.rs` | 记录和调度驱动方唤醒，结算轮次限额，处理不确定投递的人工核查及显式重发。 |
| `limits.rs` | 计算任务和分派的并发、轮次、时间及费用限额，给出等待原因。 |
| `breaker.rs` | 判断故障窗口是否达到熔断阈值，读取或记录成员熔断状态。 |
| `template.rs` | 渲染模板参数，从分派记录生成分工示例 |
| `recovery.rs` | 启动时核对中断状态和未完成意图，处理显式任务恢复、周期维护和记录清理。 |
| `curation.rs` | 用户手动发布专用整理卡，按段收集材料，维护整理状态、会话和清理。 |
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
| `mod.rs` | 启动回环 HTTP 服务，提供内置配置页面、访问令牌检查、配置 schema、模型查询和编辑接口。 |
| `files.rs` | 枚举、读取、校验和保存允许编辑的配置文件，处理路径校验及磁盘版本冲突。 |
| `document.rs` | 在原 TOML 上应用路径化编辑并生成预览，保留未修改的注释、字段和数值精度。 |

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
| `board.tsx` | 显示总览、项目组、任务入口和工作区文件页面。 |
| `task-kanban.tsx` | 按请求 ID 合并卡片与执行信息，展示看板和详情，编辑排队卡 |
| `workspace.tsx` | 工作台文件与会话分区、成员聚焦、侧栏和全屏操作 |
| `task.tsx` | 显示任务详情、执行树、时间线和任务级操作，组织会话、差异与文件视图。 |
| `forms.tsx` | 提供创建任务、建立直接会话和分派成员的表单。 |

### `web/src/components/` 工作台组件

| 文件 | 职责 |
| --- | --- |
| `ui.tsx` | 提供按钮、对话框、选择器、状态标签、空态与格式化等通用组件和函数。 |
| `attention.tsx` | 渲染待处理项和选项，提交权限、提问、合并等应答。 |
| `session.tsx` | 呈现会话事件、会话设置和成员会话列表，管理输入草稿、发送、取消和历史滚动。 |
| `delivery.tsx` | 展示会话投递账本，提供不确定投递的核查及适用时的重发操作。 |
| `changes.tsx` | 展示分派差异、文件分组和变更行，处理差异页面的分派选择。 |
| `files.tsx` | 浏览可访问的工作区目录，按需展开目录并分页读取文件。 |
| `content.tsx` | 渲染 Markdown、代码高亮和可导航的文件路径等会话与文件内容。 |
| `team-settings.tsx` | 提供运行中工作台的配置重载、提示词文件、技能选择与同步、记忆草稿审阅。 |

### `web/src/protocol/` 协议与数据变换

| 文件 | 职责 |
| --- | --- |
| `connection.ts` | 解析并保存设备连接信息，处理 WebSocket 握手、请求应答、超时和重连。 |
| `types.ts` | 定义前端收到的项目组、任务、会话、待处理项、投递、差异、文件等协议数据。 |
| `transcript.ts` | 将历史快照与实时会话事件合并到时间线，处理游标去重、流式文本和工具卡片更新。 |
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

### `web/src/config/` 独立配置编辑器界面

| 文件 | 职责 |
| --- | --- |
| `App.tsx` | 管理配置文件导航、主题、草稿、校验、预览和保存，调用独立编辑器的本机 HTTP 接口。 |
| `model.ts` | 定义配置编辑的数据类型、默认值、文件分类、模型查询缓存及路径化编辑和 TOML 字面量转换。 |
| `controls.tsx` | 提供表单分区、数值、文本、布尔、枚举、列表、键值和 JSON 编辑控件。 |
| `global-form.tsx` | 编辑全局设置、引擎、agent、模型和运行策略。 |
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

`adapters/` 存放独立适配器工程。Pi 通过 `banzi pi` 子进程运行，与 Rust 的 `external.rs` 使用同一套外置适配器协议。详细配置见 [Pi 适配器说明](adapter/pi.md)。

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
| `task_flow/kanban.rs` | 验证委派回送、多成员接力、排队编辑和未提交配方的快照交接 |
| `task_flow/board_review.rs` | 验证看板、会话策略、手动提交与快照校验 |
| `task_flow/recheck.rs` | 验证恢复和记忆的异常及并发路径 |
| `task_flow.rs` | 验证任务和分派、会话重开、检查点、合并、限额、命令、委派、交付物、投递、重启恢复及专项真实引擎流程。 |
| `storage_features.rs` | 验证记忆审阅与归档、导出内容扫描、原始日志刷新压缩和半行修复。 |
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
| `agy/` | 按版本保存 agy headless 录制，当前版本目录为 `1.5.20/`。 |
| `codex/` | 按版本保存 Codex app-server 录制和验收输出，当前版本目录为 `0.156.0/`。 |

#### `tests/fixtures/agy/1.5.20/`

| 文件 | 职责 |
| --- | --- |
| `README.md` | 记录实测环境、脱敏规则和各录制场景。 |
| `multiturn-and-tools.ndjson` | 记录握手、多轮步骤事件、工具拒绝和超时。 |
| `resume.ndjson` | 记录新进程恢复原会话后的流式输出。 |
| `mcp-relay.ndjson` | 记录经 stdio MCP 转接调用工具的结果。 |
| `sigint-cancel.ndjson` | 记录发送 SIGINT 后的取消结果和进程退出。 |

#### `tests/fixtures/codex/0.156.0/`

下面以文件名模式合列一组证据。对于同一场景，`.ndjson` 保存协议帧，`.stderr` 保存诊断输出，`*-results.json` 保存探针结果，`.log` 保存实测或 Rust 测试输出。详细场景与结论见 [录制说明](../tests/fixtures/codex/0.156.0/README.md)。

| 文件或文件名模式 | 记录内容 |
| --- | --- |
| `README.md`、`SHA256SUMS` | 记录场景、脱敏规则及复测结果，提供已归档文件的校验值。 |
| `initial.*` | 握手、建线程、文本和 token 用量。 |
| `controls.*` | 审批允许和拒绝、内带工具、等待时取消和后续轮次。 |
| `extra.*` | 线程设置修改与附加交互探测。 |
| `resume.*` | 新进程恢复先前的线程。 |
| `boundaries.*`、`boundaries-retry.*` | 只读限制、后台命令、取消和 Plan 模式提问边界。 |
| `remaining.*`、`remaining-results.json` | 活动命令时关闭 stdin 后的退出情况和子进程检查。 |
| `isolation.*`、`isolation-results.json` | 独立目录下的技能发现与隔离探测。 |
| `skills-disabled.*`、`skills-disabled-results.json` | 按路径禁用技能后的目录和模型响应。 |
| `files-mcp.*`、`files-mcp-results.json` | 外部 MCP 调用、附加目录写入和文件审批。 |
| `rust-compare*.ndjson`、`rust-live-number.log`、`rust-final-before-rotation.log` | Rust 适配器与直接探针的真实会话对照，以及日志轮转前的回归。 |
| `luna-tasks-*.log` | 最小任务闭环的多次实测。 |
| `luna-parallel-*.log`、`luna-guided.log`、`live-v4-failed.log` | 并行分派、只读审查、命令审批、续接与合并的通过和失败记录。 |
| `rules-profile.*`、`rules-profile-baseline.*` | 命名权限 profile 的规则文件保护探针及基线。 |
| `p0-baseline*.ndjson`、`p0-baseline*.stderr`、`banzi-p0-baseline-20261115.log`、`banzi-p0-valid-config.log` | 初始无效配置和补齐配置后的基线对照。 |
| `p0-rules-*.ndjson`、`p0-rules-*.stderr`、`banzi-p0-rules-*.log` | 规则文件、精确嵌套路径、权限匹配和提权场景。 |
| `p0-rename-20261115.*`、`banzi-p0-rename.log` | 文件移动的协议字段与翻译探针。 |
| `p0-memory-v1-*`、`p0-memory-v2-*`、`p0-memory-override-v1-*`、`p0-memory-generation-state.json`、`banzi-p0-memory*.log` | 原生记忆开关、线程覆盖、生成状态及恢复时的隔离探测。 |
| `banzi-p1-luna-adapter.log`、`banzi-p1-luna-tasks.log` | 真实适配器控制与编排任务的后续回归。 |

## 配置示例、脚本与 CI

| 目录 | 文件与职责 |
| --- | --- |
| `config.example/` | `config.toml` 演示全局引擎、agent、凭据来源和运行策略。 |
| `config.example/teams/` | `zed.toml` 演示项目仓库、外部目录、不同职责的成员、命令工具和能力。 |
| `config.example/prompts/` | `superagent.md` 演示项目组带头人的职责、分派、验收和合并流程。 |
| `script/` | `check-layers.py` 检查 Rust 模块依赖方向。 |
| `script/` | `supervise.py` 提供进程监护和故障通知，也可仅发送通知。 |
| `script/` | `banzi.service` 是启动并有限重启 banzi 的 systemd 用户服务模板。 |
| `script/` | `banzi-failed.service` 是 systemd 故障通知单元，调用 `supervise.py --notify-only`。 |
| `script/` | `dev.banzi.plist` 是 macOS launchd 用户服务模板。 |
| `.github/workflows/` | `check.yml` 在 Linux 和 macOS 检查 Rust 格式、测试、Clippy、分层和 Pi 适配器，并在 Linux 回归独立配置页面。 |

## `docs/` 文档索引

| 文件 | 内容 |
| --- | --- |
| [`source-guide.md`](source-guide.md) | 当前文档，按源码目录与文件定位实现。 |
| [`HANDOFF.md`](HANDOFF.md) | 开发交接、设计约定、分阶段范围、偏离记录和验收结果。 |
| [`configuration.md`](configuration.md) | TOML 字段、默认值、配置示例与编辑器用法。 |
| [`deployment.md`](deployment.md) | 服务部署、目录和进程托管方法。 |
| [`adapter/protocol.md`](adapter/protocol.md) | 外置适配器 stdio 协议、能力、会话操作与事件格式。 |
| [`adapter/pi.md`](adapter/pi.md) | Pi SDK 适配器的构建、配置、运行和能力说明。 |
| [`web.md`](web.md) | 工作台访问、开发与浏览器联调。 |
| [`web-backend.md`](web-backend.md) | Web 接入、代理、连接生命周期、协议同步和后端接口设计。 |
| [`gui-spec.md`](gui-spec.md) | GUI 的使用场景、信息架构、交互和视觉规范。 |
| [`workspace-layout.md`](workspace-layout.md) | 运行时目录结构、挂载权限和生命周期。 |
| [`workspace-write-allowlist.md`](workspace-write-allowlist.md) | 分派目录写入白名单的备选方案与启用前验收。 |
| [`agent-data-exchange.md`](agent-data-exchange.md) | 运行时委派、交付物引用和报告回送 |
| [任务看板](design/banzi-06-任务看板.md) | 逐卡派发、排队与回送的完整示例 |
| [`memory-system.md`](memory-system.md) | 记忆仓库、记忆块、检索和审阅流程。 |
| [`skills-integration.md`](skills-integration.md) | 技能来源、选择、同步和引擎原生加载。 |
| [`prompt-constraints.md`](prompt-constraints.md) | system prompt、平台约束与项目规则的注入设计。 |
| [`fault-validation.md`](fault-validation.md) | 强杀、磁盘写满等故障场景及验证口径。 |

| 子目录 | 文件与内容 |
| --- | --- |
| `api/` | [`README.md`](api/README.md) 是客户端协议和方法目录。[`06-fake.md`](api/06-fake.md) 说明 fake 脚本格式。 |
| `design/` | [`banzi-01-方向讨论.md`](design/banzi-01-方向讨论.md) 记录前提和决策。[`banzi-02-需求设计.md`](design/banzi-02-需求设计.md) 定义需求与验收口径。[`banzi-03-方案设计与实现.md`](design/banzi-03-方案设计与实现.md) 描述架构、实现机制和实测结论。[`banzi-04-开发计划.md`](design/banzi-04-开发计划.md) 划分开发阶段。[`banzi-05-会话事件模型.md`](design/banzi-05-会话事件模型.md) 定义统一会话流。 |
| `design/archive/` | [`agent-manager-direction-v0.3.15.md`](design/archive/agent-manager-direction-v0.3.15.md) 保存早期方向讨论版本。 |
| `prototypes/` | [`banzi-gui-direction-a.html`](prototypes/banzi-gui-direction-a.html) 是 GUI 方向 A 的浏览器原型。 |
| `reviews/` | [`2026-12-02-5def3d4-backend-review.md`](reviews/2026-12-02-5def3d4-backend-review.md) 评审后端。[`2026-12-02-a1d0afb-web-ui-review.md`](reviews/2026-12-02-a1d0afb-web-ui-review.md) 评审 Web 界面。[`2026-12-09-0bd559d-review.md`](reviews/2026-12-09-0bd559d-review.md) 评审项目受管仓库与资料分支。[`review-2a577c0.md`](reviews/review-2a577c0.md) 评审配置重载、技能和记忆等改动。 |
| `skills/` | 存放仓库自带的技能说明。 |
| `skills/banzi-debug/` | [`SKILL.md`](../skills/banzi-debug/SKILL.md) 记录排查 daemon、会话和工作区问题的方法。 |
| `../skills/banzi-config-recommender/` | [`SKILL.md`](../skills/banzi-config-recommender/SKILL.md) 将项目或工作流转换为推荐的 banzi 配置。 |
