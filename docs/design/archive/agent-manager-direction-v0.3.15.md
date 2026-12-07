# banzi:智能体管理系统方向文档

> 历史归档。当前技能选配和加载约定见[项目组技能选配与成员原生加载](../../skills-integration.md)。

> 版本:v0.3.15(2026-11-11),方向已确认,细节待设计
> 名称:banzi(班子,指一个有带头人的工作组)。命令名 `banzi`,配置目录 `~/.config/banzi/`,协议命名空间 `_banzi/`
> 来源:2026-11-08 至 11-10 的讨论,变更见第 16 节
> 参考:T3 Code、OpenMausBot、DeepSeek dsh-superagent-prototype、Claude Managed Agents 的 dreaming cookbook(见第 15 节)
> 与旧文档的关系:替代 [`zedmux-acpmux-next-requirements.md`](../../../../docs/zedmux-acpmux-next-requirements.md) 的产品定位;旧文档 M0–M6 的去向见第 12.3 节

## 1. 定位与前提

### 1.1 定位

**一句话:** 一个自托管的智能体管理系统。它托管现成的 agent(Claude Code 和 Codex),把它们编成**项目组**:每个项目组由一个 superagent 带领若干成员,成员按配置具备不同的能力、职责和访问路径。superagent 拆分任务、指挥成员干活。一个项目组可以同时处理多个任务,每个任务的内容沉淀到工作区,经我审阅后成为项目组的记忆。我可以看到并介入每一个环节。

- **不开发 agent。** 成员全部使用现成产品,只做配置和封装。superagent 是例外:首版用现成 agent 加配置,目标是做一个很薄的定制版(第 6.1 节)。
- **独立系统。** 与 Zed 没有代码层面的耦合。Zed、Android App、CLI 都只是访问它的客户端。

### 1.2 使用前提

- **只有我自己使用。** 不商用,不提供给他人;可以开源。
- 部署在我自己的机器上(放代码的 Linux 服务器为主,Mac 尽力支持),通过 VPN 或 frp 访问。

### 1.3 威胁模型

| 对象 | 风险 | 措施 |
|---|---|---|
| 外部的人 | 能连上系统、能给 agent 发消息,就能让 agent 在服务器上执行任意命令 | **只靠一道门:** 网络层(VPN,或 frp + HTTPS)加高强度的设备令牌。门内不再细分权限,因为细分不带来实际防护 |
| agent | 出错;或被网页、issue、依赖库文档中的内容诱导 | **设计上的安全投入集中在这里:** 配置不能被 agent 修改、危险操作需要授权、worktree 隔离、记忆必须审阅、限额 |

### 1.4 简化原则

- **能用"我手动做一下"解决的,不做成通用功能。** 例如改配置直接编辑服务器上的文件;记忆审阅可以在编辑器里看 git diff;系统和 App 一起升级,不做新旧协议兼容。
- **不为假想的其他用户、其他平台、未定稿的协议版本付出较大代价。**
- **保持基本的可维护性和扩展性。** 模块边界清晰,配置和协议留有扩展余地,被简化掉的功能需要时能加回来(第 14 节列出了这些功能)。
- **保留成本低、能防止 agent 或我自己犯错的措施。**

### 1.5 不做

自研模型调用框架;通用的工作流语言或解释器;托管云沙箱;多用户、权限分级;网页客户端(首版);终端流式查看;电脑控制;语音;外部消息平台机器人(GitHub、飞书等来源以后再评估)。

## 2. 已确认的决策

| 项 | 决定 |
|---|---|
| 名称 | banzi(班子),一个由带头人带领的工作组,对应"一个 superagent 带领若干成员" |
| 许可证 | 核心和 App 都用 `GPL-3.0-or-later`。acp_mux 原本就是这个许可证;App 内置的 sing-box 也是,发布 APK 时没有额外的许可证冲突 |
| 系统边界 | 独立 daemon。**对内是所有 agent 的 ACP 客户端;对外是多会话的 ACP 入口,superagent 和每个成员的会话都可以单独访问**(第 9.1 节) |
| 客户端 | Android App、Zed(及其他 ACP 编辑器)、CLI。网页首版不做 |
| 开发划分 | **banzi 和 App 分成两条线开发。** banzi 负责 daemon、CLI、stdio 桥接、MCP 转接程序,以及给客户端的接口(ACP + `_banzi/` 扩展)和接口文档;App 按接口文档单独设计、单独排期。banzi 开发期间用 CLI 和 Zed 操作(第 12 节) |
| 设备访问 | CLI 为每台设备生成长随机令牌,系统只存哈希,可吊销,不过期,不分权限 |
| 组织单位 | **项目组**(配置标识 `team`):一个能力编组,由一个 superagent 带领若干成员;可以同时处理多个任务,每个任务一个 superagent 会话 |
| superagent | 先用现成 agent(Claude Code)加编排工具验证;目标是基于 Claude Agent SDK 的薄定制版。全局给默认值,项目组可以覆盖 |
| 成员 | 三层封装:引擎 → 配置档 → 成员。成员有职责说明、访问路径、写入模式和可用的能力工具;superagent 只能从名单中选人 |
| 成员之间 | **不能直接通信或调用。** 协作只有两条途径:经 superagent 中转;调用能力工具,由系统派给执行成员 |
| 能力工具 | 在项目组中定义,以 MCP 工具的形式提供给成员;参数按 schema 校验后透传给执行成员;superagent 事先授权,调用时由系统直接派发;异步执行,完成后唤醒调用方 |
| 路径与写入 | 项目组统一登记并命名路径,成员按名称引用。成员有三种模式:`read`;`worktree`(每个任务、每个成员实例一个分支);`direct`(直接写源码路径,独占租约,用检查点审阅)。可以动态追加已登记的路径 |
| 工作区 | 三层:全局(全局记忆);项目组(项目组记忆、配置、构建缓存);任务(共享文件、各成员的 worktree 和分支、草稿、记录) |
| 记忆 | 两层:全局记忆、项目组记忆,都由我审阅后写入;任务数据是提炼记忆的原始材料。Markdown + Git,对外接口为 MCP;隔离 agent 自带的记忆 |
| 配置 | TOML,只通过服务器上的文件修改,系统热加载;App 只读展示 |
| 等待方式 | 异步 + 唤醒,superagent 和调用能力工具的成员都不阻塞等待 |
| 授权 | 成员的危险操作:成员的自动批准规则 → 我。superagent 只回答问题,不批准操作 |
| 计划审批 | 任务级开关,默认开启 |
| 控制权 | 默认归 superagent;我可以插话,也可以接管再交还 |
| 协议版本 | 只用 ACP v1,两侧原样转发;需要时再支持 v2(第 9.4 节) |
| 存储 | SQLite(任务、分派、工具请求、会话快照、设备、操作记录);记忆和任务工作区用文件 |
| 实现 | 核心用 Rust,从 acp-mux 迁出;superagent 是独立进程,语言不限 |
| 引擎 | 适配 Claude Code 和 Codex。OpenCode 等其他引擎不在范围内,需要时再加 |
| Zed 接入 | Zed 把系统当作普通 ACP agent 使用(stdio 桥接);冻结 Zed fork 中原有的 acp-mux 接入 |
| Android App | 去掉 Zed 品牌,升级为本系统的客户端;首页为总览;**小屏优先,平板布局之后再设计** |

## 3. 总体架构

```mermaid
flowchart TB
    subgraph clients["客户端"]
        zed["Zed / 其他 ACP 编辑器"]
        app["Android App"]
        cli["CLI"]
    end

    subgraph daemon["daemon"]
        gw["网关<br/>设备令牌认证"]
        router["会话路由<br/>多端观察、授权路由(先回答的生效)<br/>重放、分页"]
        orch["编排<br/>任务、分派、能力工具派发<br/>唤醒、限额、控制权"]
        host["agent 托管<br/>按配置档启动和回收进程<br/>worktree、目录列表"]
        ws["工作区与记忆<br/>任务工作区、快照与检查点<br/>记忆和提议"]
        store[("SQLite<br/>任务、会话、设备、操作记录")]
        notify["通知(ntfy)"]
        mcp["MCP 服务<br/>给 superagent:编排工具<br/>给成员:上报、能力工具、项目组信息、记忆"]
    end

    subgraph external["技能中心(独立项目)"]
        skillmcp["技能中心本地 MCP<br/>search_skills、load_skill、resolve_rule<br/>每个会话一个,由 banzi 注入"]
        center["技能中心服务"]
    end

    subgraph agents["agent 进程"]
        sa["superagent 会话<br/>每个任务一个<br/>Claude Code 或定制版"]
        members["成员会话<br/>Claude Code / Codex<br/>按成员配置启动"]
    end

    zed -- "stdio 桥接" --> gw
    app -- "ACP over WebSocket + 系统扩展" --> gw
    cli -- "本机控制接口" --> gw
    gw --> router
    router <--> orch
    orch <--> host
    orch <--> ws
    orch --> store
    orch --> notify
    host -- "ACP(stdio),daemon 是客户端" --> sa
    host -- "ACP(stdio)" --> members
    sa -. "MCP(stdio 转接程序)" .-> mcp
    members -. "MCP(stdio 转接程序)" .-> mcp
    mcp --> orch
    sa -. "MCP(按范围)" .-> skillmcp
    members -. "MCP(按范围)" .-> skillmcp
    skillmcp -- "HTTP" --> center
    orch -- "skillctl:分派前预加载" --> center
```

- 实线:ACP 会话流量和 daemon 内部调用;虚线:agent 通过 MCP 调用工具(banzi 的,或技能中心的)。
- 技能中心是独立项目;图中按它可用之后的方式画出。可用之前,技能通过成员运行目录原生加载(第 7.1.2 节)。
- 客户端只连 daemon,不直接连 agent;agent 之间也没有连线,所有协作都经过编排模块。

**系统本身不调用模型、不做判断,全部是确定性逻辑。** 需要判断的事情交给 superagent;需要确定执行的事情(状态机、限额、超时、唤醒、审批关口、能力工具派发、持久化、恢复)都放在系统里,不靠提示词约束。

## 4. 概念

| 概念 | 含义 | 定义在 |
|---|---|---|
| 引擎 | 一种 agent 的启动方式(命令、参数) | 全局配置 |
| 配置档 | 引擎 + 模型 + 模式 + skills + MCP + 提示词,可以复用 | 全局配置 |
| 项目组 | 能力编组:路径登记、superagent 设置、成员名单、能力工具、任务模板、项目组记忆 | 项目组配置 |
| 路径 | 项目组中登记并命名的目录,带最高权限(只读/可写)、是否允许直接写入、常用命令 | 项目组配置 |
| 成员 | 名单中的一个岗位:配置档 + 职责说明 + 工作目录和可读路径 + 写入模式 + 能力工具 + 并发上限 | 项目组配置 |
| 能力工具 | 以 MCP 工具形式提供给成员的能力,由指定成员执行 | 项目组配置 |
| superagent | 项目组的领导角色;每个任务一个 superagent 会话 | 全局默认,项目组覆盖 |
| 任务模板 | 成员范围 + 带参数的提示词,可以一键发起 | 项目组配置 |
| 任务 | 一次完整的工作:一个 superagent 会话 + 若干分派 + 任务工作区 | 运行时 |
| 分派 | superagent 交给某个成员的子任务,对应一个成员会话 | 运行时 |
| 工具请求 | 成员调用能力工具时产生,由系统派给执行成员 | 运行时 |
| 记忆 | 全局记忆、项目组记忆,都经我审阅 | 记忆目录 |

```mermaid
flowchart TD
    team["项目组 zed"]

    subgraph cfg["配置(项目组配置文件)"]
        roots["路径<br/>server、app、notes、acp-spec"]
        sacfg["superagent 设置"]
        roster["成员<br/>server-dev、android-dev、builder、reviewer、curator"]
        tools["能力工具<br/>compile_system"]
        tpl["任务模板"]
    end

    mem[("项目组记忆")]

    subgraph runtime["运行时(可以同时有多个任务)"]
        taskA["任务 A"]
        saA["superagent 会话"]
        asg1["分派:server-dev 的会话<br/>worktree,分支 banzi/zed/A/server-dev-1"]
        tr["工具请求 compile_system<br/>builder 的会话"]
        asg2["分派:reviewer 的会话"]
        taskB["任务 B"]
        saB["superagent 会话 …"]
    end

    team --> cfg
    team --> mem
    team --> taskA
    team --> taskB
    taskA --> saA
    saA --> asg1
    saA --> asg2
    asg1 --> tr
    taskB --> saB
```

## 5. 配置

### 5.1 全局:`~/.config/banzi/config.toml`

```toml
[gateway]
listen = "127.0.0.1:8765"

# 引擎:命令名以实际安装为准
[engines.claude]
command = "claude-agent-acp"

[engines.codex]
command = "codex-acp"

[mcp.context7]
command = "npx"
args = ["-y", "@upstash/context7-mcp"]

[profiles.superagent-default]
engine = "claude"
prompt_file = "prompts/superagent.md"
deny_tools = ["Bash", "Edit", "Write", "Task"]   # 由适配器实现,需实测

[skills]                                 # 见第 7.1 节
mode = "native"                          # native:原生加载(技能中心可用之前);center:注入技能中心的本地 MCP
local_library = "~/.config/banzi/skills" # native 模式的本地技能库
center_mcp = { command = "skill-mcp" }   # center 模式:技能中心本地 MCP 的启动命令(以该项目为准)
skillctl = "skillctl"                    # center 模式:分派前预加载
cache = "~/.skill-cache"                 # 技能中心的缓存目录:由 banzi 传给本地 MCP 和 skillctl,并以只读方式加入会话

[auth]
claude_home = "~/.claude"        # 在这里登录一次,系统把凭据链接到各成员的运行目录
codex_home = "~/.codex"

[profiles.claude-dev]
engine = "claude"
mode = "acceptEdits"
mcp = ["context7"]

[profiles.codex-reviewer]
engine = "codex"
mode = "read-only"
prompt_file = "prompts/reviewer.md"

[profiles.claude-cheap]
engine = "claude"
model = "haiku"

[superagent]
profile = "superagent-default"
skills = ["orchestration"]         # 预加载

[limits]
max_agents_total = 8             # 整台机器同时运行的 agent 进程上限,按内存定;每个活跃成员一个进程

[breakers]                       # 见第 6.13 节;首版只覆盖崩溃和能力工具失败
member_crash = { count = 3, window_minutes = 10, cooldown_minutes = 15 }
tool_failures = { count = 3, window_minutes = 30, cooldown_minutes = 10 }
backoff_max_hours = 4

[recovery]                       # 见第 6.12 节
auto_resume = false              # 异常重启后是否自动恢复被中断的任务;默认等我确认

[notify]
ntfy_url = "https://ntfy.example.com/agents"

[memory]
isolate_native = true            # 隔离 agent 自带的记忆
```

设备令牌不写在配置里,由 CLI 管理(第 11 节)。

### 5.2 项目组:`~/.config/banzi/teams/<项目组>.toml`

```toml
name = "zed"
aliases = ["编辑器"]
rules_file = "rules/zed.md"

# ---- 路径 ----
[roots.server]
path = "/home/me/src/zed-editor"
max_access = "write"
direct_write = "exclusive"       # off | exclusive(同一时间一个直接写入者)
require_clean = false            # 为 true 时,工作区有未提交改动就不发放直接写入权
commands = { check = "./script/clippy", test = "cargo test -p acp_mux" }

[roots.app]
path = "/home/me/src/zed-acpmux-app"
max_access = "write"
direct_write = "off"             # 只允许通过 worktree 修改
commands = { test = "./gradlew :app:testDebugUnitTest" }

[roots.notes]
path = "/home/me/notes"          # 不是 Git 仓库,只能直接写
max_access = "write"
direct_write = "exclusive"

[roots.acp-spec]
path = "/home/me/src/agent-client-protocol"
max_access = "read"

# ---- 工作区 ----
[workspace]
cache_disk_limit_gb = 200        # 构建缓存的磁盘上限

# ---- superagent ----
[superagent]                     # 省略时使用全局默认
plan_approval = true
max_concurrent_tasks = 3         # 同时进行的任务数,超出的排队
max_workers = 4                  # 每个任务同时运行的成员上限
extra_rules = "改动超过 3 个 crate 时拆成多个子任务"
skills = ["zed-team-conventions"]   # 在全局之外追加预加载

# ---- 成员 ----
[[agents]]
id = "server-dev"
profile = "claude-dev"
skill_scope = { tags = ["rust", "git", "acp"] }   # 技能范围:只能检索和加载范围内的技能
skills = ["git-commit"]                           # 预加载
description = "acp-mux 服务端的 Rust 开发"
workdir = "server"
mode = "worktree"                # read | worktree | direct
read = ["acp-spec"]
tools = ["compile_system"]
max_instances = 2
auto_approve = ["read", "search", "edit"]

[[agents]]
id = "android-dev"
profile = "claude-dev"
skill_scope = { tags = ["android", "git"] }
description = "Android 客户端开发"
workdir = "app"
mode = "worktree"
read = ["server", "acp-spec"]
tools = ["compile_system"]

[[agents]]
id = "builder"
profile = "claude-cheap"
skill_scope = { tags = ["build"] }
skills = ["build-and-test"]
description = "执行编译和测试类的工具请求"
workdirs = ["server", "app"]
mode = "read"                    # 不改源码;在自己的 worktree 中检出调用方的快照
max_instances = 2
auto_approve_commands = ["check", "test"]   # 只自动批准登记过的命令,需实测
cache_env = { CARGO_TARGET_DIR = "{cache}/target", GRADLE_USER_HOME = "{cache}/gradle" }

[[agents]]
id = "hotfix"
profile = "claude-dev"
description = "在服务端主目录中直接做小修复"
workdir = "server"
mode = "direct"

[[agents]]
id = "doc-writer"
profile = "claude-cheap"
description = "整理笔记和文档"
workdir = "notes"
mode = "direct"

[[agents]]
id = "reviewer"
profile = "codex-reviewer"
skill_scope = { tags = ["review"] }
skills = ["code-review"]
description = "审查 diff,找正确性和边界问题,不改代码"
workdirs = ["server", "app"]     # 通用成员:分派时由 superagent 指定
mode = "read"

[[agents]]
id = "curator"
profile = "claude-cheap"
skills = ["memory-curation"]
description = "整理记忆,只能写记忆提议"
role = "memory_curator"

# ---- 能力工具 ----
[[tools]]
name = "compile_system"
description = "编译指定模块,可选运行测试,返回是否成功和错误摘要"
input_schema = { type = "object", required = ["target"], properties = {
  target = { type = "string", description = "crate 或模块名" },
  run_tests = { type = "boolean", default = false } } }
member = "builder"               # 由哪个成员执行
prompt = "在给定快照上编译 {target};run_tests 为 {run_tests}。只返回结果和错误摘要。"
result_schema = { type = "object", properties = {
  ok = { type = "boolean" }, errors = { type = "array" }, summary = { type = "string" } } }
snapshot = "caller_worktree"     # 把调用方 worktree 的快照交给执行成员
# timeout_minutes = 120             # 可选,默认不限时(编译可能很久)
max_calls_per_task = 20

# ---- 模板 ----
[[templates]]
id = "release-check"
title = "发版前检查"
agents = ["reviewer"]
prompt = "检查 {版本} 相对上一个 tag 的改动,运行 check,列出风险"
```

### 5.3 规则

- **分层覆盖:** 全局 → 项目组 → 任务模板 → 这一次任务的临时修改。
- **权限取最严:** 成员的模式不能超过路径允许的范围:`max_access = "read"` 的路径只允许 `read` 模式;`direct_write = "off"` 的路径不允许 `direct` 模式;`worktree` 模式要求路径是 Git 仓库。每个成员只有一个工作目录,`read` 中列出的其他路径只读。
- **校验:** `banzi teams check` 和热加载时都会校验。以下情况会报错:引用不存在的路径、配置档、成员或能力工具;模式与路径的设置冲突;路径不存在;能力工具的 schema 无效。出错的项目组在 App 中标红并说明原因,不影响其他项目组。
- **热加载:** 修改只影响新的分派和工具请求,正在运行的会话保持原样。
- **配置不能被 agent 修改:** 配置文件放在系统配置目录,不放在任何成员可写的路径下。这是第 1.3 节中防 agent 的关键措施之一。
- **密钥不写进配置:** 需要凭据时只写环境变量名。

## 6. 编排机制

### 6.1 角色

| 角色 | 由谁担任 | 负责 | 不负责 |
|---|---|---|---|
| 系统 | `banzi` daemon | 进程、会话、路由、状态机、限额、唤醒、能力工具派发、审批关口、持久化 | 任何判断 |
| superagent | 现成 agent + 配置(首版);薄定制版(目标) | 理解任务、出计划、拆分、选人、授权能力工具、评估结果、汇总、提出合并 | 直接改代码;批准成员的危险操作;使用名单之外的 agent |
| 成员 | 现成 agent | 执行分派和工具请求,上报结构化结果 | 直接调用其他成员;再分派任务 |
| 我 | — | 发起任务、审批计划和操作、介入、确认合并、审阅记忆、改配置 | — |

**首版 superagent(方案 A):** Claude Code 加编排专用的提示词和 MCP 工具。它自带的执行命令、改文件和内置子 agent(Task)工具通过配置档关掉,避免绕过名单直接干活。

**何时切换到定制版(方案 B):** 出现以下任一情况时开始做定制版:
- 需要不断加长提示词,才能让它遵守流程;
- 唤醒消息和我的消息开始互相干扰;
- 需要结构化的计划状态;
- 需要在多个模型之间切换。

定制版基于 Claude Agent SDK,对外实现 ACP 的 agent 端。Zed 使用的 claude-agent-acp 就是这种结构,可以作为参照。

### 6.2 编排工具(给 superagent)

| 工具 | 作用 |
|---|---|
| `get_team`、`list_agents` | 读取本项目组的路径、规则、名单(含职责说明、可用的能力工具和当前占用) |
| `assign(成员, 任务说明, 完成标准, 结果格式, workdir?, tools?, skills?)` | 分派子任务,立即返回分派 ID;系统负责建会话、开 worktree、注入上下文。`tools` 只能在成员配置的范围内收窄;`skills` 指定预加载的技能,必须在成员的技能范围内(第 7.1 节) |
| `status`、`get_result` | 查看分派和工具请求的状态,以及上报的结果 |
| `read_transcript(分派, 范围)` | 需要时读取成员的部分记录 |
| `send_message(分派, 内容)` | 补充说明或回答成员的问题 |
| `cancel(分派)`、`close(分派)` | 取消或结束 |
| `request_access(成员, 路径, 只读/可写, 理由)` | 申请追加目录,由我审批 |
| `diff(分派)` | 查看某个分派的代码改动(worktree 模式取分支 diff,直接写入模式取检查点 diff) |
| `shared_write(内容)` | 写任务的 `PLAN.md`;superagent 不使用自带的改文件工具 |
| `propose_merge(分派)` | 提出合并,由我确认 |
| `memory_search`、`memory_propose` | 见第 8 节 |
| `search_skills`、`load_skill`、`resolve_rule` | 由注入的技能中心本地 MCP 提供(第 7.1 节);范围是各成员范围的合集 |

给成员的工具:
- `report(progress | blocked | done | failed, 结构化结果, 产出文件)`;
- 该成员可用的能力工具(第 6.3 节);
- `team_info`、`memory_search`、`memory_read`、`memory_propose`;
- `search_skills`、`load_skill`、`resolve_rule`:由注入的技能中心本地 MCP 提供,限成员的技能范围(第 7.1 节);
- `diff(分派)`,只给审查类成员。

**结果靠 `report` 上报,不解析回复文本**(借鉴 dsh-superagent)。产出文件写在任务的共享目录中(文件名以成员名开头),上报时附上路径。

### 6.3 能力工具

成员之间不能直接调用。一个成员需要另一个成员的能力时(例如改代码的成员需要编译),调用项目组定义的**能力工具**,由系统派给执行成员。调用方只看到工具,不知道背后是谁执行。

```mermaid
sequenceDiagram
    participant D as server-dev(调用方)
    participant S as 系统
    participant B as builder(执行成员)
    participant SA as superagent

    D->>S: compile_system(target="acp_mux", run_tests=true)
    Note over S: 按 input_schema 校验参数<br/>记录工具请求
    S-->>D: 已受理,返回请求编号
    Note over D: 继续改代码,或结束本轮
    Note over S: 用临时索引给 server-dev 的 worktree 打快照
    S->>B: 系统转来的 compile_system 请求(参数原样传入)
    Note over B: 在自己的 worktree 中检出快照<br/>用自己的缓存编译,日志留在自己的会话里
    B->>S: report(按 result_schema 上报结果)
    Note over S: 校验结果,不符合格式则退回
    S->>D: 唤醒:编译结果和错误摘要
    S-->>SA: 只在多次失败或超时时唤醒
```

**规则:**
- **superagent 事先授权。** 成员能用哪些工具写在配置的 `tools` 中;superagent 分派时可以收窄,但不能扩大。调用时由系统直接派发,不打扰 superagent。请求显示在任务树中调用方的下面,superagent 随时能看到、能取消;只有多次失败或超时才唤醒它。
- **参数透传,但要校验。** 系统先按 `input_schema` 校验参数,不合法时直接返回错误,不派发。校验通过后,参数原样填进 `prompt` 模板,同时以 JSON 原文附在后面。
- **结果有格式约束。** 执行成员用 `report` 按 `result_schema` 上报;不符合格式的上报会被退回,要求重新上报。
- **按快照执行。** `snapshot = "caller_worktree"` 时,系统用临时索引给调用方的 worktree 打一个快照(不产生提交),执行成员在自己的 worktree 中检出。这样调用方可以继续改代码,执行成员用自己长期保留的缓存做增量构建,也不需要进入别人的 worktree。调用方是直接写入模式时,执行成员在原目录中执行,并按租约获得写入权。
- **异步。** 调用立即返回,完成后系统唤醒调用方。编译日志全部留在执行成员的会话里,调用方只拿到结构化结果。
- **不形成链条。** 执行成员在处理工具请求期间,不能再调用能力工具。
- **调用方身份由系统确定。** 系统为每个会话启动一个 stdio MCP 转接程序 `banzi mcp`,它带有该会话专属的凭据去连接 daemon。工具服务据此认定调用方,只列出它可用的工具。

**为什么用 MCP 提供工具,而不是在提示词里写一份工具清单让 agent 用 shell 调 CLI:**
- 不依赖执行命令的权限,只读成员也能调用;
- 可以按工具名授权,不用匹配命令字符串;
- 调用方身份由系统建立的连接确定,凭据不暴露在 agent 能读到的环境变量里;
- 参数有 schema、结果是结构化的。

提示词清单唯一明显的优势是更省上下文,用"每个成员只开放需要的工具"来弥补。提示词和 skills 只负责说明什么时候该用哪个工具;系统 CLI 留给我和脚本使用。

**能力工具与成员自带工具的分工:** 成员自带的读写、搜索、shell 工具照常保留。只有下面几类能力才做成能力工具:耗时长或输出多的;需要别的权限、工具链或资源的;需要排队独占的共享资源(测试设备、部署环境)。

### 6.4 状态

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
    New --> Planning
    Planning --> AwaitPlan: 提交计划(开启计划审批)
    Planning --> Running: 未开启计划审批
    AwaitPlan --> Running: 我批准
    AwaitPlan --> Planning: 我退回
    Running --> WaitMe: 唤醒次数或费用超限、需要我决定
    WaitMe --> Running: 我处理后继续
    Running --> Done
    Running --> Failed
    Running --> Cancelled
    WaitMe --> Cancelled
    Done --> [*]
    Failed --> [*]
    Cancelled --> [*]
```

**分派:**

```mermaid
stateDiagram-v2
    state "排队" as Queued
    state "运行中" as Running
    state "等待工具结果或写入权" as Waiting
    state "受阻" as Blocked
    state "已完成" as Done
    state "失败" as Failed
    state "已取消" as Cancelled
    state "已中断" as Interrupted

    [*] --> Queued
    Queued --> Running: 有空闲的成员实例
    Running --> Waiting: 调用能力工具后结束本轮,或等待直接写入权
    Waiting --> Running: 被唤醒
    Running --> Blocked: report blocked 或提出问题
    Blocked --> Running: 得到回答
    Running --> Done: report done
    Running --> Failed: report failed
    Running --> Cancelled: superagent 或我取消
    Running --> Interrupted: daemon 重启
    Done --> [*]
    Failed --> [*]
    Cancelled --> [*]
    Interrupted --> [*]
```

**工具请求:** 排队 → 执行中 → 已完成 / 失败 / 超时(只在配置了超时时)。

- 一个项目组可以同时进行多个任务,超过 `max_concurrent_tasks` 时新任务排队。
- 计划审批开启时,superagent 必须先提交计划(以 ACP 标准的 `plan` 更新展示)。在我批准之前,`assign` 返回错误。
- daemon 异常退出或重启后,运行中的分派和工具请求标记为"已中断",任务转为"等待我",按第 6.12 节恢复。非幂等的操作(发送、合并)不自动重试。

### 6.5 唤醒

- **唤醒谁:**
  - 分派进入终态、受阻或提出问题时,唤醒 superagent;
  - 工具请求完成、失败或超时时,唤醒调用方成员。
- 被唤醒方空闲时立即投递,内容是一条标注为"系统"的消息,例如"server-dev 已完成:……";它正在运行时排队,轮次结束后**合并成一条**投递。
- 每个事件只投递一次;投递结果不明时不重发,标记为待确认。
- 每个任务的唤醒次数有上限(默认 30),防止陷入循环。达到上限后任务转为"等待我"。

### 6.6 限额

| 层级 | 限制 | 超出时 |
|---|---|---|
| 全局 | `max_agents_total` | 排队 |
| 项目组 | `max_concurrent_tasks` | 新任务排队 |
| 任务 | `max_workers`;分派总数、失败的分派数、唤醒次数、费用上限 | 分派排队;其余情况暂停任务,等我决定 |
| 成员 | `max_instances` | 排队 |
| 能力工具 | `max_calls_per_task`;`timeout_minutes`(可选,默认不限时) | 返回错误或超时 |
| 深度 | 成员不能再分派;执行工具请求时不能再调用能力工具 | 工具不提供 |

费用只能在 agent 通过 `usage_update` 报告时统计,因为 ACP 没有预算控制。超出上限时暂停而不是失败,这一点借鉴 CMA。

### 6.7 授权与问题的路由

| 来源 | 类型 | 处理 |
|---|---|---|
| 成员 | 授权请求(执行命令、改文件) | 成员的 `auto_approve`、`auto_approve_commands` → 推送给我(App、ntfy)。superagent 不能批准 |
| 成员 | 问题(elicitation,或 `report` 为 blocked) | 同时交给我和 superagent(唤醒),先回答的生效 |
| 成员 | 能力工具调用 | 系统直接派发 |
| superagent | 编排工具调用 | 系统直接放行,由限额和状态机约束 |
| superagent | 追加目录、提交计划、提出合并 | 我审批 |

"先回答的生效"沿用 acp-mux 现有的多端授权机制。

### 6.8 工作区

#### 6.8.1 三层划分

| 层 | 内容 | 写入方式 |
|---|---|---|
| 全局 | 全局记忆:偏好类、与任何项目组和任务无关的内容 | 我审阅后写入 |
| 项目组 | 项目组记忆(这组 agent 干过的活沉淀下来的知识)、构建缓存 | 记忆由我审阅后写入;缓存不是数据,可以随时清理 |
| 任务 | 共享文件(`PLAN.md`、各成员的产出)、各成员的 worktree 和分支、草稿、会话记录导出、检查点 | 任务进行中写入 |

```
<数据目录>/
├─ state.sqlite                          当前状态、业务事件、轮次和工具调用索引、会话快照(第 6.11 节)
├─ memory/                               全局记忆(Git 仓库)
└─ teams/<项目组>/
   ├─ memory/                            项目组记忆(Git 仓库)
   ├─ homes/<成员>/                      成员运行目录,系统生成:设置、凭据链接;原生加载模式下链接该成员的技能(第 7.1.2 节)
   ├─ cache/<成员>-<实例>/               构建缓存,跨任务复用
   └─ tasks/<任务>/
      ├─ PLAN.md、<成员>.<名称>.*        任务共享文件,本任务的 agent 可读写
      ├─ worktrees/<成员>-<实例>/        分支 banzi/<项目组>/<任务>/<成员>-<实例>
      ├─ scratch/<成员>-<实例>/          草稿
      └─ records/                        原始消息流、可读记录、检查点索引(第 6.11 节)

已登记的源码路径在数据目录之外,按路径和成员的配置只读或直接写(6.8.4)
```

**对应到 ACP:**
- 会话的工作目录(`cwd`):worktree 模式下是任务目录中该成员的 worktree;直接写入和只读模式下是源码路径本身。
- 通过 `additionalDirectories` 加入的目录:任务的共享文件目录,以及成员 `read` 中列出的路径。
- 可写范围:由各 agent 的沙箱配置限制,隔离程度见第 11 节。

#### 6.8.2 任务共享文件

| 要分享的内容 | 放在哪 | 别人怎么知道 |
|---|---|---|
| 本次任务的产出(接口草案、调研结论、测试报告) | 任务目录,文件名以成员名开头 | `report` 附上路径;superagent 把路径写进其他分派的任务说明,或用 `send_message` 转告正在运行的成员 |
| 各方要遵守的约定(字段名、接口格式、分工) | 任务目录的 `PLAN.md` | superagent 用 `shared_write` 写入;分派时系统自动把这个文件告诉每个成员 |
| 跨任务长期有用的知识 | 项目组记忆 | 成员用 `memory_propose` 提议,经我审阅后写入(第 8 节) |
| 代码改动 | 自己的分支(worktree 模式)或源码路径(直接写入模式) | 通过 `diff(分派)` 或 Git 分支查看 |

- 文件平铺,不按分派分子目录;本任务的 agent 都可以写整个任务目录。
- **文件名以成员名开头**(如 `server-dev.接口草案.md`),这条约定写进每个成员的任务说明,避免同名覆盖。
- **`PLAN.md` 受保护:** 只由 superagent 通过 `shared_write` 维护,系统保存一份副本;每次唤醒前检查哈希,被别人改动时提醒我和 superagent,并可以恢复。

#### 6.8.3 worktree 模式

**用的是 git worktree,不是 submodule。** worktree 是同一个仓库的多个工作目录:共用对象库和分支,各自有独立的文件、暂存区和当前分支。主仓库的工作目录完全不动,我检出的分支保持原样;主仓库里只多出 `.git/worktrees/` 下的元数据和 `banzi/*` 分支。submodule 是在仓库中嵌套引用另一个仓库,要修改主仓库的 `.gitmodules` 和提交内容,不适用。

```
git -C <源码路径> worktree add \
    <数据目录>/teams/<项目组>/tasks/<任务>/worktrees/<成员>-<实例> \
    -b banzi/<项目组>/<任务>/<成员>-<实例>  <基准分支>
```

- worktree 放在 banzi 的数据目录中,**不放在主仓库目录下面**,否则会作为未跟踪目录出现在我的 `git status` 里。
- Git 规定同一个分支同一时间只能被一个 worktree 检出;分支名中带上任务和成员实例,正好避开这个限制。
- 仓库使用 submodule 时,系统建好 worktree 后自动执行 `git submodule update --init`。
- 合并或放弃后,用 `git worktree remove` 删除目录,用 `git worktree prune` 清理元数据。
- Git 配置和 hooks 是所有 worktree 共用的,主仓库的 pre-commit 等 hook 在 agent 的 worktree 中同样会运行。

- **每个任务里,每个成员实例一个分支:**
  - 成员实例第一次参与某个任务时,系统在任务目录下新建 worktree,从基准分支(路径的当前分支,或任务指定的分支)新建分支 `banzi/<项目组>/<任务>/<成员>-<实例>`(统一放在 `banzi/` 下,不和我自己的分支混在一起);
  - 同一任务里派给这个成员实例的后续工作(例如审查后的修改)继续使用这个分支。
- **构建缓存按成员实例放在项目组层**(`cache/`),通过配置档的环境变量(例如 `CARGO_TARGET_DIR`)跨任务复用,新任务的 worktree 也能增量编译。
- **审阅改动:** 查看分支与基准分支的 diff,App 复用现有的 diff 界面。
- **合并:** superagent 调用 `propose_merge` → 我在 App 中确认 → 系统执行合并。有冲突时,交给某个成员处理,或由我自己处理。

#### 6.8.4 直接写入模式

适用于:目录不是 Git 仓库;改动要立即出现在主目录中(编辑器正在打开、开发服务器在监听);只改文档、配置这类小改动;仓库太大,开 worktree 并重新编译的代价太高。

- **独占租约:** 同一时间只有一个分派能直接写某个路径,其他需要直接写的分派排队,`status` 显示"等待写入权"。
- **审阅靠检查点:** 分派开始和结束时,用临时索引各记录一次工作区状态(不产生提交,不动我的分支和暂存区),二者的 diff 就是这次分派的改动。非 Git 目录无法记录检查点,只能依赖工具调用中附带的 diff。
- **我自己可能也在改:** 检查点 diff 包含这段时间内工作区的全部改动,界面上要说明。路径设置 `require_clean = true` 时,工作区有未提交改动就不发放写入权。
- **撤销:** 由我自己用 git 处理,系统不提供撤销功能。

#### 6.8.5 多任务隔离

| 层面 | 怎么隔离 | 是否完全隔离 |
|---|---|---|
| 代码改动(worktree 模式) | 每个任务里,每个成员实例一个 worktree 和一个分支 | 是 |
| 代码改动(直接写入模式) | 同一个路径同一时间只有一个分派能写,跨任务也一样;其他任务排队等待写入权 | 是,但会串行 |
| 任务共享文件 | 每个任务一个目录 `tasks/<任务>/` | 是 |
| 会话 | 每个任务一个 superagent 会话,每次分派一个成员会话,各自的工作目录指向本任务的 worktree | 是 |
| 能力工具 | 执行成员在本任务目录下也有自己的 worktree,检出调用方的快照 | 是 |
| 构建缓存 | 按成员实例放在项目组层,不同任务共用;同一实例同一时间只服务一个分派,不会并发写入。切换任务后缓存部分失效,但不会出错;Cargo、Gradle 本身也会给缓存目录加锁 | 共用但不冲突 |
| 项目组记忆 | 所有任务共用,只读;写入要走提议和审阅 | 共用但不冲突 |
| 合并回基准分支 | 各任务分别合并;后合并的可能与先合并的冲突,在合并时处理 | 合并时才会碰到 |

**worktree 管不到的共享外部资源:** 端口、本地数据库、模拟器、连着的测试手机、写到固定位置的临时文件。两个任务同时运行测试,可能在这些地方冲突。处理办法:
1. **通过能力工具串行使用:** 需要独占的资源做成能力工具,执行成员设为 `max_instances = 1`,不同任务的请求自动排队。例如"在测试手机上安装并运行"只交给一个设备成员。
2. **按任务分配独立的值:** 系统给每个会话注入 `BANZI_TASK_ID` 和按任务分配的端口段 `BANZI_PORT_BASE`。项目脚本据此决定端口号、数据库名、临时目录。这需要项目脚本配合读取,属于可以接受的手动约定。

更强的隔离(hooks 和 Git 配置也分开)可以改为每个任务独立克隆(`git clone --reference` 共享对象),首版不需要。

#### 6.8.6 生命周期

| 内容 | 保留多久 |
|---|---|
| 全局记忆、项目组记忆 | 长期,Git 管理 |
| 项目组的构建缓存 | 一直保留,超出 `cache_disk_limit_gb` 时按最久未用的顺序清理 |
| 任务共享文件、可读记录 `transcript.md` | 长期保留,作为任务沉淀;用 CLI 手动归档或删除 |
| 原始消息流 | 默认 90 天(可配置),之后删除;可读记录和各类索引仍保留 |
| 任务分支 | 合并后可删除;放弃的分支保留,用 CLI 手动清理 |
| 任务 worktree 目录 | 合并或放弃后删除(分支仍在) |
| 草稿 | 任务结束后清理 |
| 直接写入的检查点 | 保留 7 天 |

### 6.9 动态追加目录

- **依据:** ACP v1 的稳定字段 `additionalDirectories`,可以用在 `session/new`、`session/load`、`session/resume`、`session/fork` 中;agent 通过 `sessionCapabilities.additionalDirectories` 声明支持。load 或 resume 时,这个列表是会话新的完整目录列表,只要工作目录不变就可以和原来不同。已在本机 `agent-client-protocol-schema` 1.12.0 中核对。
- **做法:**
  - 改配置(登记路径、修改成员的可读范围)后热加载,对新会话生效;
  - superagent 用 `request_access` 申请,我在 App 中批准后,对该任务生效;
  - 对正在运行的会话,系统在空闲时带新列表重新 load 或 resume,再通知 agent。
- **规则:** 只能追加已登记的路径;superagent 只能申请,不能自己授权;目录列表随会话记录持久化。
- **agent 不支持时:** 只读需求用消息告知 agent 可以查阅的路径(只是约定,不是授权);可写需求新建会话并交接摘要,需要我确认。

### 6.10 控制权与介入

- 每个成员会话都是普通会话,所有客户端都能实时查看、审批和发消息。
- **插话:** 我给成员发的消息照常送达,系统同时唤醒 superagent,告诉它"你对 server-dev 说了……"。
- **接管:** 会话标记为"用户接管",期间 superagent 对它的 `send_message` 和 `cancel` 返回错误;我交还后,系统唤醒 superagent,它可以读取接管期间的记录。
- **来源标注:** 每条消息在 `_meta` 中标注发送方(我、superagent、系统),界面上区分显示。
- **superagent 不看全文:** 它只拿结构化结果,需要时再调用 `read_transcript` 读取一部分记录,避免上下文被撑满。

### 6.11 运行轨迹与调用记录

banzi 处在所有 agent 和客户端中间,每条 ACP 消息都经过它,因此不需要 agent 配合就能完整记录。存储分三类:**结构化记录存 SQLite,原始消息流按会话存成压缩的 NDJSON 文件,任务结束时生成一份可读记录。**

**数据与用途:**

| 数据 | 来源 | 用途 |
|---|---|---|
| 会话快照 | `session/update` 合并后的结果(acp-mux 现有的快照,有损) | App 打开会话时重放、历史分页 |
| 原始消息流 | banzi 与 agent 之间双向的每条 ACP 消息,带时间戳(无损) | 排查问题、完整还原轨迹 |
| 业务事件 | banzi 自己产生:任务和分派的状态变化、审批(谁、何时、选了什么)、唤醒、能力工具请求、写入租约、合并、配置变化 | 任务树、审计、统计 |
| 轮次索引 | 从消息流提取:每轮的起止时间、发起方、结束原因、token 和费用、工具调用数、改动文件数、在原始记录中的位置 | 轨迹时间线、费用统计 |
| 工具调用索引 | 从消息流提取:每次工具调用的类型、标题、状态、起止时间(不含输出) | 统计(如哪类命令最常失败)、定位到原始记录 |
| 技能加载记录 | 从消息流识别技能中心的工具调用:名称、版本、成员、任务 | 版本追查、使用统计 |
| agent 进程日志 | agent 进程的标准错误输出 | 排查 agent 本身的问题 |

**存储位置:**

```
<数据目录>/
├─ state.sqlite
│   ├─ tasks、assignments、tool_requests、sessions     当前状态
│   ├─ events            追加式业务事件
│   ├─ turns             轮次索引
│   ├─ tool_calls        工具调用索引(不含输出)
│   ├─ skill_loads       技能加载记录
│   └─ snapshot_entries  会话快照,按条目存储,支持分页
├─ teams/<项目组>/tasks/<任务>/records/
│   ├─ sessions/<会话>.ndjson.zst   原始 ACP 消息,会话结束后压缩
│   ├─ transcript.md                任务结束时生成的可读记录
│   └─ manifest.json                包含的会话、轮次、时间范围
├─ sessions/<会话>/                 不属于任何任务的会话(例如在 Zed 中直接和成员对话)
└─ logs/
    ├─ banzi.log
    └─ agents/<成员>.log            agent 进程的标准错误输出,按大小轮转
```

原始记录每行一条消息,例如 `{"ts":"2026-11-11T10:02:03.123Z","dir":"to_agent","msg":{...}}`。

**规则:**
- **只在 agent 一侧记录原始消息。** 同一条更新会分发给多个客户端,在客户端一侧记录会重复;客户端发起的操作(谁发了消息、谁批准了授权)记在 `events` 表。
- **写入不阻塞转发。** 每个会话一个异步写入器,每轮结束时落盘;daemon 崩溃时,最多丢失最后一轮中还没写入的部分。索引在消息流经过时顺便提取;工具的输出不进数据库,只记录它在原始文件中的位置。
- **会话结束后压缩原始记录。** 体积在阶段 1 实测,再决定 90 天的默认保留期是否合适。
- **会话快照存 SQLite,** 即旧需求 M2 的持久化,按条目存储,正好支持现有的历史分页。

**查看与使用:**
- App:任务的轨迹时间线(superagent 的每一轮、各次分派、成员的轮次、工具请求、审批),每一项都能展开到对应会话。
- CLI:`banzi tasks trace <任务>` 打印时间线;`banzi sessions log <会话> --raw` 输出原始消息,方便用 `jq` 查询;`banzi tasks export <任务>` 导出整个任务的记录。
- 记忆管理员读取 `transcript.md`,不读原始记录。
- 费用按任务、成员、项目组汇总 `turns` 表。

**隐私:** 工具输出中可能出现密钥。单用户场景下,存储时不做脱敏,文件和数据库权限为 0600;导出(`tasks export`、写入记忆提议)时沿用第 8.5 节的密钥扫描。

### 6.12 异常与恢复

**基本思路:** agent 进程是 daemon 的子进程,通过标准输入输出与 daemon 通信。daemon 崩溃时管道断开,正在运行的 agent 也会退出,进行中的那一轮会丢失。**不做"daemon 崩溃时 agent 继续存活"**:那需要为每个 agent 加一个独立的托管进程,在 daemon 不在时缓存输出,复杂度高,列为以后的可选项。重点放在崩溃后能恢复:
1. 由 systemd 或 launchd 自动拉起 daemon;
2. 状态都在 SQLite(WAL 模式)中,所有副作用按"先记录意图,再执行动作"的顺序进行;
3. 重启后按固定步骤清理和核对;
4. 借助 agent 自己保存的会话,通过 `session/load` 重新加载,接着工作。

**场景:**

| 场景 | 处理 |
|---|---|
| daemon 崩溃、被杀、被系统因内存不足结束 | systemd `Restart=on-failure` / launchd `KeepAlive` 自动拉起,然后执行下面的恢复步骤 |
| 连续崩溃 | 限制重启次数(如 5 分钟内 3 次),超过后不再重启;由 systemd 的 `OnFailure=` 调用一个小脚本发 ntfy 通知,因为这时 daemon 自己发不了通知 |
| 主动重启或升级 | `banzi restart`:不再接受新的轮次,把日志和快照落盘后退出;`banzi restart --drain`:等所有 agent 空闲后再重启 |
| 机器重启、断电 | 同"崩溃";SQLite 使用 WAL 模式保证一致,最多丢失最后几个事务 |
| 单个 agent 进程崩溃(daemon 正常) | 该成员进行中的分派标记为"已中断",唤醒 superagent;下次分派时重新启动进程,能加载旧会话就接着用 |
| MCP 转接程序与 daemon 断开 | 转接程序短暂重试后退出,agent 那边表现为工具调用失败;daemon 恢复后通过重新加载会话解决 |
| 磁盘写满 | 原始消息日志写不进去时停止记录原始日志,agent 继续运行,并发通知;SQLite 写不进去时拒绝新任务,并发通知 |
| 客户端断开 | App 沿用现有的自动重连;Zed 的桥接程序在 60 秒内反复重连,连上后重新加载会话,超时才退出并报错 |

**重启后的恢复步骤:**
1. 打开 SQLite 并加载配置。
2. **清理残留进程:** Linux 上启动 agent 时设置 `PR_SET_PDEATHSIG`,daemon 退出时 agent 自动跟着退出;macOS 没有这个机制,daemon 启动时按 SQLite 中记录的进程号和启动时间结束上一次留下的 agent 进程(比对启动时间,避免进程号被复用后误杀)。
3. **核对每一个副作用:**
   - 写入租约全部释放;
   - 只建了一半的 worktree 执行 `git worktree prune`,再按记录核对目录;
   - 删除临时索引文件;
   - 执行到一半的合并:检查基准分支是否已经包含任务分支的提交,据此标记为完成或失败,不重新执行;
   - 截断原始日志末尾不完整的一行。
4. **标记中断:** 运行中的分派和工具请求标记为"已中断",对应任务转为"等待我"。
5. **恢复会话:**
   - 默认等我确认:App 和 `banzi status` 中列出被中断的任务;我选择恢复(或执行 `banzi recover <任务>`)后,系统重新启动 superagent 和相关成员的进程,用 `session/load` 加载旧会话,再发一条恢复说明:"系统在某时某刻重启,上一轮中断于……;worktree 中的改动都在,请先检查状态再继续;中断前执行的推送等操作结果未知,请先确认。"
   - 配置 `auto_resume = true` 时自动恢复。但同一个任务 10 分钟内被中断两次时,仍然停下等我,避免"恢复 → 再次崩溃"的循环。
6. **发通知:** "banzi 已重启,有 N 个任务被中断"。

**agent 不支持加载旧会话时:** 新建会话,由系统根据原始消息日志整理一份交接摘要发给它,内容包括分派说明、最近几轮做了什么、当前改动了哪些文件。会损失一部分上下文,多消耗一些 token,但任务可以继续。无论哪种情况,banzi 自己保存的会话快照和原始日志都在,App 里照样能查看中断前的历史。

**不会丢的和可能丢的:**

| 不会丢 | 可能丢 |
|---|---|
| 任务、分派、审批、事件等全部结构化状态 | 中断那一轮里 agent 正在进行的思考和工具调用 |
| worktree 和直接写入路径中已经改动的文件 | 原始日志中最后一轮还没落盘的部分 |
| 会话快照、已落盘的原始日志 | agent 中断前已经发出、但结果未知的外部操作(如推送),需要它恢复后自己确认 |
| 记忆、配置、技能缓存 | — |

### 6.13 熔断

agent 出现异常时,自动停止继续派活或重试,避免一直失败、一直花钱,也避免失败连锁扩散。它和限额(第 6.6 节,事先定好的额度)、异常与恢复(第 6.12 节,daemon 退出后的恢复)互相补充。

**首版只覆盖崩溃和能力工具失败:**

| 对象 | 触发条件 | 熔断后 |
|---|---|---|
| 成员进程崩溃 | 一定时间内多次崩溃(默认 10 分钟 3 次);启动失败(配置错误、适配器版本不对) | 不再重启该进程,派给它的分派排队并注明原因 |
| 能力工具失败 | 一定时间内多次失败(默认 30 分钟 3 次)。失败指:执行成员上报失败、执行成员崩溃、结果格式反复不合规;配置了超时的工具,超时也算失败 | 之后的调用立即返回"工具暂时不可用"及原因,不再派发 |

**不做卡住检测:** 有的编译本来就要很长时间,按"多久没有输出"判断卡住会误伤正常的长任务。能力工具的超时也因此改为可选,默认不限时。真卡住时,由我在 App 中手动停止。

**兜底:** 其他类型的反复失败(例如每一轮都报同样的错),由唤醒次数上限和任务内失败的分派数上限(第 6.6 节)约束,超过后任务转为"等待我",不会无限重试。

**状态:** 正常 → 异常达到阈值 → 熔断 → 冷却时间到 → 试探(只放行一次)→ 成功则恢复正常;失败则回到熔断,冷却时间翻倍,最长 `backoff_max_hours`(默认 4 小时)。启动失败通常需要我修配置,修好后手动重置。

**通知与可见性:**
- 每次熔断只通知我一次(ntfy,以及 App 的"需要我处理"),恢复时再通知一次。
- 熔断时唤醒 superagent 一次,例如"成员 builder 暂时不可用:10 分钟内崩溃 3 次";由它决定等待、改派,或者问我。系统不自动转派。
- 熔断和恢复写进业务事件(第 6.11 节)。
- App 的 agent 状态行显示"⛔ 熔断中 · 原因 · 预计恢复时间",并提供重置;CLI:`banzi breakers list`、`banzi breakers reset <对象>`。

以后再做的熔断见第 14 节:按引擎(登录过期、用量用完、服务过载)、会话层的死循环和重复错误、内存不足时停止启动新 agent、卡住检测。

## 7. 成员的封装

能注入什么、怎么注入,按可移植性分三层:

| 层 | 注入方式 | 内容 | 可移植性 |
|---|---|---|---|
| ACP 标准 | `session/new` 的 `mcpServers`、`additionalDirectories`;`set_mode`、`set_config_option`;首条 prompt | 系统的 MCP 服务、目录、权限模式、模型、角色和任务说明 | 三种引擎通用,是主干 |
| ACP 不稳定字段 | `systemPrompt`(由 `sessionCapabilities.systemPrompt` 声明) | 真正的系统提示词 | agent 支持时使用,否则退回首条 prompt |
| 进程级 | 每个成员一个运行目录,作为 agent 的配置目录(`CLAUDE_CONFIG_DIR`、`CODEX_HOME`);worktree 中的 `AGENTS.md` | agent 自己的设置、沙箱和权限规则、登录凭据链接、隔离原生记忆;原生加载模式下的技能链接 | 每种引擎一个小适配器 |

- **每个成员一个 agent 进程。** 同一成员的多个实例共用这个进程(一个进程承载多个会话)。acp-mux 已经按"名称 + 关键环境变量"区分 agent 进程,可以直接沿用。
- **跨引擎通用的能力做成 MCP 服务。** 技能只负责"怎么做",不提供工具。
- **长期规则要双保险:** 首条 prompt 中的内容可能在上下文压缩时丢失,所以要同时写进 `AGENTS.md`(或 `systemPrompt`),并提供 `team_info` 工具供中途重新读取。
- **适配 Claude Code 和 Codex 两种引擎。** 每种引擎一个适配器,负责配置目录、沙箱和权限规则、工具关闭、原生记忆隔离等差异。先用 Claude Code 打通全流程,再接入 Codex。

### 7.1 技能

**方案:** 技能采用[《Skill 中心设计方案》](../../../../docs/archive/Skill%20中心设计方案-v1-2026-10-29.md):由技能中心统一管理,agent 通过技能中心本地 MCP 提供的 `search_skills`、`load_skill`、`resolve_rule` 按需检索、加载,并查询人为定义的规则。技能组织规范、规则数据、整包下发、自包含缓存、离线降级,都按该方案执行。

**技能中心是独立项目,和 banzi 分开开发,不在 banzi 的开发范围和排期内。** banzi 只把它当作外部依赖:直接使用它的本地 MCP 和 skillctl,自己不实现技能的检索、拉取和缓存。两个项目之间的约定,只有本节末尾列出的接口需求。

**为什么要按成员控制:** 职责不同,需要的方法不同;而且技能的说明会进入 agent 的上下文,无关的技能越多,越容易在错误的时候调用错误的技能。

#### 7.1.1 技能中心可用时:注入它的本地 MCP

- **注入:** 系统创建成员会话时,在 `session/new` 的 `mcpServers` 中加入技能中心的本地 MCP,和 banzi 自己的 MCP 服务并列。启动参数(或环境变量)中带上该成员的技能范围 `skill_scope`(标签、项目、技能名),成员只能检索和加载范围内的技能。
- **superagent:** 同样注入,范围是各成员范围的合集,加上它自己的范围。`list_agents` 返回每个成员的技能范围,供它规划时决定"谁用哪个技能"。
- **预加载:** 成员配置中的 `skills`,以及 superagent 分派时用 `assign(..., skills=[...])` 指定的技能(必须在成员范围内),由系统在分派开始前调用 `skillctl load <名称> --json`,把入口 SKILL.md 的正文和本地路径写进首条 prompt。关键技能因此不依赖成员自己去检索,用来缓解方案中最大的风险"入口漏触发"。
- **技能拉取的位置:** banzi 所在主机上,技能中心本地 MCP 的缓存目录(默认 `~/.skill-cache/`,每个入口 skill 一个自包含的包 `<名称>@<版本>/`)。本机所有会话共用,不放进仓库、worktree、任务目录,也不放进成员运行目录的原生技能目录,以免被当作原生技能自动加载。下载、校验、解压都由技能中心一侧完成,banzi 不写这个目录。缓存目录由 banzi 在启动本地 MCP 和调用 skillctl 时统一传入(接口需求第 5 点)。
- **访问缓存:** `load_skill` 返回的是缓存中的路径,成员要读取依赖、运行脚本,所以系统把整个缓存目录以只读方式加入每个会话的 `additionalDirectories`。脚本的输出写到 worktree 或草稿目录,不写进缓存。
- **范围控制的边界:** 范围管的是检索和加载;缓存目录对所有会话可读,按路径直接读取可以看到别的成员加载过的技能。技能范围的目的是让 agent 不选错、上下文干净,不是保密,单用户场景下可以接受。
- **版本记录:** 每次分派实际加载的技能版本写进任务记录,方便追查。
- **入口提示:** 技能中心 MCP 的 instructions、banzi 生成的首条 prompt、项目组规则,三处都写明"开始专项任务前先检索技能"。
- **使用记录:** banzi 是 agent 的 ACP 客户端,能在会话的消息流中看到每次工具调用。系统把调用技能中心工具的记录(成员、任务、参数、结果摘要)写进操作记录,不需要技能中心配合。

#### 7.1.2 技能中心可用之前:原生加载

- 系统为每个成员生成运行目录,其中的原生技能目录只链接该成员的技能:本地技能库 `~/.config/banzi/skills/` 中,名称在成员 `skills` 中、或标签匹配 `skill_scope` 的技能。
- 技能挂在进程的配置目录上,所以只能按成员控制,不能按单次分派调整;修改后,在该成员空闲时重启它的进程生效。
- 这个模式下没有规则查询(`resolve_rule`)。
- 技能中心可用后,把配置中的 `[skills] mode` 改为 `center` 即可切换,成员的配置不用改。

#### 7.1.3 两种模式都要注意

- **仓库内的原生技能**(如 `.claude/skills/`)会被所有在这个仓库里工作的成员加载。banzi 管理的仓库不放技能;能否关闭这类加载需实测。
- **通过 MCP 获取技能的触发效果**是第 9.3 节的实测项,需要和原生加载对比。效果明显不足时,可以对个别关键技能同时使用原生加载。

#### 7.1.4 对技能中心项目的接口需求

| # | 需求 | 用途 |
|---|---|---|
| 1 | 本地 MCP 支持通过启动参数或环境变量限定范围(标签、项目、技能名);范围外的技能检索不到,也加载不了 | 按成员控制 |
| 2 | `skillctl load <名称> [--version] --json` 的输出和 `load_skill` 一致 | 分派前预加载 |
| 3 | `load_skill` 和 `skillctl load` 返回前,按 `.manifest.json` 校验缓存,被改动过就重新解压 | agent 和缓存属于同一个系统用户,缓存的只读只是约定 |
| 4 | 每个会话一个本地 MCP 实例,多个实例同时运行时可以安全共享缓存(方案中的文件锁和原子替换) | banzi 为每个会话注入一个实例 |
| 5 | 本地 MCP 和 skillctl 支持通过参数或环境变量指定缓存目录;清理旧版本时不删除近期使用过的版本 | banzi 统一传入缓存目录,保证三方一致;避免任务进行中路径消失 |

banzi 只依赖以上五点,外加三个工具的名称和参数。技能中心的其他部分(HTTP 接口、包格式、检索算法)变化时,banzi 不需要跟着改。

#### 7.1.5 几类内容的分工

| | 是什么 | 谁来写 | 怎么用 |
|---|---|---|---|
| 技能 | 做事的方法和流程 | 我,在技能中心维护(可用之前在本地技能库) | 按成员范围检索,按需加载或预加载 |
| 规则 | 人为定义的查找表,例如"某平台对应哪台远程服务器" | 我,在技能中心维护 | `resolve_rule` 运行时查询,模型只拿结果 |
| 项目组配置 | banzi 运行所需的环境数据:路径、命令、成员、权限 | 我,在 banzi 配置文件中维护 | 系统使用;成员通过 `team_info` 读取 |
| 能力工具 | 把活交给另一个成员,自己只拿结果 | 项目组配置 | 按成员配置,superagent 可以收窄 |
| 记忆 | 学到的事实和经验 | 提议后经我审阅 | 全局、项目组 |

以后记忆管理员发现反复出现的做法时,可以提议整理成新技能,经我审阅后发布到技能中心(阶段 4)。

## 8. 记忆

### 8.1 两层记忆和任务数据

| 层 | 内容 | 注入范围 |
|---|---|---|
| 全局记忆 | 偏好类、与任何项目组和任务无关的内容 | 所有项目组的所有会话 |
| 项目组记忆 | 这组 agent 干过的活沉淀下来的知识:项目知识、经验、决策、成员表现(供 superagent 选人参考) | 本项目组的会话 |
| 任务数据 | 任务共享文件、会话记录、分支 | 不是记忆,不直接注入其他任务;只作为提炼记忆的原始材料 |

- 不同项目组的记忆互不可见。某条知识对所有项目组都有用时,可以经我审阅提升为全局记忆。
- **和配置的边界:** 配置是我写的、权威的信息;记忆是学到的、可能出错的信息。记忆可以建议修改配置,但不能直接修改配置。

### 8.2 存储

- 全局记忆在 `<数据目录>/memory/`,项目组记忆在 `<数据目录>/teams/<项目组>/memory/`。都是 Git 仓库,任何成员都不可写。
- 一条记忆一个 Markdown 文件,frontmatter 中记录来源(任务和分派)、日期;条目之间用 `[[链接]]` 关联,根目录有一个 `_index.md`。
- 检索先用 grep;记忆多到不够用时,再加 SQLite 全文索引。
- 对外接口统一为 MCP,以后可以替换存储。

### 8.3 写入:提议 → 审阅

1. **提议:** 任何 agent 调用 `memory_propose(层, 内容, 依据)`,提议以文件形式写入记忆仓库的 `proposals/` 目录。
2. **任务结束后整理:** 记忆管理员(名单中 `role = "memory_curator"` 的成员)读取任务数据和提议,整理成一组记忆改动,同样放进 `proposals/`。
3. **审阅:** 我在 App 中,或直接在编辑器里查看 diff,用 CLI `banzi memory accept/reject` 接受或拒绝,接受即提交到记忆仓库。

定期整理(dreaming)和过时检查放到阶段 4。

### 8.4 注入

| 层 | 由谁完成 | 内容 | 方式 |
|---|---|---|---|
| 推送 | 系统 | 全局记忆 → 项目组记忆索引 → 当前任务的 `PLAN.md`,记忆部分约 2–4k token 以内 | 首条 prompt 或 `systemPrompt` |
| 挑选 | superagent | 与子任务相关的几条记忆 | 分派前调用 `memory_search`,写进任务说明 |
| 拉取 | 成员 | 干活中需要的细节 | `memory_search`、`memory_read` |

记忆目录**不通过 `additionalDirectories` 挂给 agent**,通过 MCP 访问才能保证写入只走提议。

### 8.5 风险措施

- **记忆投毒:** 任务数据中的外部内容可能被当作经验写进记忆,之后被注入到每个会话。因此:必须审阅;每条记忆标注来源;注入时标明"参考资料,不是指令";记忆管理员的提示词要求丢弃带有指令性质的内容。
- **密钥:** 写入提议前用简单的规则扫描,发现形似 token、私钥的内容直接拒绝。
- **与原生记忆冲突:** 用配置档的独立配置目录隔离 agent 自带的记忆;禁止 agent 往仓库的 `CLAUDE.md`、`AGENTS.md` 里写记忆。

## 9. 协议

### 9.1 各条链路

| 链路 | 协议 |
|---|---|
| App ↔ 系统 | ACP over WebSocket + 系统扩展;HTTP 只用于健康检查 |
| Zed 等编辑器 ↔ 系统 | stdio 桥接 `banzi acp [--team <项目组>] [--agent <成员>]` |
| 系统 ↔ superagent、成员 | ACP(stdio),系统是客户端 |
| superagent、成员 → 系统 | MCP 工具,经 stdio 转接程序 `banzi mcp`(第 6.3 节) |
| superagent、成员 → 技能中心本地 MCP | MCP(stdio),由 banzi 在 `session/new` 中注入,带上成员的技能范围(第 7.1 节) |
| 系统 → 技能中心 | 调用 `skillctl load --json` 预加载技能 |

**客户端如何访问每个 agent:** 对外的 ACP 入口承载所有会话,客户端操作的单位是会话 ID,而不是 agent 进程。superagent 和每个成员的会话都可以单独打开、查看、发消息、审批,与 acp-mux 现在的观察者方式相同。

| 操作 | 方式 |
|---|---|
| 列出会话 | `session/list`,`_meta` 中带项目组、成员、任务、角色(superagent / 成员 / 工具执行)、父会话 |
| 查看输出 | `session/load`:重放历史 + 实时消息流 |
| 发消息 | `session/prompt`:系统转发给对应进程,并按第 6.10 节的控制权规则通知 superagent |
| 审批 | 正在观察的客户端收到授权请求,先回答的生效 |
| 停止、接管 | `session/cancel`;系统扩展 `sessions/take_over`、`sessions/hand_back` |
| 直接新建某个成员的会话 | App 在 `_meta` 中指定项目组和成员;Zed 通过桥接参数 `--team`、`--agent` 指定 |

- **App:** 所有会话在同一个列表里,按"项目组 → 任务"分组,成员会话缩进显示在对应 superagent 的下方,带角色标记。
- **Zed:** 用来和 superagent 或指定成员对话。成员会话的标题带成员名前缀(例如"server-dev · 修复登录问题");worktree 中的会话可能不出现在 Zed 的项目历史里,查看成员会话以 App 为准。

### 9.2 系统扩展

命名空间为 `_banzi/`,不兼容旧的 `_zed.dev/acpMux/`(系统和 App 一起升级)。

| 类别 | 方法(初稿) |
|---|---|
| 沿用 acp-mux | 历史分页、读文件、改名、会话变更通知、轮次状态、排队发送 |
| 项目组与成员 | `teams/list`、`teams/get`(只读) |
| 任务 | `tasks/create`(文字或模板)、`tasks/list`、`tasks/get`(任务树,含分派和工具请求)、`tasks/cancel`、`tasks/approve_plan`、通知 `tasks/updated` |
| 总览 | `board/get`(待我处理、任务列表、各 agent 的状态和当前活动、资源占用)、通知 `board/updated`(最多每秒一次,可见时订阅) |
| 控制权 | `sessions/take_over`、`sessions/hand_back` |
| 审批 | `access/decide`、`merge/decide`(待审事项在 `tasks/get` 中返回) |
| 工作区 | `workspace/browse`(任务共享文件) |
| 记忆 | `memory/proposals`、`memory/decide` |

### 9.3 需要实测的能力

阶段 1 实测两种引擎。结果决定每种引擎能被封装到什么程度。

| 能力 | Claude Code(claude-agent-acp) | Codex(codex-acp) |
|---|---|---|
| `session/new` 注入 MCP(stdio) | 待测 | 待测 |
| `additionalDirectories` | 待测 | 待测 |
| `systemPrompt`(不稳定) | 待测 | 待测 |
| `loadSession` / resume / `session/list` | 待测 | 待测 |
| agent 进程被结束后,用 `session/load` 加载旧会话能否保留上下文、接着工作 | 待测 | 待测 |
| daemon 退出(管道断开)后 agent 进程是否随之退出 | 待测 | 待测 |
| agent 进程崩溃时的表现(退出码、未完成请求返回的错误)| 待测 | 待测 |
| 权限模式、模型选择 | 待测 | 待测 |
| elicitation | 待测 | 待测 |
| `plan` 更新 | 待测 | 待测 |
| `usage_update` 及费用 | 待测 | 待测 |
| 授权请求中能否拿到完整命令(用于 `auto_approve_commands`) | 待测 | 待测 |
| 关闭指定工具(superagent 用) | 待测 | — |
| 沙箱限制写入路径 | 待测 | 待测 |
| 隔离原生记忆的方法 | 待测 | 待测 |
| 原生技能只从成员运行目录加载,不会从其他位置加载 | 待测 | 待测 |
| `session/new` 同时注入多个 MCP 服务(banzi 的、技能中心的) | 待测 | 待测 |
| 通过 MCP 获取技能时能否主动检索并使用(与原生技能对比触发情况) | 待测 | 待测 |
| 技能缓存目录以只读方式加入后,能否读取依赖并运行脚本 | 待测 | 待测 |
| 仓库内的技能能否关闭 | 待测 | 待测 |
| 独立配置目录下链接共享登录凭据(Linux、macOS 分别测) | 待测 | 待测 |

### 9.4 ACP 版本策略

- **只用 ACP v1。** 两侧都是 v1,继续原样转发。
- **v2 现状:** 实验性草案,放在单独的 `unstable_protocol_v2` 开关下,线上格式有意与 v1 不同;Zed 只在开启 acp-beta 时才先尝试 v2。已核对本机 `agent-client-protocol-schema` 1.12.0 和 Zed 代码。
- **不预先做版本转换层,** 只保持代码模块化:协议解析、会话模型、转发三部分分开。
- **需要时再支持 v2:** v2 定稿,或者用到的某个 agent 只支持 v2 时,再加转换层。届时需要注意的变化:`session/load` 改为 `session/resume` + `replayFrom`;`session/set_mode` 并入设置项;客户端不再提供 `fs/*`、`terminal/*`;子 agent 成为基础能力。

## 10. 客户端

- **Android App:** 主要客户端,和 banzi 分开开发(第 12.2 节)。界面方向见第 10.1 节,细节在 App 项目中设计。去掉 Zed 品牌;现有的会话页、授权、表单、diff、文件预览、多服务端、代理功能全部沿用。
- **Zed 和其他 ACP 编辑器:**

  ```json
  "agent_servers": {
    "banzi": { "command": "banzi", "args": ["acp", "--team", "zed"] },
    "banzi-reviewer": { "command": "banzi", "args": ["acp", "--team", "zed", "--agent", "reviewer"] }
  }
  ```

  和 superagent 新建一个对话,就是发起一个任务。SSH 远程项目会在远端主机上运行桥接命令,不需要特殊处理。
- **CLI:** `serve`、`acp`、`mcp`(转接程序)、`restart [--drain]`、`recover <任务>`、`breakers list/reset`、`status [--watch]`(在终端打印与 App 总览相同的一览表)、`devices add/list/revoke`、`teams check`、`tasks list/trace/cancel/archive/export`、`sessions log`、`memory accept/reject`。
- **网页:** 首版不做。

### 10.1 App 界面

> 本节只给出界面方向,作为 App 项目的输入;具体设计、需求和验收在 App 项目中完成(第 12.2 节)。**先做手机(小屏),平板布局之后再设计。**

**思路:** 首页是跨服务端、跨项目组的"总览";任务页以"成员状态面板"为核心;点任意一个 agent 就进入它的会话。视觉沿用现有 App 的 One Light / One Dark 配色和紧凑的信息密度。

**页面层级:**

```
总览(首页)
├─ 任务页 ── 状态 / 时间线 / 改动 / 文件
│    └─ 会话页(superagent 或任一成员,沿用现有会话页)
├─ 项目组页 ── 任务 / 成员 / 记忆
└─ 其他会话(不属于任务的直接对话)
服务端管理、设置:沿用现有入口
```

**总览:**

```
总览                                    进程 5/8 · 排队 1
────────────────────────────────────────────────────
需要我处理 (3)
 ⚠ 改名同步   授权:server-dev 执行 git push
 ? 发版检查   reviewer 提问:是否包含 hotfix 分支
 ✎ zed        记忆提议 2 条
────────────────────────────────────────────────────
运行中的任务
 改名同步 · zed                 执行中 18 分钟 · $0.42
   SA ●  server-dev ●  android-dev ◐  reviewer ○
 发版检查 · zed                 待批准计划
   SA ⏸
排队中 (1)    最近完成 (4)
────────────────────────────────────────────────────
项目组:zed · notes          其他会话 (2)          [+ 新建任务]
```

- **"需要我处理"在最上面,** 跨所有服务端汇总计划审批、授权、提问、追加目录、合并、记忆提议、`PLAN.md` 被改动的提醒。
- **每个任务一行,下面一条状态条,** 列出 superagent 和每个成员的状态。
- **右上角显示资源:** 进程数 / 上限、排队数。

**任务页"状态"标签页(成员状态面板):**

```
← 改名同步                     执行中 · 18 分钟 · $0.42
   计划 3/5 ▸ 当前:server-dev 实现 set_title 广播
 [状态]  时间线  改动  文件
────────────────────────────────────────────────────
superagent                  ● 等待成员结果 · 3 分钟前
  上一步:分派给 server-dev、reviewer
────────────────────────────────────────────────────
server-dev-1     ● 运行中  4:12   运行 cargo test -p acp_mux
  └ compile_system → builder-1    ● 执行中  1:05
android-dev-1    ◐ 等待工具结果    compile_system(app)
reviewer-1       ○ 排队            等 server-dev 完成
hotfix           ◐ 等待写入权      server 正被任务「发版检查」占用
────────────────────────────────────────────────────
待我处理 (1)
 ⚠ server-dev-1 授权:执行 git push        [允许] [拒绝]
```

- **每个 agent 一行:** 实例名、状态、本次持续时间、当前在做什么。"当前在做什么"由系统从消息流提取,取最近一次工具调用的标题;没有工具调用时显示"思考中"或"输出中"。
- **能力工具请求缩进显示在调用方下面。**
- **点任意一行进入该 agent 的会话页;** 授权可以直接在这一页处理。
- **其他标签页:** 时间线(第 6.11 节的轨迹)、改动(每个成员分支的 diff 和合并提议)、文件(任务共享文件)。

**状态符号**统一使用,一律配文字或无障碍标签,不只靠颜色区分:

| 符号 | 状态 |
|---|---|
| ● | 运行中 |
| ◐ | 等待(工具结果、写入权、成员结果) |
| ? | 受阻、提问 |
| ⚠ | 等待授权 |
| ○ | 排队 |
| ⏸ | 待批准计划、暂停 |
| ✓ | 完成 |
| ✕ | 失败、中断 |
| ⛔ | 熔断中(附原因和预计恢复时间) |

**会话页在现有基础上加三处:**
- 顶部一行显示角色(superagent / 成员 / 工具执行)和所属任务,点击返回任务页;
- 控制权提示条,例如"由 superagent 控制 · [接管]",接管后变为"你已接管 · [交还]";
- 消息来源标注(我、superagent、系统唤醒);成员会话的开头显示分派说明卡片,结尾显示 `report` 上报的结果卡片。

**平板:** 之后再设计。在此之前,平板沿用手机的单栏布局(现有 App 在宽屏上的列表-详情双栏可以暂时保留)。

**数据来源:**
- `board/get` 返回总览所需的全部数据;
- 通知 `board/updated` 在状态变化时推送,最多每秒一次,只在总览或任务页可见时订阅,沿用现有 App 的前后台策略;
- `tasks/get` 返回单个任务的状态面板、时间线、改动;
- 同时连接多台服务端时,App 在本地合并各服务端的数据,和现有会话列表的做法相同。

## 11. 安全

按第 1.3 节的威胁模型,分两部分。

**对外:一道门**
- 网关只监听本机,经 VPN 或 frp(HTTPS)访问。
- 设备令牌:`banzi devices add <名称>` 生成长随机令牌,输出二维码或 `banzi://add?url=…&token=…` 链接,App 扫码或点链接导入。系统只存哈希,可以吊销,不过期,不分权限。
- 沿用现有的全局失败限流;App 记录服务端 ID,地址指向另一台服务器时提示。
- 不细分权限,不做文件读取拒绝清单:持有令牌本来就能让 agent 执行任意命令,门内的细分不带来实际防护。

**对 agent:设计上的重点**
- 配置不能被 agent 修改(第 5.3 节)。
- 危险操作需要授权,superagent 不能代我批准(第 6.7 节)。
- 写代码默认在 worktree 中,合并需要我确认;直接写入有独占租约和检查点(第 6.8 节)。
- 记忆必须经我审阅,防止投毒(第 8.5 节)。
- 限额防止失控(第 6.6 节)。
- 隔离程度如实说明:

  | 级别 | 做法 | 效果 | 版本 |
  |---|---|---|---|
  | 约定 | 提示词告诉 agent 工作范围 | 防误操作,不防越界 | 首版 |
  | agent 沙箱 | 通过配置档设置 Claude Code 的路径权限规则、Codex 的写入沙箱 | 多数情况下有效,各引擎不同 | 首版 |
  | 操作系统隔离 | 成员以独立的系统用户运行,或用容器 | 强制隔离 | 不做,需要时再加 |

**操作记录:** 授权回答、分派、工具请求、追加目录、接管、合并、记忆审阅,都写进 SQLite 和日志,不做专门的审计界面。

## 12. 实施计划

banzi 和 App 分成两条线开发。两者之间只通过接口文档约定:ACP + `_banzi/` 扩展(第 9 节)。

### 12.1 banzi(从 acp-mux 迁移)

| 阶段 | 内容 | 粗估 |
|---|---|---|
| 1 独立运行 | 迁出为独立仓库(`GPL-3.0-or-later`):替换 Zed 的 `paths` crate(许可证兼容,替换是为了与 Zed 代码库解耦),使用新的配置目录和协议命名空间;引擎、配置档、项目组配置和 `teams check`;系统自己启动 agent;stdio 桥接;SQLite 持久化(旧 M2);设备令牌;Claude Code 和 Codex 两个适配器及能力实测;**客户端接口文档第一版**(会话、设备、`_banzi/` 命名空间);**fake 环境**(banzi 加脚本化的假 agent,沿用 App 项目现有 fake 环境的思路,供 App 开发和测试) | 3–4 周 |
| 2 编排 | superagent(方案 A);编排、上报、能力工具的 MCP 转接程序;技能的原生加载(按成员链接本地技能库),技能中心可用后切换为注入其本地 MCP、用 skillctl 预加载;任务、分派、工具请求、唤醒、限额、控制权;任务工作区、worktree 和合并;直接写入的租约和检查点;计划审批;排队发送(旧 M4);运行记录(第 6.11 节);`board/*`、`tasks/*` 等扩展和 `banzi status`;ntfy 通知带点击链接(旧 M3 的服务端部分);**接口文档补充任务和总览部分** | 3–4 周 |
| 3 记忆 | 全局和项目组记忆仓库、MCP 读取和提议、推送注入、任务结束后整理、CLI 查看和接受或拒绝提议;接口文档补充记忆部分 | 1–2 周 |
| 4 以后 | 按需:第 14 节中被简化掉的功能;定期整理(dreaming);定时任务(旧 M6);未读、置顶、斜杠命令(旧 M4 其余部分);定制版 superagent | 视需要 |

banzi 开发期间不依赖 App:发起任务、查看状态、审批都可以通过 CLI(`banzi status`、`banzi tasks …`)和 Zed 完成。由于不做旧协议兼容,现有 App 在完成里程碑 A1 之前连不上 banzi。

### 12.2 App(单独开发)

App 的需求、设计和验收在 App 项目中按它的流程(`docs/requirements.md`、`issues/`)完成,以 banzi 的接口文档为准,在 fake 环境中开发和测试。下面只给出里程碑和对 banzi 的依赖:

| 里程碑 | 内容 | 依赖 banzi |
|---|---|---|
| A1 连上 banzi | 去 Zed 品牌;设备令牌导入;`_banzi/` 命名空间;现有会话页在 banzi 上可用 | 阶段 1 的接口文档和 fake 环境 |
| A2 总览与任务 | 总览、任务页成员状态面板、审批中心、接管和交还、会话页的角色和来源标注、新建任务;ntfy 通知跳转 | 阶段 2 的接口文档 |
| A3 记忆与配置 | 记忆提议的查看和审阅、项目组配置只读查看 | 阶段 3 的接口文档 |
| A4 平板 | 平板布局 | 无 |

App 各里程碑的工作量由 App 项目自己评估。

### 12.3 旧文档各项的去向

- M0(读文件保护)→ 取消,理由见第 11 节;
- M1(配对、设备凭据、权限范围)→ 简化为设备令牌,随 banzi 阶段 1 实现;App 侧随 A1;
- M2 → banzi 阶段 1;
- M3 → 服务端部分随 banzi 阶段 2,App 的跳转随 A2;M4 的排队发送 → banzi 阶段 2;M4 的其余部分 → banzi 阶段 4;
- M5 → worktree 模式改用分支 diff,检查点方案改用于直接写入模式的审阅(第 6.8.4 节)和能力工具的快照(第 6.3 节),随 banzi 阶段 2 实现;
- M6 的定时任务 → banzi 阶段 4,worktree 会话已由第 6.8 节覆盖。

**Zed fork 中的 acp-mux:** banzi 阶段 1 完成之前保持可用,只修缺陷;banzi 能够替代之后冻结,其中的会话不迁移。

banzi 的工作量按一人估算,包含测试;能力实测的结果可能带来偏差。

## 13. 风险

| 风险 | 应对 |
|---|---|
| Claude Code、Codex 的 ACP 适配器缺少关键能力(MCP 注入、关闭指定工具、追加目录等) | 阶段 1 先实测;缺失时用第 6.9、7 节的降级方案;必要时提前做定制版 superagent |
| superagent 拆分不当、陷入循环、费用失控 | 计划审批;限额;唤醒次数上限;超出费用上限时暂停 |
| 能力工具被滥用或调用过多 | 每个成员只开放需要的工具;每个任务的调用次数上限;不允许链式调用 |
| 审批请求过多 | 成员级的自动批准规则 |
| 资源不足(进程、磁盘) | 全局 agent 上限;项目组的并发任务数;缓存磁盘上限 |
| agent 越界操作 | 如实说明隔离级别;worktree 默认隔离代码改动;需要时再加操作系统隔离 |
| 记忆投毒 | 审阅、来源标注、注入时标明是参考资料 |
| 厂商修改配置格式或适配器 | 适配器固定版本,启动时检测能力 |
| 技能中心的接口变化 | banzi 只依赖第 7.1.4 节的五点和三个工具;其余部分变化不影响 banzi |
| 范围膨胀 | 以第 1.5 节的"不做"清单和第 1.4 节的简化原则为准 |

## 14. 未决事项与可加回的功能

**未决事项:**

| # | 事项 | 建议 |
|---|---|---|
| 1 | 费用上限的默认值 | 阶段 2 实测费用后再定 |

开源前的整理事项(不影响开发):App 换掉 Zed 的 logo 和名称;遵守 sing-box 许可中"未经许可不得借用其名称"的附加条款;保留第三方许可声明。

**被简化掉、需要时可以加回的功能:**

| 功能 | 加回的时机 |
|---|---|
| 配对码、按设备的权限范围 | 有其他人需要访问时 |
| 网页客户端 | 需要在没装 App 的设备上使用时 |
| 能力工具由 superagent 逐次决定、阻塞等待、MCP over ACP、由系统直接执行固定命令 | 出现昂贵或有副作用的工具;agent 支持 MCP over ACP;有不需要模型理解的简单工具时 |
| 直接写入的按子目录并行、撤销功能 | 直接写入的冲突变多时 |
| 记忆全文索引、定期整理、过时检查 | 记忆多到 grep 不够用时 |
| ACP v2 | 满足第 9.4 节的条件时 |
| Zed 中 worktree 会话的归类显示 | 主要在 Zed 中查看成员会话时 |
| 操作系统级隔离 | agent 越界造成实际问题时 |
| OpenCode 等其他引擎 | 需要用到时 |
| 按引擎熔断(登录过期、用量用完、服务过载;需要适配器识别错误类型) | 这类失败频繁发生时 |
| 会话层熔断:死循环、同一错误重复 | 出现 agent 反复做同一件事的情况时 |
| 内存不足时停止启动新 agent | 遇到内存压力时 |
| 卡住检测 | 能找到不误伤长时间编译的判断方法时 |

## 15. 参考资料

- T3 Code:https://github.com/pingdotgg/t3code (远程访问、检查点、worktree)
- OpenMausBot:https://github.com/milind-soni/OpenMausBot ,提交 `3f81576`(`docs/specs/steer-vs-queue.md`、`docs/approval-levels.md`、`docs/runtime-contract.md` 的唤醒模型、`docs/routine-schedules.md`)
- DeepSeek dsh-superagent-prototype:https://github.com/deepseek-ai/dsh-superagent-prototype (结构化上报、并发槽位、"目录隔离不是安全边界")
- Claude Managed Agents dreaming cookbook:https://platform.claude.com/cookbook/managed-agents-cma-dreaming-with-a-dynamic-workflow (由 agent 编排的动态工作流、记忆整理、预算暂停、记忆文件格式)
- ACP 规范:本机 `agent-client-protocol-schema` 1.12.0(`additionalDirectories`、`systemPrompt`、MCP over ACP、v2 草案)
- 技能中心:[《Skill 中心设计方案》](../../../../docs/archive/Skill%20中心设计方案-v1-2026-10-29.md)(2026-10-29)
- 现有实现:`zed-editor/crates/acp_mux`、`zed-acpmux-app/`;旧需求文档 [`zedmux-acpmux-next-requirements.md`](../../../../docs/zedmux-acpmux-next-requirements.md)

## 16. 变更记录

| 版本 | 日期 | 变更 |
|---|---|---|
| v0.1 | 2026-11-10 | 初稿:独立系统、superagent 与成员、项目配置、编排机制、记忆、协议、客户端、迁移;随后补充多会话 ACP 入口、共享区与私有区、三种写入模式、任务共享文件平铺 |
| v0.2 | 2026-11-10 | "项目"改为"项目组";新增能力工具;工作区改为全局、项目组、任务三层;记忆改为全局和项目组两层 |
| v0.2.1 | 2026-11-10 | 对比工具的提供方式(MCP 与提示词清单 + CLI),增加 MCP over ACP |
| v0.2.2 | 2026-11-10 | 新增 ACP 版本策略 |
| v0.3 | 2026-11-10 | 明确"只有我自己使用"的前提,新增第 1.2–1.4 节(使用前提、威胁模型、简化原则)。按此简化:设备访问改为不分权限的设备令牌;取消读文件拒绝清单和阶段 0;配置只通过文件修改;不做协议兼容和 v2 转换层;网页首版不做;能力工具首版只做系统派发、stdio 转接、异步;直接写入只做独占租约;只保护 `PLAN.md`;限额简化;记忆首版不做索引和定期整理,用 CLI 审阅;先只适配 Claude Code。第 14 节列出可加回的功能;工作量从约 12–15 周降到约 8–11 周 |
| v0.3.1 | 2026-11-10 | 引擎范围改为 Claude Code 和 Codex(OpenCode 不在范围内);阶段 1 调为 4–5 周,总计约 9–12 周;许可证给出建议 |
| v0.3.2 | 2026-11-10 | 总体架构、概念层次、能力工具调用流程、任务和分派状态改用 Mermaid 绘制(已用 mermaid 12.3.0 渲染验证);目录树保留文本 |
| v0.3.3 | 2026-11-10 | 系统定名 banzi:替换文中的名称占位符,确定命令名、配置目录和协议命名空间;agent 的任务分支统一放在 `banzi/` 前缀下 |
| v0.3.4 | 2026-11-10 | 许可证定为 `GPL-3.0-or-later`(核心和 App);未决事项只剩费用上限的默认值 |
| v0.3.5 | 2026-11-10 | 新增第 7.1 节"技能":每个成员单独控制技能,系统生成成员运行目录(技能链接、设置、凭据链接);每个活跃成员一个进程;配置示例补充技能库、`[auth]`、各成员和 superagent 的技能;第 9.3 节增加 4 个实测项 |
| v0.3.6 | 2026-11-10 | 技能改为采用《Skill 中心设计方案》:banzi 承担本地 MCP 角色,提供 `search_skills`、`load_skill`、`resolve_rule`;按成员的技能范围(`skill_scope`)控制检索,分派时可预加载技能;技能中心建成前使用本地技能库模式;原生技能目录保持为空。同步更新配置示例、架构图、工具列表、实测项和阶段 2 |
| v0.3.7 | 2026-11-10 | 技能中心定为独立项目。banzi 改为直接注入技能中心的本地 MCP(带成员的技能范围),用 skillctl 预加载,从 ACP 消息流记录使用情况,不再自己实现技能获取;技能中心可用之前用原生加载;新增第 7.1.4 节,列出对技能中心项目的四点接口需求。同步更新配置、架构图、工具列表、协议链路、实测项、阶段 2 和风险 |
| v0.3.8 | 2026-11-10 | 第 7.1.1 节补充技能拉取的位置(本机共用的技能中心缓存目录)、范围控制的边界和版本记录;第 7.1.4 节增加第 5 点接口需求:缓存目录可指定、清理时保留近期使用的版本 |
| v0.3.9 | 2026-11-11 | 第 6.8.3 节写明使用 git worktree(不是 submodule)、创建命令和放置位置;新增第 6.8.5 节"多任务隔离",包括 worktree 管不到的共享外部资源及处理办法(能力工具串行、`BANZI_TASK_ID` 和端口段);原生命周期一节改为第 6.8.6 节 |
| v0.3.10 | 2026-11-11 | 新增第 6.11 节"运行轨迹与调用记录":结构化记录(业务事件、轮次和工具调用索引、技能加载、会话快照)存 SQLite;原始 ACP 消息按会话存压缩 NDJSON,放在任务的 records 目录,默认保留 90 天;任务结束生成可读记录;同步更新目录树和生命周期表 |
| v0.3.11 | 2026-11-11 | 新增第 10.1 节"App 界面":首页改为跨服务端、跨项目组的总览(待我处理、任务及成员状态条、资源占用),任务页以成员状态面板为核心,会话页加角色、控制权和消息来源;平板两栏或三栏;第 9.2 节增加 `board/*` 扩展;CLI 增加 `status` |
| v0.3.12 | 2026-11-11 | 首页确定为总览;App 小屏优先,平板布局之后再设计;banzi 和 App 分成两条线开发:第 12 节改为"实施计划",分为 banzi(阶段 1–4,新增接口文档和 fake 环境,App 相关内容移出,估算调为约 7–10 周)、App(里程碑 A1–A4,单独评估)和旧文档各项的去向 |
| v0.3.13 | 2026-11-11 | 新增第 6.12 节"异常与恢复":daemon 崩溃时 agent 随之退出(不做独立托管进程);由 systemd/launchd 拉起,按固定步骤清理残留进程、核对副作用、标记中断;默认等我确认后用 `session/load` 恢复,不支持时用交接摘要;配置增加 `[recovery]`,CLI 增加 `restart --drain`、`recover`,实测增加两项 |
| v0.3.14 | 2026-11-11 | 新增第 6.13 节"熔断":按引擎、成员进程、单个会话(卡住、死循环、重复错误)、能力工具、任务、全局资源六个层级熔断,冷却后试探恢复、失败加倍退避;每次熔断只通知一次,唤醒 superagent 一次由它决定;适配器负责错误分类。配置增加 `[breakers]`,状态符号增加 ⛔,CLI 增加 `breakers`,实测增加错误识别 |
| v0.3.15 | 2026-11-11 | 熔断首版收窄为成员进程崩溃和能力工具失败;不做卡住检测(编译可能很久),能力工具超时改为可选、默认不限时;任务限额增加失败的分派数作为兜底;其他熔断移入第 14 节"可加回的功能" |
