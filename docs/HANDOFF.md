# banzi 开发交接文档

> 2026-12-18 更新。当前设计见[任务看板](design/banzi-06-任务看板.md)和[记忆系统](memory-system.md)。第 8、10 节按时间保留历史方案及实测范围。
> 本文记录实现、验证、剩余工作和设计偏离。它不重复设计文档的内容,只给指向。

## 1. 现状

`banzi/` 已接入 Codex、agy-headless、fake 和外置适配器，并实现会话、编排、工作区、权限、记录和记忆主链路。用户要求开发全部已定功能;**整体尚未全部验收,持续开发中**。不能用已接线或没有 nyi 代替需求验收。

| 项 | 当前验证状态 |
|---|---|
| 常规测试 | 客户端协议 v30 的 Rust 测试 261 项通过，默认忽略 11 项。Web 单测 18 项和两套浏览器联调通过。详见第 10 节。Linux arm64 上一次全量记录为 2026-11-30 的 155 项 |
| 真实 Codex | 0.177.3 的启动与权限设置、真实模型工具调用、恢复及取消通过。同成员两张 worktree 卡复用会话，自审期间 Git 查询和文件写入均未请求审批。既有 0.156.0 实测记录见方案第 13 节 |
| 真实任务 | 早期实测覆盖并行、审查、续接、合并和构建请求往返。新看板的成员接力与附件交接已用 fake 验证，真实引擎的多轮回送待验证 |
| ACP | macOS 上 fake 与真实 Codex 均通过空闲重启和活动输出、审批等待、工具等待期间的强杀，以及持续离线的验收。重连期限覆盖握手和恢复，旧 prompt 不重发，迟到审批失效 |
| 数据库 | SQLite v23。新增任务记忆选择、整理范围、来源复核与定时记录。持久化派发前暂停、单卡放行与阶段记录。使用 `delegations` 保存投卡与回送信息，附件按分派和报告归档 |
| 协议 | banzi v31，外置适配器 v4。接口目录见 [协议文档](api/README.md) |
| 任务看板 | 用户、superagent 或按设置采用来源建议选人，Web 支持批量派发。同任务同成员串行接单，按权限投递协助或独立移交。支持全板或单卡暂停、派发前改派与编辑、未上报提示和手动提交 |
| 运行辅助 | stderr 轮转、周期清理、配置重载事件、drain、adapter-check 已实现;systemd/launchd/CI 模板已提供,未安装或远端运行 |

**已实现并有测试覆盖:** socket/WebSocket、设备认证与吊销、会话历史与续传、权限与问题先答生效、任务/分派、直接对话关闭与重开、任务内排队、命令工具与单请求取消/失败升级、worktree/直接写入检查点/合并、模板、接管、恢复分派、成员技能清单与预加载、记忆检索/新增与修改提议/审阅、终态任务手动发布只读整理卡、16MiB 协议输入限制、设备完整连接链接和常用 CLI 可读输出。Host 使用每实例 home、进程组、PID 启动时间核验、配置变更后的空闲重启和 resume 签名。关闭直接会话后再次 prompt,先排空旧事件,能 resume 就恢复线程,否则带历史摘要启动并保留原始日志。daemon 有单实例锁、drain、命令回收、事件落盘和 WAL checkpoint。

**真实验收边界:** 完整工作流测试已验证两个独立 Python 实现并行、异步 check 唤醒、只读审查、continue_of 修改、两分支合并与独立断言,一次全程通过为 61.04 秒。后续复测的只读命令形式发生变化,严格测试在权限处停下;保留失败证据,不手工批准来制造成功。系统提示词补“每次读取一项、使用准确路径”的操作说明,授权仍由代码决定。补操作说明后两项任务测试均通过(116.40秒)。方案 A 继续验证,不能由这些成功推出复杂任务可靠。

**仍需完成或验证。** 待验证的内容包括 Linux 后台进程回收、跨介质崩溃窗口、真实引擎间的交接和长任务稳定性。核心验收继续优先，agy-headless 已接入，Claude 适配器顺延。详见第 6、9、10 节。

**现在就能跑的:**

```sh
cargo build
banzi --config-dir <目录> config check       # 离线校验配置，按项目组列出错误
banzi --config-dir <目录> teams check        # daemon 运行时还会查询引擎自检结果
banzi --config-dir <目录> --data-dir <目录> serve   # 起 daemon:加载配置、建库、监听本机 socket
banzi teams list                              # CLI → socket → hello → 分发 → 返回
banzi tasks assign t_1 server-dev --brief x   # 已创建任务后可创建分派,用 fake / external 验证
banzi restart                                 # daemon 退出
banzi fake-agent                              # 说适配器协议的参考程序,从 stdin 读一行一帧的 JSON-RPC
```

也就是说,"CLI → 本机 socket → 握手 → 方法分发 → 编排操作"这条链路已经通了,每个方法都接到了对应的函数上;后续工作主要是补齐验收、恢复边界与顺延引擎;不能只按 nyi 数量判断完成。

**已经实现、可作为样板的模块**(可以当作写法的样板):配置(`config/`:agent 定义、项目组、校验)和外置适配器(`engine/external.rs` 加 `cli/fake_agent.rs`,有 14 个集成测试),以及 fake 脚本适配器(`engine/fake.rs`、`engine/fake/script.rs`,13 个测试)。其他主链路也已实现,逐项验证状态见本节与第 10 节。

**开工前请先读:** 本文第 3 节(尤其 3.3 的八条设计)、第 5 节、第 6 节里当前阶段的小节;仓库工作约定见 [AGENTS.md](../AGENTS.md)。阶段 1 的第一步改为实测 Codex app-server(`gpt-5.6-luna`),先使用官方程序验证协议,再写适配器。首批结论见方案第 13 节。

**还没做、需要我决定的:** 见第 9 节。

## 2. 文档地图

| 文档 | 位置 | 用途 |
|---|---|---|
| 方向讨论 | [design/banzi-01-方向讨论.md](design/banzi-01-方向讨论.md) | 做什么、不做什么、已定决策。**动手前必读第 1、2 节** |
| 需求设计 | [design/banzi-02-需求设计.md](design/banzi-02-需求设计.md) | 编号需求 `R-XXX-n` 和验收口径 |
| 方案设计与实现 | [design/banzi-03-方案设计与实现.md](design/banzi-03-方案设计与实现.md) | 配置、机制、协议、实测清单 |
| 记忆块 | [使用指南](memory/README.md)、[创建 Skill](memory/banzi-create-memory-block/SKILL.md) | 组织资料、生成 `MEMORY.md`、挂载和试读 |
| Web 交互 | [UI 规范](gui-spec.md)、[项目组概览](prototypes/memory-desk.html#team)、[记忆工作台](prototypes/memory-desk.html) | 查看目标布局与离线原型。已上线操作见 [Web 使用说明](web.md) |
| 运行诊断 | [诊断字段与等待原因](diagnostics.md)、[banzi-debug](../skills/banzi-debug/SKILL.md) | 按启动、任务、分派、投递、会话和轮次排障 |
| 任务看板 | [看板设计](design/banzi-06-任务看板.md) · [数据交换](agent-data-exchange.md) | 逐卡派发、结果回送与恢复 |
| 历史复评 | [恢复与成果管理跟踪表](reviews/2026-12-13-orchestration-tracker.md) | 旧版实测记录。派发与回送规则以上一行的看板设计为准 |
| 开发计划 | [design/banzi-04-开发计划.md](design/banzi-04-开发计划.md) | 阶段划分和每阶段的验收 |
| 本文 | `HANDOFF.md` | 设计要点、目录、分阶段指南和验证记录 |
| 接口文档 | [api/README.md](api/README.md) | banzi 协议 v31，含方法目录与游标规则 |
| 适配器协议 | [adapter/protocol.md](adapter/protocol.md) | 外置适配器（自研 agent、边车）与 banzi 之间的协议 v4，banzi 一侧已实现 |

规则(来自方向讨论):下层文档与上层冲突时以上层为准。代码注释里的 `R-TASK-5` 指需求编号,"方案 4.3"指方案文档的章节。

**实现与设计不一致时:** 不要悄悄按自己的理解写。先在本文第 8 节登记,再改代码;影响线上格式的同时改 `docs/api/` 并提升协议版本。

## 3. 设计要点

### 3.1 进程和数据流

```mermaid
flowchart LR
    subgraph clients["客户端一侧(同一个可执行文件的不同子命令)"]
        cli["cli<br/>banzi tasks …"]
        bridge["acp_bridge<br/>banzi acp"]
        relay["cli::relay<br/>banzi mcp(仅转接投递的引擎)"]
    end
    app["内置 Web / Android App"]

    subgraph daemon["banzi serve"]
        gw["gateway<br/>本机 socket / WebSocket"]
        api["api::dispatch<br/>方法 → 函数"]
        tools["tools::ToolService<br/>工具 → 函数"]
        orch["orchestrator<br/>状态机、唤醒、限额、授权"]
        router["router<br/>会话流、快照、待处理项、推送总线"]
        host["host<br/>实例进程"]
        engine["engine<br/>claude / codex / fake / …"]
        ws["workspace / memory / skills / records"]
        store[("store<br/>SQLite")]
    end
    agent["agent 进程"]

    cli & bridge --> gw
    app --> gw
    relay --> gw
    gw --> api --> orch
    api -- "mcp/message" --> tools --> orch
    orch --> router --> host --> engine
    engine <-- "引擎的官方通道:prompt、取消、换模型<br/>权限请求、提问、工具调用" --> agent
    orch --> ws
    orch & router --> store
    agent -. "stdio MCP(退路)" .-> relay
    engine -. "EngineEvent" .-> host -. "SessionSink(daemon 接线)" .-> router & orch & tools
    router -. "Push" .-> gw
```

三条典型路径,读代码时可以顺着走:

1. **我发一条消息:** `gateway::serve_socket` → `api::dispatch`(`sessions/prompt`)→ `Orchestrator::user_prompt` → `Router::prompt`(记录用户消息、忙时排队)→ `Host::prompt` → `EngineSession::prompt`。回来的路:适配器发 `EngineEvent` → `Host` 的事件泵 → `daemon::EventWiring` → `Router::publish`(编 seq、写快照)→ `Push::SessionEvent` → 各连接按订阅过滤后发 `sessions/event`。
2. **权限请求(所有引擎同一条路):** 引擎在自己的通道上发出请求(Claude Code 是 stdout 上的 `can_use_tool` 控制请求,Codex 是 app-server 的审批请求)→ 适配器归一成 `EngineEvent::Permission`(带 `ToolAction` 和 `responder`)→ `Host` 的事件泵 → `daemon::EventWiring` → `Orchestrator::on_engine_event` → `authorize` → `policy::classify` / `decide`。放行则直接回 `responder`;否则建待处理项、推给所有客户端、通知我,等 `attention/answer` → `Orchestrator::answer_attention` → `responder` → 适配器按引擎的格式写回。全程不经 MCP。
3. **一次分派。** 用户调用 `tasks/assign`，superagent 调用 `assign_card`。两条入口都通过 `queue_card_assignment` 写入分派和事件。执行成员忙时排队。成员可以在执行中通过 `request_delegate` 投递卡片，被选中的执行人上报结果后，系统将报告作为消息送回来源会话。

### 3.2 模块依赖顺序

每个模块只能依赖排在它前面的模块(同一行内从左到右)。`script/check-layers.py` 检查这一点,改动后跑一下。

```text
 1  error  ids  paths  wire           基础类型、目录布局、有界协议输入
 2  config  event                     配置快照;自研会话事件与引擎控制类型
 3  store                             SQLite:迁移、业务事件、设备
 4  engine                            引擎适配器(claude / codex / fake,以后的 pi / opencode / 自研)
 5  records  workspace  skills  memory  notify
 6  host                              实例进程托管
 7  router                            会话路由:会话流、快照、待处理项、推送总线
 8  orchestrator                      编排:状态机、唤醒、限额、授权、熔断、控制权
 9  tools                             给 agent 的 banzi 工具(工具 → 编排操作)
10  api                               banzi 协议(方法 → 编排操作 / 会话路由)
11  gateway  daemon                   监听与装配
12  acp_bridge  cli                   客户端一侧:只用 api 的类型,经 socket 调 daemon
```

现在是单 crate。日后要拆 crate 时,按这张表的行切分即可,依赖方向已经是单向的。

### 3.3 八条贯穿全局的设计

**(1) 派发入口共用业务逻辑(R-TASK-12)。** CLI 和 Web 通过 `tasks/assign` 传入 `DirectCard`，superagent 通过 `assign_card` 传入 `DispatchCardParams`，工具的任务和调用方由会话确定。两个入口都在 `Orchestrator` 内校验身份、任务和成员，在 `queue_card_assignment` 中写入分派及事件。API、工具与 CLI 负责解析和分发。

**(2) 并发模型:锁内决定,锁外执行。** 权威状态在 SQLite;`Orchestrator::runtime` 只放可丢弃的运行时数据(待回答的 oneshot、唤醒队列、定时器)。每个操作三步:锁内(同步锁 + SQLite 事务)校验、状态机迁移、写状态和事件和意图、收集副作用;锁外执行副作用(起进程、git、发 prompt);结果经 `on_*` 方法重新进锁。同步锁的守卫不是 `Send`,持锁 `await` 编译不过。意图表 `intents` 里剩下的条目就是崩溃恢复时要核对的东西。详见 `orchestrator/mod.rs` 开头。

**(3) 统一事件模型(R-ENG-1)。** `event.rs` 定义输入块、事件载荷与会话信封。内置及外置适配器用同一套引擎事件，router 为增量与历史快照分配序号，ACP v1 的投影只在编辑器桥接中执行。

**(4) prompt 只有一个入口,唤醒在编排层合并。** 任何人发给 agent 的消息都走 `Router::prompt`:记录用户消息及来源、会话忙时排队。唤醒(方案 4.5)由 `Orchestrator` 自己按会话攒着,目标会话空闲时用 `wake::merge` 合成一条再交给 `Router::prompt`。所以 router 不需要认识消息内容,"两个成员同时完成时 superagent 只收到一条"由 `wake` 保证。

**(5) 对 agent 的控制全部直连(R-ENG-9)。** banzi 对 agent 做的每件事(发 prompt、取消、换模型、换模式、回答权限请求、回答提问)都走适配器与引擎之间的那条官方通道,不经 MCP 转发。agent 发来的权限请求、提问、工具调用从同一条通道上来,变成 `EngineEvent::Permission` / `Question` / `ToolCall`,各带一个 oneshot `responder`;适配器的读循环等到回答后按引擎的格式写回。因此 `EngineSession` 上没有"回答权限请求"的方法,`Orchestrator::authorize` 不区分引擎。

banzi 给 agent 的工具(编排、上报、命令工具)也由适配器负责送达:默认内带(`ToolDelivery::InBand`,工具表登记给引擎,调用以 `ToolCall` 事件上来,不启动额外进程,不需要凭据);只有接收不了内带工具的引擎才用 `banzi mcp` 转接(`ToolDelivery::Relay`)。两条路在 `tools::ToolService::call` 汇合,工具实现只有一份。

**(6) 待处理项:router 登记,orchestrator 生效。** `router::attention` 只做登记、先到者生效、广播;应答之后的效果(放行工具、处理委派、执行合并、恢复任务……)由 `Orchestrator::answer_attention` 按类型分发。外部入口一律调 orchestrator。

**(7) 上游不认识引擎,只认能力(R-ENG-10)。** 每个适配器用 `engine::Capabilities` 如实声明:发不发权限请求和提问、能否取消 / 中途换模型 / 换模式、能否 resume / fork、能否挂外部 MCP、banzi 工具怎么送达、报不报费用。host 和 orchestrator 按能力降级(调用前拒绝并说明原因、`teams check` 提示 agent 定义用不了的功能),不写 `if 引擎 == …`。新增引擎(pi、opencode、自研 agent)的步骤在 `engine/mod.rs` 开头;做完那五步之后不应该需要改任何上游模块。

**(8) agent 定义和位置分开;superagent 是一个位置(R-TEAM-8、9)。** 全局 `[agents.<名>]` 定义"一个 agent 是谁"(引擎、模型、思考深度、system prompt、MCP 和职责说明),不含 Skill 或项目相关内容;项目组里 `[[members]]` 的条目和 `[superagent]` 是位置,各引用一个定义,成员再加上只属于本项目的绑定、Skill 来源和暴露清单。普通成员可选 `allow_skill_propose`，`[superagent]` 不接受该字段。解析位置用 `GlobalConfig::agent_for` / `superagent_agent` / `description_of`,Skill 清单按位置解析，不再合并定义级技能。superagent 和 `memory_curator` 的 Skill 提议权限由系统强制关闭。

superagent 和成员用同一种定义,**差别全部由位置决定、由系统强制**,代码里对应三处:工具表按 `SessionRole` 生成(`tools::catalog::tools_for`);`host/spec.rs` 给 superagent 位置的会话加 `SessionSpec::deny_actions`(禁改文件、禁执行命令、禁起子 agent,适配器映射成引擎的工具名);`Orchestrator::authorize` 对 superagent 位置的这类权限请求直接拒绝(给禁不掉工具的引擎兜底)。不要通过在 agent 定义里写 `deny_tools`、或者靠提示词来实现这些约束。

我和 superagent 共用单卡派发操作。提交、合并和结束任务由我控制。默认由我驱动（`Driver::Me`），常驻 superagent 可响应直接对话。`hand_over_task` 开启自动唤醒，`take_over_task` 切回手动。

### 3.4 身份和连接

- **本机 socket** 上的连接不需要设备令牌(能连上就是我本人),身份是 `Me { device: "local" }`。
- **WebSocket** 连接的 `hello` 必须带设备令牌。
- **agent 调 banzi 工具时的身份:** 内带投递的引擎,身份就是事件所属的会话,没有凭据。走转接的引擎,`banzi mcp` 连本机 socket,`hello` 里带 `mcp: { session, token }`;这条连接的身份是那个 agent 会话,只能调 `mcp/message`。凭据只用于区分会话,不是防护边界(方案 4.2)。
- 帧格式:socket 上一行一个 JSON;WebSocket 上一个文本帧一个 JSON。

### 3.5 存储

- `src/store/schema.sql` 是完整的第 1 版表结构,阶段 2b、3 用到的表(租约、熔断、意图)也已经建好,避免早期频繁迁移。结构变化时往 `MIGRATIONS` 追加,不改已有项。
- 对外 ID = 前缀 + 自增主键:`t_`任务、`a_`分派、`s_`会话、`r_`工具请求、`n_`待处理项、`d_`设备。
- 订阅游标:会话资源用会话内的 `seq`;`board`、`task:<id>` 用业务事件表的 `seq`;`attention` 用独立持久通知流的 `seq`(第 8 节第 43 条)。
- 一个连接一把同步锁。单用户的写入量不需要连接池。

## 4. 目录结构

项目仍是独立单 crate;路径以下均相对于 `banzi/`。表中的“已实现”描述代码状态,不替代第 6/10 节的验收。

| 目录/文件 | 当前内容 |
|---|---|
| `src/config/` | TOML、定义/位置分离、路径校验、模板目录、内容指纹热加载 |
| `src/store/` | SQLite、追加迁移 v2–v21、设备令牌哈希、业务事件 |
| `src/engine/codex.rs`、`codex/` | app-server 启动/控制、独立 home、审批/提问/内带工具、事件翻译、版本校验 |
| `src/engine/fake.rs`、`fake/` | 可编脚本的确定性引擎 |
| `src/engine/external.rs`、`mcp_frame.rs`、`log.rs` | 外置适配器 v4、工具帧、stderr 大小轮转 |
| `src/engine/claude.rs` | 顺延的 Claude 接口草案;仍有 2 个 nyi,不可使用 |
| `src/host/` | 实例进程、home/cache/端口、resume 签名、事件泵、孤儿进程回收 |
| `src/router/` | 会话快照/事件流/提示队列、attention 独立持久通知流 |
| `src/orchestrator/{task_flow,assign_flow,merge_flow,wake_flow,db}.rs` | 任务、分派、报告、合并与数据库操作 |
| `src/orchestrator/{board,delegation,wait_graph,commit,schedule_log}.rs` | 看板、委派回送、等待闭环检查、手动提交、调度诊断 |
| `src/orchestrator/sessions.rs`、`commands.rs` | 对话/控制/权限、命令队列/回收/结果唤醒 |
| `src/orchestrator/recovery.rs`、`curation.rs` | 中断恢复、意图核对、周期维护、记忆整理队列 |
| `src/orchestrator/{task,assignment,policy,wake,limits,prompts,breaker,template}.rs` | 状态机、策略、限额、提示和模板 |
| `src/workspace/` | worktree、共享文件、直接写入检查点、租约、命令、合并、清理 |
| `src/records/` | 原始 NDJSON、断尾修复、压缩/恢复追加、trace、导出扫描 |
| `src/memory.rs`、`skills.rs`、`notify.rs` | 记忆 Git/提议/审阅凭据、技能原生/中心投递、ntfy |
| `src/tools/` | 按角色工具表与 JSON Schema、内带/MCP 统一分发 |
| `src/api/` | 协议 v28、方法分发、文件接口、共用 socket 客户端 |
| `src/gateway/`、`daemon.rs` | socket/WebSocket、鉴权、游标补发、装配、drain |
| `src/acp_bridge.rs` | ACP v1 会话投影,声明实际支持的能力 |
| `src/cli/` | CLI、fake-agent、MCP relay、adapter-check;输出为 JSON |
| `tests/` | fake/external/会话/任务/存储/配置集成测试,3 个显式真实 Luna 用例 |
| `tests/fixtures/codex/0.156.0/` | 脱敏协议录制、成功与失败日志、校验和 |
| `config.example/` | Codex 0.156.0 / gpt-5.6-luna 示例配置、规则与提示词;路径需按本机修改 |
| `script/`、`.github/workflows/` | 分层检查、systemd/launchd、监护/崩溃通知、CI 模板 |
| `docs/` | HANDOFF、API、外置适配器协议、部署文档 |

## 5. 约定

**占位。** 未实现的函数返回 `nyi("阶段", "需求编号 + 说明")`,不用 `todo!()`(daemon 不能 panic)。`rg 'nyi\("2a"' src/` 列出某个阶段的待办。函数内部的未尽事项写 `// TODO(阶段): …`。实现后删除对应 nyi 并测试真实行为;walking_skeleton 已改为实行为验收。

**先写纯函数。** 骨架里凡是规则明确的部分(状态机、限额、策略判定、唤醒文字、命令拼接、路径)都写成了不碰 IO 的函数并带测试。继续保持:新规则先写成纯函数加测试,再接到 `Orchestrator` 里。

**测试用 fake 引擎。** 集成测试按 `tests/walking_skeleton.rs` 的写法:`daemon::build` 装配、临时目录、`[engines.fake]`。不要让测试依赖真实的 `claude`。fake 的脚本化是阶段 1 的早期工作,后面所有集成测试都靠它。引擎适配器的翻译函数用录制的真实输出做契约测试。

**错误消息是给人和模型看的。** `Error` 的文字会原样出现在 CLI、App 和 agent 看到的工具结果里。写清楚发生了什么、对方可以怎么做。

**事件。** 每个状态变化写一条业务事件(R-REC-3),和状态更新在同一个事务里。事件只在 `Orchestrator` 里写。新增事件种类加到 `store/events.rs` 的 `event_kinds!`,`data` 字段的结构写进接口文档。

**线上格式。** banzi 自己的字段一律 snake_case;ACP 类型保持它原有的 camelCase。任何线上格式变化都要改 `docs/api/` 并提升 `api::PROTOCOL_VERSION`。

**简化原则(方向 1.4)适用于实现。** 只有我一个人用;我在场,不需要自愈;能用确定性程序做的不交给模型;不为假想的需求加抽象。拿不准要不要做时,去查方向讨论第 1.5 节和第 8 节的"不做"和"可加回"清单。

**实际依赖。** 已使用 tokio-tungstenite、sha2、zstd、jsonschema、libc、reqwest、getrandom、serde_yaml_ng 等;以 Cargo.toml/Cargo.lock 为准。配置监视使用内容指纹轮询,没有引入 notify crate。MCP 帧为最小手写实现,不引入 SDK。

## 6. 分阶段填充指南

每个阶段的范围和验收以开发计划第 2 节为准。这里给的是顺序、落点和容易踩的地方。每完成一个阶段,按开发计划第 6 节更新方案文档、接口文档版本和估算。

### 验收矩阵（2026-12-15 更新任务看板）

| 阶段 | 已实现/已验收 | 尚未完成的验收或功能 |
|---|---|---|
| 1 | Codex 真实控制协议、直接会话、非空计划和推理增量、macOS 真实 Codex 断线矩阵和 Linux fake ACP。WebSocket 认证、设备链接、游标、配置监视与 stderr 轮转已有覆盖 | 其他 Codex 版本的运行时兼容性、Linux 真实引擎断线和后台进程回收 |
| 2a | fake 覆盖逐卡派发、多层交接、失败回送、同成员排队、附件归档和恢复。历史真实模型结果见第 10 节 | 真实引擎间的连续投卡、材料交接和报告回送 |
| 2b | 记录/清理/恢复/熔断/检查点/端口/费用能力降级/通知/总览/adapter-check、单请求取消与失败升级、协议输入限制 | 任意崩溃点、磁盘写满全矩阵、Linux 后代进程;未知外部效果必须人工核对 |
| 3 | 两层 Markdown+Git、提议/审阅/整理、原生记忆 v1/v2 canary、恢复和换模式隔离、规则文件审批拒绝 | 规则与记忆分离，实际文件隔离取决于引擎与宿主环境 |
| 更多引擎 | agy-headless 已接入，含四组 agy 1.5.20 协议录制。Pi SDK 0.76.0 边车已实现，通过模拟模型与真实 daemon 联调 | Pi 真实供应商模型验收，Claude 与 opencode 接入 |

以下保留原分阶段指南和验收口径,按上表确定剩余工作,不要重新从空骨架实现。

### 阶段 1:独立运行

目标:替代现有 acp-mux。此阶段只有"直接对话"(`sessions/create`),没有任务。

**建议顺序:**

1. **实测 Codex app-server**(方案第 13 节,先做,模型固定 `gpt-5.6-luna`)。先跑 `initialize`、`thread/start` / `turn/start`、审批请求和应答、`turn/interrupt`、`dynamicTools` / `item/tool/call`,记录真实双向消息到 `tests/fixtures/codex/<版本>/`。2026-11-13 首批实测已完成,剩余项仍以方案第 13 节为准。Claude Code 实测顺延到接入该引擎前。
2. **fake 适配器脚本化:已完成**(`engine/fake.rs`、`engine/fake/script.rs`)。覆盖消息块、思考、工具调用及更新、权限请求、提问、计划、用量、延时、崩溃、不结束本轮。格式为独立版本 2 的 JSON,见 `docs/api/06-fake.md`;13 个测试包含配置目录相对路径、Host 等待态取消、迟到回答失效和多线程终态竞争。App 链路仍需完成后续会话模块。
3. **router(已实现并有会话集成测试)**:会话登记、`publish`、快照(`snapshot.rs`,合并规则从 acp-mux `snapshot.rs` 迁移)、历史分页、`prompt` 队列、轮次状态。
4. **待处理项(权限请求部分,已验证)**:`router/attention.rs` + `Orchestrator::authorize` / `answer_attention`。除系统禁止的规则文件编辑外,直接对话的权限请求交给我。
5. **工具服务的会话部分**:`ToolService::caller / tools`。此阶段只有直接对话,工具表是空的;权限请求不是工具,走第 4 步。
6. **`Orchestrator::create_session`、`user_prompt`、`on_engine_event`**(会话部分)。
7. **Codex 适配器**(`engine/codex.rs`,由 2b 提前):`start`(读循环:普通消息翻译、控制请求分发、等 `responder` 后写回)、翻译函数、把工具名和输入归一成 `ToolAction`、`prepare_home`、`self_check`。
8. **订阅与游标**(`api/dispatch.rs` 的 `subscribe` 和 `gateway` 里 `Lagged` 的处理)。验收是"断网 30 秒后重连,事件不丢不重"(R-API-4)。
9. **设备令牌和 WebSocket 网关(已验证)**(`store/devices.rs`、`gateway::serve_websocket`)。
10. **`banzi acp` 桥接**(`acp_bridge.rs`)。
11. 配置文件监视、进程日志轮转、`files/read`、可选的进程托管模板和崩溃通知脚本;部署方式不限定,无需 systemd/launchd 专项验收。
12. **接口文档第一版**和 fake 环境的使用说明。

**从 acp-mux 迁移的对应关系**(源码在 `../zed-editor/crates/acp_mux/src/`):

| acp-mux | banzi | 说明 |
|---|---|---|
| `gateway.rs` | `gateway/mod.rs`、`store/devices.rs` | WebSocket、令牌校验、失败限流;去掉 Zed 的 `paths` 依赖 |
| `router.rs`(3.9k 行) | `router/mod.rs`、`router/attention.rs` | 只迁会话、观察者、先到者生效、排队发送;agent 侧的 RPC 处理不迁,已被适配器取代 |
| `session.rs`、`snapshot.rs` | `router/mod.rs`、`router/snapshot.rs` | `Value` 换成 `SessionEvent`,内存换成 SQLite |
| `agent.rs` | `host/mod.rs`、`engine/claude.rs` | 进程启动和读写循环的写法可参考;ACP 初始化那部分不迁 |
| `attach.rs` | `acp_bridge.rs` | 从"透传 ACP"变成"banzi 协议 → ACP 投影" |
| `control.rs` | `cli/`、`api/` | 握手和控制命令变成协议方法 |
| `notify.rs` | `notify.rs` | 阶段 2b |
| `files.rs` | `files/read` 方法 | 路径解析和大小限制 |
| `daemon.rs` | `daemon.rs`、`gateway/mod.rs` | |
| `deleted_sessions.rs`、`web/` | 不迁 | |

acp-mux 用 smol,banzi 用 tokio;迁移的是逻辑,不是照搬代码。

**注意:**

- **适配器的读循环不能被回答挂住。** 权限请求可能等很久(等我回答)。读循环收到请求后发事件、另起任务等 `responder`,自己继续读;写 stdin 的地方因此有多个(prompt、控制请求、各个应答),用一个写队列或一把锁串起来。
- **会话结束时没回答完的请求。** 进程退出后适配器丢掉手里的等待;orchestrator 那边要在 `Exited` 时关闭该会话遗留的权限类待处理项。
- **事件顺序。** 已换成每会话一个顺序队列;工具应答独立任务,避免等待工具与控制事件互锁。
- 握手里的 `capabilities` 列表随实现的方法分组增加。

### 阶段 2a:最小编排闭环

目标:worktree 模式成员,从发起任务到合并走通。**先让我驱动(CLI)跑通,再接 superagent。** 这个顺序是设计决定:编排接口先给我用,方案 A 验证失败也不影响其余部分。

**建议顺序:**

1. `store` 加 `tasks`、`assignments`、`tool_requests` 的读写子模块。
2. `create_task`(driver = me)、`status`、`list_tasks`、`cancel_task`。
3. `workspace::worktree`、`workspace::shared`。
4. `assign` + `schedule`(任务内排队)+ 首条 prompt(`prompts.rs`)。
5. `ToolService::caller` 解析成员身份。工具表由角色和成员配置决定，差异读取按当前审查范围授权。成员用 `report_task` 上报，用 `team_info` 重读任务全览和分派要求。
6. `policy::classify` 的细分(登记命令、越界路径),把 `authorize` 接上策略。验收:一个典型实现分派全程不需要我批准(R-AUTH-2)。
7. 命令工具:`call_tool`、`workspace::command::run`、同实例串行、结果唤醒。
8. `diff`、`merge`(我直接执行)、`finish` / `fail`。
9. 限额包含轮次和任务级限制。单次命令可选超时，分派和委派没有墙钟时限。
10. 到这里,用 CLI 完成开发计划里的 3 个真实任务(单成员实现、双成员并行、审查后修改)。
11. 接 superagent:`hand_over_task`(我驱动的任务让它接入,要生成"到目前为止的情况")和 `take_over_task`;`create_task`(driver = collab / superagent,或模板指定)启动 superagent 会话;`wake` 队列和投递;`shared_write` 与计划审批;`propose_merge`;`ask_me`;问题路由;协作时告知(R-TASK-13);插话(R-AUTH-5)。
12. `banzi acp --task --member`。
13. 技能由 `skills::member_selection`、`skills::superagent_selection` 解析显式选择，手动同步生成成员私有清单。`skills::session_skills` 为每个会话从清单读取原生目录。
14. **方案 A 验证**,书面结论记在本文第 10 节。

**注意:**

- **fake 引擎已支持调 banzi 工具**:脚本 `tool` 步骤直接发 `EngineEvent::ToolCall`,检查当前工具表,按结果分支。编排闭环测试需由 ToolService 提供真实工具表和应答。
- `continue_of` 的实例可能已被回收:重新启动进程并用引擎的 resume,不可用时新建会话并附上上次的结果(`prompts::FirstPrompt::previous_result`)。
- 成员没调 `report done` 就结束了本轮,分派不算完成(R-TASK-7)。`on_engine_event` 的注释里写了处理方式。
- 合并失败时停在当前步骤,不回滚(R-WS-5)。

### 阶段 2b:外围机制

内容见开发计划。落点:

| 内容 | 文件 |
|---|---|
| 原始消息流、压缩、保留期 | `records/raw.rs`;`daemon::EventWiring` 的 `Raw` 分支 |
| `tasks trace / export`、`transcript.md` | `records/trace.rs`;适配器加一个"从原始消息行提取轮次 / 工具调用 / 费用"的方法 |
| 恢复 | `orchestrator/recovery.rs`、`host::cleanup_orphans`、`intents` 表 |
| 熔断 | `orchestrator/breaker.rs`、`breakers` 表 |
| 直接写入 | `workspace/direct.rs`、`leases` 表、`limits::QueueReason::WriteLease` |
| 会话级接管 | `take_over_session / hand_back_session`(任务级的驱动方切换在阶段 2a) |
| 模板 | `orchestrator/template.rs`、`config/mod.rs` 合并 `*.templates.d/` |
| 端口段 | `host/spec.rs` 的 `slot` 分配 |
| 费用 | `on_engine_event(TurnEnded { cost_usd })`、`limits::task_exceeded` |
| 通知 | `notify.rs` |
| 具名 Git 技能源 | `skills.rs`(来源 checkout、`source/name` 解析、成员同步和 manifest) |
| Claude Code(顺延) | `engine/claude.rs`;先补测方案第 13 节 Claude Code 一列。工具能内带就内带,否则走转接:`ToolService::issue_token / verify`、`cli/relay.rs` |
| 总览 | `Orchestrator::board`、`BoardUpdated` 限速推送、`status --watch` |

### 阶段 3:记忆

现状见[记忆系统第 8 节](memory-system.md#8-当前实现与验收)，目标见[Git 记忆源与分支隔离](memory-system.md#3-git-记忆源与分支隔离)。`memory.rs` 负责挂载、检索与审阅，`memory/task_records.rs` 生成本组任务只读视图。`curation.rs` 处理终态任务板上手动发布的整理卡，`prompts.rs` 注入限长参考资料。派发历史独立管理。

### 之后:更多引擎

[Pi SDK 边车](adapter/pi.md)已通过模拟模型联调。后续还有 opencode 和自研 agent（R-ENG-12、13）。三条已定的原则（2026-11-13）：

1. **优先适配器直连,用不了的回退 MCP。** 控制一律直连;banzi 工具能内带就内带,引擎接收不了时才用 `banzi mcp` 转接。
2. **每种引擎按实际情况声明能力。** Pi SDK 的执行前钩子接入现有授权流。Pi 缺少原生提问和外部 MCP，这两项能力声明为 `false`。
3. **适配器协议先出文档再开发。** banzi 一侧已实现[外置适配器协议 v4](adapter/protocol.md)，并提供 `banzi fake-agent` 和 `banzi adapter-check` 用于联调。Rust 协议回归在 `tests/external_adapter.rs`，Pi 边车测试在 `adapters/banzi-pi/test/`。

接入方式有两种:内置适配器(`engine/` 下的一个私有子模块,步骤在 `engine/mod.rs` 开头)和外置适配器(独立程序说适配器协议;自研 agent 直接实现,其他引擎可以写边车)。两种方式的工作都限于适配器;如果发现要改 host 或 orchestrator,说明统一模型缺东西,先补模型(并在第 8 节登记)。

协议文档里的 JSON 就是 `engine::Capabilities`、`event::ToolAction` 等类型的序列化结果,`engine/external.rs` 里有一个测试锁定这一点:改这些类型的字段时要同步改协议文档。

`engine/external.rs` 也是其他适配器可以参考的写法:一个写队列、读任务不被回答挂住、进程退出后在等的请求立即失败、取消时作废没回答完的请求。Codex 适配器的读循环(阶段 1 第 7 步)也按这一原则实现。

## 7. 给接手者的工作方式建议

- 一次做一个能验证的纵向切片(例如"直接对话能收发消息"),而不是把某一层全部写完。骨架的接线是完整的,切片可以从 CLI 一直打到引擎。
- 每个切片:实现 → 单元测试 → 在 `tests/` 加一条用 fake 引擎的端到端用例 → `cargo clippy --all-targets` → `python3 script/check-layers.py`。
- 需要改接口签名时可以改,骨架的签名是第一版推演,不是约束。但第 3.3 节的八条设计和依赖顺序如果要动,先在第 8 节登记理由。
- 涉及引擎行为的地方先实测再写,不要凭记忆写 Claude Code 的输出格式。

## 8. 骨架对设计文档的解释、补充和偏离

### 2026-12-21 Skill 改为共享 Git 技能源（需求定稿，代码待实现）

- Skill 不再区分“全局 Skill”和“项目 Skill”，也不再从 `meta/skills` 或 `skit` 解析。Skill 由全局配置登记的具名 Git 技能源管理，使用 `source/name` 标识，多个项目组可以共享同一来源。
- agent 定义不携带 Skill 清单。项目组的 `superagent` 和 `members` 位置分别配置 `skill_sources`、`skills`，普通成员可选配置 `allow_skill_propose`。前者授权浏览来源和选择新提议目标，`skills` 决定原生暴露和读取，提议权限独立控制并对 superagent、`memory_curator` 强制关闭。同一位置的 Skill `name` 部分必须唯一，`[superagent]` 不接受 `allow_skill_propose` 字段。
- agent 通过受限 `bundle_path` 提交创建、更新、删除或重命名提议。提议接收、编辑和批准扫描疑似密钥，第一版拒绝二进制文件。用户审核后写入来源 checkout 并创建本地 Git 提交，推送单独触发。成员私有副本仍由用户显式同步，活跃会话跳过同步。
- 具名来源使用 Git 地址、分支和仓库内 `root` 配置，内部 checkout 统一位于 `<数据目录>/skill-sources/<来源>/`。当前实现已迁移 `src/config`、`src/skills.rs` 和成员工具到该模型，支持来源 checkout、`source/name` 解析、包校验、原子同步、manifest 版本记录和待审提议目录。来源发布 intent、重命名时的 TOML 原子迁移和审核页面仍待后续阶段接入。详情见[共享 Git 技能源与成员原生加载](skills-integration.md)。

### 2026-12-20 Git 记忆审核版本窗口与来源锁

- 用户确认面向单用户，审核期间按记忆来源串行同步、归档、恢复和推送。Git 草稿打开审核时读取本地正文并显示同步状态，确认归档前再同步对应 Block 并再次核对远端 HEAD、本地 HEAD、目标条目版本和草稿指纹，提交后使用 `--force-with-lease` 跟踪推送结果。
- 远端 Git 网络操作移出所有记忆读写共用的全局锁，改用分支来源锁和仓库级 fetch 锁。其他 Block 的读取不因某个远端卡顿而排队。同一来源仍需保护 worktree、索引、恢复意图和推送的一致性。
- 推送失败保留已审核的本地提交并显示待推送，不自动强推、跨分支合并或重试。Dreaming 的系统自动归档继续不自动推送。
- 2026-12-20 复核修复。读路径不再持有全局写锁等待来源锁，同仓库分支 fetch 使用仓库级锁保护 `FETCH_HEAD`。草稿打开改为离线读取并返回 `sync_error`，确认归档前仍强制同步。归档结果返回本地决策与推送状态，推送失败不再伪装成本地归档失败。

### 2026-12-17 Memory Block 分治（客户端 v29，SQLite v23）

- [目标设计](memory-system.md#1-memory-block-分治)将 Memory Block 与 Agent、Skill 并列定义。各块自述组织与修订规则。独立 Git 记忆仓库按分支划分 Block，同一仓库的不同分支对应不同 Block，块内的键、版本、草稿和复核状态分开管理。按来源复核已有条目的 Dreaming 默认产出草稿。仅用户显式授权的确定性字段同步可自动归档。
- `memory/blocks.rs`、`memory/git_source.rs`、`memory/review.rs` 与编排层 `memory_desk.rs`、`memory_review.rs` 接入项目组、成员、任务范围、分支管理与来源核对。Web 的[记忆工作台](web.md)按项目组进入，任务和 Agent 列表上方仅保留一行入口。
- 现阶段通过用户指定的独立 JSON 快照核实授权字段，未连接实时 Jira。语义调查复用终态任务整理卡，需要为快照指定 `review_task`、原文版本和块管理员。语义候选须人工审核。完整故障矩阵仍须补齐。输入格式和实际范围见[记忆系统第 8 节](memory-system.md#81-已实现能力)。

### 2026-12-16 任务页、派发控制与成员唤醒（客户端 v28，SQLite v22）

- [任务看板](design/banzi-06-任务看板.md#派发前暂停)使用 `tasks/control_card`。全板暂停、单卡暂停、单次放行和用户输入覆盖按稳定卡键持久化。调度取得启动资格后锁定编辑，工作树初始化期间也适用。原始委派信封与回送地址保留。
- [会话设计](design/banzi-03-方案设计与实现.md#任务成员的休眠与唤醒)区分进程回收与只读归档。无分派轮次按投递绑定结算，保留历史、工作树和会话设置。恢复失败由用户决定是否使用新上下文。带队人、任务外直接对话和整理岗位仍沿用各自规则。
- 正式 Web 已接入[纵排概览、甘特图和审批](gui-spec.md#23-任务概览)、模型与思考强度下拉框、[休眠输入区](gui-spec.md#任务成员的输入区)。[交互原型](prototypes/task-desk.html)只用作布局参考。服务与客户端需一起更新，适配器协议仍为 v4。

### 成员工作树提交的文本范围

任务工作树提交预览与确认都按独立索引里的 Git blob 过滤非文本普通文件。单个与批量入口共用规则，分派审阅仍可查看完整改动。历史二进制 blob 随父版本保留；用户可提交删除，参见方案第 5.3 节。

### 2026-12-16 任务级实例与派发设置（客户端 v27）

- 项目组定义岗位，每个任务按需启动自己的成员实例，工作树、引擎运行目录、缓存、端口和命令队列按任务隔离。同任务同成员仍串行，等待协助时保留上下文。直接对话独立。不配置任务或成员并发数上限，外部设备与显式共享目录由项目管理。
- 全局 `[limits]` 提供 `max_turns = 50`、`max_cards = 20`、`hint_dispatch = false`。模板可保存三项设置。创建时逐项取显式值、模板值、全局默认值，写入任务。用户可在线修改，现有卡不重新派发。直接派卡和成员投卡各计一次，给已有卡选人不重复计数。达到上限后拒绝新卡、提醒用户，允许已有工作继续。唤醒、失败次数和费用只统计。
- 开启按建议派发时，系统按来源成员给出的 `target_hint` 精确匹配，和驱动方式独立。检查成员范围、固定岗位、熔断和等待闭环。无法派发时保留原卡和原因，交给用户或 superagent。仍沿原请求回送。派发方式记录为 `target_hint`。
- 普通成员按引擎配置启动，只读附加目录不自动改变全权限模式。全权限下目录边界靠项目约定，不能保证阻止原生命令修改配置或其他工作树。系统工具仍校验身份和权限，带队与整理岗位保持强制限制。
- 用户预览后按工作树逐项提交，部分失败独立显示。成员不得自行提交或切换分支。项目组页面单独编辑 `meta/rules.md` 和提交资料，排除记忆，记忆审核维持原流程。提交不触发合并或推送。

### 2026-12-16 通用协作与消息回送

用户确认取消项目组业务能力目录、源码快照和业务验证判定。用户或 superagent 选人，banzi 负责受理、排队、投递、记录和按来源回送。目标见[任务看板](design/banzi-06-任务看板.md)。用户确认成员位置使用 `allow_delegate`，默认开启，关闭时工具表和服务端均禁止投卡。同时调整单会话串行、成员投卡权限、独立移交、未上报提示、分派计时与产物归档。

客户端与服务端同步到 v26，见[现行 API](api/README.md)、[配置](configuration.md)和[交接示例](agent-data-exchange.md)。不提供旧版兼容分支。v20 删除旧的工作树快照、验证表以及委派业务字段。引擎适配器的 `Capabilities`、会话事件快照、权限和命令工具保留。

同一任务同一成员保留一个会话。协助等待让出并发名额，同一成员的新卡继续排队。独立移交不占用来源卡，报告只更新原卡和会话记录。分派终态和未收齐协助检查在同一事务中处理。附件按 `artifacts/<分派 ID>/report-…/` 归档，`report_task` 返回归档相对路径。用户和带队人可在看板查看结果。

### 2026-12-15 试用后调整为任务看板

任务以单卡派发和运行时委派推进。用户或 superagent 选择执行成员，系统按成员排队。成员发现职责外工作时提交委派，子卡每次形成结果后回到来源会话。移除整板发布、预设依赖和历史代分派入口。

**2026-12-15 · 看板复核。** 统一任务交付目录。委派执行使用派发或排队编辑后的说明，原始请求留在看板记录。成员接手卡片后仍可投递协助，压缩上下文后可通过 `team_info` 重读交接信息。模板导出保留分工示例，移除步骤依赖。客户端协议升至 v25。

以下为历史设计和实测记录。与现行看板冲突的审核发布、依赖、派发角色和历史选人规则均已废止。

**2026-12-15 · 设计确认时的基线。** [编排设计](design/banzi-06-任务看板.md)与 [UI 规范](gui-spec.md)采用新的审核、会话与交付规则。以下记录当时客户端协议 v21、适配器 v4 与 SQLite v18 的差异。

- 旧版 superagent 可发布，运行中仍能保存草稿。目标为按职责提案、用户独占发布，先暂停并等本任务全部静止才可改板。任务 `t_1` 的第 7、8 版草稿已删卡，旧版排队分派仍启动，需验证暂停、应用移除与队列撤销的原子性。
- 旧版普通分派可能换会话，排队也会阻止手动新开。目标按任务选择复用或默认新开，复用时只允许空闲成员即时新开。同成员审查导致的实际权限降级见[方案第 13 节](design/banzi-03-方案设计与实现.md#permission-review-20261215)。
- 旧版上报终态可能自动提交，分支 Diff 无法展示全部未提交改动。目标为保留现场、用户手动触发提交。升级时只核对旧提交意图。
- Web 目标为独立任务编排画布和上下分屏的 Workspace，双侧栏、成员总览与两级全屏仅做过离线原型验证。上线前需实现后端校验、多端同步及真实引擎回归。线上字段变化时另行更新协议版本和接口文档。

**2026-12-15 · 实施记录。** 协议 v22、SQLite v19 已加入用户审核、任务级会话策略和工作树操作。预检返回实际选人，superagent 的提议进入未发布草稿。用户暂停并等全部相关 Agent 静止后可编辑任务板，批准移除时在同一事务内撤销未启动分派。上报完成会保留成员工作树现场。用户可预览未提交内容，按文件提交，并核对过检的源码快照。Web 引入 React Flow + Dagre，任务编排独立成页，Workspace 合并文件和会话。全量回归、浏览器与真实 Codex 验证见第 10 节。

2026-12-14 配置界面复核。独立编辑器仍沿用旧目录命令提示，复制项目组时未更新显式的本组记忆块引用，预加载候选遗漏 Agent 自带技能。Web 预览仍提到已移除的计划路径。按现有配置加载规则与客户端 v21 修正展示和编辑行为，独立编辑器只写磁盘，运行中的 daemon 仍由用户手动重载。

2026-12-14 [R9 至 R16](reviews/2026-12-14-orchestration-recheck.md) 已确认。原方案中重启补做提交、已合并来源禁止续接、单一等待原因等规则与本轮决定不一致。按确认结果调整为重启只核对提交、允许增量合并及续接、独立保留暂停和待处理原因。同步修复记忆隔离、协助取消、待办关闭与提交追溯。

2026-12-13 编排重构复评的 [R1 至 R8 决策与验收条件](reviews/2026-12-13-post-refactor-review.md)已于 2026-12-14 更新实现，回归明细见链接。重启确认与人工暂停独立，未处理中断阻止全任务自动推进，协助成员可收尾。允许续接已取消的分派。未完成的记忆审核退回待审核并通知用户。手动清理保留 Git 判定并补充删除提示。分派重试返回首次分派 ID。所有待办按处理结果关闭。

2026-12-08 起，`banzi config` 提供独立的本地 Web 编辑器。Rust 配置类型生成字段清单，编辑器直接维护配置目录中的 TOML，并可将已有项目组及任务模板复制为可复用的项目组模板。daemon 通过原有的手动重载入口读取活动配置。[独立配置编辑器](configuration.md#独立配置编辑器)

2026-12-08：`adapter = "pi"` 启动当前 banzi 的 `pi` 子命令。Pi SDK、目标架构的 Node.js 和 Linux 所需的动态库随主程序分发，首次启动解包到数据目录。

2026-12-08 起，外置适配器协议 v3 将设置校正值放在对应请求的应答中。连续切换时每次按请求顺序提交快照与会话覆盖。Pi 边车和 daemon 需要一起升级。[设置应答约定](adapter/protocol.md#58-sessionset_modelsessionset_modesessionset_thinking)

2026-12-03：Pi 从 RPC 方案改为 [Pi SDK 外置边车](adapter/pi.md)。默认通过 SDK 的执行前钩子接入现有授权流，内带工具通过适配器协议 v2 调用。`--no-permissions` 为显式退路。固定的 Pi 0.76.0 npm 包要求 Node.js ≥22.19.0，按实际依赖约束设置运行时。

Web 首版遵循 `gui-spec.md` v0.15 的五标签与全宽 Agents 布局。`web-backend.md` 的旧四标签和会话分屏验收项以该布局为准。Web 使用现有 v9 协议，新建 worktree 的初始化命令和 Team 成员由 TOML 配置。回复级 Fork 需要补充协议入口；v9 的 `continue_of` 用于续接分派。

2026-11-19：方案 v0.4.14 增加能力请求和历史代分派。现有代码只有命令工具请求，能力请求将复用分派、唤醒和事件记录，并由现有任务协议提供 CLI 和 App 所需的控制接口。

写骨架时遇到文档没写明或互相不一致的地方,做了下面这些选择。**每一条都可以推翻**;推翻时改代码并更新这张表。标"待确认"的是我认为应该由用户过目的。

| # | 事项 | 骨架的选择 | 理由 | 状态 |
|---|---|---|---|---|
| 1 | crate 划分(方案第 1 节写"模块与 crate 划分") | 单 crate,按模块分;依赖顺序用脚本检查 | 单二进制、一个人维护;早期跨 crate 改签名成本高。日后可按依赖顺序表拆 | 待确认 |
| 2 | 异步运行时和存储库 | tokio + rusqlite(bundled,同步调用) | acp-mux 用 smol 是因为在 Zed 工作区里;独立后 tokio 生态更全。单用户不需要异步数据库驱动 | 待确认 |
| 3 | 续接(`continue_of`)的记录方式 | 新建一条分派记录,复用原分派的实例、会话、分支;原记录停在终态 | 方案 4.4 的图画的是"已完成 → 运行中",但 `assign` 返回新的分派 ID、模板提取需要续接关系,两者都要求是独立记录 | 待确认 |
| 4 | superagent 怎么"提交计划" | 任务在规划中且开启计划审批时,`shared_write`(写 PLAN.md)即提交计划 | 方案 4.2 的工具表里没有单独的提交计划工具,而 PLAN.md 就是计划的载体 | 待确认 |
| 5 | 任务排队的状态 | 停在"新建",`wait_reason = "queued"` | 方案 4.4 的图没有排队状态,R-TASK-9 要求"显示排队" | 待确认 |
| 6 | 取消、超限、中断的状态迁移 | 任务可从任何非终态取消;分派的取消、超限、中断可从排队 / 等待 / 受阻发起 | 图只画了从"运行中"出发的边;R-TASK-6 写"我可以随时取消",等待中的分派也要能触发墙钟上限 | 已按需求 |
| 7 | 待处理项的类型 | 在文档列的 7 种之外加了 `task_waiting`、`assignment_ended`、`breaker_opened` | 方案 4.4、4.5、第 10 节都写了"转等待我 / 改为待处理项 / 进入需要我处理",但 11.2 的类型列表没列 | 待确认 |
| 8 | 协议里补的方法 | `teams/check`、`tasks/recover`、`tasks/archive`、`devices/*`、`daemon/restart`、`daemon/reload`、`mcp/message`,通知 `tasks/updated` | CLI 子命令(需求 3.1)需要对应方法;`mcp/message` 是转接程序的通道(只有工具走转接的引擎用)。`src/api/methods.rs` 里标了 `[补]` | 待确认 |
| 9 | `assign` 的参数 | 加了 `review_of`(审查哪些分派,只读挂载它们的 worktree)、`max_turns`、`max_minutes` | R-WS-4 和方案 4.6 描述了这些能力,但工具签名里没有对应参数 | 待确认 |
| 10 | 字段命名 | banzi 自己的字段 snake_case;ACP 类型保持 camelCase | 方法名已经是 snake_case;方案 11.2 的示例外层字段是小写单词 | 待确认 |
| 11 | 回答权限请求的方式 | 请求里带 oneshot,由适配器的读循环写回引擎;不在 `EngineSession` 上设方法 | 见 3.3 节第 5 条 | 实现细节 |
| 12 | 本机 socket 的认证 | 不需要设备令牌 | CLI 在服务器本机运行;文档只说了设备令牌用于"设备" | 待确认 |
| 13 | 默认数据目录 | `~/.local/share/banzi`,macOS 上也是 | 文档只写了"数据目录"和 socket 路径 | 待确认 |
| 14 | 直接对话里 worktree 模式成员的写入 | 从受管仓库分配会话独占的 detached worktree，恢复时重用 | 同一成员的并发独立对话可各自保留未提交的文件 | 已接通，见第 76 项 |
| 15 | daemon 没运行时的 `banzi acp` | 报错退出,不代为启动 | acp-mux 会自动拉起 daemon;banzi 的 daemon 由用户选择的方式启动和托管,不限定 systemd / launchd | 待确认 |
| 16 | 新增的配置项 | `[engines.fake] script`、`[limits] default_task_max_cost_usd`、agent 定义的 `allow_tools`;所有配置结构 `deny_unknown_fields` | 前三项是文档提到但示例里没有的;拒绝未知键是为了防我自己写错 | 实现细节 |
| 17 | MCP 帧的实现 | 手写最小实现(`engine/mcp_frame.rs`),不引 SDK;内带和转接共用 | 只用到工具这一项能力;参考 skit 的做法 | 实现细节 |
| 18 | `tasks/get` 与 `tasks/status` | 同一个实现 | 两者都返回任务树 | 实现细节 |
| 19 | 权限请求和提问的通道 | 全部走适配器自己的通道;Claude Code 用 `--permission-prompt-tool stdio` 加控制消息,去掉 MCP 的 `permission` 工具 | 用户 2026-11-12 决定:对 agent 的控制都直接操作,不经 MCP 转发。设计文档 v0.4.5 已同步(R-ENG-2、R-ENG-9) | 已定 |
| 20 | banzi 工具(agent 调 banzi)的投递 | 也由适配器负责:默认内带(`EngineEvent::ToolCall`),`banzi mcp` 转接只留给接收不了内带工具的引擎 | 这是我对第 19 条的延伸:工具调用不算"控制",但内带之后 Claude Code 会话不再启动转接进程,也不需要凭据;pi 不支持 MCP,转接对它本来就不可用。用户 2026-11-13 确认:优先适配器直连,用不了的回退 MCP | 已定 |
| 21 | 能力声明 | `engine::Capabilities`,上游按它降级,不按引擎名分支(R-ENG-10) | 要接 pi、opencode、自研 agent,各引擎能力差别大(pi 不发权限请求、不支持 MCP)。用户 2026-11-13 确认:按实际情况定,没有的能力不补做,由适配器覆盖 | 已定 |
| 22 | 引擎工具名的归一 | 适配器把权限请求里的工具调用归一成 `event::ToolAction`,`policy::classify` 不再出现引擎的工具名 | 方案 4.7 本来就写"类别由引擎适配器映射";原骨架把映射放在 policy 里,引擎一多就要每种改一遍 | 实现细节 |
| 23 | 模块名 | `mcp` 改名 `tools`(方案第 1 节的模块表已同步) | MCP 现在只是一种帧格式和一条退路,模块的内容是"给 agent 的工具" | 实现细节 |
| 24 | 自研 agent 的接入方式 | 实现适配器协议(R-ENG-8 扩展为通用的外置适配器);协议在 `docs/adapter/protocol.md`,配置用 `adapter = "external"`、`command`、`args` | 一个通用适配器同时覆盖自研 agent 和各种边车。用户 2026-11-13 确认:先出文档再开发;同日确认协议草案,banzi 一侧和参考程序已实现 | 已定 |
| 25 | 思考深度等 agent 配置 | agent 定义加 `thinking`(思考深度)和 `options`(其余引擎特有的配置,原样传给适配器);`SessionSpec` 带上它们;`EngineSession::set_thinking` 和能力 `set_thinking` 支持会话中途修改;协议补了 `sessions/set_thinking`;Claude Code 启动时映射为 `--effort`,会话中途的做法待实测 | 用户 2026-11-13 要求。取值和模型名、权限模式名一样不做归一,agent 定义写什么传什么 | 已定;线上格式有新增,接口文档第一版时写入 |
| 26 | 一轮因引擎故障没有正常完成 | `EngineEvent::TurnEnded` 加了 `error` 字段;进程退出仍然是 `Exited` | 实现外置适配器时发现统一模型里没有地方表示"这一轮失败但会话还在"(接口报错、限流);Claude 适配器也会用到 | 实现细节 |
| 27 | 适配器能力的获取 | `EngineAdapter::capabilities` 改为异步、可失败:内置适配器返回常量,外置适配器第一次调用时探测并缓存 | 外置适配器的能力来自握手,不启动程序就不知道 | 实现细节 |
| 28 | 组织方式(用户 2026-11-13 提出并确认) | 全局 `[agents.<名>]` 是独立的 agent 定义(原 `[profiles.*]`,并入 `description`、`skills`);项目组里 `[[members]]`(原 `[[agents]]`)引用它,`description` 可省;`[superagent] agent` 指定 superagent 位置的定义,全局给默认;每个项目组有且只有一个 superagent,缺了校验报错 | 见 3.3 节第 8 条 | 已定 |
| 29 | superagent 的禁写 | 不再写在定义的 `deny_tools` 里,由系统按位置加:`SessionSpec::deny_actions` + 适配器映射 + 权限请求层兜底 | 用户确认"差别由位置决定";否则把别的定义放到 superagent 位置就没有约束了 | 已定 |
| 30 | 驱动方 | 默认 `me`;`CreateTaskParams.driver` 可省(模板的 `driver` 优先于默认);新增 `tasks/hand_over`(原 `tasks/hand_back`)带 `driver` 参数;去掉任务上单独的"接管"标志,接管 = 驱动方改成我;阶段从 2b 提前到 2a | 用户:我和 superagent 同级,一般我主控,需要时让它接入,流程固定时直接交给它 | 已定 |
| 31 | 技能 | 项目组选择来源，手动发布至成员私有目录。适配器通过 `native_skills` 和 `SessionSpec::skills.dirs` 提供原生技能。 | 成员与 superagent 各自选择技能 | 已实现 |
| 32 | "成员"的命名 | 凡是指项目组里某个成员的参数都叫 `member`:`AssignParams.member`、工具 `list_members`、`banzi acp --member`、环境变量 `BANZI_MEMBER`、模板的 `members` | 我的延伸:配置里 agent 指定义、member 指位置,参数沿用同一套叫法才不混 | 待确认 |
| 33 | 阶段 1 首个引擎及实测顺序 | 按用户本轮要求改为先实测 Codex app-server,指定 `gpt-5.6-luna`;先验证权限请求、取消、内带工具的真实控制消息,再实现适配器。Claude Code 验证顺延 | 用户 2026-11-13 指令覆盖原“Claude 先行、Codex 2b”的顺序;只调整顺序,不改变适配器边界 | 已定;首批实测完成,见方案第 13 节 |
| 34 | Codex 内带工具与能力占位 | 0.156.0 实测支持 `thread/start.dynamicTools` → `item/tool/call` → `contentItems/success`;实现时应把 `banzi_tools` 从 `Relay` 改成 `InBand`。`thread/settings/update` 可改审批策略;Plan 模式 `requestUserInput` 已验证,`questions: false` 也需调整;其余能力逐项按实测收敛 | 原 `engine/codex.rs` 是未经实测的预期值;后续已实现 Rust 能力声明和真实端到端测试 | 已实现,真实适配器验收通过 |
| 35 | fake 脚本格式与执行语义 | 采用独立版本 1 的 JSON 脚本,按会话内 prompt 顺序消费 turns,可用 contains 校验输入;步骤直接复用 SessionUpdate,权限/提问/工具结果可分支。工具调用脚本由 2a 提前,用于阶段 1 测试。取消必须释放 pending responder,每轮仅一个终态;脚本耗尽或不匹配明确报错 | 原注释仅“建议 TOML”,JSON 可直接复用 ACP 事件而不另造格式。脚本属于本地测试输入,不改 banzi/外置适配器线上格式;fake 未实现的 resume/fork/native_skills 能力改为 false | 已实现并验证;不依赖 Codex 剩余实测 |
| 36 | 会话续传与快照 | 新增 session_events 保存未合并事件,快照每次发布事务内更新;新增 sessions.turn/merge_boundary、持久 prompt 队列、attention.title。历史读快照,游标续传读事件表,不把合并条目当增量 | 合并会覆盖旧 seq,仅存快照无法满足 R-API-4;每次落盘避免尾部丢失,先保证正确再优化 IO。事件泵按会话 await 保序,工具应答另起任务防互锁 | 实现中;迁移追加,不改 schema.sql |
| 37 | 配置监视与 worktree 注入 | 配置目录每 500ms 比较内容指纹,失败保留旧配置;新会话按最新配置构造适配器。worktree 仅在不存在 AGENTS.md 时写系统副本,已有项目规则不覆盖,系统限制仍通过 SessionSpec/授权强制 | 避免平台专用监视依赖;Git 已跟踪的 AGENTS.md 无法用 exclude 隐藏,覆盖会污染提交 | 已实现;验收边界见第 6/10 节 |
| 38 | 启动失败与基准记录 | 任务、分派分别增加内部 StartupFailed / StartFailed 迁移;记录任务创建时的基准分支与提交,worktree 从固定提交创建,合并仍要求检出原基准分支。副作用保留意图,启动失败不自动重试 | 原状态图没有进程尚未启动就失败的入口;仅存分支名会让稍晚启动的成员使用变化后的基线 | 已实现;验收边界见第 6/10 节 |
| 39 | 恢复时的分派记录 | 增加内部 RecoveryRequested(Interrupted → Queued),保留分派 ID、历史与工作区;按第 84 项，重启后一律等待用户恢复。启动失败的分派不自动重试 | 原图将 Interrupted 作为终态但同时要求任务恢复,需要明确人工恢复入口 | 已实现;验收边界见第 6/10 节 |
| 40 | Codex 技能隔离与工具更新 | 0.156.0 实测独立 CODEX_HOME、关闭技能说明仍会发现用户技能;必须枚举后逐路径禁用非允许技能。dynamicTools 只在 thread/start 登记,工具表变化改用新线程;原线程仅在工具表不变时 resume | 已验证逐路径禁用后 enabled 列表为空且 Luna 回复 NONE;不能把 include_instructions=false 当成隔离证明 | 已实现并回填方案第 13 节 |
| 41 | MCP 的审批与通用 elicitation | Codex 实测 MCP 首次调用还会发 `mcpServer/elicitation/request`;按 `_meta.codex_approval_kind=mcp_tool_call` 转权限请求,其余表单转提问并校验 JSON Schema | 不能仅实现命令/文件审批,否则外部 MCP 会挂起;权限未知类别仍问我 | 已实现;验收边界见第 6/10 节 |
| 42 | 合并后检查与清理 | 已包含提交仍执行 check,防上次 check 失败被重复合并绕过;按第 84 项，终态保留工作树，仅用户手动清理干净目录 | 保留用户未提交改动,重试不能把已合并等同已通过检查 | 已实现;验收边界见第 6/10 节 |
| 43 | 待处理项续传游标 | attention 增加独立持久通知流,包含新增、应答、轮次结束失效的完整快照;不借用业务事件表游标。task/board 仍用业务游标,通知表示需重取快照,允许合并 | 失效也必须能续传;不能用当前对象伪造历史新增事件。协议提升为 3,同步 API 文档 | 已实现;验收边界见第 6/10 节 |
| 44 | ACP 首版边界 | 共用 socket 客户端移至 api/client(避免 acp_bridge 反向依赖 cli);ACP v1 投影直接连接本机协议,权限走 request_permission,提问先文本回显并由下一条 prompt 回答;不声明不支持的 elicitation、subagents 或文件/终端客户端能力 | 只声明实际实现能力;恢复连接按会话 seq 续传,不重发可能已送达的 prompt | 已实现;验收边界见第 6/10 节 |
| 45 | 记忆整理运行 | 旧队列已由第 83 项替换，任务结束后用户手动发布整理卡，启动配置中的 memory_curator;一轮只读整理会话关联原任务,仅开放 memory 工具,不作为已结束任务的新分派;失败不自动重试 | 终态任务不能接受普通分派;沿用 direct 会话类型,用角色配置强制禁写和禁命令。所有提议仍需我审阅 | 已实现;验收边界见第 6/10 节 |
| 46 | 只读成员与空技能清单 | 只读成员保留引擎原生 shell 以便执行 cat/rg 等读取,按只读沙箱与动作策略处理,不开放 banzi 命令工具;superagent/记忆管理员仍关闭 shell。显式清单为空时没有分发给该成员的技能 | 纠正先前把只读成员和 superagent 的禁命令混为一谈;方案 4.3 的“只读也可调命令工具”与 R-TOOL-2 冲突,按需求禁止 | 已实现;验收边界见第 6/10 节 |
| 47 | 保守识别复合只读命令 | 实测组合读取被引擎归为 unknown;编排策略仅识别 pwd、cat、数字行号 sed -n、带明确列举参数的 rg --files。拒绝未引用的 glob/brace 展开、重定向、替换、后台和未知命令 | 双成员后续复测又触发 rg 列目录,需补相同只读子集;不能放行整个未知 shell 程序或以人工批准伪装免批准验收 | 已实现,保留每次失败证据并复测 |
| 48 | 同成员多实例的运行目录 | 运行目录改为 homes/成员/实例,避免并发进程改写同一个引擎配置。resume 复用相同实例索引;旧版父目录中的线程不自动搬移 | 旧设计的单成员目录无法隔离不同实例的 MCP/模型设置;认证仍只软链接既有文件 | 已实现并有回归 |
| 49 | 本地副作用恢复 | 自动提交意图携带完整 report,与分派终态同事务删除;记忆审阅另存持久结果凭据,补齐 Git/文件与 SQLite 之间的崩溃窗口。只补已批准的本地动作,不重发未知 prompt 或外部命令 | 原实现先删意图再写状态,会丢失恢复依据;内存里的待答对象不能作为持久完成证明 | 已实现并有回归 |
| 50 | 多段原生只读动作 | Codex 的 commandActions 非空且全部为 read/search/listFiles 时归一为读取或搜索;出现 unknown 时仍保留完整命令交策略处理 | 双成员实测返回多个只读动作,原适配器只处理长度为 1 的数组,导致无谓审批;不在编排层解释引擎 shell 包装 | 已实现;契约通过,真实复测记录见第 10 节 |
| 51 | 修改已有记忆 | memory_propose 增加可选 path,只接受仓库根下已有 Markdown;提议保存旧内容,审阅时做乐观冲突检查,不得覆盖后来的修改;索引可经同一审阅流程整理 | R-MEM-3 要求整理既有记忆,原实现只能新增;线上协议升为 4 并同步 API | 已实现并有回归 |
| 52 | 进程日志与退出 | stderr 由适配器共同的字节流收集器写入,单文件 10MiB、保留 3 份备份、0600;写失败仍排空管道。退出前取消命令工作者并等待事件泵,外置进程自然退出也清理同组后代 | R-REC-5 要求大小轮转,原直接继承文件描述符无法在运行中轮转;避免后台进程持有管道导致等待不结束 | 已实现并有回归 |
| 53 | 配置重载观测 | 成功和失败都广播加载结果,由编排层写 config_changed;失败保留快照,成功同步通知设置。500ms 内容指纹监视仍保留 | 原 watcher 只写日志且 ntfy 使用启动时配置,不能完整反映热加载 | 已实现并有回归 |
| 54 | 中断合并的核对 | merge 意图固定分支提交和 check 命令。恢复只读 Git:记录当前分支、干净状态和是否包含该提交;没有 check 的已完成合并可补数据库,需要 check 但结果未知时保留意图等待我 | 祖先关系只能证明 Git 已合并,不能证明合并后检查成功;不自动重跑外部命令 | 已实现并有回归 |
| 55 | 成员读取命令的使用说明 | 系统提示词说明一次只读一项,使用给出的 PLAN 完整路径,复杂 shell 仍需审批;不扩展到重定向自动放行 | 连续实测出现不同 shell 组合,不能靠不断增加语法特例掩盖权限边界;提示用于操作指引,授权仍由代码判定 | 已更新,继续真实验收 |
| 56 | 单个命令请求取消与失败升级 | 新增 tasks/cancel_tool、CLI cancel-tool 和 superagent cancel_tool,参数 request;取消排队或运行中的单个请求,终态不可再次取消,不停止同实例其他请求。运行请求通过独立取消通道回收进程组;状态和事件用条件更新防完成/取消竞争;结果唤醒明确区分启动/日志失败与取消。熔断首次打开时向 superagent 投递 ToolFailing | 补齐 R-TOOL-6;协议升至 5,外置适配器协议类型不变 | 已实现并有回归 |
| 57 | 协议输入大小上限 | 基础层新增 wire:NDJSON 单帧最多 16MiB(不含换行),超限/非法 UTF-8 终止连接,保留 select 取消时已读取的片段;socket、客户端、ACP/MCP、Codex/外置适配器共用,WebSocket 同限。MCP 断线直接失败,不重放送达未知的调用 | 无界 next_line 会让未结束的输入持续占内存;按方向的“不自动重试”修正旧转接注释。客户端协议随本批升 5 | 已实现并有回归 |
| 58 | 设备注册完整地址 | gateway.public_url 作为设备连接地址,devices/add 可通过 url 覆盖;URL 校验后才创建令牌,按 URL 编码生成 banzi://add?url=…&token=…。首版输出完整链接,不内置二维码渲染 | 方案写“二维码或链接”,完整链接满足首版;旧 token-only 链接不能直接连接。参数纳入本批协议 5 | 已实现并有回归 |
| 59 | CLI 可读输出 | 常用查看命令默认展示任务树/待处理项/时间线/设备链接;全局 --json 保留完整结构化结果。其他未定制格式仍展示 JSON,ACP/MCP/raw 日志不改格式 | CLI 原先始终输出 JSON,补齐开发主入口;纯展示不改变线上协议 | 已实现并有回归 |
| 60 | 部署方式不限定(2026-11-15 用户决定) | systemd/launchd 模板仅作可选示例,无需这两种服务管理器的专项验收;不再作为交付前置条件 | 用户明确取消固定部署方式及其验证要求;保留与托管方式无关的退出、恢复、进程回收等验证 | 已同步需求、方案、计划与部署说明 |
| 61 | 规则文件 profile 实测更正 | 旧探针漏配 default_permissions,Codex 报配置无效并回退默认配置;补齐后 Luna 基线和文件工具均成功。批准提权能绕过路径只读规则,实测两份测试规则文件被改写 | 撤回“上游故障阻塞”的判断;profile 本身不足以满足 R-MEM-5,完整保护未接入生产。保留失败与绕过证据,继续验证可强制的边界 | 已更正并归档;方案第13.6节 |
| 62 | ACP 持续离线与握手超时 | 断线时立即结束未完成 prompt 并明确送达未知;60 秒重连期限覆盖 socket 握手、重新订阅与会话恢复,不重发 prompt | 原实现等待重连成功才回应 prompt,且握手无界等待能突破 60 秒期限;不改变线上字段 | 已实现并通过回归 |
| 63 | 原生记忆隔离优先级 | Codex 私有 home 关闭记忆时,thread/start/resume 的 options 不能重新开启 memories、use_memories 或 generate_memories;显式冲突报配置错误 | R-MEM-5 是系统约束,原 options 透传能盖过 prepare_home 配置;隔离开关纳入 Host 重启/resume 签名,避免重新使用旧隔离设置的线程;不改变 SessionSpec/线上协议。v1/v2 开启能读到 canary、关闭均回复 UNKNOWN,四线程 memory_mode 均为 disabled | 已实现;真实适配器33.15秒通过 |
| 64 | 真实卷写满验收 | 只在独立、有容量上限的测试卷运行显式 ignored 用例,触发 OS ENOSPC 后验证 SQLite 回滚、原始日志故障与释放容量后的恢复 | 补齐 max_page_count 模拟的覆盖边界;不写满工作区所在卷、不依赖服务管理器 | macOS 16MiB HFS+ 独立卷通过 |
| 65 | 原始日志 flush 失败 | flush/sync 失败后保持失败状态,丢弃后续输入;close 即使失败也等待工作线程退出,不隐式重试缓冲数据、不压缩/删除原文 | 独立卷 ENOSPC 复现原 flush 失败后释放容量会静默恢复,违反“落盘失败停止记录”的契约;避免关闭失败后后台写入与恢复截尾竞争 | 已复现失败并修复,真实卷回归通过 |
| 66 | 规则文件审批兜底 | 归一 Edit 路径包含 AGENTS.md/CLAUDE.md(含嵌套、大小写变体与能解析的符号链接)时系统拒绝并记录,优先于成员自动批准;Codex 移动文件同时提供源、目的路径 | 仅覆盖实际进入 banzi 的文件审批,不宣称拦住无审批写入、任意 shell/外部工具。0.156.0 实测拒绝 read 文件名 glob,精确清单漏掉新目录,批准提权可绕过 profile;完整 R-MEM-5 禁写仍未完成 | 审批兜底已实现并回归;完整约束未完成 |
| 67 | Web 端架构定稿与协议 v8 规划（2026-12-01） | Web 网页端采用反向代理静态托管 + 同仓 `web/` + 首版 W1+W2（见 `docs/web-backend.md`、`docs/gui-spec.md`）；配套将工作区文件浏览补齐（`TeamSummary.roots`、`TaskInfo.task_dir`/`plan_path`、`files/read` UTF-8 字符边界分段对齐与 `limit` 下限 4、`workspace/browse` 普通文件增 `size` 且超 2000 项截断返回 `truncated: true`；注：`tasks/<task>/worktrees/` 已在 `files.rs` 现有 `tasks` 白名单内）、`SessionInfo.settings`/`capabilities` 与 `tasks/list`/`sessions/list` 可选分页统一规划进协议 v8 | 消除根目录发现缺口、中文大文件分段误报与多端硬编码引擎名问题，避免零碎升协议版本；不改 SQLite schema，不引入多用户或 PTY 流 | 后端与接口文档已升级为 v8；Web 客户端另行实施 |
| 68 | 常驻 superagent 与 `me` 模式语义调整（2026-12-01） | 调整 `banzi-02`（R-TASK-11/R-TASK-14）、`banzi-03`（§4.3/§4.5/§4.8）与 `docs/gui-spec.md`（v0.8）：任务始终常驻 superagent；`driver = me` 仅关闭系统自动唤醒，保留我直接向 superagent 对话时触发的查询与编排执行能力，同时保留直连成员能力 | 避免切到 `me` 后 superagent 沦为无法协助的旁观者，贴合“我口头指挥 SA 编排 + 随时直连成员”的真实心智 | 后端已实现，SQLite v9 记录活动轮次来源 |
| 69 | 已实现 | 仓库级 Worktree `setup_hook`：Team `roots` 配置支持可选初始化脚本，创建成员 worktree 时自动执行并输出日志（见 `docs/gui-spec.md` §4.5） |
| 70 | 已实现 | 结构化审批/提问载荷升级：`permission` 增加可选 `proposed_diff` 预览，`question` 增加可选 `options` 多选决策数组（见 `docs/gui-spec.md` §4.5） |
| 71 | 已定稿 | GUI 视觉与交互终版定稿为方向 A（One Dark/Light + `shadcn/ui` New York + 非原生 `Select` + 三端统一 Web 架构），终版可交互原型已留存 `docs/prototypes/banzi-gui-direction-a.html`，当前交互规格见 [UI 设计规范](gui-spec.md) |
| 72 | 手动配置重载（R-TEAM-1） | 运行期间由用户通过 CLI `banzi reload` 或 Web UI（`daemon/reload`）显式加载已保存的配置和规则正文。 | 启动和手动重载时一起加载规则正文。Web 保存后可继续编辑，重载失败保留上次生效配置。 | 设计已归入[方案设计与实现 第 3.4 节](design/banzi-03-方案设计与实现.md#34-手动配置重载banzi-reload--daemonreload)，已接通 CLI 与已认证的 Web 连接。 |
| 73 | 仓库规则文件（R-MEM-5） | 以第 83 项为准，撤销允许 Agent 追加说明的旧提议。 | 规则文件由用户维护，不存记忆。系统可投递规则副本。 | 保留对可识别编辑请求的拒绝。 |
| 74 | 手动分发技能与提炼记忆（R-SKILL-3、R-MEM-3） | 通过 CLI 或 Web 手动同步成员私有技能，忙碌成员返回活跃会话。结束任务后可手动提炼草稿，用户审核归档后才进入正式记忆。 | CLI 与 Web 共用协议 v10。 | 已接通，自动化验收使用 fake 引擎。 |
| 75 | 会话默认值与工具开放范围 | Codex、agy 和 Pi 的普通执行成员默认全权限。特殊角色按位置限权。Web 或 CLI 在空闲时修改会话模型和思考强度，同一会话重启后保留覆盖值。 | 客户端协议 v11 | 已实现 |
| 76 | 项目组唯一受管仓库与双轨分支（2026-12-09） | 项目组唯独配置一个 Git 仓库地址拉取到 `teams/<项目组>/repo/`；同仓库通过双轨分支隔离：业务分支与任务 `worktree` 仅含业务代码，独立全局数据分支 `banzi/meta` 检出至 `teams/<项目组>/meta/` 存放规则、项目记忆与项目级技能，经运行时通道动态投递给已有业务分支（不做 `git merge`）。`roots.<名称>` 收口为仅作外部可访问目录暴露给 agent。 | 把项目代码、记忆、技能与规则统一纳管于单仓库且不污染业务分支 `git status`。 | 设计文档已更新（`banzi-01/02/03`、`workspace-layout.md`、`memory-system.md`、`skills-integration.md`），已接通配置、仓库初始化、分派、合并、规则重载、记忆归档和技能同步。普通 worktree 分派以成员实例的私有 worktree 为工作目录。技能先查项目级目录，再查 skit。按新项目组初始化，无需存量迁移。 |
| 77 | 分派提示词去固定化与 `PLAN.md` 按需注入（2026-12-10） | 首条分派 prompt 去掉固定的“共同约定见 `PLAN.md`”强引导：`PLAN.md` 为空时不注入，非空时仅附带中性路径元信息，是否参考由驱动方（`superagent` 或用户）在 `brief` 中自行决定。成员系统提示词弱化为“读取任务共享文件须使用分派中给出的完整路径”，且与直连会话拆分（直连会话不注入任务级 `report_task` 与 `PLAN.md` 约定）。 | 避免手动或简单分派时误导子 agent 读取空 `PLAN.md`，给 `superagent` 留出按需组织 `brief` 的空间，同时保留完整路径防猜路径撞审批。 | 首条分派按计划内容注入路径，成员提示词按分派提供的路径读取共享文件。 |
| 78 | 统一委派、投递账本与执行流可视化（2026-12-10 定稿） | 成员通过新接口 `request_delegate` 提交信封（能力参数为 `kind`、`args`），通过 `report_task` 上报。系统生成的 `request_id` 关联信封，调用方提供的 `idempotency_key` 用于分派和发消息去重。先持久化投递意图再发送，结果未知时保留 `uncertain` 待人工核查。进展和受阻保持信封开放。按分派目录交付产物，创建下游分派时校验依赖，启动前校验输入清单和真实路径。 | 每次分派、投递与上报可追溯；任务板、信箱、执行状态和投递状态由持久化记录驱动，审计可导出到 `records/`。 | 运行时、CLI 和 Web 已接入协议 v13。fake 引擎集成测试覆盖信封上报、上游产物交接、重启后保留待核查投递、幂等去重和人工核查后显式重发。见方案第 4.2–4.5、5.2 节及数据交换设计第 3 节。 |
| 79 | 弱化 superagent 并移除 `PLAN.md`、单成员单实例与子 Agent 会话关闭重开（2026-12-12 变更） | ① `superagent` 收口为纯任务拆解与调度者，仅根据用户输入、任务板信封与成员回报分配任务，不深挖任务代码细节、不做调查调研、不写计划文档；彻底移除 `PLAN.md`、`PLAN.md.saved`、`shared_write`、`plan_approval`、`Planning`/`AwaitingPlan`、`plan_path` 及相关待处理项与提示词注入。② 移除子 agent 多实例支持（移除 `max_instances`、`BANZI_INSTANCE`、`instance` 字段及 `<成员>-<实例>` 编号命名），子 agent 按需拉起但同一成员不可同时启动多次，工作区/分支/缓存/日志统一以 `<成员>` 命名。每次分派继续使用独立的自增 ID（如 `a_1`）。③ 新增子 agent 会话显式关闭与重开能力（`sessions/close`、`sessions/reopen`、CLI 与 Web UI 按钮）：成员在同一项目组内有任意未终态分派时，Web「新开会话」置灰，服务端拒绝重开。可重开时归档旧会话为只读历史、推进 `generation` 并围栏旧投递，在原工作区启动空上下文的新会话。 | 消除 superagent 过度介入与维护 `PLAN.md` 的噪音，简化多实例并发心智与命名混乱，提供直观的会话上下文重置手段。 | 设计文档已更新（`banzi-01/02/03/05`、`workspace-layout.md`、`agent-data-exchange.md`、`gui-spec.md`），后端、CLI、Web 与示例提示词接入协议 v14。适配器协议 v4 增加禁止读取的角色动作。 |
| 80 | 成员固定使用工作树与按成员授权外部目录（2026-12-12） | 普通成员的任务分派与直接对话都使用受管仓库的工作树。项目组仍登记外部目录与最高权限，成员以 `add_dirs = { 目录名 = "read" / "write" }` 指定需要访问的目录和权限。外部路径承担附加资料及输出，命令工具在工作树中执行。 | 用户要求删除配置界面的写入模式和工作目录选择，面板按目录行显示复选框及权限下拉框。 | 已接入配置编辑器、任务分派、直接对话和客户端协议 v15。旧成员目录引用转换为附加目录，历史任务记录保留。验证覆盖工作树分配、配置读写、只读上限和浏览器端到端。 |
| 81 | 任务板编排与独立派发（2026-12-12 确认） | superagent 拆解需求并写板，人工可编辑。关系就绪后整批发布，按用户指定、有效历史匹配、派发模型的顺序选人。编排器检查依赖与资源等待环，协助结果收齐后拼接回送。暂停点前分派收尾后由用户重排，失败时停止该需求的自动推进。 | 单成员单实例下，即使任务依赖无环，也可能因选中正在等待结果的成员而互等。 | 已接入 SQLite v13、CLI 与 Web 任务页，支持校验整批关系、独立选人和保留历史快照。已确认方向见[方向讨论第 2.1 节](design/banzi-01-方向讨论.md)，执行规则与验收场景见[任务编排设计](design/banzi-06-任务看板.md)。 |
| 82 | 任务级成果与编排收尾（2026-12-13） | 同任务同成员固定工作树，共用任务产物目录，按任务合并成员分支。技能、工具与外部目录由配置决定。取消全局进程上限，保留任务与成员并发约束。项目组共享历史，不打分。手动驱动的新协助默认等用户。 | 执行记录用于追溯。任务卡表达目标、输入、输出、审查和续接关系。收尾期间只放行必要协助。 | 协议 v17、SQLite v14，新增任务全览与批量派发。 |
| 83 | 任务记录与记忆整理（2026-12-13） | 任务记录作为项目专属只读 Block，按需从 SQLite 生成，覆盖历史和新任务。派发历史独立。仓库规则文件不存记忆。用户在任务结束后手动发布整理卡，专用成员只交草稿。 | 保留原任务终态和历史，不重跑业务分派。正式项目记忆位于独立 meta 工作树，用户审核归档，保留冲突检查与恢复凭据。 | 协议 v18、SQLite v15。优先提供最终结果，保留修订元数据，暂缓 FTS5。 |
| 84 | 编排、恢复与成果管理（2026-12-13 确认） | 按当前发布版本恢复，统一直接分派与任务卡，整批预检并预览重排影响。允许合并失败成果，终态保留工作树供用户手动合并和清理。取消执行规格版本化。 | 撤销历史分派复活及自动清理行为，配置重载保持独立。 | 已实现主要流程，详见[独立跟踪表](reviews/2026-12-13-orchestration-tracker.md)的验收记录。 |

任意回复分叉尚需确定历史截点及引擎能力契约。现行引擎接口可处理会话级恢复与分叉，未提供从指定回复截断后分叉的统一语义。

**运行诊断（2026-12-14）。** `banzi serve` 取得锁后启用结构化文件日志，保留终端输出。请求号在单次启动内有效，异步操作通过投递 ID、会话和轮次关联。调度记录在原有判断分支产生，仅用于诊断，不引入新的业务状态、网络字段或数据库迁移。详细字段和保留策略见[运行诊断](diagnostics.md)。

**内置 Pi 冷启动（2026-12-14）。** 保留命令行阻塞启动。daemon 在自检和恢复完成后才开放本地 socket 和 Web，安装进度写入标准错误。宿主单次准备运行包最多等待 15 分钟，适配器启动后单独计时 10 秒握手。自检期间收到 `SIGTERM` 或 `SIGINT` 会结束安装子进程。发布前和缓存复用时检查关键文件，已发布缓存异常时保留现场并提示移走对应摘要目录。详见 [Pi 冷启动复测](reviews/2026-12-13-pi-cold-start.md)。

**Web 部署（2026-12-06）。** 按用户要求，构建时将 Web 页面和资源嵌入 `banzi`。daemon 的同一个回环端口提供首页、静态资源、`/health` 和经过设备认证的 WebSocket。两种发布目标都只需分发一个可执行文件。

### v0.5.0 事件模型的落地约定

- daemon 根据成功入队的 prompt 和引擎的终态应答生成轮次边界。队列 ID 用作持久的 `turn_id`。输入、设置快照和开始记录随出队事务一起提交。
- 合并的工具历史用 `tool_call_updated.origin` 保存启动信息。客户端可以从单条历史记录重建工具卡，原始会话增量仍逐条保留。会话中的待处理项另外支持已有的任务等待、分派结束和熔断三种类型。
- ACP v1 的用量更新要求同时提供上下文占用量与容量。引擎提供这两个数时投影为 `usage_update`，仅提供 token 统计时投影为文本并保留结构化元数据。文件补丁在工具输出中显示，结构化 diff 保存在 `rawOutput`。
- Linux 上用启动 UUID 和内核启动 tick 核验 PID。配置签名改为进程配置的 SHA-256，首次跨版本启动会使旧的 resume 签名失效。

### 模型目录的推理级别（R-ENG-16）

原实现将缺失的 `thinking_levels` 和空数组都转成空向量并在转发时省略。按适配器协议第 5.1b 节修正后，banzi 协议 v34 只省略未知目录，保留明确不支持推理的空数组。此约定适用于配置和会话的模型查询。

## 9. 没做、需要我决定的事

2026-11-23 调整顺序。先完成核心验收，随后接入 Antigravity CLI（`agy`）。Claude 适配器排在 agy 之后。

以下按代码核对区分功能缺口与验收工作,不是只按 nyi/TODO 数量判断:

| 优先级 | 剩余工作 | 性质与完成标准 |
|---|---|---|
| 验证 | 全权限引擎边界 | 保留实际进入审批通道的规则文件编辑拒绝。该检查不等于宿主机隔离，见第 8 节第 66、83 项。 |
| P1 | 崩溃与存储故障验收 | HFS+、APFS、Linux tmpfs 独立卷 ENOSPC 和 Git 已合并至 SQLite 记账之间的强杀通过。Linux 外置适配器随 daemon 强杀退出，同组后台后代在重启后继续存活。仍需修复后台进程回收，并验收 Linux 持久卷和其他跨介质崩溃窗口。见 [故障验收](fault-validation.md) |
| P1 | Linux 上的活动轮次断线验收 | macOS 上真实 Codex 断线矩阵以及 Linux 上 6 项 fake ACP 测试已通过。Linux 真实 Codex 仍需验收 |
| P1 | 真实看板交接与引擎专项验收 | 旧版实测含接管、插话、限额、熔断、Luna 构建请求往返与推理增量。新看板待验证真实引擎下的成员排队、附件交接和多轮回送，另需验证实际技能中心和 MCP instructions |
| P2 | 交付整理与独立验收 | 外部通知、远端 CI 验收和旧进度清理。部署方式由用户选择 |

App 是独立开发线。pi/opencode/自研 agent 仍属后续阶段。按来源复核的 Dreaming 已列入[记忆扩展计划](design/banzi-04-开发计划.md)，与本轮核心验收分开。

- **版本控制。** `banzi/` 是独立 Git 仓库，主分支为 `main`，远端为 [Chenyming/banzi](https://github.com/Chenyming/banzi)。
- **部署方式(2026-11-15 用户决定)。** 不限定 systemd、launchd 或其他方式,无需验证这两种服务管理器的启停、重启或集成生命周期。现有模板仅作可选示例,未安装不算未完成任务。banzi 自身的退出、恢复、进程回收和通知逻辑仍按功能要求验证;外部通知与远端 CI 尚未实际执行。
- 当前默认分派轮次上限为 50。分派无墙钟上限。
- **适配器能力验收。** adapter-check 已实现 8 类握手/控制检查;resume、技能隔离、费用等仍需引擎专项实测。
- **opencode、自研 agent 的接入时间和顺序。** 需求里标为"后"，接入时按实测定。
- **第 8 节里标"待确认"的各条。**

## 10. 验证记录

### 2026-12-18 记忆工作台与协议 v29

- macOS 全量 `cargo test --no-fail-fast -- --test-threads=1` 通过 261 项，默认忽略 11 项。并行构建和测试时曾出现冷缓存安装、会话启动超时和可执行文件加载错误。停止并行构建后在原时限内通过。`cargo fmt --check`、`cargo clippy --all-targets`、`python3 script/check-layers.py`、`git diff --check` 均通过。
- Web 生产构建、18 项单测及两套 Chromium 联调通过。真实 daemon 配合 fake 引擎验证项目组一行入口、待审直达、草稿审核、检索、修订、手机返回列表、来源缺失、会话摘录仅生成草稿、远端分支查询、登记挂载和首次推送。
- [分支和来源测试](../tests/memory_blocks.rs)使用本地裸仓库。覆盖首次登记、并发初始化、首次推送冲突、同仓同名条目隔离、远端删分支、配置修订号、授权字段同步、保留原文和待审候选。自动同步时没有远端提交。
- [任务流程测试](../tests/task_flow.rs)使用 fake 引擎。来源复核可按指定的终态任务排入整理卡，管理员提交原条目修订后仍须用户审核。现有归档恢复、原文变更冲突与任务隔离用例保留。
- 外部知识源使用本地 Git 测试仓库与 JSON 快照。没有使用真实 Jira 账户、生产仓库、第三方凭据或真实模型。

### 2026-12-16 任务页与协议 v28

- macOS 全量 `cargo test --no-fail-fast -- --test-threads=5` 通过 255 项，默认忽略 11 项。内置 Pi 冷缓存并发启动曾超时，最终全量运行在原 120 秒限时内通过。`cargo fmt --check`、`cargo clippy --all-targets -- -D warnings`、`python3 script/check-layers.py` 与 `git diff --check` 均通过。
- [看板集成测试](../tests/task_flow/kanban.rs)新增 5 个场景。核对全板与独立暂停、单次放行、版本冲突、改派后原路回送、对话与新卡互斥、任务费用归属和唤醒失败确认。外置 fake 适配器的并发恢复结果与范围见[方案第 13 节](design/banzi-03-方案设计与实现.md#13-实测清单阶段-1)。
- Web 构建、18 项单测和两套 Chromium 联调通过。真实 daemon 配合 fake 引擎验证审批处理与回执、暂停与恢复、纵排与甘特图、320px 布局、模型选项和成员上报后继续对话。追问前后任务卡总数、旧卡轮次和报告保持一致。
- 补充手工验收使用独立配置和数据库。18 个 Agent、36 张暂停卡在 1440px 和 320px 下通过展开和滚动检查。切换甘特图后仍有 36 行。重启 daemon 后全板暂停保留，36 张卡仍未启动。
- 在隔离库中调整会话更新时间触发正常回收。浏览器显示「发送后自动唤醒」。恢复原上下文失败后取消，输入仍在。再次提交并确认新上下文，仍使用同一 banzi 会话，未提交文件保留，卡数和旧卡轮次不变。

### 2026-12-16 按任务分配实例与协议 v27

- macOS 全量 `cargo test --no-fail-fast` 通过 248 项，默认忽略 11 项。`cargo clippy --all-targets -- -D warnings`、`python3 script/check-layers.py` 和 `git diff --check` 均通过。
- 同任务内同成员串行复用。跨任务同名成员同时运行，端口段、工作树和会话互不冲突。关闭和重开独立对话时，任务内各会话继续运行。跨任务互相请求不再误报等待闭环。
- [看板集成测试](../tests/task_flow/kanban.rs)覆盖设置优先级、重载保留、自动派发开关、建议范围和协作摘要。自动派发的无效目标保留待派卡。达到卡片上限后可给已有请求选人。
- [提交回归](../tests/task_flow/board_review.rs)覆盖逐工作树预览过期、部分成功、资料分支排除记忆和重复确认。浏览器实际选择文件并确认提交，核对 Git 内容及看板关联 SHA。
- Web 构建和 16 项单元测试通过。Chromium 连接配置编辑器和运行 fake 引擎的 daemon，两套联调通过。使用 `python3 -B script/orchestration-acceptance.py` 生成独立项目，验证 CLI 创建、调整、保存模板、重载、覆盖模板设置和跨任务同时派发。
- Codex 0.177.3 双进程启动、独立运行目录与权限回执见[方案第 13 节](design/banzi-03-方案设计与实现.md#13-实测清单阶段-1)。本轮未发送真实模型请求，未验证真实引擎的长时间并行任务。
- Pi 冷缓存安装与浏览器测试同时执行时曾触及 120 秒超时。未改动超时和断言。依次执行时，外置适配器 18 项测试在 92.25 秒内全部通过。

### 2026-12-16 通用委派与协议 v26

- macOS 全量 Rust 测试 246 项通过、11 项默认忽略。看板专项另跑 6 项全部通过。`cargo clippy --all-targets` 无警告，`python3 script/check-layers.py` 和 `git diff --check` 通过。
- [看板集成测试](../tests/task_flow/kanban.rs)覆盖成员投卡开关、直接调用拦截、禁投成员正常交付和获取归档路径、单名额多层协助、独立移交、长时间等待和排队修改。另有测试检查附件隔离、链接拒绝、同成员串行复用和提交预览过期。
- Web 类型检查和 16 项单测通过。Chromium 分别连接隔离配置编辑器和真实 daemon，使用 fake 引擎验证投卡开关持久化、批量选人、任务详情、会话复用和报告回送。本轮未重跑真实模型测试。
- Pi 冷缓存安装和握手在并发构建期间有一次超过 120 秒。保留原时限重跑，外置适配器 18 项全部通过。

### 2026-12-15 任务看板复核与协议 v25

- [看板集成测试](../tests/task_flow/kanban.rs)验证同成员排队编辑、逐卡回送、未提交的 .bb 快照交接，以及单名额下开发成员、构建成员和第三名成员连续投卡并逐层收到报告。承接委派时可通过 `team_info` 重读交接信息并继续投卡。检查了错误配置无法覆盖记忆管理员的职责，以及命令行待派、已派卡的概要与去重。
- Rust 全量复测中曾有 6 个会话用例等待 daemon 握手超时。保持超时阈值，改用 `RUST_TEST_THREADS=4 cargo test` 后 246 项通过，0 项失败，11 项默认忽略。`cargo clippy --all-targets` 和 `python3 script/check-layers.py` 通过。
- Web 单测 16 项通过。内置 Web 与真实 daemon、fake 成员完成投卡、排除来源成员、编辑派发、回送及详情检查。浏览器另覆盖点击外部关闭菜单、侧栏折叠、桌面宽弹窗和手机布局。独立配置编辑器联调通过。见[看板实测截图](design/banzi-06-任务看板.md)与[工作台布局](gui-spec.md#工作台布局)。
- 当时未调用真实模型。v25 曾在成员提示词中写入针对 .bb 的编译交接规则，v26 已删除。具体分工由各项目自行约定。


### 2026-12-15 统一使用任务看板

协议 v24 统一逐卡派发。旧编排模式、依赖画布、整板发布、独立派发角色和历史自动选人入口已移除。验证了待恢复时排队、确认后恢复投递、同成员串行、逐卡回传和源码快照交接。内置 Web 与独立配置编辑器均通过浏览器联调。

### 2026-12-15 任务看板

- fake 验证同一成员的第二张卡排队，更新说明后按更新内容投递；旧版本编辑请求被拒绝。
- fake 验证 superagent 派发一张成员委派卡，失败报告在另一张卡仍待分派时回到来源会话，来源成员随即投递复查卡。
- fake 验证未提交的 `.bb` 变更通过源码快照交给另一成员，验证记录指向该快照及执行分派。
- Chromium 连接真实 daemon 验证逐卡派发、排队编辑、详情宽度与窄屏布局、任务操作及公用选择器的外部点击关闭、主侧栏折叠。Rust 全量通过 283 项，默认忽略 14 项。Clippy、分层和 18 项 Web 单测通过。协议为 v23，SQLite 为 v20。

### 2026-12-15 编排审核、会话、源码交接和 Web

- `cargo test -- --test-threads=2` 通过 280 项，默认忽略 14 项。`cargo clippy --all-targets`、`python3 script/check-layers.py`、Web 生产构建、18 项 Web 单测及独立配置页浏览器测试通过。
- fake 专项覆盖用户预检批准、暂停收尾拒绝改板、派发会话创建到关闭期间锁定编辑、撤下排队卡并重启、协助只入草稿、复用与默认新开、空闲手动重开。源码快照用独立检出运行 `cc -fsyntax-only`，对比实际 Git 树，覆盖过期预览、重复请求和未选文件的暂存保留。
- Playwright 用 Chrome 连接真实 daemon 的内置 Web，验证画布拖拽、拖线保存、自动排列、箭头、小地图、50 张卡和减少动效。验证 Workspace 文件预览、切换会话、独立调整双侧栏、全屏、策略切换、收尾、撤下队列、手动预览提交和合并。已检查任务编排、Workspace 和 50 卡画布截图，文件位于工作区 `tmp/dec15-screens/`。
- 真实 Codex 0.177.3 通过启动与权限设置、真实模型的内带工具、设置、恢复和取消。隔离 Git 仓库中，同一成员的实现与自审卡均完成，两卡复用会话，实际模式为 `danger-full-access`，Git 查询与文件写入共触发零项审批，工作树保留未提交改动。长时间运行仍待验收。
- 真实 Luna 的 6 项任务专项在首轮和定向复测中均取得通过结果，覆盖只读、写入后的手动提交与合并、superagent 单卡和四卡草稿的用户审核与发布、双成员并行、异步检查、只读审查、成员会话复用、能力请求批准和结果回送、命令熔断单次通知、接管插话与轮次限额暂停。
- 原 HFS 环境的并行回归曾出现 daemon 启动超时。临时 APFS 隔离目录及本地签名后的构建产物复测，ACP 会话套件和命令行协议套件均通过。

### 2026-12-14 运行诊断

`cargo test --offline -- --test-threads=2` 通过 274 项、默认忽略 14 项。补充首个引擎更新的来源约束和回归后，复跑库测试 97 项及真实 daemon 退出专项，均通过。Clippy、格式、模块分层和差异空白检查通过。

- 真实 daemon 配合 fake 引擎，核对本机请求、投递、审批、首段回复、轮次结束及退出日志的关联，检查输入和输出正文未写入文件。另验证轮转、半行清理、权限、调度原因去重和工具耗时配对。
- 隔离目录中连续两次配置加载失败，核对启动 ID 与错误阶段，用 [banzi-debug](../skills/banzi-debug/SKILL.md) 中的离线命令查询。文件不可用时确认标准错误仍可输出。未做日志队列持续过载和真实供应商长时间运行测试。

### 2026-12-14 内置 Pi 冷启动

运行包从 31,125 个文件缩到 3,842 个。原 HFS 双进程回归保留 120 秒上限，在 89.18 秒通过，覆盖安装中断、旧摘要目录和缓存复用。并行负载下真实 daemon 安装耗时 172.37 秒，安装后的握手耗时 0.96 秒。本地模拟模型对话与随包搜索工具通过。补充复核已验证等锁时实时输出日志、阻塞监听、退出信号取消安装和损坏缓存拒绝复用。解包期间单独终止 daemon 后安装进程退出，安装锁释放。加入进度与关键文件校验后，真实 daemon 冷启动至 socket 就绪耗时 49.30 秒。并行运行解包探针时有 6 项会话测试等待连接超时，改用两个测试线程复跑后全部通过。分段耗时、打包取舍及尚待验证事项见 [Pi 冷启动复测](reviews/2026-12-13-pi-cold-start.md)。

### 2026-12-14 Web 会话过程与任务板

[Web 使用说明](web.md)与 [UI 设计规范](gui-spec.md)已同步。任务和直接会话共用活动行，思考与工具详情默认折叠，能否查看具体过程取决于适配器实际发送的事件。任务概览支持状态分栏、列表、依赖关系、卡片详情、逐卡编辑和整板预检。记忆审核按项目组查看草稿。客户端协议仍为 v21。

Web 生产构建与 18 项单测通过。内置 Web、Vite 预览及独立配置页均使用隔离配置与 Chrome 验证，覆盖草稿预检失败后修正、卡片跨页返回、320px 布局、会话首段等待、思考合并、工具间隔、审批、重连和记忆归档。并行回归期间 Chrome 两次提前关闭，单独重跑内置 Web 联调通过。使用 fake 引擎与桌面窄视口，未验证真实模型和实体移动设备。

全量 `cargo test` 中 `bundled_pi_processes_share_a_cold_cache_without_node_on_path` 再次在 120 秒超时。单独跳过该项后通过 268 项，默认忽略 14 项。Clippy、Rust 格式与分层检查通过。

### 2026-12-14 配置编辑器与 Web 交互评审

[评审记录](reviews/2026-12-14-config-web.md)覆盖项目组复制、角色继承、技能、记忆顺序、目录权限、草稿与重载反馈以及三种任务驱动方式。沿用客户端协议 v21、SQLite v18 和外置适配器 v4。Web 单测 14 项通过，生产构建、独立配置页、Chrome 与本地 daemon 联调均通过。浏览器使用 fake 引擎和隔离配置目录。

Rust 常规回归 268 项通过，14 项默认忽略，显式跳过 1 项已登记的 Pi 冷缓存测试。Clippy、格式和分层检查通过。未运行真实模型专项，移动布局在 Chrome 窄视口验证。

### 2026-12-14 编排和记忆复核 R9 至 R16

客户端协议 v21、SQLite v18，外置适配器协议维持 v4。daemon、CLI 和 Web 需同步升级。重启只核对 Git 事实，提交失败保留报告和工作树，记忆冲突按条目隔离。人工暂停、协助确认、任务提问和中断恢复分别处理。允许续接已合并的来源并增量合并，失效待办保留关闭原因。

新增 19 项固定回归。Rust 常规回归 268 通过、14 忽略，按既定安排跳过 Pi 冷缓存 1 项。Clippy、格式、分层、Web 12 项单测、构建、浏览器与 daemon 联调、独立配置页通过。未运行本轮真实模型专项。详见[循环复核记录](reviews/2026-12-14-orchestration-recheck.md#循环复核记录)。

### 2026-12-14 编排复评 R1 至 R8

客户端协议 v20、SQLite v17，外置适配器协议仍为 v4。升级时同步更新 daemon、CLI 与 Web。新增 14 项固定回归，覆盖重启确认、暂停与中断、协助关系、取消后的续接、审核中断、清理提示、直接分派幂等和待办关闭条件。Rust 常规回归 249 通过、14 忽略，另排除 Pi 冷缓存 1 项。Clippy、格式、分层、Web 单测、构建与浏览器联调通过。测试明细及限制见[复评修复记录](reviews/2026-12-13-post-refactor-review.md)。

### 2026-12-13 编排、恢复和成果管理

客户端协议 v19、SQLite v16、外置适配器协议 v4。历史分派恢复、直接审查时序、过期依赖、整批预算拒绝、失败分支合并均已转成回归断言。另覆盖选择性重做、终态竞争、旧清理意图和关闭自动恢复。Web 已联调预检、终态合并和清理。`cargo clippy --offline --all-targets`、分层检查及前端构建和单元测试通过。完整 Rust 测试中 Pi 冷缓存初始化超时，排除此项后的回归及专项准备详见[跟踪表](reviews/2026-12-13-orchestration-tracker.md)。真实模型尚待单独验收。

### 2026-12-13 项目任务记录与整理卡

协议 v18、SQLite v15。覆盖旧队列迁移、终态后手动发布、重复请求拒绝、启动前角色重校验、失败后重新发布与保留历史、正常结束的投递确认、任务记录跨组隔离与历史可见性、批量读取、归档相对路径、原始来源和标签保留、并发冲突与恢复。整理会话以 fake 引擎验证，尚未复测真实引擎的全部权限边界。

完整 Rust 测试中，`bundled_pi_processes_share_a_cold_cache_without_node_on_path` 在 120 秒超时。最终回归仅跳过该项，220 项通过，14 项按配置忽略。Web 单测 12 项、浏览器与 daemon 联调、配置页联调、Clippy、格式、分层及 `git diff --check` 通过。

### 2026-12-13 任务级交付与派发

Rust 回归 214 项通过、14 项按默认配置忽略，另单独验证暂停后重排和新增的错误结果修正用例，两项通过。覆盖取消协助后由用户恢复、手动选人关闭待办、同组跨任务复用、同一派发会话逆序选两张卡、审查后续接原工作树及任务合并。Web 单测 12 项、daemon 联调、配置页联调、Clippy、格式和分层检查通过。内置 Pi 双进程冷安装用例两次超过 120 秒，同条件延长到 420 秒也未完成。对构建产物校验摘要并预解包后，两进程在 PATH 未提供 Node 的条件下均完成握手，权限能力符合预期。冷安装仍待验证。


2026-12-12 任务板编排的 fake 集成覆盖草稿与发布、并发版本冲突、跨需求成员等待环、独立派发会话、成员提出独立后续工作、协助乱序回报、暂停点收尾、重做保留历史快照及失败后由用户恢复。SQLite v13 的迁移测试验证了原分派 ID、依赖、产物引用与未分配信封。Web 端到端用例覆盖保存草稿和发布后启动分派。Rust 回归以两个测试线程运行，208 项通过、14 项按默认配置忽略；Web 单测 12 项通过，Clippy 和分层检查通过。单独核对的 Pi 双进程冷启动用例在本机超过既有 120 秒时限，同一空 PATH 场景延长等待后在 359.2 秒完成握手并复用同一份安装。

### 2026-12-12 单成员单实例和会话重开

- fake 集成测试覆盖跨任务排队、队列中有分派时拒绝重开、会话代次隔离、旧会话历史、空上下文、工作树未提交文件、草稿与端口段。数据库测试覆盖 v11 的计划审批数据迁移和分派 ID 保留。
- Chrome 与真实 daemon 联调验证：分派期间「新开会话」置灰，分派结束后可重开并切换历史，原工作树仍可浏览与合并。独立配置页面及 Web、Pi SDK 单元测试通过。
- Rust 回归通过 200 项。Pi 嵌入运行包预解包后，真实 daemon 与本地模拟供应商端到端通过，覆盖模型对话、审批、superagent 工具限制、工作树写入、规则保护和成员上报。本机冷缓存 Pi 并发安装仍触发既有的 120 秒测试超时。Codex 与 agy 的启动核对见方案第 13.9 节。

### 2026-12-10 委派与投递账本

- fake 引擎覆盖普通委派、关联上报、按依赖交付文件、幂等冲突、重启后待核查，以及人工确认未送达后显式重发。原记录、核查人和依据可在任务时间线复查。
- macOS 上 199 项 Rust 用例通过，14 项按原配置跳过。Pi 双进程冷缓存用例在工作区的 120 秒时限内未完成。保留相同输入与空 PATH 单独观察，两进程均在约 328 秒完成握手，共用同一安装目录。
- Clippy、模块分层、Web 构建与 12 项前端测试通过，Chrome 与真实 daemon 联调通过。

### 2026-12-09 受管仓库审核修复

- 按[审核报告](reviews/2026-12-09-0bd559d-review.md)补充回归，覆盖首次克隆前解析数据目录、保存规则时核对资料分支，以及空规则清理生成副本。
- 直连会话在创建 Git 工作树前完成数据库登记。测试覆盖登记失败、恢复原提交与未提交文件，以及原工作树缺失时提示用户恢复目录。
- 记忆归档在写入正文前校验索引和忽略文件。初次使用时建立默认文件，已纳入版本控制的文件缺失时保留草稿，用户恢复后可重试。

### 2026-12-09 项目受管仓库与客户端协议 v12

- 本地 Git 仓库验证了资料分支的首次创建、已有资料分支的检出、规则重载、保留手改文件，以及任务分派固定基准提交。独立对话的并发实例各自保留文件，恢复会话时继续使用原工作树。
- 技能同步测试覆盖项目内同名技能优先、缺少的名称回退到 skit、忙碌成员跳过。浏览器与真实 daemon 联调覆盖项目配置编辑、规则重载、项目记忆归档和工作树合并，合并结果只出现在受管业务仓库。

### 2026-12-07 执行权限与会话设置

- Codex app-server 在普通成员启动时返回 `dangerFullAccess` 和 `never`，只读角色返回 `readOnly` 并拒绝放宽权限。模型与思考强度设置请求由真实 app-server 确认。
- 真实 agy 切换模型和强度后续接同一原生会话，并在下一轮回忆首轮内容。
- Pi 使用真实 SDK 和离线模型验证原生工具、实例设置隔离及强度回报。浏览器与 daemon 联调覆盖通过 Web 修改模型和强度。

### 2026-12-05 手动重载、技能同步与记忆审核

- CLI 和浏览器均使用协议 v10。浏览器与真实 daemon 的联调覆盖保存规则、预览生效提示词、重载失败时保留旧配置、成员技能选配与同步，以及结束任务后手动提炼、编辑草稿和带标签归档。
- 使用本机 skit 中心和测试 Git 库执行 `banzi skills sync`，核对了私有目录中的技能正文、`_lib` 脚本和来源提交号。Rust 集成测试覆盖成员忙碌时跳过、同步失败保留旧版本、新增外部仓库首次建树时记录基准，以及重载后撤销记忆块挂载。

### 2026-12-02 后端审核跟进

[审核报告](reviews/2026-12-02-5def3d4-backend-review.md)中的初始化问题已修复。初始化期间分派保持排队，预留任务内和成员名额。测试覆盖并行调度、切换驱动方、取消后回收进程、建树失败、配置热加载及失败目录复用。手动模式下 superagent 意外退出仍挂起任务，回归验证了显式恢复及交接轮次的来源切换。

### 2026-12-02 客户端协议 v9

- fake 集成测试覆盖常驻 superagent 手动分派、成员结束后保持待命、交接后继续使用原会话，以及接管时清理排队的自动提示。
- 验证 worktree 初始化输出落盘及失败后阻止启动，确认审批拟改动和结构化选项经协议返回，按所选 ID 回传回答。Codex 字段与 0.156.0 本地协议录制核对。

### 2026-12-01 客户端协议 v8

- macOS arm64 上运行 `cargo test --locked`，通过 162 项，默认跳过 13 项。`cargo clippy --locked --all-targets -- -D warnings` 和模块分层检查通过。
- 新增 6 项集成测试，覆盖创建任务即读取计划、worktree 访问范围、2000/2001 项目录、UTF-8 跨段读取、运行和历史会话设置与能力、两类列表的游标与筛选。
- 使用 105 条记录验证 CLI 自动翻页、看板全量统计，以及 ACP 挂接 superagent 后能发现跨页的 104 个成员会话。握手测试验证 v7 客户端收到版本不匹配错误。

### 2026-11-30 自研会话事件迁移与审查修复

- macOS 和 Linux arm64（Alpine 虚拟机）分别运行全量常规测试，各通过 155 项。两端各跳过 13 项需要真实引擎或独立测试卷的用例。macOS 通过 Clippy、格式与模块分层检查。
- Codex 0.156.0 和 agy 1.5.20 使用原始脱敏录制回放。回归覆盖重命名路径、缺少上下文窗口时的用量、agy 超时与取消、编排卡片、合并快照及精确游标续传。
- SQLite v7 测试库升级后，旧格式快照和回放事件已清空，业务记录及会话序号保留。新快照能区分不同轮次复用的工具 ID。
- 外置适配器检查以 8 路并发运行 48 次，全部通过，每次覆盖 8 个场景。

### 2026-11-23 至 11-24 核心验收增量

- Codex 0.156.0、`gpt-5.6-luna`。原生记忆隔离、低层适配器、用户驱动的完整并行工作流及最小 superagent 四项复测全部通过。
- 新增真实 superagent 端到端用例。计划批准前无分派，两项实现的运行时间有重叠，三个写入分派都经 `check`，只读审查上报修改要求，续接复用原分支。批准合并后，独立 Python 断言通过。耗时 160.33 秒。
- Luna 作为请求方调用 `request_build`，在 `max_workers=1` 下让出名额，手动分派的 fake 构建成员返回结构化结果，Luna 收到结果后上报完成。该用例验证请求、让出名额和回传，构建成员使用固定结果。耗时 22.31 秒。
- 真实 Luna 会话与任务接管、交还通过。会话接管时 superagent 发消息被拒，用户仍可插话且收到回复。第二轮结束达到分派限额，superagent 会话收到失败唤醒。任务接管期间编排调用被拒，交还后继续使用原 superagent 会话。耗时 30.09 秒。
- 真实 Luna 调用注册检查命令，失败后打开工具熔断器。真实 superagent 会话只收到一次熔断升级通知。耗时 28.94 秒。
- 显式打开 `tools.update_plan.enabled` 和 `model_reasoning_summary` 后，真实适配器收到了包含两条计划的 ACP `Plan` 和非空 `AgentThoughtChunk`。耗时 29.31 秒。
- 比较本机 Codex 0.146.0 与 0.156.0 生成的 schema。计划、推理摘要增量和内带工具调用顶层字段一致。0.156.0 的命令审批新增 `kind`，另有线程与轮次请求字段变化。0.146.0 的运行时兼容性仍待验证。
- 真实 app-server 通过测试 MCP 取得只读缓存中的技能脚本路径，经一次明确的命令审批后执行脚本，读回同目录依赖的口令。实际技能中心仍待验收。两次测试未在模型答案中观察到 MCP `initialize.instructions` 的独立口令。
- fake 和真实 Codex 的工具等待用例均在内带记忆提议工具等待 Git 初始化时强杀 daemon。验证旧 prompt 立即报告送达未知、无工具重放和待审批提议，原桥接进程能在同一会话继续。真实 Codex 的空闲重启、活动输出、审批等待和持续离线也通过。
- 独立 APFS 卷 ENOSPC 与真实 Git 合并后的崩溃恢复通过。通知发送器的五类请求已在回环 HTTP 验证，包含正文、点击目标和发送次数。
- 在临时目录试验 macOS 外层按文件名拒写策略。普通文件可写，现有规则文件、新目录中的规则文件以及经符号链接写入均被拒绝。已有硬链接写入和父目录改名仍可改变受保护内容或路径，完整禁写维持 P0。
- Linux arm64 虚拟机实际运行 banzi，6 项 fake ACP 用例和独立 16 MiB tmpfs ENOSPC 用例通过。强杀 daemon 后，直接外置适配器进程退出，但同组后台后代在 daemon 重启后继续存活，探针随后回收该进程。
- 142 项常规回归、Clippy `-D warnings`、`cargo fmt --check` 和分层检查通过。11 项真实 Luna 和 1 项独立测试卷用例另行显式运行并通过。

### 2026-11-23 文档迁移与本地回归

四份设计文档和 v0.3.15 归档已迁入 `docs/design/`，工作区原索引指向新位置。macOS 本地运行 `cargo test --locked`，140 项通过，5 项按默认配置跳过。`cargo clippy --locked --all-targets -- -D warnings` 和 `python3 script/check-layers.py` 均通过。

### 2026-11-19 能力请求与历史代分派

能力请求复用 `assign`、任务调度和事件表。CLI 提供 `tasks assignment-replay`、`tasks assign --request` 和按能力请求 ID 查结果。协议 v6 提供任务页面需要的查询与开关。现有 Android 客户端仍走 acp-mux，本次未修改客户端。

fake 集成覆盖分派和代分派并发、驱动方切换、模板来源、历史冲突、并发名额、取消与超时、中断恢复，以及检出与构建交接。该次常规回归通过 140 项，Clippy `-D warnings` 通过。真实引擎与限定故障测试卷用例仍需按各自的显式运行条件执行。

2026-11-13 首批 Codex 协议验证已完成,固定模型 `gpt-5.6-luna`,未切换模型。脱敏双向录制和失败案例见 `tests/fixtures/codex/0.156.0/README.md`;行为断言已核验通过。该批次仅更新文档和实测证据,未实现 Rust 适配器;当时回归 61 个测试通过。

2026-11-13 后续开发完成阶段 1 第 2 步:fake 脚本适配器和格式文档。原回声单元测试迁入集成测试,新增权限/提问/工具分支、取消/关闭/崩溃、失败后继续、独立游标、输入校验、工具表更新和 Host 接线覆盖。73 个测试通过;`cargo check --all-targets`、`cargo clippy --all-targets`、`python3 script/check-layers.py` 通过。没有新增依赖或改变线上协议,原有 112 处 nyi 不变(此次替换的是 TODO 脚本占位)。

- **方案第 13 节实测结论:** 写进方案文档的表格,不在这里重复。
- **方案 A 验证(阶段 2a):** 记录提示词(`config.example/prompts/superagent.md`)和工具说明(`tools/catalog.rs`)每次调整的原因,以及最终结论(继续 / 开始定制版 / 暂只保留我驱动)。

2026-11-14 后续:92 项常规测试通过(46 单元、12 external、13 fake、6 session_flow、3 storage_features、8 task_flow、4 walking_skeleton);另有2项显式运行的真实测试。Rust Luna 适配器测试通过(26.30秒),最小三任务通过(53.81秒)。`cargo clippy --all-targets -- -D warnings` 上轮通过;本轮修复后重跑。实际命令、日志和失败记录见 fixtures/codex/0.156.0/README.md。

方案 A 当前结论:继续验证。系统提示词新增“先 get_team,登记目录不是任务目录,分派说明必须自足,分派后结束本轮等待唤醒”;原因是第一次真实 lead 传错路径。第三轮最小编排成功,尚不足以代替双成员并行与审查修改的验收。

2026-11-14 本轮补齐:每实例 home、直接会话恢复及原始日志追加、周期清理、配置路径隔离、熔断重置计数、自动提交/记忆审阅意图恢复、adapter-check、部署模板、stderr 轮转、配置重载事件、退出命令清理。新增记忆修改/索引整理与乐观冲突检查,协议为 4。最近全量 109 项通过,Clippy `-D warnings` 和分层通过;新增合并恢复专项通过,最终全量将在下方追加。

真实验收新增:双成员并行→check 唤醒→审查→续接修改→合并成功(61.04秒)。后续复测两项任务又因复杂只读 shell 停在权限处;没有放行未知命令。补 rg --files 子集后另一轮带 `2>/dev/null` 仍被拒,因此补成员操作说明(单项读取、准确 PLAN 路径),保留严格测试继续验证。适配器最近复测单独通过(21.90秒)。失败记录一并归档,不只保留绿色结果。

2026-11-14 最终真实复测:补成员读取指引后,完整并行/审查/续接/合并与最小三任务两项全部通过,合计 116.40 秒。低层 Rust 适配器最近复测 21.90 秒通过。完整失败原因和操作指引调整见方案 13.4,证据在 fixtures/codex/0.156.0。ACP 新增独立 daemon 重启测试通过(2.06秒),验证同桥接进程、同会话 ID、保留历史并再次 prompt。

下一轮优先级:记忆 canary 与 AGENTS.md/CLAUDE.md 禁写约束;Linux/磁盘写满/活动断线矩阵;顺延的 Claude 实测。设备完整连接链接与常用 CLI 的非 JSON 展示仍待补。不要重复已完成的周期清理、配置隔离、adapter-check 或部署模板工作。

最终回归:111 项常规测试全部通过(50 lib、3 config_safety、13 external_adapter、13 fake_script、9 session_flow、4 storage_features、14 task_flow、5 walking_skeleton),另3项真实模型用例默认 ignored、已显式验收。`cargo clippy --all-targets -- -D warnings`、分层检查、launchd plist 语法检查通过。外部服务未安装,ntfy 未发送,CI 未在远端触发。原始日志在工作区 tmp/banzi-final-tests.log、tmp/banzi-final-clippy.log;真实证据已脱敏归档。

记忆规则文件保护的后续实测入口已核对:本机0.156.0生成的 thread/start、turn/start schema 支持命名 permissions profile,不能与 sandbox/sandboxPolicy 同时指定。[官方权限文档](https://learn.chatgpt.com/docs/permissions)说明可为路径设置 read 规则。尚未实测它在此版本对原生文件编辑、shell、恢复/换模式的行为,因此本轮不把该设置当作已经实现的保护。

### 2026-11-14 核心收尾增量

用户已明确 Claude 适配器独立开发,本批没有修改 Claude 适配器。

- R-TOOL-6 已补齐:单个排队/运行请求取消,API `tasks/cancel_tool`、内带工具 `cancel_tool`、CLI `tasks cancel-tool` 共用编排方法。取消会结束本次命令进程组,其他请求继续执行;成员和跨任务调用被拒绝,终态不可重复取消。完成/取消竞争只有一条终态业务事件。普通日志/启动错误的唤醒显示执行失败。工具失败达到窗口阈值时首次打开熔断并通知 superagent,重置后重新计数;检查与打开处于同一 SQLite 事务。
- 协议输入统一限制为16MiB。覆盖 socket/client、ACP/MCP、fake-agent、Codex/外置适配器和 WebSocket 消息。取消 read future 不丢字节;超限/非法 UTF-8 后不解析尾部;超大无换行引擎输出会结束进程组并使等待请求失败。MCP 断线不重试、不重放送达未知的调用。
- 独立 ACP 进程通过活动输出和权限等待期间强杀 daemon 的验收:保持桥接进程,重连明确返回旧 prompt 送达未知,已收到的输出不重复,旧审批作废且迟到回答无效,同一会话可继续新 prompt。尚不能推广到工具等待、持续离线或真实引擎全部场景。
- 设备链接支持 gateway.public_url / devices/add.url / CLI --url;先校验再创建令牌,拒绝无地址、错误协议、内嵌凭据和 fragment。标准 URL 编码保留路径、查询参数和中文;http/https 规范化为ws/wss。首版使用方案允许的完整链接,不内置二维码渲染。默认 CLI 展示任务树/总览/待处理项/时间线等,全局 --json 保留完整结果。
- 存储故障验证:SQLite max_page_count 触发 SQLITE_FULL,任务/事件/意图全部回滚,解除上限后能继续使用;命令日志目录无法创建时请求失败并唤醒,不会误报取消。这里没有填满真实磁盘卷,真实 ENOSPC 和更多跨介质崩溃窗口仍待测。
- Codex 权限 profile 只完成部分实测:macOS 的 command/exec 普通文件可写,根目录两份规则文件写入均被拒绝。指定 Luna 的文件工具轮次和无 profile 的最小基线轮次都报 `failed to load workspace requirements`,最终 failed。生产权限实现未据此更换;结论、失败录制和后续边界已回填方案第13.5节,测试认证链接已清除。

本批最终验证:125 项常规测试通过(54 lib、3 config_safety、14 external_adapter、13 fake_script、13 session_flow、4 storage_features、19 task_flow、5 walking_skeleton);3项真实测试默认 ignored,本批不宣称复测通过。cargo fmt --check、cargo clippy --all-targets -- -D warnings、分层检查均通过。脱敏证据40文件SHA256校验通过。本批日志:工作区 tmp/banzi-remaining-tests.log、tmp/banzi-remaining-clippy.log、tmp/banzi-acp-active-tests.log、tmp/banzi-device-cli-tests.log;真实录制已归档 fixtures/codex/0.156.0/rules-profile*。没有部署服务、发送外部通知或触发远端 CI。

接口升级为 banzi v5,外置适配器 v1 不变。下次从第9节剩余表推进,不要重复本批已完成项。此处旧“等待 Luna 上游恢复”的判断已由2026-11-15实测推翻,见下文;Linux 进程行为验收仍需对应环境;部署方式不限定,systemd/launchd 专项验收已按用户决定移出范围。

### 2026-11-15 部署范围调整

按用户决定,部署方式不固定为 systemd 或 launchd,取消对应专项验收任务。现有模板保留为可选参考;不将未安装或未跑服务管理器生命周期算作功能缺口。同步更新上层需求、方案、开发计划和部署说明。本次仅修改文档,未安装服务或运行部署验证。

### 2026-11-15 P0/P1 增量

- 更正旧故障归因:探针缺少 `default_permissions`,stderr 明确报配置无效;补齐后 Luna 基线、原生文件工具成功。实测审批提权能改写受 profile 保护的文件,文件名 read glob 被拒,精确列表漏掉新目录。保留失败与绕过录制。完整规则禁写仍是 P0,没有将不完整 profile 接入生产。
- 文件审批兜底:直接会话和成员都不能批准 AGENTS.md/CLAUDE.md 编辑;包括嵌套路径、大小写变体、可解析的符号链接。移动文件同时检查源与目的路径。拒绝写业务事件,普通工作区文件仍可按策略放行。这里不覆盖任意 shell 或无审批写入。
- 原生记忆:开启时 v1/v2 分别读出对应 canary,关闭后均 UNKNOWN;5个探针线程提炼标志均 disabled。复现 options 重新开启记忆后,适配器改为拒绝冲突并强制关闭注入/生成;真实 Rust 测试33.15秒通过,含 start/resume/换模式和两种存储版本。隔离开关变化会使 Host 运行定义/resume 签名失效。
- ACP:断线立即回应未完成 prompt 的送达未知,不等 daemon 恢复;60秒期限包含 hello 和重新订阅/恢复。持续离线独立进程、静默 hello、离线重试超时及原有重连用例通过。
- 真 ENOSPC:在工作区内16MiB HFS+ 镜像卷写满,SQLite 任务/事件/意图全部回滚;发现 flush 报错后释放空间会静默恢复的日志缺陷,修复为保持失败并等待工作线程退出。复测通过(35.18秒),释放空间后数据库可创建任务、integrity_check=ok,日志截尾/重开/压缩保留前后完整记录。测试卷已卸载。重现方式见 [故障验收](fault-validation.md)。

常规133项通过(58 lib、3 config_safety、14 external_adapter、13 fake_script、16 session_flow、4 storage_features、20 task_flow、5 walking_skeleton);格式、Clippy `-D warnings`、分层检查通过。真实工作流两项复测172.36秒通过,低层适配器工具/设置/取消/resume复测36.72秒通过;4项真实Luna用例及1项真实卷用例本批均显式运行通过。未更换模型,未修改 Claude 适配器,未增加固定部署方式验证。

证据收尾:Codex 脱敏录制/日志77文件与故障日志2文件的 SHA256 校验通过,两处探针 auth.json 链接已删除,独立测试卷已卸载。常规回归与 Clippy 日志在工作区 tmp/banzi-p0-p1-*.log;真实复测与故障前后证据归档 tests/fixtures/codex/0.156.0 和 tests/fixtures/faults。

---

### v0.5.0 增量登记(2026-11-30)

1. **自研会话事件模型已落地**：
   - 新增 `docs/design/banzi-05-会话事件模型.md`，并将 `banzi-01/02/03/04`、`docs/api/README.md`、`docs/api/06-fake.md`、`docs/adapter/protocol.md` 同步更新为完全自研协议与事件模型，ACP 仅保留在 `acp_bridge` 中做单向编辑器投影。
   - v0.5.0 的代码迁移已落地。SQLite v8 迁移和会话协议 v7 的升级行为见接口文档。
2. **`agy-headless` 适配器已实测并实现**：
   - 基于 `agy 1.5.20`（Linux x86_64、`gemini-3.6-flash-low`）完成真实协议录制，脱敏 fixtures 位于 `tests/fixtures/agy/1.5.20/`，实测结论见 `banzi-03-方案设计与实现.md` 第 13.7 节。
   - 新增 `AdapterKind::AgyHeadless`、`src/engine/agy.rs`（含 `translate.rs`、`transport.rs`）与 `tests/agy_live.rs`，单测、契约测试、clippy、分层检查与真实 `agy` live 冒烟测试均已通过。
