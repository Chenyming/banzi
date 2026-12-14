# banzi:方案设计与实现

> 版本:v0.5.0(2026-12-01 更新第 11.2 节)。上层文档:[方向讨论](banzi-01-方向讨论.md)、[需求设计](banzi-02-需求设计.md);事件规范见[会话事件模型](banzi-05-会话事件模型.md);排期见[开发计划](banzi-04-开发计划.md)
> 本文随实现调整;与上层文档冲突时以上层为准。需求编号(如 R-TASK-5)指向需求设计
> 项目组能力目录和委派请求为阶段 2a 设计。第 13 节保留已完成的历史实测。

协议 v16 起，需求内的编排入口为任务板。superagent 发布卡片和关系，派发角色只负责模型选人。原有的分派执行、委派信封和产物交接继续承担执行层职责。改板事务、运行中新增任务、收齐回送和失败处理见[任务编排设计](banzi-06-任务编排.md)。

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
 orch["编排<br/>任务、能力请求、分派、命令执行<br/>唤醒、限额、控制权、熔断"]
 host["agent 托管<br/>单成员单实例，按需拉起<br/>引擎适配器、运行目录"]
 ws["工作区与记忆<br/>worktree、提交与合并、检查点<br/>记忆和提议"]
 rec["记录<br/>消息流、事件、快照"]
 store[("SQLite")]
 notify["通知(ntfy)"]
 mcp["banzi 工具<br/>给 superagent:编排工具<br/>给成员:上报、能力请求、命令工具、项目组信息、记忆"]
 end

 subgraph external["技能中心(独立项目)"]
 center["技能中心服务"]
 end

 subgraph agents["agent 进程"]
 sa["superagent 会话<br/>每个任务一个"]
 members["成员进程（单实例）<br/>Claude Code / Codex / 以后的其他引擎"]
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
 orch -- "项目组目录查询与手动同步" --> center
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
| `orchestrator` | 任务 / 分派 / 请求状态机、请求转交驱动方、唤醒、限额、熔断、控制权 | 新 |
| `workspace` | 任务目录、worktree、自动提交、合并、租约、检查点、缓存清理 | 新 |
| `memory` | 记忆仓库、提议、注入内容生成 | 新 |
| `records` | NDJSON 消息流、事件表、`transcript.md` 生成、按需统计 | 新 |
| `tools` | 给 agent 的 banzi 工具(编排、上报、能力请求、命令工具、项目组信息、记忆):内带和转接两条投递路径共用一份实现;`banzi mcp` 转接程序 | 新 |
| `cli` | 所有子命令,经本机 socket 调 banzi 协议 | acp-mux `control.rs` |

## 2. 进程与会话模型

- **子 agent 会话关闭与重开。** 用户可通过 banzi 协议、CLI 或 Web 关闭会话或重开。关闭旧会话时终止运行中的轮次（绑定到该会话的分派须先结束）、推进 `sessions.generation`、将尚未消费的旧投递标记为 `fenced`，并归档旧会话供只读回看。重开会在原工作区创建空上下文的新会话，沿用原 worktree、分支、未提交改动、草稿、缓存和私有 home。
- **重开条件。** 按项目组与成员检查所有任务中的分派。只要该成员存在 `queued`、`running`、`waiting` 或 `blocked` 分派，Web 就将「新开会话」置灰。服务端在关闭旧会话或启动新会话前检查同一条件，并与分派调度协调，避免并发分派绕过检查。拒绝重开时保留当前会话、代次和分派状态。
- 进程级环境变量在成员进程启动时确定：`CLAUDE_CONFIG_DIR` / `CODEX_HOME` 指向 `homes/<成员>/`；注入 `BANZI_TEAM`、`BANZI_MEMBER`、`BANZI_PORT_BASE`（按成员分配的端口段起点，移除 `BANZI_INSTANCE`）；agent 定义的 `cache_env`（`{cache}` 替换为 `cache/<成员>/`）。
- 任务级信息（任务 ID、任务目录、分派说明）不走环境变量，写进首条 prompt，并可通过 `team_info` 工具随时读取。
- 同一成员同一时间只服务一个活动分派，新分派在该成员的队列中等待。每次分派（包括 `continue_of` 续接）分配独立的自增 ID，例如 `a_1`。续接复用该成员当前活跃会话，旧会话已被用户关闭时由分派启动新会话。
- superagent 每个任务一个常驻会话，上限受 `max_concurrent_tasks` 约束。
- banzi 工具默认由适配器内带送达,不启动额外进程;只有接收不了内带工具的引擎,会话才多一个 `banzi mcp` 转接进程(带该会话专属的凭据)。

### 2.1 引擎适配器

**边界:** 适配器是 banzi 与 agent 之间唯一的接口。编排、记录、客户端代码只看到统一的会话操作和 banzi 自研事件模型,不出现引擎特有的类型,也不引入 ACP 依赖。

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
| resume / fork | 进程结束后能接着工作 | 续接和恢复改为新建会话并附上次结果 |
| 外部 MCP | 能挂 agent 定义引用的 MCP | agent 定义引用 MCP 时报配置错误;技能由原生目录单独提供 |
| 原生技能 | 能从目录原生加载技能 | 会话仅可使用分派明确预读的正文 |
| banzi 工具的送达 | 内带 / 转接 / 不能 | 不能:只能用于直接对话,不能当 superagent 或成员 |
| 工具表中途更新 | 审查等角色工具变化时更新 | 空闲时重启实例 |
| 报告费用 | 轮次结束带费用 | 费用上限对这种引擎不生效 |

**实现方式:**
- **Claude Code（后续接入）:** 实测 headless 模式,Rust 直接解析 NDJSON,进程模型与现在一致。stdin / stdout 上除了普通的 stream-json 消息,还有 Agent SDK 使用的控制消息(`control_request` / `control_response`):`--permission-prompt-tool stdio` 让权限请求以 `can_use_tool` 控制请求发出,请求里带完整的工具输入;取消、换模型、换权限模式也是控制请求;banzi 工具登记为内带的 MCP 服务,帧走 `mcp_message`。这些名字在 claude 2.1.309 的可执行文件里核对过存在,但控制消息没有作为线上格式单独成文,将在 Claude 接入前实测;走不通时改为 Node 边车调 Agent SDK(R-ENG-8),对 banzi 说同一套适配器协议。hooks 通过成员运行目录的 settings 配置。
- **Codex:** app-server 是 Codex IDE 扩展和 SDK 使用的官方协议;用 `codex app-server generate-json-schema` 从固定版本生成类型并入库,升级版本时重新生成并跑契约测试。
- **fake:** 已实现本地 JSON v1 脚本，按会话内轮次顺序回放事件，经 responder 等待权限、提问和内带工具结果，支持取消、延时、挂起、故障。脚本相对配置目录解析，无脚本时回声。Host 和 daemon 主链路已有集成测试，格式与可运行样例见 [fake 文档](../api/06-fake.md)。恢复、分叉和原生技能的能力声明为 `false`。
- **通用 ACP 适配器:** 可加回功能;如需接入原生 ACP agent,在适配器内部做 ACP → banzi 自研事件翻译。
- **以后的引擎(R-ENG-11…13、15):** 接入前各自实测,在第 13 节加一列。
 - 三条原则:优先适配器直连,用不了的回退 MCP;每种引擎按实际情况定,没有的能力在能力声明里填否,不补做;差异由适配器覆盖,上游不变。
 - agy(Antigravity CLI,优先接入):先实测 `--input-format stream-json --output-format stream-json`,按实测结果定案取消、权限、工具投递和恢复能力,再选内置模块或外置适配器,直接输出 banzi 自研事件模型(不涉及 ACP)。
 - Pi：每个实例通过同一可执行文件的 `banzi pi` 子命令启动[内置 SDK 边车](../pi-adapter.md)，通过 SDK 的执行前钩子和内联扩展实现授权透传与内带工具，复用外置适配器协议 v4。
 - opencode:`opencode serve` 的 HTTP 接口和事件流;权限请求是服务端事件,用 HTTP 回应;支持 MCP 配置,banzi 工具内带不了时走转接。
 - 自研 agent:直接实现适配器协议,权限请求、提问、banzi 工具都在协议里,全部内带。
- **外置适配器与适配器协议(R-ENG-8):** 适配器有两种写法。内置适配器是 banzi 里的模块(Claude Code、Codex);外置适配器是一个独立程序,在 stdin / stdout 上说 banzi 适配器协议,banzi 里只有一个通用的 `external` 适配器负责启动和转发(`[engines.<名>] adapter = "external"`,`command`、`args`)。协议就是本节的会话操作、自研[会话事件模型](banzi-05-会话事件模型.md)和能力声明的 JSON 形式(JSON-RPC,一行一帧,一个进程一个会话),定义在 banzi 仓库的 `docs/adapter-protocol.md`(随自研事件模型同步更新;banzi 一侧和参考程序 `banzi fake-agent` 已实现)。自研 agent 直接实现它;其他引擎走内置还是写边车,接入时定。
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
# 一个定义 = 引擎(经适配器封装)+ 模型 + system prompt + 技能。不含任何项目相关的东西。
[agents.orchestrator]
engine = "claude"
description = "带头人:拆任务、选人、分派、汇总结果"
prompt_file = "prompts/superagent.md"
skills = ["orchestration"]
# 不用写 deny_tools:放在 superagent 位置上时,系统按位置禁改文件、禁执行命令

[agents.coder]
engine = "codex"
description = "写代码,跑检查和测试"
mode = "full-access"
thinking = "high" # 思考深度;取值由引擎决定,原样传给适配器
mcp = ["context7"]
skills = ["git-commit"] # 角色技能名称，手动同步后供引擎发现
# options = { … } # 其余引擎特有的配置,键值原样传给适配器

[agents.reviewer]
engine = "codex"
description = "审查 diff,找正确性和边界问题,不改代码"
mode = "read-only"
prompt_file = "prompts/reviewer.md"
skills = ["code-review"]

[agents.assistant]
engine = "claude"
model = "haiku"
description = "整理文档、笔记之类的轻量工作"

# 项目组没有自己指定时,superagent 位置用哪个 agent 定义
[superagent]
agent = "orchestrator"

[skills]
skit = "skit" # 查询和同步项目技能目录中缺少的技能
cache = "~/.cache/skit"

[auth]
claude_home = "~/.claude"
codex_home = "~/.codex"

[limits]
idle_timeout_minutes = 30 # 空闲实例回收
default_assignment_max_turns = 50
default_assignment_max_minutes = 120
default_task_max_wakeups = 30
default_task_max_assignments = 20
default_task_max_failed = 5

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
rules_file = "rules/zed.md" # 兼容外置文件；受管仓库模式优先读取 meta/rules.md

# ---- 唯一受管 Git 仓库（拉取到数据目录 teams/<项目组>/repo/）----
[repo]
url = "git@github.com:me/zed-editor.git"
branch = "main"                     # 业务代码默认基准分支
meta_branch = "banzi/meta"          # 全局数据分支（检出到 teams/<项目组>/meta/，含 rules.md、memory/、skills/）
setup_hook = "cargo fetch"
commands = { check = "./script/clippy", test = "cargo test --workspace", checkpoint = "git add -A && git commit -m 'banzi: 工作提交' && git rev-parse HEAD", build = "cargo build -p acp_mux", checkout = "git switch --detach" }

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

# ---- superagent:每个项目组有且只有一个（轻量任务拆解与调度者，无 PLAN.md 计划审批） ----
[superagent]
# agent = "orchestrator" # 不写用全局 [superagent] agent
max_concurrent_tasks = 3
max_workers = 4
extra_rules = "改动超过 3 个 crate 时拆成多个子任务"
skills = ["zed-team-conventions"] # 在 agent 定义的技能之外追加

# ---- 成员:引用一个 agent 定义,加上只属于本项目的绑定（单成员单实例，无 max_instances） ----
[[members]]
id = "server-dev"
agent = "coder"
description = "acp-mux 服务端的 Rust 开发" # 不写用 agent 定义的
add_dirs = { acp-spec = "read" }
tools = ["checkpoint"]

[[members]]
id = "server-build"
agent = "coder"
description = "在能力 worktree 中执行编译，定位构建错误并上报结果"
capabilities = ["build"] # 本成员具备的能力，供驱动方选择
tools = ["build"]
cache_env = { CARGO_TARGET_DIR = "{cache}/target" }

[[members]]
id = "server-checkout"
agent = "coder"
description = "在能力 worktree 中检出授权提交并上报实际版本"
capabilities = ["checkout"]
tools = ["checkout"]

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
skills = ["memory-curation"]
description = "整理记忆,只能写记忆提议"
role = "memory_curator"

# ---- 项目组能力目录(第 4.3 节)----
[[capabilities]]
id = "build" # request_delegate 的 kind = "build"
description = "请求构建能力 worktree 中的服务端源码。可引用已完成的检出请求。返回请求 ID，结果由 banzi 回送"
requesters = ["server-dev", "reviewer"]
input_schema = { type = "object", required = ["target"], additionalProperties = false, properties = { target = { enum = ["acp_mux"] }, checkout_request = { type = "string" } } }
history_match_fields = ["target"] # 代分派时比较构建目标，检出结果仍从当前请求取
result_schema = { type = "object", required = ["workdir", "exit_code", "log_path", "summary"], properties = { workdir = { type = "string" }, revision = { type = "string" }, dirty = { type = "boolean" }, exit_code = { type = "integer" }, log_path = { type = "string" }, summary = { type = "string" } } }
timeout_minutes = 20 # 从受理起算，包含排队
max_calls_per_task = 20

[[capabilities]]
id = "checkout" # request_delegate 的 kind = "checkout"
description = "请求在能力 worktree 检出授权的 Git 提交。返回请求 ID，成功后可交给编译请求引用"
requesters = ["server-dev"]
input_schema = { type = "object", required = ["revision"], additionalProperties = false, properties = { revision = { type = "string" } } }
result_schema = { type = "object", required = ["workdir", "revision"], properties = { workdir = { type = "string" }, revision = { type = "string" } } }
timeout_minutes = 10
max_calls_per_task = 20

# ---- 命令工具(第 4.3 节)----
[[tools]]
name = "build"
description = "编译当前 worktree 中的源码，返回退出码和日志"
command = "build"
input_schema = { type = "object", properties = {}, additionalProperties = false }
tail_lines = 200
max_calls_per_task = 20

[[tools]]
name = "checkout"
description = "在当前 worktree 检出执行分派指定的提交"
command = "checkout"
input_schema = { type = "object", required = ["revision"], additionalProperties = false, properties = { revision = { type = "string" } } }
args_template = "{revision}"
max_calls_per_task = 20

[[tools]]
name = "checkpoint"
description = "提交当前 worktree 的改动并返回完整 SHA"
command = "checkpoint"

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
driver = "superagent" # 流程固定,一开始就交给 superagent;不写则由我驱动
members = ["reviewer", "server-build"]
prompt = "审查 {版本} 相对上一个 tag 的改动，按需请求构建已配置的源码目录，列出风险"
```

### 3.3 规则

- **agent 定义和位置分开(R-TEAM-8、9):** 全局 `[agents.<名>]` 定义"一个 agent 是谁"(引擎、模型、思考深度、system prompt、技能、MCP、职责说明),不含项目相关的内容;项目组里 `[[members]]` 的每个条目是一个位置,引用一个定义,加上只属于本项目的绑定(外部目录和访问权限、命令工具、放行规则)。同一个定义可以被引用多次。成员条目可以写自己的职责说明、追加技能,其余不覆盖定义。
- **superagent 位置有且只有一个:** 项目组的 `[superagent] agent` 指定放哪个定义,不写用全局 `[superagent] agent`,两处都没有时配置无效。superagent 和成员用同一种定义;编排工具、禁改文件、禁执行命令、禁起子 agent 由系统按位置加上(第 4.1 节),不写在定义里,定义也不能叫 `superagent`。
- **分层覆盖:** 全局 → 项目组 → 任务模板 → 这一次任务的临时修改。
- **工作目录与权限。** 普通成员的 `cwd` 固定指向自己的 worktree。外部目录来自项目组 `roots`，成员用 `add_dirs` 逐项指定 `read` 或 `write`，权限受 `max_access` 限制。直接对话使用独立的 detached worktree。
- **校验。** `banzi config check` 在本机用 daemon 的配置加载器检查磁盘文件，无需连接服务。它与 `banzi teams check`、手动重载（`banzi reload` / `daemon/reload`）共用校验规则，包括引用不存在的路径、agent 定义、成员或工具，模式与路径冲突，路径不存在，工具引用的命令在对应路径中未登记，`read` 模式的成员配置了命令工具，以及 schema 无效。出错的项目组标红并说明原因，其他项目组仍可用。`teams check` 连上 daemon 后还会查询引擎自检结果。
- **能力目录校验。** `teams check` 校验能力 ID 唯一，并检查自定义工具名与内置保留字是否冲突，检查输入与结果 schema、请求方名单和成员声明的能力是否已登记。`history_match_fields` 中的字段须在输入 schema 中声明。成员声明能力表明它可以被分派该类工作，任务范围、工作目录及工具权限仍在分派时校验。需委派能力的请求方直接执行权限按第 4.7 节约束。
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
| 下一次分派、工具或授权请求 | 成员的外部目录与权限、命令工具、能力目录及其参数和调用额度、成员授权覆盖和全局 `policies` 在对应操作中读取。登记命令使用本次调用的定义，`setup_hook` 在需要初始化工作树时使用。执行中的命令继续使用启动时的参数。 |
| 工具表送达引擎 | daemon 在每次 banzi 工具调用前校验当前可用工具。引擎侧工具列表在启动或分派续接时刷新；支持 `live_tool_update` 的适配器可在刷新时更新列表，其余适配器在可安全重启时加载。reload 本身完成配置替换后，不会向所有活跃会话广播新工具表。[调用校验](../../src/tools/mod.rs) · [续接处理](../../src/orchestrator/assign_flow.rs) |
| 下一次调度、熔断判断或周期维护 | `limits`、成员实例与任务并发上限、`breakers`、空闲回收、`records.raw_retention_days` 和 `workspace.cache_disk_limit_gb` 按各自检查时机生效。调低任务限额或分派墙钟上限可能让正在运行的任务挂起或分派超时。传给引擎的 `max_turns` 则在会话启动时设置。[周期维护](../../src/orchestrator/recovery.rs) |
| 创建任务或会话 | 任务创建时记录模板生成的目标、驱动方、计划审批开关和代分派模板快照；后续分派仍按当前模板的成员范围校验。新会话按当前位置解析 Agent 或默认 superagent 定义，加载引擎命令及参数、模型、模式、思考深度、引擎选项、MCP、原生工具范围、实例环境、技能配置和原生记忆隔离配置。凭据来源路径在准备实例 home 时读取，已有凭据链接的处理取决于适配器。[任务创建](../../src/orchestrator/task_flow.rs) · [实例启动](../../src/host/mod.rs) |
| Prompt 与规则正文 | 新会话从生效配置中拼装 `prompt_file`、`rules_file` 和适用的 `extra_rules`。已有会话保留启动时的系统提示词，运行中成员可用 `team_info` 读取最近一次成功加载的项目规则。 |
| daemon 启动与恢复 | `gateway.listen` 和 `gateway.socket` 在 daemon 启动时绑定，变更监听地址须重启 daemon。旧配置 `recovery.auto_resume` 不再触发执行。[监听绑定](../../src/daemon.rs) · [启动恢复](../../src/orchestrator/recovery.rs) |

**专题方案的生效点。** v2 技能清单在手动 reload 后生效，私有技能副本由用户手动同步，随后启动的实例加载已同步版本。v2 记忆工具按最近一次手动加载的挂载清单校验每次调用，已卸载的 Block 从下一次调用起停止提供内容，已经进入会话的文本仍保留在上下文中；已有任务的外部路径处理见[已有任务的外部路径](../agent-data-exchange.md)。[技能同步设计](../skills-integration.md) · [记忆挂载设计](../memory-system.md)

## 4. 编排

### 4.1 superagent

**superagent 是一个位置,不是一种特殊的 agent。** 项目组的 superagent 位置上放一个普通的 agent 定义(R-TEAM-9),定义里和成员不同的只有 system prompt 等内容。其余差别由系统按位置加上,不靠提示词保证:

| 差别 | 怎么保证 |
|---|---|
| 只有它有编排工具 | 工具表按位置生成(第 4.2 节);成员的工具表里没有编排工具 |
| 不能改文件、执行命令、起子 agent | 启动会话时带"按位置禁用的动作",适配器映射成引擎自己的工具名(Claude Code:`Edit`、`Write`、`NotebookEdit`、`Bash`、`Task`);禁不掉的引擎,在权限请求那一层直接拒绝 |
| 被唤醒、计划审批 | 只对 superagent 位置的会话生效(第 4.5 节) |
| 工作目录 | 任务目录,不是任何源码路径 |

所以任何 agent 定义都可以放到 superagent 位置上,包括以后用别的引擎;前提是该引擎能接收 banzi 工具(第 2.1 节的能力声明)。

**首版(方案 A):** superagent 位置放 Claude Code 加编排专用的提示词。

**切换到定制版(方案 B)的条件:** 需要不断加长提示词才能让它遵守流程;唤醒消息和我的消息互相干扰;需要结构化的计划状态;需要在多个模型之间切换。定制版基于 Claude Agent SDK,作为一个 Node 程序以 banzi 的适配器协议接入(与 R-ENG-8 的边车方案是同一接口),不需要再实现 ACP。

**方案 A 的验证在阶段 2a 尽早进行**(开发计划第 2 节),这是整个方案最大的不确定点。

### 4.2 编排接口与 MCP 工具

**编排接口只有一套**,实现为编排模块的一组内部操作,再以三种方式暴露:

| 暴露方式 | 调用方 | 形式 |
|---|---|---|
| banzi 工具 | superagent | 下表,由引擎适配器送达(默认内带;接收不了的引擎经 `banzi mcp` 转接) |
| banzi 协议 `tasks/*` 方法 | App、`banzi tasks …` CLI | 第 11.2 节;参数与 MCP 工具相同 |
| 编辑器桥接参数 | 我 | `banzi acp --task <id> --member <成员>`:桥接程序内部调用 `tasks/assign`,不是第四条路径 |

每个驱动方操作带调用方(`me` / `superagent`),写进事件表。用户可直接指定执行成员，superagent 通过任务板拆解并发布。`merge` 由我调用时直接执行,superagent 调用的是 `propose_merge`,进入"需要我处理";`ask_me` 只给 superagent。superagent 会话在任务期间**始终常驻运行**：驱动方为 `me`(默认)时**关闭自动唤醒**（成员终态、受阻或我的手动操作均不自动唤醒它），仅在我直接向 superagent 发消息触发的轮次内允许其调用查询与编排工具按我指令执行（拒绝无用户触发的后台自主编排）；为 `collab` 时开启自动唤醒，我的每个编排操作也生成一条"系统"消息唤醒 superagent(与插话同样的合并投递规则)。驱动方的切换见第 4.8 节。处理能力请求时，驱动方仍调用 `assign`，在分派事件中记录实际分派者和请求 ID。

**给 superagent（轻量拆解与调度边界）：**

> **职责约束（v0.5.1）：** `superagent` 只根据用户输入、任务板委派信封与成员 `report_task` 结构化摘要进行任务拆解与分配；**不深入理解任务代码/业务细节、不对任务做仓库或代码调查、也不编写 `PLAN.md` 计划文档**。系统按位置禁用其文件读写与命令执行工具，仅暴露下表编排工具与只读记忆检索。

| 工具 | 作用 |
|---|---|
| `get_team`、`list_members` | 本项目组的路径、规则、名单(职责、已声明能力、工具、显式技能清单、当前占用) |
| `edit_board(action,revision,cards?)` | `save` 保存完整草稿，`publish` 发布。可用 `after`、`inputs`、`review_of` 和 `continue_of` 引用卡片。指定成员和暂停点归用户控制。 |
| `status`、`get_result` | 分派、命令工具请求和能力请求的状态与结果。`status` 提供本任务的手动分派摘要，`get_result` 可按请求或分派 ID 查阅详情 |
| `send_message(分派, 内容, idempotency_key?)` | 补充说明或回答成员的问题。重试返回原投递 ID，规则见第 4.5 节。 |
| `ask_me(问题, 上下文)` | 把问题升级给我(R-AUTH-3);返回我的回答,异步唤醒 |
| `cancel(分派)` | 取消 |
| `cancel_tool(请求)` | 取消命令工具请求或能力请求 |
| `request_access(成员, 路径, 理由)` | 首版只返回"需要我在配置中登记并热加载",并把申请记入事件和"需要我处理" |
| `propose_merge(members?)` | 默认提出合并任务中所有待合并成员分支，可用成员列表指定分支与顺序，由我确认 |
| `finish_task(总结)`、`fail_task(原因)` | 结束任务(R-TASK-6)。有未终态的分派或能力请求时返回错误 |
| `memory_search`、`memory_read` | 第 7 节 |

**给成员:**

| 工具 | 作用 |
|---|---|
| `report_task(status, summary, result?, request_id?, artifacts?)` | 成员结构化上报。`progress`、`blocked` 保持信封开放，`done`、`failed` 分别使其完成或失败。绑定信封的执行分派必须传入其 `request_id`。分派、代次、结果与产物的校验见第 4.3 节。 |
| `request_delegate(summary, brief, done_criteria, result_format?, refs?, target_hint?, kind?, args?)` | 在任务板创建委派信封，返回系统分配的 `request_id`。能力请求通过 `kind` 选择目录条目，通过 `args` 传递并校验该能力的结构化参数。 |
| 该成员获准的命令工具 | 在执行成员的工作目录运行，第 4.3 节 |
| `team_info` | 项目组规则、当前分派可请求的委派能力、任务 ID、任务目录、分派说明，可在上下文压缩后重新读取 |
| `memory_search`、`memory_read`、`memory_propose` | 第 7 节 |
| `diff(分派)` | 只给审查类成员 |

**投递与调用方身份:** 工具的实现只有一份,按会话列出可用工具;送到 agent 手里有两条路,由适配器的能力决定(第 2.1 节)。

- **内带(默认):** 适配器把工具表登记给引擎,agent 的调用从适配器的通道上来。调用方就是这条通道所属的会话,不需要凭据,也没有额外进程。
- **转接(退路):** 引擎只接受外部 MCP 服务时,由引擎启动 `banzi mcp` 转接程序,启动参数中带该会话的凭据,转接程序据此连接 daemon。凭据对 agent 进程可见(它负责启动转接程序),这不是防护边界,只用于区分会话。
- **内置工具保留字校验:** 所有内置编排工具名（`report_task`、`request_delegate`、`team_info`、`memory_search`、`memory_read`、`memory_propose`、`diff` 及 superagent 编排工具名）均为配置保留字；配置加载与校验时禁止项目组自定义命令工具重名覆盖，防止内带扁平工具表或外部工具命名冲突。

权限请求和提问不是工具,不走这里(R-ENG-9)。

### 4.3 项目组能力与命令工具

**配置决定成员具备哪些能力、能发起哪些请求。手动模式由用户指定或发布，自动模式由派发会话选人。** 我可以为当前任务开启「按历史代分派」，授权 banzi 沿用符合条件的历史分派。能力目录为 `request_delegate` 提供授权与参数约束。成员的 `capabilities` 声明它能承接的工作。

#### 能力请求

能力条目登记请求描述、可请求的成员、输入和结果格式、超时和次数上限。执行成员结合分派说明与自身配置工作。工作目录由系统分配，命令工具和缓存由成员绑定决定，职责和技能由 agent 定义提供。一般编译在成员工作树中运行。指定 checkout_request 时复核检出结果并租用该检出目录。

源码检出可以由同一个成员在其获准的构建流程里准备，也可以登记为独立的 `checkout` 能力。下图以固定源码目录为例。调用方可以在编译请求中引用已完成的检出结果，驱动方分别决定两次请求的承接成员。

```mermaid
sequenceDiagram
 participant A as server-dev（请求方）
 participant S as banzi
 participant D as 我（手动指定成员）
 participant C as server-checkout（检出成员）
 participant B as server-build（执行方）

 opt 需要检出指定版本
 A->>S: request_delegate(…, kind="checkout", args={revision})
 S-->>A: 检出请求 ID、等待分派
 S-->>D: 有待分派的检出请求
 D->>S: assign(server-checkout, request_id=检出请求 ID)
 S->>C: 分派检出，使用成员配置的目录
 C->>S: report_task(done, …, request_id=检出请求 ID)
 S-->>A: 检出请求完成，回送目录和实际版本
 end
 A->>S: request_delegate(…, kind="build", args={target, checkout_request})
 S-->>A: 请求 ID、已受理
 Note over A: 可继续当前轮次<br/>等待结果时结束本轮
 alt 已开启且有唯一合格的历史选择
 Note over S: 沿用历史成员，记录分派依据
 else 由驱动方分派
 S-->>D: 有待分派的编译请求
 D->>S: assign(server-build, request_id=编译请求 ID)
 end
 S->>B: 启动分派，使用成员配置的源码目录
 B->>S: build()
 S-->>B: 命令结果（退出码、日志）
 B->>S: report_task(done, …, request_id=编译请求 ID, result=构建结果)
 S-->>A: 回送请求 ID、实际源码信息、退出码、摘要、日志
```

- **统一委派接口。** 第 78 项定义两个新的成员工具 `request_delegate` 和 `report_task`。没有存量迁移，发布时 daemon、客户端和工具目录同步切换，更新 `docs/api/` 并提升 banzi 协议版本。普通协助请求填写 `summary`、`brief`、`done_criteria`，可附 `result_format`、`refs` 和角色建议 `target_hint`。banzi 根据调用会话填写请求方成员与分派。
- **受理与授权。** 带 `kind` 时按能力目录检查调用方 `requesters`、成员配置授权、限额，并用 `input_schema` 校验 `args`（省略按空对象校验）；未登记的 `kind`、未授权的请求、未指定 `kind` 却附带 `args` 均拒绝。一般协助只进入任务板，由驱动方决定分派；受控能力的执行始终校验执行成员资格。信封执行分派不能再调用 `request_delegate`（R-LIM-6）。`refs` 必须解析为本任务可读且真实存在的共享路径；引用检出结果还须校验同任务、已成功及引用权限。通过后原子创建信封、记录事件并返回唯一的 `request_id`。
- **编排与分派。** `superagent` 通过 `edit_board` 编排验收标准和前置关系。用户可指定成员，包括直接调用 `tasks/assign` 并带 `request_id`。手动驱动下新增协助等待用户指定或发布，开启代分派且唯一匹配时可以直接采用。自动驱动或明确发布后，未指定成员且无有效历史选择的卡片由派发会话批量选人。选中成员暂忙时排队等待。
- **上报与关闭。** 编排器从调用通道取得会话、活动分派和调用所属代次，核对 `sessions.generation`。信封分派必须上报绑定且尚未终结的 `request_id`，普通分派省略此字段。逐项校验 `artifacts`（第 5.2 节）；能力成功交付（`done`）还须按已配置的 `result_schema` 校验 `result`。拒绝时记录原因，保留原状态。通过后，`progress` 记录进展，`blocked` 通知驱动方处理，两者均保持信封为 `dispatched`。`done` / `failed` 分别在同一事务中记录上报、将信封置为 `completed` / `failed` 并登记回送原请求方的意图。超时、取消、中断按第 4.4 节独立终结。

工具发现与调用可使用 MCP 的 `tools/list`、`tools/call` 和 schema，工具投递沿用第 4.2 节的适配器内带及 MCP 转接。 [MCP Tools 规范](https://modelcontextprotocol.io/specification/2025-11-25/server/tools)

#### 按历史代分派

- 任务字段 `assignment_replay` 默认关闭。我可在任务运行中通过 App 开关或 `tasks assignment-replay <任务> on|off` 修改。它对 `me`、`collab` 和 `superagent` 同样生效，切换驱动方时沿用同一个值。
- 开启后，banzi 检查新请求和仍在等待分派的请求。能力请求参考同一项目组内由我或 superagent 明确分派并完成的记录，以及创建任务时所选的已审阅模板。普通卡片的历史匹配规则见任务编排设计。自动代分派记录保留出处，供审计查询。
- 匹配能力、请求成员和规范化请求参数。能力可通过 `history_match_fields` 声明决定同类请求的参数，例如编译的 `target`。未声明时比较全部请求参数。代分派使用当前请求的参数、源码和前置结果，历史记录提供执行成员。历史匹配必须指向唯一成员，且该成员仍满足当前任务的能力、路径和权限约束。无匹配、有冲突或校验未通过时，交回当前驱动方。
- 创建分派时统一检查任务状态、任务板暂停点、限额和权限。banzi 在绑定请求的同一事务内检查开关和待分派状态，避免与手动分派重复创建。关闭后，未绑定的请求由当前驱动方处理。已经绑定的分派按正常生命周期处理。
- 代分派在事件中标记为 `system`，记录引用的历史分派事件，或模板版本和步骤。任务状态和时间线显示当前开关及分派依据。历史代分派仅处理待分派请求，执行失败后仍按原流程交给驱动方处理。

#### 命令工具

命令工具由有执行权限的成员发起。banzi 在该成员的工作目录和实例环境（包括 `cache_env`）中执行登记命令。能力目录要求委派的构建，由执行分派的成员发起命令。

- **参数:** 按 `input_schema` 校验,不合法直接返回错误;通过后按 `args_template` 拼接到命令末尾,拼接时做 shell 转义。
- **结果:** 退出码、最后 `tail_lines` 行输出、完整日志路径(在任务 `records/tools/` 下,调用方可读)。
- **并发:** 同一实例同一时间只执行一个命令工具;Cargo、Gradle 对缓存目录自己有锁。
- **限额与熔断:** `max_calls_per_task`;可选 `timeout_minutes`;时间窗内多次失败后熔断(第 10 节)。
- **独占资源。** 测试手机、部署环境等因单成员单实例模型天然由专用成员串行使用。

### 4.4 状态机

**任务:**

```mermaid
stateDiagram-v2
 state "新建" as New
 state "规划中" as Planning
 state "待批准计划" as AwaitPlan
 state "执行中" as Running
 state "等待我" as WaitMe
 state "已完成" as Done
 state "失败" as Failed
 state "已取消" as Cancelled

 [*] --> New
 New --> Running: superagent 常驻就绪（已移除 Planning / AwaitPlan 计划审批阶段；driver=me 时不自动推进）
 Running --> WaitMe: 限额超出、ask_me、合并待确认、中断
 WaitMe --> Running: 我处理后继续
 Running --> Done: finish(我或 superagent)
 Running --> Failed: fail(我或 superagent)
 Running --> Cancelled: 我取消
 WaitMe --> Cancelled: 我取消
 Done --> [*]
 Failed --> [*]
 Cancelled --> [*]
```

`WaitingForMe` 可同时对应多个待决事项。任务级 `ask_me` 或合并确认与暂停状态在同一事务登记。暂停期间允许已运行成员收尾和用户介入，阻止自动分派、启动和唤醒。逐项回答或处理合并后重新查询未决项，不能清除重启确认、superagent 退出、限额或人工暂停。仅在 `recovery_available` 为真时提供显式恢复，并重新核对限额。普通成员的问题只影响对应分派。

**分派:**

```mermaid
stateDiagram-v2
 state "排队" as Queued
 state "运行中" as Running
 state "等待工具结果、能力结果或写入权" as Waiting
 state "受阻" as Blocked
 state "已完成" as Done
 state "失败" as Failed
 state "已取消" as Cancelled
 state "已中断" as Interrupted

 [*] --> Queued
 Queued --> Running: 前置完成、输入有效且目标成员空闲就绪
 Running --> Waiting: 提交请求后结束本轮,或等待写入权
 Waiting --> Running: 被唤醒且取得运行名额
 Waiting --> Cancelled: superagent 或我取消
 Waiting --> Interrupted: daemon 或进程退出
 Running --> Blocked: report_task blocked 或提问
 Blocked --> Running: 得到回答
 Running --> Done: report_task done（普通分派按工作区规则自动提交）
 Running --> Failed: report_task failed;轮次或墙钟超限
 Running --> Cancelled: superagent 或我取消
 Running --> Interrupted: daemon 或进程退出
 Interrupted --> Queued: 用户确认恢复当前卡片
 Done --> [*]
 Failed --> [*]
 Cancelled --> [*]
 Interrupted --> [*]
```

**工具请求:** 排队 → 执行中 → 已完成 / 失败 / 超时 / 已取消。`tasks/cancel_tool {request}`(CLI `tasks cancel-tool`,superagent 工具 `cancel_tool`)只取消指定请求,运行中会回收其进程组,不影响其他请求;状态和终态事件同事务条件更新。失败在配置窗口内达到熔断阈值后通知 superagent 一次,等待我重置。

**分派排队原因与任务内 DAG（`assign.after`）。** 当分派处于 `Queued` 时，显式记录 `wait_reason` 以区分卡点：`waiting_deps`（等待 `assign.after` 中声明的前置分派全部进入 `Done`；若任一前置分派进入 `Failed`/`Cancelled`/`Interrupted`，后继分派不自动启动并通知驱动方决策）、`waiting_slot`（等待全局/任务/成员并发槽位）、`waiting_setup`（等待 worktree `setup_hook` 完成）或 `breaker_open`（目标成员熔断器打开）。

**委派信封 / 能力请求。** 受理（生成任务板信封 `pending`） → 已分派（`assigned`，绑定执行分派并跟踪其排队与运行） → 终态（`done`、`failed`、`timed_out`、`cancelled` 或 `interrupted`）。待编排信封通过任务板选人、用户指定或已开启的历史代分派绑定。创建执行分派和绑定信封同事务更新，每个信封只绑定一个执行分派；并发认领已有绑定时返回冲突与已有分派 ID，同幂等键重试按第 4.5 节处理。保留请求方分派、执行方分派、分派者、统一载荷输入、关联共享区产物和结果，终态与事件同事务更新。复用 `cancel_tool` 取消指定信封及其关联的执行分派和命令。取消请求方分派或任务时也取消其未终态信封。执行分派被单独取消且请求方仍在等待时暂停任务板，用户重新发布后回送取消结果。迟到或 `generation` 过期的上报无法覆盖终态。任务结束前，所有分派和信封须进入终态。

- daemon 异常退出后,运行中的分派和工具请求标记"已中断",任务转"等待我",按第 9 节恢复。非幂等操作(发送、合并)不自动重试。
- 续接(`continue_of`)只允许指向本任务中同一成员的、已完成、失败或取消的分派（允许已合并的来源）。生成新记录并保留原分派状态；若该成员会话仍活跃则直接复用，若已被空闲回收则重新启动并尝试引擎 resume；若用户已手动关闭旧会话，则以全新干净会话启动（保留 worktree 与分支，不加载旧对话历史）。

### 4.5 唤醒

- 需要驱动方处理的能力请求由 banzi 发送通知。任务由我驱动时出现在「需要我处理」，由 superagent 驱动时唤醒它并提供请求 ID、请求参数和来源分派。分派、取消或超时后更新相应的待处理项。代分派成功后，可通过任务状态查看所选成员与依据。
- 普通分派进入终态、受阻或提问时唤醒 superagent。命令工具请求结束时唤醒命令调用方。能力执行分派的终态由关联请求处理，结果送达原调用会话。执行成员的受阻或提问继续走第 4.7 节。`ask_me` 的回答在所有适用限制解除后按驱动模式投递。
- 驱动方为 `me` 时没有 superagent 可唤醒:成员的终态、受阻和提问改为待处理项和通知,由我处理。
- **6 态投递账本（Delivery Ledger）与代次围栏（`sessions.generation`）：** 所有向 agent 投递的唤醒与系统消息（`session_prompts`）均纳入显式 6 态持久化账本管理，驱动 UI 展示与崩溃恢复：
  1. `pending`：登记稳定的 `delivery_id`，等待会话就绪或驱动方允许唤醒。
  2. `queued`：已具备投递条件，等待目标会话空闲。轮次之间可合并消息，保留每条原始投递的 ID。
  3. `in_flight`：发送前在同一个 SQLite 事务中持久化发送意图、目标会话、当前 `generation`、本次 `turn_id` 及状态事件。合并发送的各条投递绑定同一轮次。事务提交后才调用引擎，保留账本行以供恢复。
  4. `acknowledged`：收到匹配会话、代次和轮次的正常结束事件，确认该次投递。分派完成仍须收到通过校验的 `report_task(done)`。
  5. `uncertain`：发送意图已提交，断连或崩溃后缺少可确认结果的证据。恢复时保留原 ID、代次与轮次，禁止自动重发。用户核查后记录依据：确认已送达则标为 `acknowledged`；确认未送达则以 `fenced` 关闭旧记录，需要再发时由用户显式创建关联旧 ID 的新投递。无法判定时维持 `uncertain`。
  6. `fenced`：会话换代、取消分派或信封关闭使尚未发出的旧投递失效；过时代次的发送和迟到回执被拒绝。换代时已发起但结果未知的投递进入或保持 `uncertain`，保留人工核查入口。
- **调用幂等。** `request_id` 标识系统生成的委派信封。`assign`、`send_message` 的可选 `idempotency_key` 由调用方生成，按任务与操作名隔离。幂等记录、规范化后的业务参数（含目标）和创建结果在同一事务提交；并发或重启后，按原始请求在卡片解析前校验幂等键，重排后同键同参仍返回首次分派或投递 ID，同键异参返回冲突。省略键时按新调用处理，仍须满足信封唯一绑定规则。
- 每个任务的唤醒次数有上限(`default_task_max_wakeups`),达到后任务转"等待我"。

### 4.6 限额

| 层级 | 限制 | 超出时 |
|---|---|---|
| 项目组 | `max_concurrent_tasks` | 新任务排队 |
| 任务 | `max_workers`;分派总数、失败分派数、唤醒次数、费用上限 | 分派排队;其余转"等待我" |
| 分派 | 轮次上限、墙钟上限(全局默认,`assign` 可指定更小值) | 分派失败,通知驱动方 |
| 成员 | 单成员单实例（固定 1，不可同时启动多次） | 排队（`waiting_slot`） |
| 请求 | 命令工具和能力各自的 `max_calls_per_task`、`timeout_minutes`。能力超时包含等待驱动方分派和执行排队 | 返回错误或超时 |
| 深度 | 普通成员可请求协助或获准的能力。信封执行分派禁止继续请求委派，成员会话均无编排工具 | 工具不提供，服务端拒绝调用 |

请求方结束本轮后，若仅等待能力结果，则释放该任务的 `max_workers` 名额，保留会话和分派。驱动方完成分派后，系统可用该名额启动执行方。结果先入队，请求方重新取得名额后再继续。同一成员保持互斥。容量不足时由请求超时结束等待。

费用只能在 agent 通过 `usage_updated` 报告时统计;超出上限时暂停而不是失败。轮次和墙钟上限是费用统计不可用时的兜底。

### 4.7 授权与问题的路由

| 来源 | 类型 | 处理 |
|---|---|---|
| 成员 | 权限请求(执行命令、改文件) | 按工作区的默认策略(`[policies.*]`)→ 成员的 `auto_approve`、`auto_approve_commands` 覆盖 → 推送给我(App、ntfy)。superagent 不能批准 |
| 成员 | 问题(elicitation 或 `report_task blocked`) | 唤醒 superagent 回答;它可用 `ask_me` 升级给我。我随时可在成员会话里直接回答,先回答的生效 |
| 成员 | 能力请求 | banzi 校验权限。具备代分派条件时按历史选择，其余交给当前驱动方 |
| 成员 | 命令工具调用 | 校验当前分派的执行权限，在执行成员的工作目录运行 |
| superagent | 编排工具调用 | 系统直接放行,由限额和状态机约束 |
| superagent | `ask_me`、提交计划、提出合并、`request_access` | 进入"需要我处理" |

默认策略中的类别由引擎适配器映射到各引擎的权限请求:`registered_commands` 指路径 `commands` 中登记的命令(权限请求都带完整命令:Claude Code 的 `can_use_tool` 控制请求,Codex 的审批请求;适配器把引擎的工具名和输入归一成统一的动作,策略不认识引擎的工具名);`network_write` 和 `delete_outside_workdir` 靠命令前缀和路径匹配,只防误操作。

Codex、agy 和 Pi 的普通执行成员默认启用全权限原生工具。提示词说明任务目录和能力委派约定。只读的能力请求方额外禁用原生命令执行，superagent 和记忆管理员按角色禁写、禁执行。显式收紧权限的成员可按上表处理引擎提交的审批。

### 4.8 控制权与介入

- 每个成员会话都是普通会话,所有客户端都能实时查看、审批和发消息。
- **手动分派轨迹。** 我通过 CLI、App 或编辑器分派成员时，banzi 以 `me` 记录实际操作和所选成员。协作时，superagent 收到带分派 ID 和请求 ID 的摘要。它可以通过 `status` 或 `get_result` 查看分派说明、相关请求和已有结果，用来判断后续同类请求。
- **按历史代分派开关。** 任务页提供开关，CLI 对应 `tasks assignment-replay <任务> on|off`。设置写入任务并记入事件，无需重启会话。匹配及生效规则见第 4.3 节。
- **插话:** 我给成员发的消息照常送达,系统同时唤醒 superagent 告知。
- **会话级接管:** 会话标记"用户接管",期间 superagent 对它的 `send_message`、`cancel` 返回错误;交还后唤醒 superagent,它可以读取接管期间的记录。
- **驱动方切换(R-TASK-14):** 我和 superagent 是同一级的编排者,驱动方是任务上一个可变的字段,默认是我(`me`)，superagent 会话始终常驻运行。
 - `tasks hand-over [--driver collab|superagent]` 开启自动编排。把 `me` 期间尚未告知它的事件摘要(新建、完成、取消了哪些分派,合并了什么)作为一条"系统"消息发给常驻会话(若因异常退出尚未运行则先拉起)，并恢复系统自动唤醒。
 - `tasks take-over` 切回由我驱动(`me`):superagent 保持常驻运行，仅**关闭系统自动唤醒**(成员事件与我的手动操作不再自动叫醒它);我随时可直接发消息口头指挥它查询状态或执行编排，权限校验仅放行只读查询与由我主动对话触发的轮次内编排调用。
 - 驱动方切换时，未分派的能力请求保留原 ID 并通知新驱动方。已创建的执行分派按任务原有规则继续。
 - 我交接给 superagent 时，从事件表生成手动分派摘要。新会话在首条消息收到，已有会话通过系统消息收到。摘要包含移交范围内按时间排序的请求、执行成员和结果状态，更早的记录可通过 `status` 和 `get_result` 查询。
 - 用模板创建的任务按模板的 `driver`;流程固定的模板写 `superagent`,一开始就交给它。
- **来源标注:** 会话流事件信封的 `source` 字段标注发送方(我、superagent、系统、agent);`acp_bridge` 投影时放进 `_meta`。

### 4.9 从任务生成模板

`tasks save-template <任务> --id <模板名>`:
1. 从事件表取出该任务的分派序列，包括分派者、关联的能力请求、执行成员、分派说明、完成标准、续接关系、工具和合并顺序。
2. 把说明中与任务相关的具体值(分支名、版本号、文件名)替换为 `{参数}` 占位,能识别的只有明显的模式(版本号、路径),其余由我手改。
3. 生成模板草案写到 `~/.config/banzi/teams/<项目组>.templates.d/<模板名>.toml`，包含 `agents`、`prompt` 和 `reference_flow`。每步记录历史上谁分派、涉及什么能力、选了哪个成员、说明模板及前序依赖。保留能力名和相对顺序，用于同类任务参考。
4. 我编辑后,热加载即可使用。

`reference_flow` 提供给 superagent 的首条 prompt 作参考。我驱动时 CLI 把它打印出来作为提示。对于可代分派的步骤，模板草案另保留原请求成员和参数，任务创建时填充模板参数。开启代分派后，banzi 可用符合第 4.3 节条件、参数可解析的步骤匹配已到达的请求。参考流程的步骤顺序用于理解历史。

## 5. 工作区

### 5.1 目录结构

```
<数据目录>/
├─ state.sqlite 任务、分派、工具请求、会话、设备、事件、会话快照
├─ memory/ 全局记忆(Git 仓库)
├─ sessions/<会话>/ 不属于任何任务的会话记录
├─ logs/
│ ├─ banzi.log
│ └─ agents/<成员>.log agent 进程的标准错误输出,按大小轮转
└─ teams/<项目组>/
 ├─ repo/ 项目组唯一受管 Git 仓库（业务代码主干克隆）
 ├─ meta/ 同仓库 `banzi/meta` 分支独立 worktree（rules.md、memory/、skills/，对 agent 不可直接挂载）
 ├─ homes/<成员>/ 成员私有运行目录:设置、凭据链接、已同步的私有技能副本
 ├─ cache/<成员>/ 构建缓存,跨任务复用
 └─ tasks/<任务>/
 ├─ artifacts/ 任务共享交付目录
 ├─ worktrees/<成员>/ 基于 repo/ 拉出的业务分支 banzi/<项目组>/<任务>/<成员>
 ├─ worktrees/<请求>/ 能力分派可用的临时目录
 ├─ scratch/<成员>/ 草稿
 └─ records/
 ├─ sessions/<会话>.ndjson.zst 原始引擎消息(适配器原生格式)
 ├─ tools/<请求>.log 命令工具完整输出
 ├─ transcript.md 任务结束时生成
 └─ manifest.json
```

**对应到适配器参数。** `cwd` 是系统分配的 worktree。 `SessionSpec.add_dirs` 包含该成员选中的外部目录、任务上下文的辅助目录以及审查指定的只读 worktree。每条附加目录携带 `writable`，具体限制由适配器实现。

### 5.2 任务共享文件

| 内容 | 放在哪 | 别人怎么知道 |
|---|---|---|
| 本次任务的产出 | `artifacts/` | `report_task.artifacts` 填任务交付目录内的相对路径，下游通过 `assign.inputs` 引用 |
| 跨成员上下文与约定 | `assign.brief` / `assign.inputs` / 任务板信封 | 已移除 `PLAN.md`；驱动方在 `brief` 中说明目标，大段资料经上游 `artifacts/` + `assign.inputs` 按引用传递 |
| 跨任务的知识 | 项目组记忆 | `memory_propose` → 审阅 |
| 代码改动 | 自己的 worktree 分支 | `diff(分派)` 或 Git |

产物和上游输入的路径规则见[数据交换设计第 3.2、3.3 节](../agent-data-exchange.md)。创建分派时核对来源和依赖，启动前核对已上报的交付清单及磁盘路径。

### 5.3 worktree 模式:创建、提交、合并

**创建:**

```
git -C <数据目录>/teams/<项目组>/repo worktree add \
 <数据目录>/teams/<项目组>/tasks/<任务>/worktrees/<成员> \
 -b banzi/<项目组>/<任务>/<成员> <基准分支>
```

- 所有 `worktree` 统一从受管仓库 `<数据目录>/teams/<项目组>/repo/` 拉出；任务创建时记录受管仓库业务主干的基准提交（`repo.branch` 对应提交）。外部 `roots.<名称>` 仅作为附加目录（`add_dirs`），不再承载 `worktree`。
- 同仓库通过**双轨分支**隔离：业务分支及任务 `worktree` 仅含业务代码；全局数据分支 `banzi/meta` 检出在 `teams/<项目组>/meta/`。当 `banzi/meta` 更新后，**不对已有业务分支做 `git merge`**，而是由运行时通道按原机制分别生效：`memory/` 由 `memory_search` / `memory_read` 实时读取；`skills/` 通过手动 `banzi skills sync` 空闲热更新到 `homes/<成员>/synced-skills/current/`；`rules.md` 经 `banzi reload` 刷新系统提示词、`team_info` 与受排除的兜底副本。
- 普通分派的 `cwd` 是系统按任务和成员生成的私有 worktree 根目录（`worktrees/<成员>/`）。成员的引擎配置位于 `homes/<成员>/`，草稿位于任务的 `scratch/<成员>/`。仓库用 submodule 时自动 `git submodule update --init`，主仓库的 hooks 在 worktree 中同样生效。
- 同一任务里同一实例的后续分派(`continue_of`)复用 worktree 和分支。
- daemon 启动和显式重载时准备本地仓库。首次克隆时复用远端资料分支，缺少时在本地创建有独立根提交的资料分支。之后由用户在对应工作树显式拉取和推送。
- 旧成员配置的目录映射按[配置手册](../configuration.md)读取，历史工作树和任务记录保留。

**能力执行的 worktree。** 普通能力执行复用同一任务内该成员的工作树。指定提交的检出与引用该检出结果的构建使用独立的检出工作区。指定版本检出由获准承担源码准备的成员完成，结果须核对实际提交。能力独用的临时 worktree 不参与普通分派的自动提交、续接和合并。若交给其他成员继续使用，须在任务中登记该工作区和访问权限，共用同一工作区租约，并保留至依赖请求结束且进程退出。

**自动提交(R-WS-3):** 普通 worktree 分派进入"已完成"或"失败"时,系统在该 worktree 执行 `git add -A && git commit`,提交信息为 `banzi(<任务>/<分派>): <report_task 中的 summary>`,无改动时跳过。成员自己中途提交也可以,系统不要求。提交正文带 `Member`、`Card`、`Card-Version` 和 `Status`。提交前记录分派、会话代次、卡片版本、预期分支、父提交、完整消息和报告。失败保留报告和现场，标为中断。用户可手动整理后确认或重新执行。格式示例见 [R16](../reviews/2026-12-14-orchestration-recheck.md)。

**合并(R-WS-5):**
1. superagent 用 `propose_merge` 指定 `members` 顺序，用户确认。用户直接执行 `tasks merge <任务> [成员…]` 时跳至第 3 步。省略成员时按各分支最后一次执行的顺序合并，重复成员只处理一次。成员仍有活动分派时拒绝，失败成果允许合并。通过检查后记录该成员分支的源提交。读取或合并时核对当前分支头与基准分支历史，若有新增提交可再次合并。已包含但没有通过检查的提交仍须检查。
2. 我确认(App,或 `banzi attention answer`)。
3. 系统在项目组的 `repo/` 中执行，要求工作区干净(否则停下通知我)，按顺序 `git merge --no-ff <源提交>`，标题为 `merge(<任务>/<成员>): 合并成员开发成果`，正文带 `Member` 和 `Source-Commit`;每次合并后运行 `[repo].commands.check`。这个检查属于已获授权的合并事务。成员请求提交级验证时使用第 4.3 节的能力链路。冲突或 check 失败时停在当前步骤,记录事件,通知我,不回滚已合并的部分。
4. 合并及任务结束均保留成员工作树。用户可在任务终态后合并或执行 `tasks cleanup-worktrees <任务>`，只删除 Git 判定为干净的工作树。清理前提示用户，目录中被 Git 忽略的文件也会永久删除，包括本地环境配置与构建缓存。存在未提交修改或未被忽略的未跟踪文件时跳过该工作树。分支、产物、草稿和记录保留。
5. 冲突的处理:superagent 可以续接该分派让成员在自己的分支上合并基准分支并解决冲突,或由我自己处理。

**审阅:** `diff(分派)` 为分支相对基准分支的 diff;App 复用现有 diff 界面。

**构建缓存:** 按实例放在 `cache/`,通过 `cache_env` 注入;新任务的 worktree 可以增量编译。

管理员可在 `[repo]` 中用 `setup_hook` 登记非空初始化命令。新建成员 worktree 后，在该目录执行一次，超时为 10 分钟。完整输出保存到任务的 `records/tools/setup-<分派 ID>.log`，结果进入 `tasks/trace`。初始化在后台运行，分派保持排队并预留成员实例。取消分派、取消任务或关闭服务时终止初始化进程组。命令失败、取消或结果未知时保留工作区及可用日志，阻止直接复用该目录。核对后移除 worktree，处理该路径关联的 Git 分支及成员熔断，再重新分派。已有且初始化成功的 worktree 续接时直接复用。

### 5.4 外部目录权限

普通成员在 worktree 中启动。成员配置页从项目组的 `roots` 列出目录，复选框决定是否附加，右侧下拉框配置只读或读写。新增勾选默认只读，读写要求项目组将该目录的 `max_access` 设为 `write`。外部变更直接落在宿主目录，并独立于 worktree 的自动提交。命令工具从 `repo.commands` 取命令，在 worktree 中执行。

旧的 `direct` 检查点与分派记录保留供查询。以后需要检出和构建时，用任务的能力 worktree 交接，在执行前核对提交和工作区状态。

### 5.5 多任务隔离

| 层面 | 怎么隔离 |
|---|---|
| 代码改动(worktree) | 每个任务里每个实例一个 worktree 和分支 |
| 外部目录 | 按成员授权，可由多个 worktree 访问 |
| 任务共享文件 | 每个任务一个目录 |
| 会话 | 每个任务一个 superagent 会话;每次分派一个成员会话 |
| 构建缓存 | 按实例,同一实例同一时间只服务一个分派 |
| 项目组记忆 | 所有任务只读共用;写入走提议 |
| 合并回基准分支 | 各任务分别合并,后合并的可能冲突 |
| 外部资源(端口、数据库、模拟器、测试手机) | 单成员单实例天然串行;项目脚本读取 `BANZI_MEMBER`、`BANZI_PORT_BASE` 决定端口、数据库名、临时目录 |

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
| 能力执行的临时 worktree | 依赖请求和命令结束后清理。中断时按第 9 节核对 |
| 草稿 | 任务结束后保留 |
| 检查点 | 7 天 |

## 6. 成员的封装与技能

**封装层次:** 引擎(经适配器封装)→ agent 定义(全局、独立:引擎、模型、思考深度、system prompt、技能)→ 位置(项目组里的成员或 superagent:引用一个定义,加项目绑定)。下面说的"成员的 X"都是"定义的 X 加上成员条目追加的部分"。

角色定义的 `skills` 是显式技能名称，项目组可为每个成员和 superagent 单独追加。适配器接收该位置已经发布的私有技能目录，并通过引擎原生机制加载。

### 6.1 注入层次

| 层 | 注入方式 | 内容 | 说明 |
|---|---|---|---|
| 会话参数 | 适配器的启动参数(第 2.1 节):系统提示词、允许 / 禁止的工具、附加目录、MCP 服务、权限模式、模型、轮次上限 | banzi 的 MCP 服务、目录、权限、模型、角色说明 | 两种引擎都有官方参数,是主干 |
| 首条 prompt | 第一条用户消息 | 任务全览、分派说明、完成标准、结果格式、任务目录、上游输入引用（`inputs`）、预加载技能、挑选的记忆 | 任务级信息（已移除 `PLAN.md` 注入） |
| 进程级 | 成员私有 home（`homes/<成员>/`）作为 agent 配置目录（`CLAUDE_CONFIG_DIR`、`CODEX_HOME`） | agent 自己的设置、hooks、沙箱和权限规则、凭据链接、隔离原生记忆、原生模式的技能链接 | 每种引擎一个生成器 |

- 项目组通用规则由用户维护，通过 `system_prompt` 送达，成员可用 `team_info` 重读。`AGENTS.md` 和 `CLAUDE.md` 由用户维护，不存记忆，Agent 不主动修改。见[规则注入设计](../prompt-constraints.md)。
- **任务分派与直连会话拆分系统提示词：** 任务分派成员的系统提示词只声明通用约束（如“读取任务共享文件须使用分派中给出的完整路径，不猜测路径”）；直连会话（无任务上下文）不注入任务级 `report_task` 上报约定。`superagent` 系统提示词明确收口为“只根据用户输入与任务板信封拆解分派，不调查任务细节、不写计划文档”。
- 项目组的委派规则从同一份能力目录生成，注入所有成员的系统提示词，`team_info` 提供重读。统一规则为「需要其他成员协助或完成目录中需委派的工作时，调用本会话提供的 `request_delegate`。拿到请求编号后可结束本轮，由任务驱动方在任务板编排执行，收到最终结果后继续。工具缺失或请求被拒绝时，向任务驱动方报告。收到执行分派时，按分派执行并用 `report_task` 上报（处理委派信封时须关联对应 `request_id` 与产出文件）」。具体用法由工具描述提供，实际授权由 banzi 按分派检查。
- 引擎适配器负责:配置目录生成、权限规则映射(第 4.7 节的类别)、工具关闭、原生记忆隔离、能力自检(第 13 节)。核心验收使用 Codex，随后接入 agy，Claude Code 排在后续。
- 凭据:`[auth]` 中的登录目录内凭据文件以符号链接方式放入每个成员运行目录;多个进程共享一个刷新令牌的行为是实测项。

### 6.2 项目组选配与同步

项目组按名称选配技能，解析时优先查 `meta/skills/`，缺少时查 skit。手动同步时将完整目录复制到成员私有位置并记录版本。成员有活跃会话时跳过同步，发布失败时保留上次内容。superagent 使用自己的清单。[分发流程及示例](../skills-integration.md)

### 6.3 会话原生加载

会话启动时从成员的发布清单构造 `SkillsSpec.dirs`，由支持 `native_skills` 的适配器送入原生加载器。成员配置可用 `preload` 将选定技能的正文加入首条消息，正文和附属文件均来自同一成员副本。

## 7. 记忆

具体字段、输入和恢复语义见[记忆系统设计](../memory-system.md)。

- **事实与经验分开。** 默认挂载 `team:<项目组>`、`tasks:<项目组>` 和 `global`。任务块按组读取 SQLite `tasks`，每个任务映射成 `t_<序号>.md`，仅提供标题、状态、时间与总结或失败原因。派发历史由编排器独立保存和查询，不参与记忆整理、归档和评分。
- **规则单独维护。** 配置与 `AGENTS.md`、`CLAUDE.md` 不承载记忆，不接受记忆工具写入。全局长期经验位于独立 Git 仓库，项目长期经验位于独立资料 worktree 的 `meta/memory/`。资料工作树不作为 Agent 工作目录或附加目录。
- **提议有两个入口。** 执行时可直接调用 `memory_propose`。任务结束后，用户也可手动发布整理卡。使用原板版本与调度锁，专用成员仅获记忆工具。按段提供最终结论、目标、用户补充、重排原因、合并与报告。已取代的结果单列。失败、重新整理都保留原任务终态。
- **审核与恢复。** 草稿放入 `_inbox/`，审核后才提交。修订保留来源、标签与自定义元数据，`last_revision` 记录新来源。批准时核对 `previous.md`，用 `memory-decisions` 凭据和归档提交核对结果。已提交时补记完成，未完成时安全回退、退回待审并通知用户，运行中失败与重启使用同一流程。冲突时保留现场，按意图隔离目标和索引链接，禁止读取、检索、注入和直接丢弃。
- **检索。** 挂载目录、置顶参考和索引合计最多 12000 字符。通过 `memory_search`、`memory_read` 按需检索与批量读取，暂缓 FTS5。

## 8. 运行记录

banzi 处在所有 agent 和客户端中间,引擎的每条原始消息都经过适配器。首版三类存储:

| 数据 | 存储 | 用途 |
|---|---|---|
| 会话快照 | SQLite `snapshot_entries`,按条目存(自研会话事件信封 JSON) | App 打开会话时重放、历史分页 |
| 原始消息流 | `records/sessions/<会话>.ndjson.zst`,每行 `{"ts","dir","msg"}`,会话结束后压缩 | 排查问题、完整还原、按需统计 |
| 业务事件 | SQLite `events`(追加式):任务和分派状态变化、审批、唤醒、工具请求、租约、合并、配置变化、熔断、技能加载 | 任务树、审计、"需要我处理" |

**全链路审计与记忆整理输入。** 所有任务信息变更、`request_delegate` 信封创建与流转、`assign` 分派（含 `after` 依赖、`inputs` 与绑定的 `request_id`）、投递账本 6 态迁徙（`pending` / `queued` / `in_flight` / `acknowledged` / `uncertain` / `fenced`）、以及每一次 `report_task` 上报（含关联 `request_id`、经强校验的共享区 `artifacts` 清单与校验拒绝记录）均作为追加式审计事件持久化写入 SQLite `events`。委派信封事件通过 `request_id` 串起原调用会话、请求方分派、实际分派者、执行成员与分派、工作目录、实际源码状态、终态、结果、产出文件与日志路径。任务结束时（及按需导出时）将全链路审计物化为 `records/transcript.md` 与结构化 `records/manifest.json`，既支撑 `tasks trace` 全链路溯源，也可用于人工核对整理依据。整理卡按第 7 节读取原任务事实。任务树在请求方下显示待编排的信封及关联执行分派。

分派成功时，在创建分派和绑定请求的事务中追加分派事件。事件记录时间、分派来源（`me`、`superagent` 或 `system`）、所选成员、分派 ID、关联请求 ID（如有）、分派说明和完成标准。若分派说明包含选择理由，保留原文。由系统代分派时，另记匹配所依据的历史事件 ID 或模板版本和步骤。`tasks trace` 按时间展示开关变更、分派关系和结果。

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
| 单个 agent 进程崩溃 | 中断业务执行并暂停该任务的自动推进，允许其他在途成员收尾，保留现场并计入熔断。用户可恢复或重排 |
| 转接程序与 daemon 断开(仅工具走转接的引擎) | 短暂重试后退出,agent 表现为工具调用失败;恢复后重新加载会话 |
| 磁盘写满 | 原始日志写不进去时停止记录但 agent 继续,通知;SQLite 写不进去时拒绝新任务,通知 |
| 客户端断开 | App 自动重连并按游标续传;ACP 桥接 60 秒内重连并用 `sessions/history` 续传 |

**重启后的恢复步骤:**
1. 打开 SQLite,加载配置。
2. 清理残留进程:Linux 启动 agent 时设 `PR_SET_PDEATHSIG`;macOS 按记录的进程号和启动时间比对后结束。
3. 核对副作用:释放全部租约;`git worktree prune` 并按记录核对目录;删除临时索引文件;核对合并历史，不重跑检查或推定检查成功;截断原始日志末尾不完整的一行;自动提交一律不补做。仅当执行仍属当前版本，工作树干净且分支、父提交、会话代次和消息吻合时补记结果。其他有效意图提示用户核对，过期意图清除，保留历史。
4. 运行中的分派和工具请求标记"已中断",任务转"等待我"。当前中断卡片发出的待处理信封保留排队关系，其余失去请求方的待处理信封标记中断，已分派的协助随对应执行记录恢复，保留执行分派和结果的关联。清理残留执行进程后回收临时 worktree 和提交保留引用。恢复时告知原调用会话中断结果。按第 4.5 节逐条核对投递账本：缺少确认的发送意图标记为 `uncertain`，原有 `uncertain` 继续等待核查，即使所属分派已中断也保留记录。
5. 所有未结束任务（含尚未启动的任务）设置独立的 `recovery_pending` 等待确认。允许用户改板及新增排队项，回答旧问题先记录，确认前禁止启动和回送。恢复后原先的手动暂停继续有效。`banzi recover <任务>` 仅恢复当前发布卡片绑定的中断执行。优先使用原会话，无法恢复时保留现场并提示用户。显式给出 `--allow-fresh` 才可新建会话。未启动任务仍受项目组并发限制，排队项继续排队。移除或替换的卡片仍可追溯。
6. 通知:"banzi 已重启,有 N 个任务被中断"。

## 10. 熔断

| 对象 | 触发 | 熔断后 |
|---|---|---|
| 成员进程 | 时间窗内多次崩溃(默认 10 分钟 3 次)或启动失败 | 不再启动该成员;派给它的分派排队并注明原因 |
| 命令工具 | 时间窗内多次失败(默认 30 分钟 3 次;失败指非零退出、超时) | 后续调用立即返回"暂时不可用"及原因 |

- 熔断后只能手动重置:`banzi breakers reset <对象>` 或 App;不做冷却、试探、退避。
- 每次熔断通知我一次(ntfy、"需要我处理"),唤醒 superagent 一次,由它决定等待、改派或 `ask_me`;系统不自动转派。
- 熔断写进事件;App 状态行显示"⛔ 熔断中 · 原因"。
- 不做卡住检测;其他反复失败由唤醒次数、失败分派数、分派轮次上限兜底。

## 11. 协议

### 11.1 链路

| 链路 | 协议 |
|---|---|
| App ↔ 系统 | banzi 协议:JSON-RPC 2.0 over WebSocket;HTTP 只用于健康检查 |
| CLI ↔ 系统 | banzi 协议:同一套方法,走本机 Unix socket |
| ACP 编辑器 ↔ 系统 | `banzi acp [--team] [--member] [--task]` 桥接:编辑器侧为标准 ACP v1(stdio),桥接内部用 banzi 协议连 daemon,只投影会话子集(第 11.3 节);忽略编辑器的 cwd;带 `--task` 时新建会话由桥接调用 `tasks/assign` |
| 系统 ↔ superagent、成员 | 引擎适配器:Claude Code 为 headless stream-json(stdio),Codex 为 app-server JSON-RPC(stdio),agy 为 headless stream-json(stdio);不经过 ACP |
| superagent、成员 ↔ 系统 | 引擎适配器的官方通道:prompt、取消、权限请求、提问、banzi 工具调用;仅接收不了内带工具的引擎,工具调用另经 `banzi mcp` 转接程序 |
| 项目组选配与同步 → 技能中心 | `skit search "" --json`、`skit load <名称> --json --verify` |

### 11.2 banzi 协议

**原则:**
- 一套完全自研的方法与事件模型,App 和 CLI 共用;编排方法与 superagent 的 MCP 工具同名同参。
- 会话流事件与结构层(项目组、任务、分派、待处理项、总览)全部使用 banzi 自己的类型(事件结构见[会话事件模型](banzi-05-会话事件模型.md)),彻底脱离 ACP schema。
- 每种可订阅资源有单调递增的游标;订阅按游标续传。
- 握手校验协议版本,不匹配直接报错;不做兼容,系统和 App 一起升级。
- 不兼容旧的 ACP + `_zed.dev/acpMux/` 接口。

**方法分组(初稿):**

| 分组 | 方法 |
|---|---|
| 握手 | `hello`(协议版本、设备令牌、客户端名和版本)→ 服务端 ID、banzi 版本、能力 |
| 项目组 | `teams/list`、`teams/get`（协议 v8 在 `TeamSummary` 补充 `roots` 登记根目录列表，供工作区文件浏览发现入口） |
| 任务 | `tasks/create`(文字或模板;`driver`)、`tasks/list`（协议 v8 支持可选分页 `limit/before`）、`tasks/get`(任务树:分派、命令工具请求、委派信封及执行分派、待处理项、驱动方、历史代分派开关；`TaskInfo` 包含 `task_dir`，已移除 `plan_path`)、`tasks/set_assignment_replay`(我即时设置任务开关)、`tasks/cancel`、`tasks/cancel_tool`、`tasks/take_over`(我来驱动)、`tasks/hand_over`(让 superagent 接入)、`tasks/save_template`、`tasks/trace`、`tasks/export`（已移除 `tasks/approve_plan`） |
| 编排(与 MCP 工具同名同参) | `tasks/assign`、`tasks/send_message`、`tasks/cancel_assignment`、`tasks/status`、`tasks/get_result`、`tasks/read_transcript`、`tasks/diff`、`tasks/merge`(我调用时直接执行)、`tasks/finish`、`tasks/fail`（已移除 `tasks/shared_write`） |
| 待处理项 | `attention/list`、`attention/answer`;通知 `attention/added`、`attention/resolved`(含由谁、何时、选了什么) |
| 总览 | `board/get`;通知 `board/updated`(最多每秒一次) |
| 会话 | `sessions/list`（协议 v8 支持可选分页 `limit/before`）、`sessions/create`(只用于不属于任务的直接对话:项目组 + 成员;任务内的成员会话由分派或重开操作创建)、`sessions/get`、`sessions/history`(分页)、`sessions/prompt`、`sessions/cancel`、`sessions/close`（仅关闭子 agent 当前 session、归档历史、推进 `generation` 并围栏旧投递，工作区保持不变）、`sessions/reopen`（成员在同一项目组中无未终态分派时，在原工作区上开启空上下文会话）、`sessions/set_model`、`sessions/set_mode`、`sessions/set_thinking`(换思考深度,引擎支持时可用)、`sessions/rename`、`sessions/take_over`、`sessions/hand_back`;通知 `sessions/event`(会话流)、`sessions/changed`、`sessions/turn_state` |
| 工作区 | `workspace/browse`（协议 v8 普通文件 `entries` 含可选 `size`、超 2000 项按扫描序截断返回 2000 项并标 `truncated: true`）、`files/read`(限任务目录——含任务下 `worktrees/`——和登记路径，协议 v8 按 UTF-8 字符边界安全分段) |
| 记忆 | `memory/extract`、`memory/inbox_list`、`memory/inbox_read`、`memory/inbox_archive`、`memory/inbox_discard`、`memory/proposals`、`memory/decide` |
| 熔断 | `breakers/list`、`breakers/reset` |
| 订阅 | `subscribe(资源, 游标)`、`unsubscribe`;资源:`board`、`task:<id>`、`session:<id>`、`attention` |

**待处理项**(App 中显示为"需要我处理"):权限请求、提问(含 `ask_me`)、合并确认、追加目录、记忆提议（已移除计划审批与 `PLAN.md` 被改动）,统一为一种对象:类型、来源会话和分派、载荷(权限请求的完整工具输入、问题文本、合并列表、diff 摘要)、可选项、创建时间。权限和提问在记录决定后结清。终态事务关闭失效业务待办，重排只关闭被替换项，独立记忆审核和熔断保留。记录关闭原因，提交后通知客户端。恢复、合并和审阅等外部操作先占用原待办，失败时保留原 ID 和原因，等待用户处理。需要新会话授权时更新原待办。处理完成后对其他端推送 `attention/resolved`;权限请求同时在会话流里插入一条 `attention_ref` 事件便于定位。由我驱动的待分派能力请求也显示在这里，通过 `tasks/assign` 关联请求或通过 `tasks/cancel_tool` 取消。

**会话流事件:**

```json
{"session":"s_42","seq":1187,"ts":"2026-11-29T10:02:03.123Z",
 "turn_id":"t_19",
 "source":"superagent",
 "assignment":"a_7",
 "event":{"type":"tool_call_started","call_id":"tc_88","name":"assign","title":"分派 server-dev","kind":"banzi_tool","input":{"member":"server-dev"}}}
```

`event` 使用完全自研的[会话事件模型](banzi-05-会话事件模型.md)(`user_message`、`assistant_delta`、`thought_delta`、`tool_call_started`、`tool_call_updated`、`plan_updated`、`settings_changed`、`usage_updated`、`turn_started`、`turn_completed`、`attention_ref`、`assignment_brief`、`member_report`、`delegate_envelope_updated`、`delivery_state_changed`),不依赖 ACP schema。引擎适配器直接产出引擎侧事件,编排与路由补充编排卡片和待处理项引用,到 banzi 客户端零翻译。superagent 的编排工具调用在分派推进时持续发 `tool_call_updated`(标题、状态、结果摘要),所以只看 superagent 会话也能看到分派进度。

**会话信息:** 会话 ID、项目组、成员（移除 `instance` 字段，单成员单实例）、任务、分派、角色(`superagent` / `member` / `direct`)、生命周期状态（`active` / `closed`）、驱动方、接管状态、标题、工作目录、创建和更新时间、当前活动(最近工具调用标题,或"思考中"、"输出中")；补充当前生效 `settings`（模型/模式/思考深度）与所属引擎 `capabilities` 快照，便于客户端按能力渲染控件。

### 11.3 ACP 投影(`banzi acp`)

- 编辑器侧实现标准 ACP v1 agent:`initialize`、`session/new`、`session/load`、`session/prompt`、`session/cancel`、`session/set_mode`、`session/request_permission`、elicitation;`session/list` 返回该桥接参数范围内的会话。
- 映射:`session/new` → 无 `--task` 时 `sessions/create`(直接对话),有 `--task` 时 `tasks/assign`;都忽略 cwd;`acp_bridge` 通过纯函数将 `sessions/event` 的自研事件单向投影为 ACP v1 `session/update`(完整映射表见[会话事件模型](banzi-05-会话事件模型.md)第 5 节),信封 `source` 放进 `_meta`;权限类待处理项 → `session/request_permission`;提问 → elicitation(编辑器不支持时作为文本消息);编辑器声明 `unstable_subagents` 时,对每个分派发 `subagent_update`(子会话 ID、标题、角色、状态)。
- 不投影:看板、编排操作、合并确认、接管、记忆。
- 不向编辑器请求 `fs/*`、`terminal/*`(引擎自己读写文件);`initialize` 中不声明需要这些客户端能力。
- 断线后 60 秒内重连并用 `sessions/history` 续传;超时才退出并报错。
- ACP v2:用到的编辑器只支持 v2 时在 `acp_bridge` 内新增一层投影函数即可,daemon、适配器、存储与 App 均不变。

## 12. 安全

**对外,一道门:** 网关只监听本机,经 VPN 或 frp(HTTPS);`banzi devices add <名称>` 生成长随机令牌,输出二维码或 `banzi://add?url=…&token=…` 链接(当前实现完整链接:地址来自 gateway.public_url,也可用 --url 覆盖;创建前校验,标准查询参数编码);只存哈希,可吊销,不过期,不分权限;沿用全局失败限流;App 记录服务端 ID,地址指向另一台服务器时提示。不细分权限,不做文件读取拒绝清单。

**对 agent,设计重点:** 配置不可被 agent 修改;危险操作需授权且 superagent 不能代批;代码改动默认进 worktree,合并需确认;直接写入有租约和检查点;记忆必须审阅;限额。隔离级别:约定(提示词,首版)、agent 沙箱(agent 定义中的路径规则,首版)、操作系统隔离(不做)。

**操作记录:** 授权回答、分派、工具请求、追加目录、接管、合并、记忆审阅写进 `events` 和日志。

## 13. 实测清单(阶段 1)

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
- 真实 Rust daemon 通过配置检查、直接会话审批、superagent 的禁写/禁命令与内带分派、worktree 内写入、规则文件拒绝、成员 `report` 完成分派。复测命令见 [Pi 适配器](../pi-adapter.md#6-工程目录结构与运行方式)。
- 本机 Pi 缺少已配置凭据的供应商模型，真实模型轮次与脱敏录制待验收。

### 13.9 轻量调度角色启动验证（2026-12-12）

- Codex CLI 0.156.0 使用临时 home。测试以 superagent 的读取、编辑、命令和原生分派限制启动 app-server 线程，验证实际返回只读沙箱和 `untrusted`，以及更改模型、思考强度和拒绝切回全权限。测试未发起模型轮次。
- agy CLI 1.5.26 接受 `read_file(*)`、`read_url(*)` 和 `execute_url(*)` 权限规则并返回 headless `init` 帧。工具仍列在引擎目录中，限制由引擎权限规则执行。该探针未执行模型工具。[Antigravity CLI 权限说明](https://antigravity.google/docs/cli-permissions/)


### 13.10 普通成员 worktree 与外部目录权限验证（2026-12-12）

- Codex CLI 0.156.0 使用兄弟目录分别作为工作树、只读附加目录和读写附加目录。app-server 返回 `workspaceWrite` 和 `untrusted`，拒绝把该会话切回全权限。此轮验证线程与会话设置，无模型请求。
- agy CLI 1.5.29 接受同时配置的 `read_file(<参考目录>)`、`write_file(<输出目录>)` 授权及 `write_file(<参考目录>)` 拒绝规则，并返回 headless `init` 帧。Rust 测试核对适配器生成的文件规则。未执行模型工具。[Antigravity CLI 权限说明](https://antigravity.google/docs/cli-permissions/)
- Pi 0.76.0 的 SDK 测试通过本地模型桩验证：全权限模式下，内置写入工具拒绝写只读附加目录，并能写读写附加目录和工作树。预展开内置运行包的 daemon 端到端验证通过。
