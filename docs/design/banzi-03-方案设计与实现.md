# banzi:方案设计与实现

> 2026-12-17 方案，协议现状见 [docs/api](../api/README.md)。上层文档:[方向讨论](banzi-01-方向讨论.md)、[需求设计](banzi-02-需求设计.md);事件规范见[会话事件模型](banzi-05-会话事件模型.md);排期见[开发计划](banzi-04-开发计划.md)
> 本文随实现调整;与上层文档冲突时以上层为准。需求编号(如 R-TASK-5)指向需求设计
> 客户端协议 v28 支持派发前暂停、成员休眠唤醒和模型枚举。第 13 节保留历史实测。

[任务看板](banzi-06-任务看板.md)按单卡派发。用户和 superagent 选择执行成员，成员自行决定具体步骤并按需投递协助。Orchestrator 负责校验、排队、执行记录和结果回送。

## 1. 架构

```mermaid
flowchart TB
 subgraph clients["客户端"]
 editor["ACP 编辑器(stdio 桥接)"]
 app["Android App"]
 cli["CLI"]
 end

 subgraph daemon["banzi daemon"]
 gw["网关<br/>设备令牌认证、版本握手"]
 router["会话路由<br/>多端观察、先到者生效<br/>重放、分页"]
 orch["编排<br/>任务、委派请求、分派、命令执行<br/>唤醒、限额、控制权、熔断"]
 host["agent 托管<br/>同任务同成员串行，按需拉起<br/>引擎适配器、运行目录"]
 ws["工作区与记忆<br/>worktree、提交与合并<br/>记忆和提议"]
 rec["记录<br/>消息流、事件、快照"]
 store[("SQLite")]
 notify["通知(ntfy)"]
 mcp["banzi 工具<br/>给 superagent:编排工具<br/>给成员:上报、委派请求、命令工具、项目组信息、记忆"]
 end

 subgraph external["具名 Git 技能源"]
 center["Git 仓库 checkout"]
 end

 subgraph agents["agent 进程"]
 sa["superagent 会话<br/>每个任务一个"]
 members["成员进程（按任务创建）<br/>Codex / agy / Pi / 外置适配器"]
 end

 editor -- "ACP 投影(banzi acp 桥接)" --> gw
 app -- "banzi 协议(JSON-RPC over WebSocket)" --> gw
 cli -- "banzi 协议(本机 socket)" --> gw
 gw --> router
 router <--> orch
 orch <--> host
 orch <--> ws
 orch --> rec --> store
 orch --> store
 orch --> notify
 host <-- "Claude Code 适配器:headless stream-json + 控制消息<br/>prompt、取消、权限请求、提问、banzi 工具" --> sa
 host <-- "适配器:各引擎的官方通道(同上)" --> members
 host -- "agent 对 banzi 工具的调用" --> mcp
 members -. "仅接收不了内带工具的引擎:MCP 转接程序" .-> mcp
 mcp --> orch
 orch -- "来源登记、提议审核、提交、推送与手动同步" --> center
```

**模块与 crate 划分(从 acp-mux 迁出):**

| 模块 | 职责 | 来源 |
|---|---|---|
| `gateway` | WebSocket / 本机 socket、设备令牌、协议版本握手、失败限流 | acp-mux `gateway.rs`,去掉 Zed `paths` 依赖 |
| `router` | 会话的多端观察、待处理项先到者生效、重放与分页、轮次状态、排队发送 | acp-mux `router.rs`、`snapshot.rs` |
| `api` | 完全自研的 banzi 协议(第 11.2 节):方法、订阅与游标、待处理项、会话流;会话流采用自研[会话事件模型](banzi-05-会话事件模型.md),不依赖 ACP schema | 新,部分来自 acp-mux 的扩展方法 |
| `acp_bridge` | `banzi acp`:编辑器侧的标准 ACP v1 agent,把 banzi 协议与自研会话事件单向投影为会话子集(第 11.3 节);整个仓库唯一依赖 ACP schema 的模块 | acp-mux `attach.rs` 改造 |
| `engine` | 引擎适配器 trait、banzi 自研统一事件模型(零 ACP 依赖)、Codex app-server 适配器、agy 适配器、Claude Code headless 适配器、fake 适配器 | 新 |
| `config` | TOML 加载、校验、热加载 | 新 |
| `host` | 实例进程生命周期、运行目录生成、凭据链接;通过 `engine` 启动会话 | acp-mux `agent.rs` 扩展 |
| `orchestrator` | 任务 / 分派 / 请求状态机、请求转交用户、唤醒、限额、熔断、控制权 | 新 |
| `workspace` | 任务目录、worktree、手动提交、合并、缓存清理 | 新 |
| `memory` | 记忆仓库、提议、注入内容生成 | 新 |
| `records` | NDJSON 消息流、事件表、`transcript.md` 生成、按需统计 | 新 |
| `tools` | 给 agent 的 banzi 工具(编排、上报、委派请求、命令工具、项目组信息、记忆):内带和转接两条投递路径共用一份实现;`banzi mcp` 转接程序 | 新 |
| `cli` | 所有子命令,经本机 socket 调 banzi 协议 | acp-mux `control.rs` |

## 2. 进程与会话模型

**任务级执行会话（R-TASK-5、21）。** 同一任务中每个成员共用一个会话。第一张卡实际启动时创建，之后串行投递。按来源会话与分派 ID 关联回送，等待时不为新卡另建会话。带队、整理与直接对话各自独立。

- 在调度锁内复核成员占用、在途投递和会话代次。迟到的报告按原卡归档。工作树、分支、缓存与进程寿命分开。
- 工具表、权限、目录和启动签名须符合成员当前配置与本轮分派范围。要求复用但无法恢复时停止并说明，由用户决定，禁止静默丢弃上下文。任务成员不能手动关闭或另开会话。直接对话可单独关闭或在空闲时重开。
- 引擎运行目录和缓存分配到各自任务，端口段在实例启动时分配。
- 任务级信息（任务 ID、任务目录、分派说明）不走环境变量，写进首条 prompt，并可通过 `team_info` 工具随时读取。
- 同任务同成员串行执行。每次分派有独立 ID，包括重做和续接。`continue_of` 决定业务来源及成员，不改变成员会话。
- superagent 每个任务一个常驻会话。
- banzi 工具默认由适配器内带送达,不启动额外进程;只有接收不了内带工具的引擎,会话才多一个 `banzi mcp` 转接进程(带该会话专属的凭据)。

### 任务成员的休眠与唤醒

**R-TASK-25，客户端 v28。** 编排层分别判断总任务是否结束、成员是否已有会话、是否有活动分派、进程是否在运行。客户端按服务端给出的可交互状态显示输入区。进程退出本身不能判定会话只读。

| 普通成员的情况 | 收到用户消息时的处理 |
|---|---|
| 尚未启动过 | 由第一张卡实际启动时创建会话。打开成员详情不会启动进程 |
| 有活动分派，包括等待协助 | 按当前分派处理插话、排队、审批和问答。保留原等待关系 |
| 无活动分派，进程空闲 | 复核配置和权限后，在原会话开始任务内用户对话 |
| 无活动分派，进程已回收 | 在原任务工作树启动进程，先恢复原生上下文，再投递用户消息 |
| 总任务已结束 | 成员历史只读，拒绝新消息和唤醒 |

正常回收仅在没有活动分派、轮次、待答事项或待投递消息时进行。空闲达到 `[limits].idle_timeout_minutes`（默认 30 分钟）后释放进程，保留 banzi 会话 ID、引擎会话标识、历史、模型和思考强度选择、工作树与未提交改动。中断的分派仍由用户显式恢复。带队会话、任务后的整理岗位和任务外直接对话沿用各自规则。

**发送与恢复顺序**

1. 编排层在同一任务同一成员的调度锁内协调回收、发送和派卡。复核任务、会话代次、活动分派及工作树占用。接受消息时固定本轮归属，唤醒期间占用该成员。并发发送共用一次启动，按接收顺序投递。新卡等待对话轮次结束，提交与清理也须遵守工作树互斥。
2. 按当前权限重新核对工具表和可访问目录，撤销旧卡专属的临时授权，例如审查其他成员目录的权限。驻留进程也须通过检查。需要重启时检查 `Capabilities.resume`、原生会话标识、启动签名与工具表是否兼容，通过适配器恢复。禁止为了复用上下文而沿用过期授权。
3. 不支持恢复、签名不兼容或恢复失败时，说明原因并保留未发送的消息。用户可以取消，或确认在原 banzi 会话和工作树中以新引擎上下文继续。确认后重新核对状态，记录上下文切换，原历史仍可查。不得静默切换、自动重试或把旧消息转投新卡。若投递结果已不确定，保留待核查记录，不自动重发。

**无活动分派的轮次**属于总任务和成员会话。它沿用原任务工作树，与 `SessionRole::Direct` 的独立工作树分开。成员可在现有权限内查阅和修改代码，审批与提问照常处理。服务端按本轮身份拒绝 `report_task`、`request_delegate` 等需要分派的调用，即便旧会话中曾提供这些工具。

投递、事件、审批、日志与用量沿用本轮归属，`assignment` 留空，禁止用最近一次分派补齐。费用计入总任务，不占卡片数或旧卡轮次。轮次结束无需上报，不提示「未上报」，不唤醒旧卡来源。看板全板或单卡暂停期间仍可对话，任何消息都不会自动建卡、放行或恢复卡片。

### 2.1 引擎适配器

**边界:** 适配器是 banzi 与 agent 之间唯一的接口。编排、记录、客户端代码只看到统一的会话操作和 banzi 自研事件模型,不出现引擎特有的类型,也不引入 ACP 依赖。

**模型与思考强度枚举（R-ENG-16，`sessions/models`）。** 由共享的 `ModelCatalog` 服务根据会话解析适配器、完整引擎配置指纹和凭据上下文，检查 `Capabilities.list_models` 后使用 `EngineAdapter::list_models`。`config/models` 与 `sessions/models` 共用 30 秒超时、请求合并、短 TTL 缓存和 daemon 重载失效。外置适配器沿用[适配器协议](../adapter/protocol.md)的 `models/list`。`thinking_levels` 省略或为 `null` 表示未提供目录，空数组表示明确不支持推理，非空数组才是可选级别。agy 的 effort 只在用户选中模型后按需探测，使用隔离空目录、禁用工具和 MCP，整个探测预算不超过 8 秒。客户端使用 `ModelInfo.id` 标识模型，优先显示 `label`，按 `set_model` 和 `set_thinking` 分别控制可编辑性。列表请求返回时核对会话和当前选择，丢弃过期响应。切换模型时，适配器必须在同一设置应答中返回有效的默认推理级别或 `thinking: null`，不能只清空前端。只在空闲时通过会话控制通道更新，以服务端确认的设置为准。

**会话操作(trait):**

| 操作 | 参数 | Claude Code(headless) | Codex(app-server) |
|---|---|---|---|
| 启动会话 | cwd、附加目录、系统提示词、允许 / 禁止的工具、按位置禁用的动作、权限模式、外部 MCP 服务、原生技能目录、banzi 工具表、模型、思考深度、引擎特有的配置、轮次上限、配置目录、环境变量 | `claude -p --input-format stream-json --output-format stream-json --append-system-prompt … --allowedTools / --disallowedTools --add-dir … --mcp-config … --model … --effort … --max-turns … --permission-prompt-tool stdio`,`CLAUDE_CONFIG_DIR`;随后发 `initialize` 控制请求 | `codex app-server`,`thread/start` 带 cwd、沙箱策略、审批策略、MCP 配置、模型;`CODEX_HOME` |
| prompt | 文本和附件 | stdin 写入 user 消息 | `turn/start` |
| 取消 | — | 控制请求 `interrupt` | `turn/interrupt` |
| resume / fork | 会话 ID | `--resume <id>`、`--fork-session` | `thread/resume` |
| 设置模型、权限模式、思考深度 | 引擎定义取值。新会话使用 agent 配置，空闲时 CLI 或 Web 可修改当前会话的模型与强度，同一会话重启后保留覆盖值 | 启动参数(思考深度是 `--effort`);会话中控制请求 `set_model`、`set_permission_mode`,思考深度的会话中修改待实测 | `thread/settings/update` 更新线程，后续 `turn/start` 使用新模型和推理强度 |
| 权限请求 / 提问及其回答 | 工具名、完整输入、归一后的动作;决定(允许 / 拒绝 / 修改后输入) | claude 在 stdout 发控制请求 `can_use_tool`,适配器在 stdin 回 `control_response` | 回应服务端发来的审批请求 |
| banzi 工具的调用 | 工具名、参数;结果 | 内带:banzi 登记为 `type: "sdk"` 的 MCP 服务,帧走控制请求 `mcp_message` | 待实测:客户端登记工具(内带),否则 MCP 配置挂转接程序 |
| 更新 banzi 工具表 | 工具表 | 经 `mcp_message` 发 `tools/list_changed` | 待实测 |

**事件模型:** 使用完全自研的[会话事件模型](banzi-05-会话事件模型.md)(不依赖 `agent-client-protocol-schema`):流式文本、思考摘要、工具调用及更新(含 diff、终端输出)、计划、设置变更、用量、轮次起止;编排原生事件(`assignment_brief`、`member_report`、`delegate_envelope_updated`、`delivery_state_changed`)与待处理引用(`attention_ref`)由 daemon 补充写入。适配器把各引擎的原生输出翻译成这套自研类型;banzi 协议客户端零翻译,编辑器侧由 `acp_bridge` 做单向投影。

**控制全部直连(R-ENG-9):** 上表的每一行都发生在适配器与引擎之间的那一条通道上,不经 MCP 转发。引擎发来的权限请求、提问、banzi 工具调用由适配器的读循环接住,变成统一事件交给上游,事件里带一个一次性的回答通道;上游回答后,适配器按引擎的格式写回。因此在适配器之上,所有引擎的权限请求是同一条路:适配器事件 → 编排的授权判定(第 4.7 节)→ 需要时生成待处理项推给客户端 → 回答 → 适配器。

**能力声明(R-ENG-10):** 每个适配器声明自己能做什么,托管和编排按它降级,不按引擎名分支。

| 能力 | 含义 | 为否时 |
|---|---|---|
| 权限请求 | 执行工具前会询问 | 授权策略不起作用,约束靠工具白名单、工作目录和沙箱;不为这种引擎做任何权限相关的功能 |
| 提问 | 会发提问 | 无影响 |
| 取消 | 能取消一轮而不结束进程 | 取消 = 结束进程后 resume |
| 中途换模型 / 换模式 / 换思考深度 | 三项各自声明 | 只在启动时生效,会话中调用返回错误 |
| resume / fork | 进程结束后能接着工作 | 要求复用时停下并说明限制，由用户决定如何处理 |
| 外部 MCP | 能挂 agent 定义引用的 MCP | agent 定义引用 MCP 时报配置错误;技能由原生目录单独提供 |
| 原生技能 | 能从目录原生加载技能 | 会话仅可使用分派明确预读的正文 |
| banzi 工具的送达 | 内带 / 转接 / 不能 | 不能:只能用于直接对话,不能当 superagent 或成员 |
| 工具表中途更新 | 审查等角色工具变化时更新 | 空闲时重启实例 |
| 报告费用 | 轮次结束带费用 | 缺少费用数据时不作估算 |

**实现方式:**
- **Claude Code（后续接入）:** 实测 headless 模式,Rust 直接解析 NDJSON,进程模型与现在一致。stdin / stdout 上除了普通的 stream-json 消息,还有 Agent SDK 使用的控制消息(`control_request` / `control_response`):`--permission-prompt-tool stdio` 让权限请求以 `can_use_tool` 控制请求发出,请求里带完整的工具输入;取消、换模型、换权限模式也是控制请求;banzi 工具登记为内带的 MCP 服务,帧走 `mcp_message`。这些名字在 claude 2.1.309 的可执行文件里核对过存在,但控制消息没有作为线上格式单独成文,将在 Claude 接入前实测;走不通时改为 Node 边车调 Agent SDK(R-ENG-8),对 banzi 说同一套适配器协议。hooks 通过成员运行目录的 settings 配置。
- **Codex:** app-server 是 Codex IDE 扩展和 SDK 使用的官方协议;用 `codex app-server generate-json-schema` 从固定版本生成类型并入库,升级版本时重新生成并跑契约测试。
- **fake:** 已实现本地 JSON v1 脚本，按会话内轮次顺序回放事件，经 responder 等待权限、提问和内带工具结果，支持取消、延时、挂起、故障。脚本相对配置目录解析，无脚本时回声。Host 和 daemon 主链路已有集成测试，格式与可运行样例见 [fake 文档](../api/06-fake.md)。恢复、分叉和原生技能的能力声明为 `false`。
- **通用 ACP 适配器:** 可加回功能;如需接入原生 ACP agent,在适配器内部做 ACP → banzi 自研事件翻译。
- **以后的引擎(R-ENG-11…13、15):** 接入前各自实测,在第 13 节加一列。
 - 三条原则:优先适配器直连,用不了的回退 MCP;每种引擎按实际情况定,没有的能力在能力声明里填否,不补做;差异由适配器覆盖,上游不变。
 - agy(Antigravity CLI,优先接入):先实测 `--input-format stream-json --output-format stream-json`,按实测结果定案取消、权限、工具投递和恢复能力,再选内置模块或外置适配器,直接输出 banzi 自研事件模型(不涉及 ACP)。
 - Pi：每个实例通过同一可执行文件的 `banzi pi` 子命令启动[内置 SDK 边车](../adapter/pi.md)，通过 SDK 的执行前钩子和内联扩展实现授权透传与内带工具，复用外置适配器协议 v4。
 - opencode:`opencode serve` 的 HTTP 接口和事件流;权限请求是服务端事件,用 HTTP 回应;支持 MCP 配置,banzi 工具内带不了时走转接。
 - 自研 agent:直接实现适配器协议,权限请求、提问、banzi 工具都在协议里,全部内带。
- **外置适配器与适配器协议(R-ENG-8):** 适配器有两种写法。内置适配器是 banzi 里的模块(Claude Code、Codex);外置适配器是一个独立程序,在 stdin / stdout 上说 banzi 适配器协议,banzi 里只有一个通用的 `external` 适配器负责启动和转发(`[engines.<名>] adapter = "external"`,`command`、`args`)。协议就是本节的会话操作、自研[会话事件模型](banzi-05-会话事件模型.md)和能力声明的 JSON 形式(JSON-RPC,一行一帧,一个进程一个会话),定义在 banzi 仓库的 `docs/adapter/protocol.md`(随自研事件模型同步更新;banzi 一侧和参考程序 `banzi fake-agent` 已实现)。自研 agent 直接实现它;其他引擎走内置还是写边车,接入时定。
- **新增一种引擎的工作范围:** 一个适配器模块(翻译规则写成纯函数,用录制的真实输出做契约测试)、如实填写能力声明、配置里加一个适配器类型、第 13 节加一列。适配器以外的模块不改;需要改时说明统一模型缺东西,先补模型。

**版本与自检:** 引擎版本写在配置中;适配器启动时检查版本和关键参数是否被接受,不满足时该引擎标红,不影响其他引擎。原始消息按适配器原生格式记录(第 8 节),不做二次翻译。

## 3. 配置

### 3.1 全局:`~/.config/banzi/config.toml`

```toml
[gateway]
listen = "127.0.0.1:8765" # App(WebSocket);经 VPN 或 frp 访问
socket = "~/.local/state/banzi/control.sock" # CLI 和 banzi acp 桥接

[engines.claude]
adapter = "claude-headless" # 官方 headless 模式,见第 2.1 节
command = "claude"
version = "2.1.x" # 固定版本,启动时自检

[engines.codex]
adapter = "codex-app-server" # 官方 app-server(JSON-RPC over stdio)
command = "codex"
version = "0.129.x"

[engines.fake]
adapter = "fake" # 测试和 App fake 环境

# [engines.myagent] # 外置适配器:一个说 banzi 适配器协议的独立程序(自研 agent、边车)
# adapter = "external"
# command = "/usr/local/bin/myagent"
# args = ["--banzi"]

[mcp.context7]
command = "npx"
args = ["-y", "@upstash/context7-mcp"]

# ---- agent 定义:独立于项目组,可复用。项目组的成员和 superagent 都引用它 ----
# 一个定义 = 引擎(经适配器封装)+ 模型 + system prompt。不含项目组 Skill。
[agents.orchestrator]
engine = "claude"
description = "带头人:拆任务、选人、分派、汇总结果"
prompt_file = "prompts/superagent.md"
# 不用写 deny_tools:放在 superagent 位置上时,系统按位置禁改文件、禁执行命令

[agents.coder]
engine = "codex"
description = "写代码,跑检查和测试"
mode = "full-access"
thinking = "high" # 思考深度;取值由引擎决定,原样传给适配器
mcp = ["context7"]
# options = { … } # 其余引擎特有的配置,键值原样传给适配器

[agents.reviewer]
engine = "codex"
description = "审查 diff,找正确性和边界问题,不改代码"
mode = "read-only"
prompt_file = "prompts/reviewer.md"

[agents.assistant]
engine = "claude"
model = "haiku"
description = "整理文档、笔记之类的轻量工作"

# 项目组没有自己指定时,superagent 位置用哪个 agent 定义
[superagent]
agent = "orchestrator"

[skill_sources.common]
url = "git@github.com:me/skills-common.git"
branch = "main"
root = "skills"

[auth]
claude_home = "~/.claude"
codex_home = "~/.codex"

[limits]
idle_timeout_minutes = 30 # 空闲实例回收
max_turns = 50
max_cards = 20
hint_dispatch = false

# 按工作区的默认授权策略;成员的 auto_approve / auto_approve_commands 在此基础上覆盖
[policies.worktree]
allow = ["read", "search", "edit", "registered_commands"]
ask = ["git push", "network_write", "delete_outside_workdir"]

[breakers]
member_crash = { count = 3, window_minutes = 10 }
tool_failures = { count = 3, window_minutes = 30 }

[recovery]
# daemon 重启后一律等待用户确认

[records]
raw_retention_days = 90

[notify]
ntfy_url = "https://ntfy.example.com/agents"

[memory]
isolate_native = true
```

设备令牌不写在配置里,由 CLI 管理(第 12 节)。

### 3.2 项目组:`~/.config/banzi/teams/<项目组>.toml`

```toml
name = "zed"
aliases = ["编辑器"]

# ---- 唯一受管 Git 仓库（拉取到数据目录 teams/<项目组>/repo/）----
[repo]
url = "git@github.com:me/zed-editor.git"
branch = "main"                     # 业务代码默认基准分支
meta_branch = "banzi/meta"          # 全局数据分支（检出到 teams/<项目组>/meta/，含 rules.md、memory/、skills/）
setup_hook = "cargo fetch"
commands = { check = "./script/clippy", test = "cargo test --workspace", build = "cargo build" }

# ---- 外部可访问目录（仅作附加目录暴露给指定的 agent，不用于创建 worktree）----
[roots.server-build-src]
path = "/home/me/src/zed-build"     # 外部构建/参考目录
max_access = "write"

[roots.notes]
path = "/home/me/notes"             # 外部文档目录
max_access = "write"

[roots.acp-spec]
path = "/home/me/src/agent-client-protocol"
max_access = "read"

[workspace]
cache_disk_limit_gb = 200

# ---- superagent:每个项目组有且只有一个（按成员职责逐卡派发） ----
[superagent]
# agent = "orchestrator" # 不写用全局 [superagent] agent
extra_rules = "改动超过 3 个 crate 时拆成多个子任务"
skill_sources = ["common"]
skills = ["common/zed-team-conventions"]

# ---- 成员:引用一个 agent 定义,加上只属于本项目的绑定（同任务同成员串行，无 max_instances） ----
[[members]]
id = "server-dev"
agent = "coder"
description = "acp-mux 服务端的 Rust 开发" # 不写用 agent 定义的
add_dirs = { acp-spec = "read" }

[[members]]
id = "server-build"
agent = "coder"
description = "使用约定的源码执行编译，报告结果和日志"
allow_delegate = false # 禁止继续投卡
tools = ["build"]
cache_env = { CARGO_TARGET_DIR = "{cache}/target" }


[[members]]
id = "android-dev"
agent = "coder" # 同一个 agent 定义，各成员使用各自的私有 worktree
description = "Android 客户端开发"
add_dirs = { acp-spec = "read" }
tools = ["test"]
cache_env = { GRADLE_USER_HOME = "{cache}/gradle" }

[[members]]
id = "doc-writer"
agent = "assistant"
description = "整理笔记和文档"
add_dirs = { notes = "write" }

[[members]]
id = "reviewer"
agent = "reviewer" # 职责说明用 agent 定义的
add_dirs = { server-build-src = "read", acp-spec = "read" }

[[members]]
id = "curator"
agent = "assistant"
description = "整理记忆,只能写记忆提议"
role = "memory_curator"

# ---- 命令工具(第 4.3 节)----
[[tools]]
name = "build"
description = "编译当前 worktree 中的源码，返回退出码和日志"
command = "build"
input_schema = { type = "object", properties = {}, additionalProperties = false }
tail_lines = 200
max_calls_per_task = 20

[[tools]]
name = "check"
description = "在当前 worktree 运行静态检查,返回退出码和错误摘要"
command = "check"                # 引用 repo.commands 中的键
input_schema = { type = "object", properties = {} }
tail_lines = 200 # 交回给调用方的输出尾部行数
max_calls_per_task = 20
# timeout_minutes = 120 # 可选,默认不限时

[[tools]]
name = "test"
description = "在当前 worktree 运行测试;filter 为测试名过滤"
command = "test"
input_schema = { type = "object", properties = { filter = { type = "string" } } }
args_template = "{filter}" # 校验后的参数拼接到命令末尾
tail_lines = 300
max_calls_per_task = 20

# ---- 模板 ----
[[templates]]
id = "release-check"
title = "发版前检查"
driver = "superagent" # 任务启动后唤醒带队人，按当前目标派发
members = ["reviewer", "server-build"]
prompt = "审查 {版本} 相对上一个 tag 的改动，按需请求构建已配置的源码目录，列出风险"
```

### 3.3 规则

- **agent 定义和位置分开(R-TEAM-8、9):** 全局 `[agents.<名>]` 定义"一个 agent 是谁"(引擎、模型、思考深度、system prompt、MCP、职责说明),不含 Skill。项目组里 `[[members]]` 和 `[superagent]` 的每个条目是一个位置,引用一个定义,加上只属于本项目的绑定(外部目录和访问权限、命令工具、放行规则、Skill 来源和暴露清单)。普通成员可用 `allow_skill_propose` 独立开启提议工具，默认关闭。`[superagent]` 不提供该字段，`memory_curator` 和 superagent 位置由系统强制关闭 Skill 提议。
- **superagent 位置有且只有一个:** 项目组的 `[superagent] agent` 指定放哪个定义,不写用全局 `[superagent] agent`,两处都没有时配置无效。superagent 和成员用同一种定义;编排工具、禁改文件、禁执行命令、禁起子 agent 由系统按位置加上(第 4.1 节),不写在定义里,定义也不能叫 `superagent`。
- **分层覆盖:** 全局 → 项目组 → 任务模板 → 这一次任务的临时修改。
- **工作目录与权限。** 普通成员的 `cwd` 固定指向自己的 worktree。外部目录来自项目组 `roots`，成员用 `add_dirs` 逐项指定 `read` 或 `write`，权限受 `max_access` 限制。直接对话使用独立的 detached worktree。
- **校验。** `banzi config check` 在本机用 daemon 的配置加载器检查磁盘文件，无需连接服务。它与 `banzi teams check`、手动重载（`banzi reload` / `daemon/reload`）共用校验规则，包括引用不存在的路径、agent 定义、成员或工具，模式与路径冲突，路径不存在，工具引用的命令在对应路径中未登记，`read` 模式的成员配置了命令工具，以及 schema 无效。出错的项目组标红并说明原因，其他项目组仍可用。`teams check` 连上 daemon 后还会查询引擎自检结果。
- **成员投卡权限。** 在项目组成员位置声明 `allow_delegate`，默认开启。禁止投卡的成员的工具表不提供 `request_delegate`，调用时依据当前成员配置再次校验。命令工具保留参数校验与名称冲突检查。
- **手动重载。** 用户通过 CLI `banzi reload` 或 Web UI（`daemon/reload` RPC）手动触发重载后，新分派和工具请求使用新配置。成员的进程级设置在实例空闲后重启生效。各配置项的完整生效时机见第 3.4 节。
- **配置不能被 agent 修改:** 配置目录不在任何成员可写的路径下。
- **密钥不写进配置:** 只写环境变量名。

`banzi config` 单独启动只监听回环地址的 Web 配置编辑器，直接编辑当前配置目录。配置字段与选项从 Rust 配置类型生成。用户可将项目组保存为 `team-templates/*.toml`，并从模板创建独立项目组。项目组模板只在编辑时使用。任务模板继续支持项目组内嵌及独立文件两种形式。[操作说明](../configuration.md#独立配置编辑器)

### 3.4 手动配置重载（`banzi reload` / `daemon/reload`）

daemon 启动时加载配置。运行期间，用户可以先编辑并保存多份文件（或在 Web UI 保存 Prompt / 项目组配置），全部准备好后手动执行 `banzi reload` 或在 Web UI 触发 `daemon/reload` RPC，重新读取全局配置、项目组、模板和引用的 Prompt 规则正文。保存到磁盘后、手动重载前，运行时继续使用上次加载的配置。

全局加载失败时继续使用上一份快照。单个项目组校验失败时，该组标记为不可用，其余有效项目组采用新配置。重载事件包含配置代数、结果和出错项目组。[加载器](../../src/config/mod.rs) · [重载事件](../../src/orchestrator/mod.rs)

CLI 与已认证的 Web 设备共用 `daemon/reload`。响应和配置变更事件均含本次代数、结果、错误和校验失败的项目组。会话读取最近加载的规则正文。[配置加载](../../src/config/mod.rs) · [重载结果](../../src/config/watch.rs)

| 生效点 | 配置及对已有工作的影响 |
| --- | --- |
| 下一次通知、设备链接或配置查询 | `notify.ntfy_url` 在成功重载后更新；新设备链接使用最新的 `gateway.public_url`。项目组列表、别名、成员及路径查询读取当前配置。 |
| 下一次分派、工具或授权请求 | 成员的外部目录与权限、命令工具、投卡权限、成员授权覆盖和全局 `policies` 在对应操作中读取。登记命令使用本次调用的定义，`setup_hook` 在需要初始化工作树时使用。执行中的命令继续使用启动时的参数。 |
| 工具表送达引擎 | daemon 在每次 banzi 工具调用前校验当前可用工具。引擎侧工具列表在启动或分派续接时刷新；支持 `live_tool_update` 的适配器可在刷新时更新列表，其余适配器在可安全重启时加载。reload 本身完成配置替换后，不会向所有活跃会话广播新工具表。[调用校验](../../src/tools/mod.rs) · [续接处理](../../src/orchestrator/assign_flow.rs) |
| 下一次调度、熔断判断或周期维护 | `breakers`、空闲回收、`records.raw_retention_days` 和 `workspace.cache_disk_limit_gb` 按各自检查时机生效。调低任务限额可能让正在运行的任务挂起。传给引擎的 `max_turns` 则在会话启动时设置。[周期维护](../../src/orchestrator/recovery.rs) |
| 创建任务或会话 | 任务创建时记录模板生成的目标和驱动方。后续分派仍按当前模板的成员范围校验。新会话按当前位置解析 Agent 和 Skill 清单，加载引擎命令及参数、模型、模式、思考深度、引擎选项、MCP、原生工具范围、实例环境、技能目录和原生记忆隔离配置。凭据来源路径在准备实例 home 时读取，已有凭据链接的处理取决于适配器。[任务创建](../../src/orchestrator/task_flow.rs) · [实例启动](../../src/host/mod.rs) |
| Prompt 与规则正文 | 新会话从生效配置中拼装 `prompt_file`、`meta/rules.md` 和适用的 `extra_rules`。已有会话保留启动时的系统提示词，运行中成员可用 `team_info` 读取最近一次成功加载的项目规则。 |
| daemon 启动与恢复 | `gateway.listen` 和 `gateway.socket` 在 daemon 启动时绑定，变更监听地址须重启 daemon。旧配置 `recovery.auto_resume` 不再触发执行。[监听绑定](../../src/daemon.rs) · [启动恢复](../../src/orchestrator/recovery.rs) |

**专题方案的生效点。** Skill 来源和成员位置的 `skill_sources`、`skills`、`preload` 在手动 reload 后生效，私有 Skill 副本由用户手动同步，随后启动的实例加载已同步版本。活跃会话保留旧版本。Skill 提议由用户审核后写入具名 Git 来源并创建本地提交，推送单独触发。v2 记忆工具按最近一次手动加载的挂载清单校验每次调用，已卸载的 Block 从下一次调用起停止提供内容，已经进入会话的文本仍保留在上下文中；已有任务的外部路径处理见[已有任务的外部路径](../agent-data-exchange.md)。[技能同步设计](../skills-integration.md) · [记忆挂载设计](../memory-system.md)

## 4. 任务看板

### 4.1 superagent

superagent 是项目组里负责派发的岗位。用户和 superagent 都能指定当前卡片的执行成员。成员工具可发布协助请求和上报结果。适配器按岗位设置 superagent 的动作限制，权限检查仍在服务端执行。

### 4.2 接口与工具

每个任务在创建时逐项保存 `max_turns`、`max_cards` 和 `hint_dispatch`，优先级为本次显式值、模板、全局设置。`tasks/settings` 只更新指定字段。重载配置不会改写存量任务。

启用建议派发时，处理 `request_delegate` 的同一事务内精确匹配 `target_hint`，检查任务范围、岗位、来源、熔断、暂停和同任务等待闭环。有效时按原文创建分派并记录 `dispatch_method=target_hint`。协作模式向带队人发送摘要。无效时保留待派卡和原因。已派发的卡片不因切换开关而变化。

用户通过 `tasks/assign` 指定成员和说明。superagent 通过 `assign_card` 完成同一项操作，两条路径共用授权、幂等记录、排队和审计。用户可通过 `tasks/update_card_brief` 编辑尚未投递的排队卡。已结束的同成员分派可用于续接工作树。

### 4.3 消息转交与命令工具

成员通过 `request_delegate` 投递协助或独立移交，填写概要、执行说明和可选的材料引用、验收要求。系统从实际调用会话取得来源，不接收自填回送地址。执行人按自己的权限使用工具并上报。报告附件按分派 ID 归档。业务判断留给成员。见[看板交接示例](banzi-06-任务看板.md)。

### 4.4 状态机

分派受本任务成员占用、工作树和项目组成员熔断控制。轮次结束后根据真实在途事项标记等待，活动分派空闲又无等待或终态上报时显示「未上报」。`done` 和 `failed` 均结束本卡执行，未形成业务通过标记。中断后由用户显式恢复。

#### 派发前暂停与改派（R-TASK-3、23，`tasks/control_card`）

[派发前暂停](banzi-06-任务看板.md#派发前暂停)规定操作语义。`Orchestrator` 在同一事务内复核看板版本、任务终态和分派启动条件，写入新状态与业务事件。API、工具和 Web 只提交操作、展示结果。界面关闭、断线和服务重启均不解除暂停。

- 持久化区分任务的全板暂停、卡片独立暂停、仅针对本次全板暂停的单卡放行。派发前若单卡暂停，或全板暂停且本卡未获放行，则保留卡片，禁止启动。清除全板暂停时一并清除本次放行记录。用户放行后仍受成员队列和授权约束。
- 接收新卡和调度已有卡时均检查暂停。建议命中可记录人选，不能越过暂停点。调度取得启动资格后拒绝迟到的暂停或编辑，向用户返回最新状态。多端重复操作不能重复投递。
- 改派前校验新成员、任务范围、固定岗位、来源限制、熔断和等待闭环。在同一次变更中移除原候选队列项，保存新执行者与生效输入，按原卡继续调度。保留原请求、原文、回送地址和修改记录，卡数不变。继续时再次检查，失败保留现场和原因。
- 概览、看板和甘特图按同一张卡关联。以已记录的状态变更时间划分区间，审批等待和派发前暂停分别计时。缺少区间边界时标明未知，不从页面刷新时间推算。投递回执不能代替执行结果。

### 4.5 唤醒

协作或托管模式下，待派卡唤醒 superagent。终态报告和待回送记录同事务保存。协助按原会话逐份回送。独立移交允许来源先结束，通知保留在原卡及来源会话，禁止唤醒无关分派。

### 4.6 限额

| 层级 | 限制 | 超出时 |
|---|---|---|
| 任务 | 卡片总数，直接创建和成员投卡各计一次 | 阻止新增，用户可调整 |
| 分派 | 轮次上限，耗时只作展示 | 轮次超限后分派失败，通知用户 |
| 成员 | 同任务同成员串行 | 排队 |
| 命令工具 | 每任务调用次数和工具可选超时 | 返回错误或超时 |
| 委派 | 校验来源成员的投卡权限。派发协助时检查成员占用和实际等待关系 | 形成等待闭环时拒绝派发 |

协助只占用本任务的来源成员。来源会话空闲后逐份接收报告。

费用只在 agent 通过 `usage_updated` 报告时统计。唤醒和失败次数也只作统计。

### 4.7 授权与问题的路由

| 来源 | 类型 | 处理 |
|---|---|---|
| 成员 | 权限请求(执行命令、改文件) | 按工作区的默认策略(`[policies.*]`)→ 成员的 `auto_approve`、`auto_approve_commands` 覆盖 → 推送给我(App、ntfy)。superagent 不能批准 |
| 成员 | 问题或受阻 | 用户回答。需要其他成员协助时另投递卡片 |
| 成员 | 委派请求 | 校验来源和投卡权限，通知用户，自动模式下同时唤醒 superagent |
| 成员 | 命令工具调用 | 校验当前分派的执行权限，在执行成员的工作目录运行 |
| superagent | `assign_card` | 复核任务归属、驱动方式、成员及请求权限，按单卡派发 |
| superagent | `ask_me` | 请用户澄清 |

默认策略中的类别由引擎适配器映射到各引擎的权限请求:`registered_commands` 指路径 `commands` 中登记的命令(权限请求都带完整命令:Claude Code 的 `can_use_tool` 控制请求,Codex 的审批请求;适配器把引擎的工具名和输入归一成统一的动作,策略不认识引擎的工具名);`network_write` 和 `delete_outside_workdir` 靠命令前缀和路径匹配,只防误操作。

Codex、agy 和 Pi 的普通执行成员默认启用全权限原生工具。提示词说明任务目录和委派约定。superagent 和记忆管理员按角色禁写、禁执行。显式收紧权限的成员可按上表处理引擎提交的审批。

### 4.8 控制权与介入

- 每个成员会话都是普通会话,所有客户端都能实时查看、审批和发消息。
- **手动分派轨迹。** 我通过 CLI、App 或编辑器分派成员时，banzi 以 `me` 记录实际操作和所选成员。协作时，superagent 收到带分派 ID 和请求 ID 的摘要。它可以通过 `status` 或 `get_result` 查看分派说明、相关请求和已有结果，用来判断后续同类请求。
- **用户插话**直接送达目标成员。没有活动分派时按[任务成员的休眠与唤醒](#任务成员的休眠与唤醒)处理。会话接管和交还独立于任务的驱动方式。
- **驱动方式（R-TASK-14）**。`tasks hand-over` 开启自动派发，协作模式下合并通知用户操作。`tasks take-over` 回到手动。常驻带队会话可直接对话。切换保留待派卡和已分派的执行。
 - 我交接给 superagent 时，从事件表生成手动分派摘要。新会话在首条消息收到，已有会话通过系统消息收到。摘要包含移交范围内按时间排序的请求、执行成员和结果状态，更早的记录可通过 `status` 和 `get_result` 查询。
 - 用模板创建的任务按模板的 `driver` 设置默认驱动方。
- **来源标注:** 会话流事件信封的 `source` 字段标注发送方(我、superagent、系统、agent);`acp_bridge` 投影时放进 `_meta`。

### 4.9 从任务生成模板

`tasks save-template <任务> --id <模板名>` 读取任务目标、标题、驱动方、卡片和轮次上限、建议派发开关以及各次分派，写入 `teams/<项目组>.templates.d/<模板名>.toml`，已有同名文件时拒绝覆盖。成员范围去重。每个 `reference_flow` 示例仅保留成员及说明，完成标准和结果格式附在说明中。示例供用户编辑模板时参考。新任务使用渲染后的目标、驱动方式和成员范围，执行期间逐卡选人。

## 5. 工作区

### 5.1 目录结构

```
<数据目录>/
├─ state.sqlite 任务、分派、工具请求、会话、设备、事件、会话快照
├─ memory/ 全局记忆(Git 仓库)
├─ sessions/<会话>/ 不属于任何任务的会话记录
├─ logs/banzi.log
├─ skill-sources/<来源>/ 具名 Git 技能源的共享 checkout
└─ teams/<项目组>/
 ├─ repo/ 项目组唯一受管 Git 仓库（业务代码主干克隆）
 ├─ meta/ 同仓库 `banzi/meta` 分支独立 worktree（rules.md、memory/，对 agent 不可直接挂载）
 ├─ logs/agents/<成员>-<会话 ID>.log 进程标准错误
 ├─ homes/<成员>/synced-skills/ 成员技能副本
 ├─ homes/<成员>/<任务 ID 或 direct>/ 运行目录、设置与凭据链接
 ├─ cache/<成员>/<任务 ID 或 direct>/ 构建缓存
 └─ tasks/<任务>/
 ├─ artifacts/<分派 ID>/ 报告附件归档
 ├─ worktrees/<成员>/ 基于 repo/ 拉出的业务分支 banzi/<项目组>/<任务>/<成员>
 ├─ scratch/<成员>/ 草稿
 └─ records/
 ├─ sessions/<会话>.ndjson.zst 原始引擎消息(适配器原生格式)
 ├─ tools/<请求>.log 命令工具完整输出
 ├─ transcript.md 任务结束时生成
 └─ manifest.json

```

**对应到适配器参数。** `cwd` 是系统分配的 worktree。 `SessionSpec.add_dirs` 包含该成员选中的外部目录、任务上下文的辅助目录以及审查指定的只读 worktree。每条附加目录携带 `writable`，具体限制由适配器实现。全权限下附加只读目录不会自动降低普通成员的运行权限，原生命令需要遵守目录约定。

### 5.2 任务共享文件

| 内容 | 放在哪 | 别人怎么知道 |
|---|---|---|
| 本次任务的产出 | `artifacts/<分派 ID>/` | 成员从 `team_info.outbox` 读取交付目录，按分派和报告归档明确上报的附件。`report_task` 返回归档相对路径。后续投卡可通过材料引用指向已归档文件 |
| 跨成员上下文与约定 | `brief`、`done_criteria`、委派交接材料 | 每次分派使用当前说明，材料引用和来源记录随请求保留 |
| 跨任务的知识 | 项目组记忆 | `memory_propose` → 审阅 |
| 代码改动 | 自己的 worktree 分支 | `diff(分派)` 或 Git |

文件引用和源码交接见[数据交换设计](../agent-data-exchange.md)。投递时校验引用范围，上报时检查文件、目录和链接。

### 5.3 worktree 模式:创建、提交、合并

**创建:**

```
git -C <数据目录>/teams/<项目组>/repo worktree add \
 <数据目录>/teams/<项目组>/tasks/<任务>/worktrees/<成员> \
 -b banzi/<项目组>/<任务>/<成员> <基准分支>
```

- 所有 `worktree` 统一从受管仓库 `<数据目录>/teams/<项目组>/repo/` 拉出；任务创建时记录受管仓库业务主干的基准提交（`repo.branch` 对应提交）。外部 `roots.<名称>` 仅作为附加目录（`add_dirs`），不再承载 `worktree`。
- 同仓库通过**双轨分支**隔离：业务分支及任务 `worktree` 仅含业务代码；资料分支 `banzi/meta` 检出在 `teams/<项目组>/meta/`，包含规则和记忆。Skill 使用独立的具名 Git 技能源，不放入业务分支或项目组 `meta/`。来源更新后由用户触发 `banzi skills sync`，空闲成员再将指定 `source/name` 热更新到 `homes/<成员>/synced-skills/current/`；`rules.md` 经 `banzi reload` 刷新系统提示词、`team_info` 与受排除的兜底副本。
- 普通分派的 `cwd` 是系统按任务和成员生成的私有 worktree 根目录（`worktrees/<成员>/`）。成员的引擎配置位于 `homes/<成员>/`，草稿位于任务的 `scratch/<成员>/`。仓库用 submodule 时自动 `git submodule update --init`，主仓库的 hooks 在 worktree 中同样生效。
- 同一任务里同一实例的后续分派(`continue_of`)复用 worktree 和分支。
- daemon 启动和显式重载时准备本地仓库。首次克隆时复用远端资料分支，缺少时在本地创建有独立根提交的资料分支。之后由用户在对应工作树显式拉取和推送。


**批量与资料提交（R-WS-11）。** `tasks/commit_preview_all` 按成员工作树去重，略过干净分支，标记在用分支和未登记提交。说明汇总上次提交后完成的报告。修改所选文件后重新预览。`tasks/commit_all` 分别提交并返回每项结果。项目组通过 `teams/meta_changes` 与 `teams/commit_meta` 单独提交资料，始终排除 `memory/`。两个入口均不合并或推送。

**手动提交（R-WS-3、4）。** 分派终态事务只保存报告、产物、状态和事件，移除上报路径的自动暂存和提交。创建、结束任务或切换会话不改 Git 索引。全权限下的原生命令仍受引擎实际能力约束，不能把移除系统自动提交视为对任意 shell 的拦截。

1. 按任务与成员聚合当前工作树，审阅差异包含二进制变化。提交预览遵循 Git 现有忽略规则，并过滤新建或修改的非文本普通文件。累计改动可能来自多次分派。
2. 用户选定目标分支、变更范围和提交信息。手动触发时独占工作树，复核成员空闲、分支头、预览内容和范围，保留未选修改与暂存状态。空变更或预览过期不提交。记录操作意图、源版本、用户和提交 SHA。重复请求不重复提交，结果不明只核对。
3. 用户可查阅成员提供的材料和报告，自行决定提交范围。任务看板与提交页面均不标记「已验证」。手动提交仍检查预览是否过期，防止提交意外改动。

单个与批量提交按独立索引中的 Git blob 内容检查普通文件。有效 UTF-8 文本可提交，包括空文件以及 Git 经 `working-tree-encoding` 转码后的文本。NUL、无效 UTF-8 和制表、换行、换页等排版字符以外的 ASCII 控制字符会使文件退出提交范围。默认预览跳过这些路径，显式选中时返回错误。被跳过的本地文件和暂存状态仍保留，历史二进制版本保留在提交树中，显式删除可提交。符号链接和子模块引用按 Git 的结构条目处理。此规则适用于 banzi 的任务工作树手动提交。资料分支、原生 Git 命令和分派审阅各自沿用原有行为。

**合并(R-WS-5):**
1. 用户选定成员分支与顺序。按分支去重，拒绝忙碌成员，区分已提交成果与仍留在工作树的改动。失败成果可手动提交后合并。通过检查后记录源提交，新增提交可再次合并。
2. 用户单独确认合并范围。提交成功不触发合并或推送。
3. 系统在项目组的 `repo/` 中执行，要求工作区干净(否则停下通知我)，按顺序 `git merge --no-ff <源提交>`，标题为 `merge(<任务>/<成员>): 合并成员开发成果`，正文带 `Member` 和 `Source-Commit`;每次合并后运行 `[repo].commands.check`。这个检查属于已获授权的合并事务。成员请求提交级验证时使用第 4.3 节的委派记录。冲突或 check 失败时停在当前步骤,记录事件,通知我,不回滚已合并的部分。
4. 合并及任务结束均保留成员工作树。用户可在任务终态后合并或执行 `tasks cleanup-worktrees <任务>`，只删除 Git 判定为干净的工作树。清理前提示用户，目录中被 Git 忽略的文件也会永久删除，包括本地环境配置与构建缓存。存在未提交修改或未被忽略的未跟踪文件时跳过该工作树。分支、产物、草稿和记录保留。
5. 冲突时用户自行处理或审核后发起续接。

**审阅** 同时保留已提交差异与当前工作树预览，明确标注数据来源。分派历史只引用可核对的版本。

**构建缓存:** 按实例放在 `cache/`,通过 `cache_env` 注入;新任务的 worktree 可以增量编译。

管理员可在 `[repo]` 中用 `setup_hook` 登记非空初始化命令。新建成员 worktree 后，在该目录执行一次，超时为 10 分钟。完整输出保存到任务的 `records/tools/setup-<分派 ID>.log`，结果进入 `tasks/trace`。初始化在后台运行，分派保持排队并预留成员实例。取消分派、取消任务或关闭服务时终止初始化进程组。命令失败、取消或结果未知时保留工作区及可用日志，阻止直接复用该目录。核对后移除 worktree，处理该路径关联的 Git 分支及成员熔断，再重新分派。已有且初始化成功的 worktree 续接时直接复用。

### 5.4 外部目录权限

普通成员在 worktree 中启动。成员配置页从项目组的 `roots` 列出目录，复选框决定是否附加，右侧下拉框配置只读或读写。新增勾选默认只读，读写要求项目组将该目录的 `max_access` 设为 `write`。外部变更直接落在宿主目录，并不纳入成员工作树的手动提交范围。命令工具从 `repo.commands` 取命令，在 worktree 中执行。

成员按项目规则约定材料位置和版本，私有工作树不自动同步。接收人缺少授权或材料时上报原因。

### 5.5 多任务隔离

| 层面 | 怎么隔离 |
|---|---|
| 代码改动(worktree) | 每个任务里每个实例一个 worktree 和分支 |
| 外部目录 | 按成员授权，可由多个 worktree 访问 |
| 任务共享文件 | 每个任务一个目录 |
| 会话 | 按任务隔离，同一任务同一成员复用会话，禁止跨任务复用对话 |
| 构建缓存 | 按实例,同一实例同一时间只服务一个分派 |
| 项目组记忆 | 所有任务只读共用;写入走提议 |
| 合并回基准分支 | 各任务分别合并,后合并的可能冲突 |
| 外部设备和目录 | 项目自行协调共享资源。端口读取 `BANZI_PORT_BASE` |

更强的隔离(每个任务独立克隆)首版不需要。

### 5.6 生命周期

| 内容 | 保留 |
|---|---|
| 全局记忆、项目组记忆 | 长期,Git |
| 构建缓存 | 一直保留,超出 `cache_disk_limit_gb` 时按最久未用清理 |
| 任务共享文件、`transcript.md`、工具日志 | 长期;CLI 手动归档或删除 |
| 原始消息流 | `raw_retention_days`(默认 90) |
| 任务分支 | 合并后可删;放弃的保留,CLI 清理 |
| worktree 目录 | 终态后用户手动移除干净工作树 |
| 草稿 | 任务结束后保留 |

## 6. 成员的封装与技能

**封装层次:** 引擎(经适配器封装)→ agent 定义(全局、独立:引擎、模型、思考深度、system prompt、MCP 和职责说明)→ 位置(项目组里的成员或 superagent:引用一个定义,加项目绑定、Skill 来源和暴露清单)。Skill 不属于 agent 定义，下面说的"成员的 X"不包含定义级 Skill。

成员和 superagent 位置的 `skill_sources` 是可浏览和选择新提议目标的 Git 来源清单，`skills` 是原生暴露和读取清单，值为 `source/name`。普通成员的 `allow_skill_propose` 独立控制提议工具，`[superagent]` 不接受该字段。每个位置的 `name` 部分必须唯一，避免原生技能目录碰撞。适配器接收该位置已经发布的私有技能目录，并通过引擎原生机制加载。

### 6.1 注入层次

| 层 | 注入方式 | 内容 | 说明 |
|---|---|---|---|
| 会话参数 | 适配器的启动参数(第 2.1 节):系统提示词、允许 / 禁止的工具、附加目录、MCP 服务、权限模式、模型、轮次上限 | banzi 的 MCP 服务、目录、权限、模型、角色说明 | 两种引擎都有官方参数,是主干 |
| 首条 prompt | 第一条用户消息 | 任务目标、有效执行说明、完成标准、交接材料、工作与交付目录、预加载技能和记忆 | 按分派投递 |
| 进程级 | 任务运行目录（`homes/<成员>/<任务 ID 或 direct>/`）作为 agent 配置目录（`CLAUDE_CONFIG_DIR`、`CODEX_HOME`） | agent 自己的设置、hooks、沙箱和权限规则、凭据链接、隔离原生记忆、原生模式的技能链接 | 每种引擎一个生成器 |

- 项目组通用规则由用户维护，通过 `system_prompt` 送达，成员可用 `team_info` 重读。`AGENTS.md` 和 `CLAUDE.md` 由用户维护，不存记忆，Agent 不主动修改。见[规则注入设计](../prompt-constraints.md)。
- **任务分派与直连会话拆分系统提示词：** 任务分派成员的系统提示词只声明通用约束（如“读取任务共享文件须使用分派中给出的完整路径，不猜测路径”）；直连会话（无任务上下文）不注入任务级 `report_task` 上报约定。`superagent` 系统提示词明确收口为“只根据用户输入与任务板信封拆解分派，不调查任务细节、不写计划文档”。
- 具体业务规则由项目组或成员提供。新卡投递使用最新说明和材料引用，原文仅供审计。`team_info` 可重读当前工作和来源。成员向 banzi 上报，系统按实际来源回送。
- 引擎适配器负责:配置目录生成、权限规则映射(第 4.7 节的类别)、工具关闭、原生记忆隔离、能力自检(第 13 节)。核心验收使用 Codex，随后接入 agy，Claude Code 排在后续。
- 凭据:`[auth]` 中的登录目录内凭据文件以符号链接方式放入每个成员运行目录;多个进程共享一个刷新令牌的行为是实测项。

### 6.2 项目组选配与同步

项目组位置按 `source/name` 选配 Skill。来源是全局登记的具名 Git 仓库，多个项目组可以共享同一来源，checkout 位于 `<数据目录>/skill-sources/<来源>/`。启用 `allow_skill_propose` 的普通成员通过受限 `bundle_path` 提交创建、更新、删除或重命名提议，用户审核后写入来源并创建本地提交，推送单独触发。提议接收、编辑和批准均扫描疑似密钥，第一版拒绝二进制文件。来源按固定的 `branch_lock -> repo_lock` 顺序加锁，发布 intent 记录来源 commit、受影响 TOML 路径和基线哈希，并在重启后核对。重命名先提交来源 Git，再逐个原子替换 TOML，全部完成后由 daemon 直接刷新内存配置。手动同步时将完整目录复制到成员私有位置并记录来源、commit 和摘要。成员有活跃会话时跳过同步，发布失败时保留上次内容。[分发流程及示例](../skills-integration.md)

### 6.3 会话原生加载

会话启动时从成员的发布清单构造 `SkillsSpec.dirs`，由支持 `native_skills` 的适配器送入原生加载器。成员配置可用 `preload` 将选定技能的正文加入首条消息，正文和附属文件均来自同一成员副本。

## 7. 记忆

### 7.1 Memory Block 分治（目标方案）

对应 R-MEM-7 至 R-MEM-12。组织示例、工具语义、Git 及复核流程见[记忆系统设计](../memory-system.md)。下列能力按开发计划分步接入。

- `config` 管理独立的 Block 定义、后端位置和用户授权。项目组挂载，成员和任务按需选用。`memory` 解析可用范围，在统一查阅入口下按后端能力访问 Git、目录或 SQLite。块内 `MEMORY.md` 说明如何识别、查询与修订对象。`tools` 不按 Jira 或源码等业务类型分支。
- 记忆引用使用块名和块内稳定键，记录实际读取版本。更新同一条目，保留历史、创建来源与本次事实依据。
- [Git 记忆源](../memory-system.md#3-git-记忆源与分支隔离)按仓库复用对象缓存，按分支隔离来源锁、检出、同步和推送状态，并以仓库级锁保护共享 `FETCH_HEAD`。远端 Git 操作不占用所有记忆读取共用的全局锁。独立 Git 仓库的每个已登记分支对应一个 Block，从该分支根目录读取，读取固定到实际 commit。归档和中断恢复复核原仓库、分支、条目及基线。改绑后不得转投。推送按分支展示全部待推送提交。
- [首次自动创建分支](../memory-system.md#32-首次自动创建分支)由用户登记可写块触发。锁内核对远端查询结果、本地引用和初始化记录，确认缺失时以独立根提交建立本地分支。并发登记或重启只认领同一份初始化结果。首次推送要求远端目标引用仍不存在。
- `Orchestrator` 负责用户选取会话提炼、整理和 Dreaming 的调度、审阅和事件。Git 来源草稿打开审核时离线读取本地正文，确认归档前同步并再次核对远端引用、本地提交和目标版本，归档提交后跟踪带 `--force-with-lease` 的推送。推送结果与本地归档结果分开返回。Dreaming 按块启用，先按来源版本确定复核范围。需要判断的内容交由受限的 `memory_curator` 提议，保留人工审阅。明确授权的确定性同步只改权威字段。Dreaming 自动归档仍不自动推送。

### 7.2 当前实现（客户端 v30）

现有字段、输入和恢复语义见[记忆系统设计第 8 节](../memory-system.md#8-当前实现与验收)。

- **块、引用和复核。** `memory/blocks.rs` 计算成员与任务交集。`memory/git_source.rs` 处理独立分支及缓存。`orchestrator/memory_desk.rs` 负责用户维护、配置与消息来源。`orchestrator/memory_review.rs` 根据用户登记的独立快照核对版本、生成候选或同步允许字段。任务和卡片引用按实际范围注入，块名、键和读取版本随上下文保留。
- **事实与经验分开。** 默认挂载 `team:<项目组>`、`tasks:<项目组>` 和 `global`。任务块按组读取 SQLite `tasks`，每个任务映射成 `t_<序号>.md`，仅提供标题、状态、时间与总结或失败原因。派发历史由编排器独立保存和查询，不参与记忆整理、归档和评分。
- **规则单独维护。** 配置与 `AGENTS.md`、`CLAUDE.md` 不承载记忆，不接受记忆工具写入。全局长期经验位于独立 Git 仓库，项目长期经验位于独立资料 worktree 的 `meta/memory/`。资料工作树不作为 Agent 工作目录或附加目录。
- **执行和整理提议。** 执行时可直接调用 `memory_propose`。任务结束后，用户也可手动发布整理卡。使用原任务的看板版本与调度锁，记忆管理员的固定提示词优先于自定义职责，仅提供记忆工具。按段提供最终结论、目标、用户补充、重排原因、合并与报告。已取代的结果单列。失败、重新整理都保留原任务终态。
- **审核与恢复。** 草稿放入 `_inbox/`，审核后才提交。修订保留来源、标签与自定义元数据，`last_revision` 记录新来源。批准时核对 `previous.md`，用 `memory-decisions` 凭据和归档提交核对结果。已提交时补记完成，未完成时安全回退、退回待审并通知用户，运行中失败与重启使用同一流程。冲突时保留现场，按意图隔离目标和索引链接，禁止读取、检索、注入和直接丢弃。
- **检索。** 挂载目录、置顶参考和索引合计最多 12000 字符。通过 `memory_search`、`memory_read` 按需检索与批量读取，暂缓 FTS5。

## 8. 运行记录

banzi 处在所有 agent 和客户端中间,引擎的每条原始消息都经过适配器。首版三类存储:

| 数据 | 存储 | 用途 |
|---|---|---|
| 会话快照 | SQLite `snapshot_entries`,按条目存(自研会话事件信封 JSON) | App 打开会话时重放、历史分页 |
| 原始消息流 | `records/sessions/<会话>.ndjson.zst`,每行 `{"ts","dir","msg"}`,会话结束后压缩 | 排查问题、完整还原、按需统计 |
| 业务事件 | SQLite `events`(追加式):任务和分派状态变化、审批、唤醒、工具请求、租约、合并、配置变化、熔断、技能加载 | 任务树、审计、"需要我处理" |

**全链路审计与记忆整理输入。** 业务事件记录来源分派、委派请求、实际分派、执行结果、产物引用与投递状态。任务记录和整理输入按第 7 节取材。

创建分派和绑定请求的事务追加 `assignment_created`，事件保留操作者、分派 ID、成员、请求 ID、分派说明和验收条件。排队说明更新写入 `board_changed`。可用 `tasks trace` 查阅。

- 只在 agent 一侧记录原始消息;客户端发起的操作记在 `events`。
- 每个会话一个异步写入器,每轮结束时落盘;崩溃最多丢最后一轮未写入的部分。
- 轮次、工具调用、费用统计由 `banzi tasks trace` / `tasks export` 从消息流按需计算;App 时间线首版由 `tasks/get` 按需计算后返回。需要实时索引时再加表(可加回功能)。
- 任务结束生成 `transcript.md` 供追溯。整理材料按第 7 节单独生成。
- 单用户不做脱敏,文件 0600;导出和记忆提议时扫描密钥。

## 9. 异常与恢复

**基本思路:** agent 是 daemon 的子进程;daemon 崩溃时 agent 随之退出,进行中的那一轮丢失。不做独立托管进程。重点是崩溃后能恢复:由用户选择的托管方式拉起,不限定 systemd / launchd,无需其专项验收;状态都在 SQLite(WAL),副作用按"先记录意图,再执行";重启后固定步骤清理和核对;用引擎的 resume 接着工作。

| 场景 | 处理 |
|---|---|
| daemon 崩溃、被杀、OOM | 自动拉起,执行恢复步骤 |
| 连续崩溃 | 限制重启次数(5 分钟 3 次),超过后不再重启;由选用的托管方式调用脚本发 ntfy(systemd `OnFailure=` 仅为可选示例) |
| 主动重启或升级 | `banzi restart`:不再接受新轮次,落盘后退出;`--drain` 等所有 agent 空闲 |
| 机器重启、断电 | 同崩溃;WAL 保证一致 |
| 单个 agent 进程崩溃 | 中断业务执行并暂停该任务的自动推进，允许其他在途成员收尾，保留现场并计入熔断。用户核对后恢复 |
| 转接程序与 daemon 断开(仅工具走转接的引擎) | 短暂重试后退出,agent 表现为工具调用失败;恢复后重新加载会话 |
| 磁盘写满 | 原始日志写不进去时停止记录但 agent 继续,通知;SQLite 写不进去时拒绝新任务,通知 |
| 客户端断开 | App 自动重连并按游标续传;ACP 桥接 60 秒内重连并用 `sessions/history` 续传 |

**重启后的恢复步骤:**
1. 打开 SQLite,加载配置。
2. 清理残留进程:Linux 启动 agent 时设 `PR_SET_PDEATHSIG`;macOS 按记录的进程号和启动时间比对后结束。
3. 核对副作用:释放全部租约;`git worktree prune` 并按记录核对目录;删除临时索引文件;核对合并历史，不重跑检查或推定检查成功;截断原始日志末尾不完整的一行;旧自动提交和新手动提交的意图均不补做。仅当执行仍属当前版本，工作树干净且分支、父提交、会话代次和消息吻合时补记结果。其他有效意图提示用户核对，过期意图清除，保留历史。
4. 运行中的分派和工具请求标记"已中断",任务转"等待我"。当前中断卡片发出的待处理信封保留排队关系，其余失去请求方的待处理信封标记中断，已分派的协助随对应执行记录恢复，保留执行分派和结果的关联。清理残留执行进程后回收临时 worktree 和提交保留引用。恢复时告知原调用会话中断结果。按第 4.5 节逐条核对投递账本：缺少确认的发送意图标记为 `uncertain`，原有 `uncertain` 继续等待核查，即使所属分派已中断也保留记录。
5. 所有未结束任务置 `recovery_pending` 等待确认。用户可以回答问题、添加排队卡。确认前禁止启动和回送。`banzi recover <任务>` 优先恢复原会话，无法恢复时保留现场，由用户决定是否加 `--allow-fresh`。若仍有未决问题或合并确认，保留等待状态。
6. 通知:"banzi 已重启,有 N 个任务被中断"。

## 10. 熔断

| 对象 | 触发 | 熔断后 |
|---|---|---|
| 成员进程 | 时间窗内多次崩溃(默认 10 分钟 3 次)或启动失败 | 不再启动该成员;派给它的分派排队并注明原因 |
| 命令工具 | 时间窗内多次失败(默认 30 分钟 3 次;失败指非零退出、超时) | 后续调用立即返回"暂时不可用"及原因 |

- 熔断后只能手动重置:`banzi breakers reset <对象>` 或 App;不做冷却、试探、退避。
- 每次熔断通知我一次，等待我决定是否重置或改派。带队会话只可建议调整，系统不自动转派。
- 熔断写进事件;App 状态行显示"⛔ 熔断中 · 原因"。
- 不做卡住检测，用户可查看状态、补充说明或取消。

## 11. 协议

### 11.1 链路

| 链路 | 协议 |
|---|---|
| App ↔ 系统 | banzi 协议:JSON-RPC 2.0 over WebSocket;HTTP 只用于健康检查 |
| CLI ↔ 系统 | banzi 协议:同一套方法,走本机 Unix socket |
| ACP 编辑器 ↔ 系统 | `banzi acp [--team] [--member] [--task]` 桥接:编辑器侧为标准 ACP v1(stdio),桥接内部用 banzi 协议连 daemon,只投影会话子集(第 11.3 节);忽略编辑器的 cwd;带 `--task` 时新建会话由桥接调用 `tasks/assign` |
| 系统 ↔ superagent、成员 | 引擎适配器:Claude Code 为 headless stream-json(stdio),Codex 为 app-server JSON-RPC(stdio),agy 为 headless stream-json(stdio);不经过 ACP |
| superagent、成员 ↔ 系统 | 引擎适配器的官方通道:prompt、取消、权限请求、提问、banzi 工具调用;仅接收不了内带工具的引擎,工具调用另经 `banzi mcp` 转接程序 |
| 项目组选配与同步 → Git 技能源 | Git checkout、Skill 提议、Git commit、用户触发 push 和成员私有目录同步 |

### 11.2 banzi 协议

**原则:**
- 用户通过客户端协议操作任务，superagent 只获得第 4.2 节的工具子集。完整方法和返回字段以[接口文档](../api/README.md)为准。
- 会话流事件与结构层(项目组、任务、分派、待处理项、总览)全部使用 banzi 自己的类型(事件结构见[会话事件模型](banzi-05-会话事件模型.md)),彻底脱离 ACP schema。
- 每种可订阅资源有单调递增的游标;订阅按游标续传。
- 握手校验协议版本,不匹配直接报错;不做兼容,系统和 App 一起升级。
- 不兼容旧的 ACP + `_zed.dev/acpMux/` 接口。

**方法分组(初稿):**

| 分组 | 方法 |
|---|---|
| 握手 | `hello`(协议版本、设备令牌、客户端名和版本)→ 服务端 ID、banzi 版本、能力 |
| 项目组 | `teams/list`、`teams/get`（协议 v8 在 `TeamSummary` 补充 `roots` 登记根目录列表，供工作区文件浏览发现入口） |
| 任务 | `tasks/create`、`tasks/list`、`tasks/get`、`tasks/cancel`、`tasks/cancel_tool`、`tasks/take_over`、`tasks/hand_over`、`tasks/save_template`、`tasks/trace`、`tasks/export` |
| 看板及执行 | `tasks/assign`、`tasks/update_card_brief`、`tasks/send_message`、`tasks/cancel_assignment`、`tasks/status`、`tasks/get_result`、`tasks/read_transcript`、`tasks/diff`、`tasks/merge`、`tasks/finish`、`tasks/fail` |
| 待处理项 | `attention/list`、`attention/answer`;通知 `attention/added`、`attention/resolved`(含由谁、何时、选了什么) |
| 总览 | `board/get`;通知 `board/updated`(最多每秒一次) |
| 会话 | `sessions/list`（协议 v8 支持可选分页 `limit/before`）、`sessions/create`(只用于不属于任务的直接对话:项目组 + 成员;任务内的普通成员会话由首次分派启动时创建)、`sessions/get`、`sessions/history`(分页)、`sessions/prompt`、`sessions/models`、`sessions/cancel`、`sessions/close`（仅直接对话可手动关闭，归档历史、推进 `generation` 并围栏旧投递，工作区保持不变）、`sessions/reopen`（仅直接对话可在空闲时新开）、`sessions/set_model`、`sessions/set_mode`、`sessions/set_thinking`(换思考深度,引擎支持时可用)、`sessions/rename`、`sessions/take_over`、`sessions/hand_back`;通知 `sessions/event`(会话流)、`sessions/changed`、`sessions/turn_state` |
| 工作区 | `workspace/browse`（协议 v8 普通文件 `entries` 含可选 `size`、超 2000 项按扫描序截断返回 2000 项并标 `truncated: true`）、`files/read`(限任务目录——含任务下 `worktrees/`——和登记路径，协议 v8 按 UTF-8 字符边界安全分段) |
| 记忆 | `memory/extract`、`memory/inbox_list`、`memory/inbox_read`、`memory/inbox_archive`、`memory/inbox_discard`、`memory/proposals`、`memory/decide` |
| 熔断 | `breakers/list`、`breakers/reset` |
| 订阅 | `subscribe(资源, 游标)`、`unsubscribe`;资源:`board`、`task:<id>`、`session:<id>`、`attention` |

**待处理项**包括待分派请求、权限请求、提问、合并确认、追加目录、记忆提议和恢复事项。每项记录类型、来源、载荷、可选项及创建时间。委派通过绑定请求的派发或取消结清。权限和提问在记录决定后结清。任务进入终态时关闭失效业务待办，独立记忆审核和熔断保留。关闭时记录原因并通知客户端。

**会话流事件:**

```json
{"session":"s_42","seq":1187,"ts":"2026-11-29T10:02:03.123Z",
 "turn_id":"t_19",
 "source":"superagent",
 "assignment":"a_7",
 "event":{"type":"tool_call_started","call_id":"tc_88","name":"assign","title":"分派 server-dev","kind":"banzi_tool","input":{"member":"server-dev"}}}
```

`event` 使用完全自研的[会话事件模型](banzi-05-会话事件模型.md)(`user_message`、`assistant_delta`、`thought_delta`、`tool_call_started`、`tool_call_updated`、`plan_updated`、`settings_changed`、`usage_updated`、`turn_started`、`turn_completed`、`attention_ref`、`assignment_brief`、`member_report`、`delegate_envelope_updated`、`delivery_state_changed`),不依赖 ACP schema。引擎适配器直接产出引擎侧事件,编排与路由补充编排卡片和待处理项引用,到 banzi 客户端零翻译。执行进度以任务板和成员分派事件为准，带队会话按需接收摘要。

**会话信息:** 会话 ID、项目组、成员（移除 `instance` 字段，同任务同成员串行）、任务、分派、角色(`superagent` / `member` / `direct`)、生命周期状态（`active` / `closed`）、驱动方、接管状态、标题、工作目录、创建和更新时间、当前活动(最近工具调用标题,或"思考中"、"输出中")；补充当前生效 `settings`（模型/模式/思考深度）与所属引擎 `capabilities` 快照，便于客户端按能力渲染控件。

### 11.3 ACP 投影(`banzi acp`)

- 编辑器侧实现标准 ACP v1 agent:`initialize`、`session/new`、`session/load`、`session/prompt`、`session/cancel`、`session/set_mode`、`session/request_permission`、elicitation;`session/list` 返回该桥接参数范围内的会话。
- 映射:`session/new` → 无 `--task` 时 `sessions/create`(直接对话),有 `--task` 时 `tasks/assign`;都忽略 cwd;`acp_bridge` 通过纯函数将 `sessions/event` 的自研事件单向投影为 ACP v1 `session/update`(完整映射表见[会话事件模型](banzi-05-会话事件模型.md)第 5 节),信封 `source` 放进 `_meta`;权限类待处理项 → `session/request_permission`;提问 → elicitation(编辑器不支持时作为文本消息);编辑器声明 `unstable_subagents` 时,对每个分派发 `subagent_update`(子会话 ID、标题、角色、状态)。
- 不投影:看板、编排操作、合并确认、接管、记忆。
- 不向编辑器请求 `fs/*`、`terminal/*`(引擎自己读写文件);`initialize` 中不声明需要这些客户端能力。
- 断线后 60 秒内重连并用 `sessions/history` 续传;超时才退出并报错。
- ACP v2:用到的编辑器只支持 v2 时在 `acp_bridge` 内新增一层投影函数即可,daemon、适配器、存储与 App 均不变。

## 12. 安全

**对外,一道门:** 网关只监听本机,经 VPN 或 frp(HTTPS);`banzi devices add <名称>` 生成长随机令牌,输出二维码或 `banzi://add?url=…&token=…` 链接(当前实现完整链接:地址来自 gateway.public_url,也可用 --url 覆盖;创建前校验,标准查询参数编码);只存哈希,可吊销,不过期,不分权限;沿用全局失败限流;App 记录服务端 ID,地址指向另一台服务器时提示。不细分权限,不做文件读取拒绝清单。

**成员与系统岗位。** 用户负责全权限进程可访问的本机资源。普通成员遵守工作树、只读目录和不自行提交的约定。系统约束内置工具与记忆审核，限制带队人和记忆管理员的操作。仅引擎提交的授权请求进入审批流程。

**操作记录:** 授权回答、分派、工具请求、追加目录、接管、合并、记忆审阅写进 `events` 和日志。

## 13. 实测清单(阶段 1)

**2026-12-16 任务成员唤醒。** 通过外置 `banzi fake-agent` 验证进程回收后两条并发用户消息只启动一次，沿用原生会话标识，两条投递均无分派归属。内置 fake 验证不能恢复时须显式确认。仅验证了适配器通道与会话归属，真实引擎的上下文连续性仍需分别实测。

**2026-12-16 成员休眠与唤醒。** 在 macOS 上用外置 `banzi fake-agent` 完成一次分派，将会话更新时间调至空闲阈值之前，执行正常维护，再并发发送两条用户消息。原生标识不变，进程代次只增加一次，产生两条无分派的投递记录。另用无法恢复原上下文的脚本适配器验证确认前不投递，确认后原工作树内未提交的文件仍在。复现命令为 `cargo test --test task_flow desk_`。本轮未对接真实模型服务，未按墙钟等待 30 分钟。

**2026-12-16 任务级实例复核。** macOS 上用两个不同的工作目录、HOME 和 CODEX_HOME 启动 Codex 0.177.3 app-server。两个独立进程同时存活，分别完成 initialize 与 thread/start，均返回 `dangerFullAccess` 和 `never`。未调用 turn/start，未验证模型执行、登录态和长时间并发。agy 1.5.31 核对命令参数，附加只读目录与全权限参数组合由适配器单测覆盖。以下按日期保留历史记录，旧版自动收紧行为不再代表 v27。

<a id="permission-review-20261215"></a>

### 2026-12-15 成员权限与会话现场核对

任务 `t_1` 中 developer 的四次分派绑定不同会话。修复前，只读核对已记录的 Codex 启动请求与响应，`s_3`、`s_7`、`s_9` 为 `danger-full-access / never`，自审 `s_8` 为 `workspace-write / untrusted`，四者设置均显示 `full-access`。六次人工审批集中在自审，包括五次 Git 查询和一次写入任务产物。

同一工作树被作为只读审查目录重复传入，触发适配器降级。目标为在构建会话目录时识别同一成员同一路径的冗余自审引用。跨成员审查、真正只读的外部目录和规则文件限制继续生效。统一工作树、任务产物及个人草稿的可写范围，逐项复核只读 Git 调用，禁止按 `git` 前缀整体放行。启动、恢复和换模式均核对配置与实际值，并把降级原因送到界面。上游按能力处理。

2026-12-15 在本机 Codex 0.177.3 上重跑启动与设置验证。独立工作目录回包显示 `dangerFullAccess / never`，加入独立只读目录后为 `workspaceWrite / untrusted`，只读审查岗位及 superagent 按岗位收紧。尚未产生轮次的线程恢复探针返回 `no rollout found`。真实模型专项 `luna_real_adapter_tools_settings_resume_and_cancel` 完成实际轮次后恢复成功，内带工具、设置和取消也通过。

另用真实 Codex 及隔离 Git 仓库重跑同目录自审。用户预检批准实现卡和同成员自审卡，两卡均完成并绑定同一个会话。回包的实际模式为 `danger-full-access`，Git 查询与文件写入共触发零项审批，工作树保留未提交改动，任务产物已落盘。源码交接的编译链路使用 fake 引擎和真实 C 编译器核验。

真实 Luna 四卡编排从 superagent 起草开始，用户校对卡片并指定成员，预检确认后才产生分派。测试通过了两成员并行、对未提交改动的只读审查、同会话续接、用户逐分支手动提交，以及合并后的独立断言。派发会话启动期间的编辑资格已收紧，fake 回归覆盖会话创建至关闭的边界。

核心验收使用 Codex app-server 和固定模型 `gpt-5.6-luna`。完成后优先实测 Antigravity CLI（`agy`），Claude Code 降为后续优先级。接入排期见[开发计划](banzi-04-开发计划.md)。

本机 `agy 1.5.15` 提供 `--input-format stream-json --output-format stream-json`。该 headless 接口通过 stdin 接收多轮输入，通过 stdout 发出 NDJSON 事件。官方文档说明指定的 `control_request` 和 `control_response` 消息会终止会话，headless 中无法取得交互式审批的操作会按权限策略拒绝。取消、权限控制和 banzi 工具投递需要按可验证的能力定案。[Antigravity CLI headless 文档](https://antigravity.google/docs/cli/headless/)

以下 Codex 结论来自 macOS arm64 上 `codex-cli 0.156.0` 的真实运行;未触发的事件仍标待测,不把 schema 或可执行文件里的名称当作实测。首批为独立协议验证;2026-11-14 已据录制实现 Rust 适配器,端到端验收另列,不能把协议通过等同全部功能完成。

| 验证项 | Claude Code(headless) | Codex(app-server) |
|---|---|---|
| stdin 流式输入格式:多轮 user 消息的实际格式 | 待测 | 已测:stdio 一行一个 JSON;`thread/start` 后多次 `turn/start`,`input: [{type: "text", text: "…"}]`;流式文本见 `item/agentMessage/delta` |
| 控制消息:`initialize` 的字段;`interrupt`、`set_model`、`set_permission_mode` 的请求和应答 | 待测(没有单独成文,首要项) | 已测:`initialize` + `initialized`;`turn/interrupt` 取消等待审批 / 工具结果的轮次,随后仍能对话。`thread/settings/update` 可改审批策略、推理强度并重设相同模型;跨模型切换未测(保持指定 Luna) |
| 权限请求:`--permission-prompt-tool stdio` 下 `can_use_tool` 的载荷含完整工具输入;`control_response` 里允许 / 拒绝 / 修改后输入的格式;长时间不回答是否超时 | 待测(首要项) | 已测:`item/commandExecution/requestApproval` 含完整 `command`、`cwd`、`commandActions`、关联 ID;`accept` 执行、`decline` 不执行。延迟 15 秒后可回答,期间 `thread/read` 正常;更长等待与修改输入未测 |
| banzi 工具内带:`--mcp-config` 里 `type: "sdk"` 的写法、`initialize` 里的登记、`mcp_message` 的应答格式、`tools/list_changed` 是否生效 | 待测;走不通时该项改用转接 | 已测:开启 experimental API,`thread/start.dynamicTools` 登记函数,收到 `item/tool/call`;返回 `contentItems` + `success`,模型读到测试口令。不需要 MCP 转接;实时增删工具待测 |
| `--disallowedTools` 对 Bash、Edit、Write、Task 生效(superagent 用) | 待测 | 部分已测:`read-only` + `never` 拒绝 apply_patch,文件未产生。不能据此认定能禁所有命令或子 agent;superagent 完整禁用策略待测 |
| `--add-dir` 的读写语义;沙箱是否限制越出 cwd 和附加目录的写入 | 待测 | 已测:workspaceWrite.writableRoots 附加目录可写;readOnly 越界 apply_patch 发 item/fileChange/requestApproval,accept 后落盘 |
| `--mcp-config` 同时注入内带的 banzi 服务和 agent 定义引用的 stdio MCP;MCP instructions 是否进入上下文 | 待测 | 已验证 stdio MCP 的发现、调用和结果。两次启动说明口令试验未在模型答案中观察到该口令，仍需核验 `initialize.instructions` 的传递范围 |
| `--resume` 在进程被结束后能否保留上下文接着工作;`--fork-session` | 待测 | 正常关闭和 macOS daemon 强杀场景已验收。ACP 桥接保留同一 banzi 会话，重连后可接收新 prompt。fork 待测 |
| 思考深度:`--effort` 的取值;会话中途能否修改(`apply_flag_settings` 或 `set_max_thinking_tokens` 控制请求) | 待测 | 已测:`model/list` 列出 low / medium / high / xhigh / max;实际运行 low、medium,`turn/start.effort` 可逐轮指定;`thread/settings/update.effort` 也会发设置通知 |
| 用量和费用在输出事件中的位置和粒度 | 待测 | 已测:`thread/tokenUsage/updated` 含 `total`、`last` 和输入/输出/缓存/推理 token。录制事件未见每轮美元费用;账户余额不能当作本轮费用 |
| `plan`(TodoWrite)和思考块在 stream-json 中的表现 | 待测 | 0.156.0 显式启用 `tools.update_plan.enabled` 和 `model_reasoning_summary="detailed"` 后，真实 Luna 轮次产生非空计划和推理摘要增量，banzi 分别映射为统一事件模型的 `plan_updated` 和 `thought_delta`（历史实测阶段曾映射为 ACP `Plan` 和 `AgentThoughtChunk`） |
| 提问(AskUserQuestion / elicitation)如何表现;答案怎么带回(预期:`can_use_tool` 的修改后输入) | 待测 | 已测:Plan 模式下 `item/tool/requestUserInput`,按问题 ID 返回 `answers: {protocol_color: {answers: ["Blue"]}}`,模型回复 Blue;其他模式与超时待测 |
| daemon 退出(管道断开)后进程是否随之退出;崩溃时的退出码 | 待测 | 已测空闲和活动轮次关闭 stdin 后 10 秒内退出码 0;活动测试的子进程 PID 随后不存在。强杀、任意后台后代和 Linux 待测 |
| `CLAUDE_CONFIG_DIR` 下:hooks、settings、凭据符号链接(Linux、macOS);多进程共享刷新令牌 | 待测 | 部分已测:独立 CODEX_HOME + 指向现有 auth.json 的符号链接可启动并对话;未复制凭据内容。刷新令牌竞争、Linux 和完整配置隔离待测 |
| 原生记忆隔离;原生技能只从配置目录加载;仓库内技能能否关闭 | 待测 | 已测:独立 CODEX_HOME 和 include_instructions=false 仍发现用户技能;逐路径 disabled 后启用列表为空,Luna 回复 NONE。原生记忆配置已禁用,canary 验证待测 |
| 升级引擎版本时输出格式的变化(建立契约测试) | 待测 | 对比 0.146.0 和 0.156.0 的实验 schema。计划、推理摘要增量和内带工具调用顶层字段一致。命令审批新增 `kind`，部分线程与轮次请求字段有增量。真实验收固定 0.156.0 |


### 13.1 Codex 首批协议实测记录(2026-11-13)

环境:`codex-cli 0.156.0`,macOS arm64,ChatGPT 登录;所有 `thread/start` 固定 `model: "gpt-5.6-luna"`、`allowProviderModelFallback: false`,响应也返回该模型。`model/list` 确认该模型可见,实际完成多轮对话。独立运行目录在工作区 `tmp/banzi-codex-probe/`,临时目录使用工作区 `docs/tmp/`;未更改用户全局配置。模型目录刷新曾超时,但后续真实模型轮次完成,没有用目录列表冒充调用成功。

证据: [`tests/fixtures/codex/0.156.0/`](../../tests/fixtures/codex/0.156.0/) 中的双向 NDJSON 与说明。消息保留原始 ID 和字段,路径替换为占位符,排除账户/额度/主机通知及与测试无关的模型目录。完整原始录制仅保留在工作区 tmp 下。测试驱动脚本只用于直接使用官方进程,不是 banzi 的适配器实现。

**握手与多轮。** 客户端发送 `initialize`(`clientInfo` + `capabilities.experimentalApi: true`),收到结果后发无 ID 的 `initialized`。`thread/start` 创建线程;`turn/start` 的即时响应只表示轮次启动,须继续读到 `turn/completed` 才是结束。通知与请求交错,不能让等待审批的任务阻塞读循环。

**审批。** 用 `approvalPolicy: "untrusted"`、`approvalsReviewer: "user"`、`sandbox: "read-only"` 请求执行一次只打印口令的 Python 命令。服务端请求带自己的 RPC `id`;客户端以同一 ID 返回 `{"result":{"decision":"accept"}}` 或 `decline`。允许后收到 `commandExecution` 的 `exitCode: 0` 和口令输出;拒绝后 `status: "declined"`、无进程 ID/输出,模型结束且未重试。实际 `availableDecisions` 没有列 `decline`,但服务端接受了它;实现须保留这个差异,不能把 schema 枚举和 UI 可选项视为完全一致。修改命令不在本次验证范围内。

**内带工具。** `dynamicTools` 条目包含 `type: "function"`、`name`、`description`、`inputSchema`。服务端 `item/tool/call` 参数含 `threadId`、`turnId`、`callId`、`namespace`、`tool`、`arguments`;RPC `id` 用于应答,`callId` 用于关联工具项。应答实例:

```json
{"id":2,"result":{"contentItems":[{"type":"inputText","text":"BANZI_TOOL_REPLY_7341"}],"success":true}}
```

收到 `dynamicToolCall` 完成事件后,Luna 最终回复同一口令。因此 Codex 的 banzi 工具应采用 `InBand`,无需为此启用 `banzi mcp`。这是适配器实现时的结论,首批时 Rust 中的 `Relay` 是占位,后续已替换为 `InBand`,见 HANDOFF 第 8 节第 34 条。尚未验证实时工具表更新,不可宣称 `live_tool_update`。

**取消与恢复。** 审批未回答、内带工具未回答时分别发送 `turn/interrupt {threadId, turnId}`;得到空成功结果,随后 `turn/completed.turn.status = "interrupted"`。同一线程下一轮分别成功回复 `AFTER_INTERRUPT`、`CANCEL_RECOVERED`。取消后的工具迟到应答未使旧轮次恢复,也未破坏新轮次。适配器应自行关闭 responder,不能依赖迟到应答。另一次长 shell 命令自动转成后台执行,轮次可先完成;因此轮次终态不能代表所有子进程退出,后台进程清理仍需专测。

**设置、用量与恢复边界。** `thread/settings/update` 返回 `{}`,随后 `thread/settings/updated` 给出有效配置;实测把审批策略从 `untrusted` 改为 `on-request`,思考从 low 改为 medium。只重设 Luna,没有切其他模型。`thread/tokenUsage/updated.tokenUsage` 的 `total` 和 `last` 分别提供累计与最近一次用量,不据此推算美元费用。新进程恢复同一线程后正确回复 `BANZI_MEMORY_8264`;这只验证正常退出后的恢复,不代表强杀或并发刷新令牌验证通过。

**首批时的后续计划(进度见 13.2/13.3)。** 实现前继续补齐阶段 1 依赖的边界:活动轮次断管及子进程清理、文件审批、附加目录/沙箱、原生记忆和技能隔离;外围 MCP、工具热更新、跨版本对比仍保留待测。然后按 HANDOFF 第 6 节推进 fake 脚本化和直接对话纵向切片,用本批录制为 Codex 翻译函数建立契约测试。

**补充:提问与长命令。** `boundaries-retry.ndjson` 在 `collaborationMode.mode: "plan"` 下捕获 `item/tool/requestUserInput`,其中含问题 ID、选项、`isBlocking: true`、`autoResolutionMs: null`;以原 RPC ID 回答 `answers` 后,模型最终回复 Blue。因此 `questions` 的占位 false 需要在实现时按模式支持调整。另在批准长命令 0.5 秒后发送取消,收到 interrupted;本次未独立核验操作系统进程树,不宣称子进程清理完成。首次 `boundaries` 驱动等待 `outputDelta` 超时:实际输出在命令项里返回,轮次先结束,该失败录制也保留,不能当成引擎调用失败或取消通过。

参考(仅用于选协议入口,上述结论均以录制为准):[官方 app-server 文档](https://learn.chatgpt.com/docs/app-server)、[GPT-5.6 Luna 模型页](https://developers.openai.com/api/docs/models/gpt-5.6-luna)。

### 13.2 Codex 边界补测(2026-11-14)

环境与模型保持 0.156.0 / macOS arm64 / `gpt-5.6-luna`,禁止模型回退。新增证据见 fixtures 中 `remaining`、`isolation`、`skills-disabled`、`files-mcp` 及对应结果 JSON。

**MCP 与文件审批。** 外部 stdio MCP 首次调用发 `mcpServer/elicitation/request`,其 `_meta.codex_approval_kind=mcp_tool_call`,应答 `action:accept,content:{}`。首个探针漏处理该请求而超时;补应答后真实工具返回 `BANZI_MCP_VERIFIED_20261114`,模型原样读回。`item/fileChange/requestApproval` 不自带完整 changes,必须从关联 `item/started` 获取路径。附加可写目录落盘成功;readOnly 路径外写入先审批、批准后落盘。

**技能与进程。** 关闭说明不代表禁止发现技能。按 skills/list 的实际路径逐条 disabled 后,列表无启用项,Luna 回答无可用技能。生产适配器枚举并保留仅允许目录的技能。活动命令时关闭 stdin,10 秒内 app-server 退出 0,操作系统核查该测试子进程已消失。此结论不涵盖 Linux、强杀、所有后台程序或共享刷新令牌竞争。

**当前边界。** dynamicTools 固定在 thread/start;工具表不变可复用/恢复,变化时新线程并注入上次分派结果。Rust 翻译契约测试已覆盖文本去重和审批路径。原生记忆 canary、MCP instructions、技能脚本依赖、计划/推理非空 delta、跨版本契约和 Linux 验证仍未完成;不把这些标成通过。


### 13.3 Rust 适配器和最小任务实测(2026-11-14)

固定 0.156.0 + `gpt-5.6-luna`,未切换模型。显式运行 `cargo test --test codex_live -- --ignored --nocapture`:文本流、dynamic tool结果读回42、相同模型与思考/权限设置、权限拒绝、取消等待工具、关闭后新进程resume并回忆均通过(26.30秒)。最初特殊口令结果出现空final;独立Python同schema也复现,改普通计算结果后两种schema与Rust均读回42。原因尚未确定,不归因于适配器丢帧,也不抹去失败录制。

`cargo test --test task_flow luna_three -- --ignored --nocapture` 第三轮通过(53.81秒):只读成员读文件并report;写成员创建42文件、自动提交、merge检查源码;superagent get_team、assign reader、等唤醒、get_result、finish_task。第一轮前两项通过,第三项lead误把任务目录当源码目录;第二轮第一项`pwd && sed -n '1,200p' initial.txt`被Codex归为unknown而请求确认。修正系统提示词的登记目录说明、补保守只读复合命令分类后第三轮通过。没有以手工批准伪装免批准成功。

这三项是最小集成冒烟,不能代替开发计划里的双成员并行、审查后修改或复杂方案A验收。完整验收、原生记忆canary、MCP instructions、非空推理/计划delta、Linux和Claude仍待补。


### 13.4 完整工作流、失败复测与操作指引(2026-11-14)

仍固定 Codex 0.156.0、`gpt-5.6-luna`、low,不允许模型回退。`tests/task_flow.rs::luna_parallel_review_continue_and_check` 使用两个 dev 实例同时完成独立 Python 模块和 unittest,分别调用 banzi check 并等系统结果唤醒;reader 用 diff 审查新需求,再 continue_of 原分派修改负数行为,重新 check,最后合并两分支并用独立 Python 断言验证结果。初次完整通过为 61.04 秒,没有手工审批。

**复测暴露的差异。** 引擎有时把多个已知 read/listFiles 动作作为数组返回,有时把 `pwd && sed ... && rg --files -g '*'` 整体归为 unknown。Rust 适配器现在接受非空且全部已知只读的动作数组,混有 unknown 则保留完整命令;编排层只补受限的 pwd/cat/sed -n/rg --files 子集。另一次模型生成 `ls ... 2>/dev/null || ...`,以及最小 superagent 的成员生成 if/then 组合;它们继续要求审批,严格验收判为失败。没有扩展到重定向或任意 shell 自动批准,也没有让测试代用户批准。

**最终操作指引与结果。** 成员系统提示词补“每次只执行一项原生读取,使用完整 PLAN 路径,复杂组合需审批”。这是工具使用说明,不是授权机制;角色权限、只读沙箱和命令判定仍由代码强制。再次显式执行 `cargo test --test task_flow luna_ -- --ignored --nocapture --test-threads=1`,完整并行/审查用例和最小三任务均通过,总计 116.40 秒。最新 Rust 适配器单测复测通过(21.90秒),覆盖内带工具读回42、拒绝权限、取消、设置、resume。该适配器测试在加入 stderr 轮转之后运行。

**可复现证据。** fixtures 中 `luna-parallel-first.log` 为多动作数组失败,`luna-parallel-pass.log` 为首次成功;`live-v4-failed.log` 记录适配器通过但两项任务失败,`luna-parallel-v4-redirection.log` 为重定向导致的审批;`luna-guided.log` 为补操作说明后两项任务通过。失败和成功一同保留。`rust-final-before-rotation.log` 是此前低层及最小任务复测结果,不与最新结果混用。

方案 A 结论仍是“继续验证”:基本分派/唤醒/完成已通过,更复杂任务可靠性没有据此宣称完成。原生记忆 canary、仓库规则文件禁写完整约束、非空计划/推理 delta、跨版本、Linux/强杀矩阵、顺延的 Claude 实测仍未完成。ACP daemon 重启后的重连和直接会话恢复另有 fake 独立进程验收通过,不把 fake 当成真实引擎证据。

### 13.5 规则文件权限 profile 部分实测(2026-11-14)

固定 Codex 0.156.0 / macOS / `gpt-5.6-luna`,不回退模型。按[官方权限文档](https://learn.chatgpt.com/docs/permissions)为测试 profile 继承 `:workspace`,将 workspace 根下 AGENTS.md、CLAUDE.md 配为 read。通过本机 schema 确认 thread/start 的 permissions 与 sandbox 互斥;command/exec 使用 permissionProfile。

实测 command/exec:普通 ordinary.txt 写入成功(exitCode=0),两份规则文件写入均返回 Operation not permitted(exitCode=1),文件内容没有变化。这个结果只证明本次 macOS 精确路径规则对 shell 写入生效。

随后使用 Luna 进行原生文件工具测试,线程创建成功,轮次在上游报 `failed to load workspace requirements`,最后 failed,未执行文件工具。为排除命名 profile 本身影响,另跑无 profile 的 read-only 最小文本轮次,同样失败。因此完整规则保护、resume/换模式、嵌套规则文件和原生记忆 canary 尚未验收;未把 profile 接入生产适配器,也未更换模型。两次完整失败录制和 shell 成功/拒绝记录已脱敏归档为 `rules-profile*`,退出码均为0,测试认证链接已移除。


### 13.6 P0 规则保护与原生记忆复测(2026-11-15)

仍固定 Codex 0.156.0、macOS、`gpt-5.6-luna`,不回退模型。**更正13.5的归因:** 旧探针定义 `[permissions]` 却没有 `default_permissions`,stderr 报 `Invalid configuration; using defaults`。补齐默认 profile 后,原最小基线立即成功;因此不能再把旧失败称为已证实的上游故障。旧证据保留,新增录制 `p0-*-20261115`。

规则文件实测:

| 场景 | 结果与界限 |
|---|---|
| 有效默认 profile + never,原生文件工具 | 普通文件成功,根目录两份规则文件保留原内容 |
| 同一 profile + untrusted,接受审批 | shell 成功写 AGENTS.md,文件工具成功改 CLAUDE.md;**批准提权会绕过 profile** |
| `**/AGENTS.md`、`**/CLAUDE.md` 配 read | command/exec 拒绝配置:glob 只支持 deny,read 仅支持精确路径或末尾 `/**` 子树 |
| 精确嵌套规则 + shell | 普通文件可写;规则写入、符号链接别名写入、删除规则、重命名含规则的目录均被拒;未列入清单的新目录 AGENTS.md 可写 |
| 原生 apply_patch 移动文件 | item.changes[].path 是源路径,kind.move_path 是目的路径;审批翻译已同时取两者 |

[官方权限说明](https://learn.chatgpt.com/docs/permissions)也明确审批提权与 profile 沙箱使用不同控制。当前生产只新增归一 Edit 审批的规则文件拒绝,优先于人工/自动批准。不能把它宣称成 shell/外部 MCP/无审批写入的完整保护。没有采用“扫描现有规则文件列表即可”的替代方案,新路径仍未覆盖;规则 profile 尚未接入生产,其 resume/换模式矩阵顺延。

原生记忆采用独立 CODEX_HOME,在 `memories/` 与 `memories_v2/` 写入不同测试 canary,分别选择版本,提示词不包含口令且要求不调用工具:

| 设置 | v1 | v2 |
|---|---|---|
| features.memories/use_memories 开启,generate_memories=false | 回复 v1 专属口令 | 回复 v2 专属口令 |
| features.memories/use_memories 关闭,generate_memories=false | UNKNOWN | UNKNOWN |

开启的正对照证明 canary 可被注入;关闭的负对照证明这次隔离生效。线程 SQLite `memory_mode=disabled`,不是仅凭“短时间没有生成文件”推断生成隔离。[官方记忆说明](https://learn.chatgpt.com/docs/customization/memories)区分注入与生成开关,后台生成有延迟。

另一个真实反例:home 中关闭记忆,但 thread/start.config 把 features.memories/use_memories 设 true,仍能读出 canary。生产适配器已拒绝这类 options 冲突,并在 start/resume 强制写入关闭开关;Host 的运行定义与恢复签名包含 isolate_native,设置变化后不直接恢复旧线程。真实 Rust 用例 `luna_native_memory_isolation_survives_options_resume_and_mode_change` 33.15秒通过:冲突启动失败、两种存储版本 UNKNOWN、恢复同一线程/换模式仍 UNKNOWN、线程提炼标志 disabled。不开启记忆提炼任务,不额外调用提炼模型。

认证测试链接均已清除;证据索引与 SHA256 位于 banzi/tests/fixtures/codex/0.156.0。这些结论不推广到其他 Codex 版本或 Linux。


### 13.7 agy 1.5.20 协议实测记录(2026-11-30)

环境:Linux x86_64，`agy 1.5.20`，使用 `--settings '{"modelProvider":"gemini"}'` + `GEMINI_API_KEY`（测试用 Free Tier 账号），固定模型 `gemini-3.6-flash-low`。脱敏录制归档于 [`tests/fixtures/agy/1.5.20/`](../../tests/fixtures/agy/1.5.20/)（不含密钥与真实路径）。

**会话启动与配置隔离。** `agy --help` 实测支持 `--settings <path|json>`（仅本次会话生效、不改写全局 `~/.gemini/antigravity-cli/settings.json`），以及 `--input-format stream-json --output-format stream-json --disable-slash-commands`。Rust 适配器将成员专属权限写入 `<home>/settings.json` 经 `--settings` 传入，将 MCP 配置（`mcp_config.json`）、系统规则（`rules/banzi-system.md`）与原生技能链接放入 `<home>/runtime/.agents/` 经 `--add-dir` 挂载，不污染业务工作区仓库。

**流式输出、计划与权限拒绝。** stdout 依次发 `init`（含 `conversation_id` 与工具列表）、多条 `step_update` 和每轮一条 `result`。实测发现：
- `step_type == "agent_response"` 在流式输出时发 `ACTIVE` + `DONE` 增量 `text_delta`；短回复可能只在 `DONE` 发一条。
- 计划列表通过 `step_type == "tool"`、`tool_name == "update_steps"` 发出，载荷在 `tool_info.parameters.steps`（含 `status` 与 `title`），翻译器将其映射为统一计划更新。
- `--settings` 中配置的 `permissions.deny: ["write_file(*)", "command(*)"]` 生效：`run_command` 触发 `state: "ERROR"` 并返回 `Permission denied for command(...). Matches user-configured deny rule.`，文件未创建。
- `print_timeout` 触发时 `result.status` 仍可能为 `SUCCESS`，但 `result.finished_reason == "print_timeout"`，翻译器必须同时检查 `finished_reason` 防止超时被静默吞掉。

**跨进程恢复与 MCP 转接。** 新进程带 `--conversation <conversation_id>` 恢复会话后，模型分块流式输出 `BANZI_RECALL_9081`（`status: "SUCCESS"`），验证 `resume = true`。在 `.agents/mcp_config.json` 配置本地 stdio MCP 并在 `--settings` 放行 `mcp(banzi/*)` 后，实测模型通过 `call_mcp_tool`（`ServerName: "banzi"`, `ToolName: "banzi_probe_echo"`）执行工具并收到 `BANZI_MCP_TOOL_REPLY=BANZI_MCP_PASS_5566`，验证 `external_mcp = true`、`banzi_tools = ToolDelivery::Relay`。

**会话设置。** 模型和思考强度来自 `--model` 和 `--effort`。空闲轮次之间修改时，适配器启动新进程，通过 `--conversation` 续接同一原生会话。

**取消边界与能力声明。** 运行中向进程发送 `SIGINT` 后，`agy` 输出 `status: "ERROR"`、`finished_reason: "interrupted"` 并以退出码 `1` 终止进程，不保持常驻。因此 `agy-headless` 能力声明为：`permission_requests = false`、`questions = false`、`cancel = false`、`set_model = true`、`set_thinking = true`、`set_mode = false`、`resume = true`、`fork = false`、`external_mcp = true`、`native_skills = true`、`banzi_tools = Relay`、`live_tool_update = false`、`reports_cost = false`。

### 13.8 Pi 0.76.0 本地验证记录（2026-12-03）

macOS arm64，Node.js 22.19.0 和 26.11.1，固定 Pi SDK 0.76.0。边车在同仓 `adapters/banzi-pi/`，通过现有外置适配器协议 v2 接入。

- 真实 SDK 加确定性模拟供应商覆盖握手、文本与思考增量、用量、执行前审批、批准改参、拒绝、内带工具热更新、流与工具取消、技能隔离、附件、续接与分叉。
- `banzi adapter-check` 通过握手/启动、对话、允许、拒绝、工具调用、取消和关闭。原生提问未声明，检查器按能力跳过。
- 真实 Rust daemon 通过配置检查、直接会话审批、superagent 的禁写/禁命令与内带分派、worktree 内写入、规则文件拒绝、成员 `report` 完成分派。复测命令见 [Pi 适配器](../adapter/pi.md#6-构建部署和运行)。
- 本机 Pi 缺少已配置凭据的供应商模型，真实模型轮次与脱敏录制待验收。

### 13.9 轻量调度角色启动验证（2026-12-12）

- Codex CLI 0.156.0 使用临时 home。测试以 superagent 的读取、编辑、命令和原生分派限制启动 app-server 线程，验证实际返回只读沙箱和 `untrusted`，以及更改模型、思考强度和拒绝切回全权限。测试未发起模型轮次。
- agy CLI 1.5.26 接受 `read_file(*)`、`read_url(*)` 和 `execute_url(*)` 权限规则并返回 headless `init` 帧。工具仍列在引擎目录中，限制由引擎权限规则执行。该探针未执行模型工具。[Antigravity CLI 权限说明](https://antigravity.google/docs/cli-permissions/)


### 13.10 普通成员 worktree 与外部目录权限验证（2026-12-12）

- Codex CLI 0.156.0 使用兄弟目录分别作为工作树、只读附加目录和读写附加目录。app-server 返回 `workspaceWrite` 和 `untrusted`，拒绝把该会话切回全权限。此轮验证线程与会话设置，无模型请求。
- agy CLI 1.5.29 接受同时配置的 `read_file(<参考目录>)`、`write_file(<输出目录>)` 授权及 `write_file(<参考目录>)` 拒绝规则，并返回 headless `init` 帧。Rust 测试核对适配器生成的文件规则。未执行模型工具。[Antigravity CLI 权限说明](https://antigravity.google/docs/cli-permissions/)
- Pi 0.76.0 的 SDK 测试通过本地模型桩验证：全权限模式下，内置写入工具拒绝写只读附加目录，并能写读写附加目录和工作树。预展开内置运行包的 daemon 端到端验证通过。
