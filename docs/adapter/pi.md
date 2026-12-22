# banzi Pi 适配器方案设计（TS 边车 / 外置适配器协议 v4）

> 内置入口为 `banzi pi`，引擎配置为 `adapter = "pi"`。
> 实现基线：`@earendil-works/pi-coding-agent` `0.76.0`，外置适配器协议 v4。banzi 客户端协议为 v14。
> 上层文档：[方向讨论](../design/banzi-01-方向讨论.md)、[需求设计](../design/banzi-02-需求设计.md)（`R-ENG-6`、`R-ENG-8`、`R-ENG-9`、`R-ENG-10`、`R-ENG-11`、`R-ENG-14`、`R-SKILL-6`）、[方案设计与实现](../design/banzi-03-方案设计与实现.md)、[会话事件模型](../design/banzi-05-会话事件模型.md)、[适配器协议](protocol.md)、[开发交接文档](../HANDOFF.md)。

---

## 1. 背景、现状与设计定位

### 1.1 banzi 当前进度基线

banzi 的引擎接入与核心基础设施现状如下：

- **统一会话事件模型（`banzi-05`）与协议迁移已完成**：内核、存储（SQLite v8）、banzi 协议 v7 与外置适配器协议 v2 已彻底脱离 ACP schema；ACP 仅保留在 `acp_bridge` 中做单向投影。
- **外置适配器通道已完备并有回归覆盖**：
  - banzi 侧通用外置适配器 `src/engine/external.rs`（`adapter = "external"`，协议版本 `ADAPTER_PROTOCOL_VERSION = 3`）已实现，覆盖 16MiB 帧限制、双向异步 JSON-RPC、权限/提问/工具并发等待与取消作废、stderr 轮转与进程组清理。
  - 参考实现 `banzi fake-agent`（`src/cli/fake_agent.rs`）与 8 项一致性检查工具 `banzi adapter-check`（`src/cli/adapter_check.rs`）均已实现并通过回归。
- **现有引擎状态**：`codex-app-server`、`agy-headless`、`fake`、`pi` 和 `external` 已接入。

### 1.2 为什么选择内置 Pi 子命令和 SDK 边车

接入 Pi 有三条备选路径：

| 方案 | 权限接入 | banzi 工具投递 | 上游改动 | 维护成本与评估 |
|---|---|---|---|---|
| Rust 内置适配器调 `pi --mode rpc` | Pi RPC 模式无原生审批协议，只能声明 `permission_requests = false` | 需额外部署/维护独立扩展文件并通过 RPC 转发 | 需改 `config`、`engine/mod.rs` 并维护 Rust 翻译层 | 权限缺失，无法纳入 banzi 统一授权与规则文件保护 |
| Rust 内置适配器 + 自定义扩展桥 | 仍需在 TS 扩展与 Rust 进程间二次设计私有通道 | 同上，多一跳进程/协议 | 高 | 复杂且重复造轮子 |
| **TS 薄边车（Pi SDK）通过 `banzi pi` 使用适配器协议 v4（本方案）** | **扩展 API `pi.on("tool_call")` 原生拦截，直接转发 `session/permission` 到 banzi 统一授权流** | **扩展 API `pi.registerTool` + `setActiveToolsByName`，原生 `InBand` 且支持 `live_tool_update`** | 复用现有适配器传输 | **薄封装，直接复用 Pi 官方 TypeScript SDK 类型与升级节奏，用 `banzi adapter-check` 直接验收** |

本方案的核心价值在于：

1. daemon 启动自身的 `pi` 子命令，通过既有的适配器协议 v4 与每个实例通信。
2. **原生 `InBand` 工具与动态工具表热更新**：利用 Pi SDK 的内联扩展注册 banzi 工具，调用经 `session/tool_call` 直连，不需要 `banzi mcp` 转接进程和凭据，且 `session/set_tools` 可在不重启会话的情况下生效。
3. **按模式和角色应用工具权限**：在 Pi 工具执行前挂一个很薄的 `tool_call` 拦截扩展，普通执行成员默认以 `full-access` 使用全部内置工具。需要授权时，将 Pi 内置工具归一为 banzi 的 `ToolAction`，经 `session/permission` 交由 `Orchestrator::authorize` 统一裁决（包括 `worktree`/`read`/`direct` 默认策略、成员覆盖规则、能力委派约束、`AGENTS.md`/`CLAUDE.md` 规则文件编辑拒绝、以及用户待处理项审批）。

### 1.3 与既有设计文档的差异

> SDK 方案已登记在 [HANDOFF 第 8 节](../HANDOFF.md#8-骨架对设计文档的解释补充和偏离)，并同步到需求与方案文档。

- **原文档假设（2026-11-13）**：假设对接 `pi --mode rpc`，因 Pi CLI/RPC 本身无权限控制，规定 `permission_requests = false`、"不为它开发权限功能"。
- **本方案演进**：改用 `@earendil-works/pi-coding-agent` TypeScript SDK 编写外置适配器边车后，Pi 的官方 Extension API 原生提供 `tool_call` 异步拦截钩子（支持 `{ block: true, reason }` 与原地修改 `event.input`）。边车**不在 Pi 内重新发明权限策略引擎**，只做几十行「工具调用 → `ToolAction` 归一 → 发 `session/permission` → 按 banzi 裁决放行/改参/拒绝」的协议透传。全部策略、状态和审批 UI 仍唯一留在 banzi 的 `Orchestrator::authorize`。
- **无审批退路**：带 `--no-permissions` 时声明 `permission_requests = false`。工具钩子仍检查禁用动作和已移除工具。只读范围同时关闭 `bash`，因为此模式没有 banzi 授权流判断命令是否只读。

---

## 2. 总体架构与数据流

### 2.1 进程与模块架构

```mermaid
flowchart LR
    subgraph banzi["banzi daemon (Rust)"]
        orch["Orchestrator<br/>授权策略 / 编排状态机 / 唤醒"]
        tools["tools::ToolService<br/>编排 / report / 命令 / 记忆工具"]
        router["Router<br/>会话流 / 快照 / 待处理项"]
        host["Host<br/>实例托管 / home / env"]
        ext["engine::external<br/>协议 v4 通用外置适配器"]
    end

    subgraph sidecar["banzi pi (内置 Node.js 与 SDK，每实例一个进程)"]
        rpc["JSON-RPC 2.0 传输层<br/>stdin/stdout NDJSON (≤16MiB)<br/>双向并发请求表 + stdout 隔离"]
        ctrl["会话控制器<br/>initialize / start / prompt / cancel<br/>set_model / set_thinking / set_tools / shutdown"]
        trans["事件翻译器 (纯函数)<br/>Pi AgentSessionEvent → banzi EventPayload"]
        norm["动作归一器 (纯函数)<br/>Pi ToolCall → banzi ToolAction<br/>deny_actions → 禁用工具集"]
        piext["Pi 内联扩展 (ExtensionFactory)<br/>1. pi.registerTool (banzi InBand 工具)<br/>2. pi.on('tool_call') (权限拦截转发)"]
        pisdk["@earendil-works/pi-coding-agent SDK<br/>AgentSession / DefaultResourceLoader<br/>SessionManager / ModelRegistry / AuthStorage"]
    end

    orch & tools & router <--> host <--> ext
    ext <-- "stdin / stdout<br/>banzi 适配器协议 v4" --> rpc
    rpc <--> ctrl
    ctrl --> pisdk
    pisdk -- "AgentSessionEvent" --> trans --> rpc
    pisdk <--> piext
    piext --> norm --> rpc
    piext -- "session/tool_call" --> rpc
    rpc -- "stderr 日志" --> host
```

### 2.2 典型轮次时序（含权限拦截、内带工具与取消）

```mermaid
sequenceDiagram
    participant B as banzi (engine::external)
    participant S as banzi-pi 边车
    participant P as Pi AgentSession + Extension

    B->>S: initialize (protocol_version=4)
    S-->>B: protocol_version=4, agent.version, capabilities
    B->>S: session/start (cwd, system_prompt, deny_actions, tools, skill_dirs, home, resume...)
    S->>P: DefaultResourceLoader + SessionManager + createAgentSession + bindExtensions
    S-->>B: { session_id }

    B->>S: session/prompt (source, content)
    S->>P: session.prompt(text, { images, expandPromptTemplates: false })

    P--)S: message_update (thinking_delta / text_delta)
    S--)B: session/update (thought_delta / assistant_delta)

    Note over P: 模型调用内置工具 (如 bash / edit)
    P--)S: tool_execution_start (toolCallId, toolName, args)
    S--)B: session/update (tool_call_started)
    P->>S: extension tool_call hook (拦截)
    S->>B: session/permission (tool_call_id, tool_name, input, action)
    B-->>S: { decision: "allow", updated_input? } 或 { decision: "deny", message }
    alt allow
        S->>P: 若有 updated_input 则原地修改 event.input，返回 undefined
        P--)S: tool_execution_update (累积快照 → 差分)
        S--)B: session/update (tool_call_updated.output_delta)
        P--)S: tool_execution_end (result, details.diff / exitCode)
        S--)B: session/update (tool_call_updated: completed, diff / exit_code)
    else deny
        S->>P: 记录 declined，返回 { block: true, reason: message }
        P--)S: tool_execution_end (isError=true)
        S--)B: session/update (tool_call_updated: declined)
    end

    Note over P: 模型调用 banzi 内带工具 (如 report / assign)
    P--)S: tool_execution_start (kind=banzi_tool)
    S--)B: session/update (tool_call_started)
    P->>S: registered tool execute(params)
    S->>B: session/tool_call (name, arguments)
    B-->>S: { text, is_error }
    S->>P: 正常返回 text 或 is_error 时 throw Error(text)
    P--)S: tool_execution_end
    S--)B: session/update (tool_call_updated)

    P--)S: turn_end (AssistantMessage.usage)
    S--)B: session/update (usage_updated)
    P-->>S: session.prompt() resolve
    S-->>B: { stop_reason, cost_usd? }

    B->>S: shutdown
    S->>P: session.dispose()
    S-->>B: {} (随后退出 0)
```

---

## 3. 能力声明与配置约定

### 3.1 `initialize` 能力声明（`Capabilities`）

基于本机 `@earendil-works/pi-coding-agent` `0.76.0` 类型声明与运行时源码核对，边车如实声明如下能力：

| 字段 | 默认取值 | Pi SDK 对应机制 | 说明与降级边界 |
|---|---|---|---|
| `permission_requests` | `true`（`--no-permissions` 时为 `false`） | `pi.on("tool_call", ...)` 异步拦截 | 钩子默认开启。普通执行成员使用 full-access 时，原生工具直接执行。显式审批模式和特殊角色按各自规则处理 |
| `questions` | `false` | Pi 无原生 `AskUserQuestion` 工具 | 遵循「不伪造引擎缺失能力」；成员受阻通过 `report(status="blocked")` 走现有编排链路 |
| `cancel` | `true` | `session.abort()` | 立即应答 `session/cancel`，中断当前流/工具/挂起的权限等待，本轮返回 `cancelled` |
| `set_model` | `true` | `session.setModel(model)` | 查 `ModelRegistry` 解析 `provider/modelId` 或唯一 `modelId`，不认识或无凭据返回 `-32602` |
| `set_mode` | `true` | 边车维护会话级 `permission_mode` 状态 | 支持 `full-access` / `default` / `strict` / `read-only`（见 5.2 节）；不认识的模式返回 `-32602` |
| `set_thinking` | `true` | `session.setThinkingLevel(level)` | 支持 `off` / `minimal` / `low` / `medium` / `high` / `xhigh`，非法值返回 `-32602` |
| `resume` | `true` | `SessionManager.open(file, sessionDir, cwd)` | Pi SDK 在首条助手消息后将新会话写入 `<home>/sessions/`。在此之前重启 daemon，续接会返回 `-32003` |
| `fork` | `true` | `SessionManager.forkFrom(file, cwd, sessionDir)` | 创建新会话文件并复制完整历史，返回新 `session_id` |
| `external_mcp` | `false` | Pi 原生不支持 MCP | agent 定义引用外部 MCP 时 `teams check` 直接报错；技能走 `native_skills`（不经 MCP） |
| `native_skills` | `true` | `DefaultResourceLoader({ noSkills: true, additionalSkillPaths: skill_dirs })` | 精准按 `skill_dirs` 隔离加载，屏蔽全局/仓库未授权技能 |
| `banzi_tools` | `"in_band"` | 内联扩展 `pi.registerTool(...)` | 走 `session/tool_call`，不启动 `banzi mcp` 转接进程 |
| `live_tool_update` | `true` | `pi.registerTool` + `session.setActiveToolsByName(...)` | 接收 `session/set_tools` 后整表替换激活工具并重建 system prompt，无需重启进程 |
| `reports_cost` | `true` | `AssistantMessage.usage.cost.total` | 仅当模型配置了非零单价（或收到非零费用）时附带 `cost_usd`，否则省略该字段 |

> 注：`agent.version` 返回已安装 `@earendil-works/pi-coding-agent` 的 `package.json` 版本号（如 `0.76.0`），供 banzi `[engines.pi] version` 固定版本自检（`R-ENG-5`）。

### 3.2 `config.toml` 配置示例

```toml
[engines.pi]
adapter = "pi"
version = "0.76.0"                 # 可选，校验 Pi SDK 版本
# args = ["--no-permissions"]      # 可选，关闭逐次工具审批转发

[agents.pi-coder]
engine = "pi"
model = "anthropic/claude-sonnet-4-5"   # 或已唯一配置凭据的 modelId
thinking = "high"                       # off | minimal | low | medium | high | xhigh
mode = "full-access"                    # full-access | default | strict | read-only
description = "使用 Pi 执行代码实现与检查"
skills = ["git-commit"]
# 可选引擎特有配置（严格白名单，未知键返回 -32602）
options = { auth_home = "~/.pi/agent", auto_compaction = true }

[agents.pi-orchestrator]
engine = "pi"
model = "anthropic/claude-opus-4-5"
thinking = "high"
prompt_file = "prompts/superagent.md"
description = "基于 Pi 的 superagent"
```

### 3.3 `options` 允许键白名单

按适配器协议 5.2 节要求，**不认识的 `options` 键必须在 `session/start` 时返回 `-32602`，不得静默忽略**。首版支持的键：

| 键名 | 类型 | 默认值 | 含义 |
|---|---|---|---|
| `auth_home` | `string` | `PI_CODING_AGENT_DIR` 或 `~/.pi/agent` | 查找 `auth.json` 与 `models.json` 的目录（`~` 自动展开） |
| `auto_compaction` | `boolean` | `true` | 是否允许 Pi 在上下文接近上限时自动压缩 |
| `auto_retry` | `boolean` | `false` | 是否启用 Pi 对 429/5xx 的供应商瞬态重试（默认关闭，遵循 `AGENTS.md` 不默认引入自动重试原则；显式开启时重试日志写入 stderr） |
| `no_context_files` | `boolean` | `false` | 为 `true` 时禁用 `cwd` 树中的 `AGENTS.md` 自动发现（彻底仅依赖 `system_prompt`） |
| `builtin_tools` | `string[]` | `["read","bash","edit","write","grep","find","ls"]` | 覆盖基础候选内置工具集（仍受 `allow_tools` / `deny_tools` / `deny_actions` 约束） |

### 3.4 模型目录、推理级别与上下文信息

模型和推理级别由适配器按当前凭据返回，客户端不硬编码引擎名称或模型清单。配置编辑器和 agent 对话界面共用 `ModelInfo`。`thinking_levels` 使用三态语义：

- `null` 或省略表示适配器没有提供可枚举目录，客户端应禁用推理下拉框并保留当前值。
- `[]` 表示适配器明确确认该模型不支持推理级别，客户端应显示“不支持”，不能提示用户重试枚举。
- 非空数组表示可选级别。`default_thinking` 只用于初次展示，不覆盖会话已有的设置。

目录项可以携带 `context_window` 和 `max_output_tokens`。两者缺失表示未知，客户端不得根据模型名称猜测数值。会话运行期间 `usage_updated.context_window` 是实际上下文窗口的权威值。

Pi 边车调用 `ModelRegistry.getAll()`，只返回 `hasConfiguredAuth` 的模型，并从 `reasoning`、`thinkingLevelMap`、`contextWindow` 和 `maxTokens` 生成目录。不会读取或返回凭据内容。`options.auth_home` 是会话与模型目录共用的凭据目录来源。

Codex 使用 app-server 的 `model/list`，保留 `supportedReasoningEfforts` 和默认 effort。agy 优先使用 `agy models` 的结构化输出。若 CLI 仍未提供 effort 目录，**不得在刷新完整列表时逐模型拉起探测**。只有用户选中某个模型并请求推理选项时，才允许执行 `agy -p "/effort" --model <id> --output-format json`，且必须满足以下限制：

1. 在 `tempdir` 下创建空工作目录，禁用工具、MCP、会话恢复和写入能力，环境中不带项目工作区路径。
2. 单模型查询设置短超时，整个按需探测设置 8 秒硬预算，超时返回已有模型信息并把该模型的 `thinking_levels` 保持为 `null`。
3. 同一模型的并发请求合并，结果按模型配置指纹和 `auth_home` 缓存。探测失败只影响推理下拉框，不影响模型显示。

### 3.5 目录服务、缓存和状态权威链路

`config/models` 与 `sessions/models` 共用 `ModelCatalog` 服务。服务统一负责 30 秒请求超时、请求合并、短 TTL 缓存和错误降级。缓存键至少包含适配器类型、引擎配置指纹（`command`、`args`、`version` 和适配器相关配置）以及解析后的 `auth_home`，不能只用引擎名。daemon 每次成功加载配置后主动失效旧 generation 的目录缓存。

`config/models` 读取磁盘上已保存并校验过的 `config.toml`。`sessions/models` 解析当前会话引用的 agent，并使用该 agent 的 `options.auth_home` 或引擎全局凭据目录，不能读取客户端任意传入的目录。

切换模型时，适配器必须校验当前推理级别。如果旧值仍在新模型目录中则保留。如果旧值无效，适配器必须在同一个 `set_model` 结果中回退到新模型的 `default_thinking`，并通过 `settings_changed` 返回最终值。模型明确不支持推理时返回 `thinking = null`，上游据此清除会话设置。禁止只清空前端下拉框后继续让后端携带旧值。

### 3.6 对话界面的选择行为

`sessions/models` 返回模型目录以及 `set_model`、`set_thinking` 能力。聊天界面按以下规则展示：

1. 模型使用下拉列表，当前值不在目录中时保留为“当前值不可用”，不静默改写配置。
2. 推理级别使用所选模型的目录。`null` 显示“暂未提供目录”并禁用选择器，`[]` 显示“该模型不支持”，非空数组显示可选值。
3. 只有适配器声明对应能力且会话空闲时允许切换。界面以服务端返回的 `settings_changed` 为准更新模型和推理级别。
4. 对话界面不提供自由文本模型输入。配置编辑器可以保留自定义模型 ID，但新建且未保存的引擎应提示“先保存 config.toml 后再查询模型”。

这套行为同样适用于 Pi、Codex 和 agy。上游按 `Capabilities` 和目录语义降级，不按引擎名称分支。

---

## 4. 协议 v4 传输与生命周期设计

### 4.1 stdout 纯净性与帧上限保护

banzi 的 `engine/external.rs` 对协议传输有两项硬约束（协议文档第 2 节）：

1. **stdout 只能出现单行 UTF-8 JSON-RPC 2.0 帧**，任何日志写 stderr。
   - 边车进程启动的第一行代码（在 `import` 任何第三方模块前或入口最顶部）立即保存底层 `rawStdoutWrite = process.stdout.write.bind(process.stdout)`，并将 `process.stdout.write` 以及 `console.log`/`info`/`warn`/`debug` 全部重定向到 `process.stderr`。
   - 只有协议层的 `FrameWriter` 调用 `rawStdoutWrite`，确保即使 Pi SDK 或下游依赖打印调试信息，也绝不会污染协议流。
2. **单帧严格不超过 16MiB UTF-8 字节**，超限会被 banzi 直接强杀进程组。
   - **入站**：自定义按字节计数的行读取器（不直接无界拼接字符串），单行超过 `16 * 1024 * 1024` 字节或非法 UTF-8 时记录 stderr 并直接退出。
   - **出站**：对 `tool_call_updated` 中的 `output_delta` / `diff.patch` / `result_summary` 做安全截断（例如单帧上限保守控制在 8MiB 以内，超长文本附截断提示并引导看 `fullOutputPath`），保证永不触发 banzi 的 16MiB 熔断强杀。

### 4.2 双向并发调度模型

- 边车维护一个单线程事件循环，核心状态包含：
  - `pendingOutgoing: Map<string, { resolve, reject }>`：边车发往 banzi 的请求（`session/permission`、`session/tool_call`），ID 使用单调递增字符串如 `"pi-1"`、`"pi-2"`。
  - `activeTurn: { rpcId, cancelled, turnCostUsd, hasKnownCost, turnCount } | null`：当前进行中的 `session/prompt`。
- **绝不阻塞读循环**：`session/prompt` 收到后异步触发 `runTurn(...)`，主循环立即继续读 `stdin`，因此可以在一轮运行期间同时接收：
  - banzi 对 `session/permission`、`session/tool_call` 的应答；
  - `session/cancel`（**必须先立即应答 `{}`，再异步调用 `session.abort()`**；不可 `await session.abort()` 后再应答，否则与 banzi `ExternalSession::cancel` 先等应答再取消挂起 `session/permission`/`session/tool_call` 的顺序会形成 30s 死锁）；
  - `session/set_model`、`session/set_mode`、`session/set_thinking`、`session/set_tools`；
  - `shutdown`。
- **状态校验**：
  - 重复收到 `session/start` → 返回 `-32004`。
  - 未 `session/start` 就收到 `session/prompt` / `session/set_*` → 返回 `-32004`。
  - 上一轮未结束又收到 `session/prompt` → 返回 `-32004`。

### 4.3 `initialize` 与 `shutdown`

- **`initialize`**：
  - 严格校验 `params.protocol_version === 4`；不匹配返回 `-32001` 并带 `data: { agent_protocol_version: 4 }`。
  - **不做昂贵初始化**：不读磁盘会话、不建 `AgentSession`、不请求网络，毫秒级返回版本和 `capabilities`（满足 banzi `teams check` 和 10s 握手超时）。
- **`shutdown` / EOF / 信号**：
  - 收到 `shutdown`：若有进行中轮次则先 `session.abort()`，唤醒并拒绝所有未决出站等待，调用 `session.dispose()`，回 `{}`，flush stdout 后 `process.exit(0)`。
  - `stdin` 出现 `end`/`close` 且未收到 `shutdown`：按协议第 3 节立即清理并退出，防止孤儿进程。
  - 监听 `SIGTERM`/`SIGINT` 执行同样清理逻辑。

### 4.4 `session/start` 全字段映射

| `session/start` 字段 | Pi SDK 侧处理 |
|---|---|
| `cwd` | 传入 `createAgentSession({ cwd })`、`DefaultResourceLoader({ cwd })` 和 `SessionManager`。设置只从实例 `home` 读取，SDK 对模型和思考强度的修改保存在本会话内存及会话历史中，以免项目 `.pi/settings.json` 改写工具实际执行的命令 |
| `add_dirs` | Pi 无原生 `--add-dir` 参数；将其整理为附加目录说明段（区分只读/可写路径）追加至 `appendSystemPrompt`。Pi 在调用内置文件编辑工具前检查只读路径；引擎发来的权限请求继续由 banzi 处理。Shell 访问仍取决于宿主权限。 |
| `system_prompt` | 通过 `DefaultResourceLoader({ appendSystemPrompt: [spec.system_prompt, ...addDirsNote] })` 追加，保留 Pi 内置工具使用规范 |
| `allow_tools`、`deny_tools` | 与 `deny_actions` 合并计算初始激活内置工具集合（见 5.1 / 5.2） |
| `deny_actions` | 确定性映射为需禁用的 Pi 内置工具：`edit` → `["edit", "write"]`、`execute` → `["bash"]`、`delegate` → 无内置子 agent 工具（空集）；作为会话级不可变硬上限强制剔除，**不允许被 `allow_tools`、`session/set_mode` 或 `session/set_tools` 复活** |
| `permission_mode` | 校验并记录为会话当前模式（`null` → `"full-access"`；支持 `"full-access"` / `"default"` / `"strict"` / `"read-only"`），非法值返回 `-32602` |
| `model` | 通过 `ModelRegistry` 解析；`null` 时使用 Pi 默认模型（resume 时优先恢复原会话模型）；不认识返回 `-32602` |
| `thinking` | 校验属于 `ThinkingLevel` 枚举；`null` 时沿用会话/默认设置；非法值返回 `-32602` |
| `options` | 白名单校验（见 3.3 节），未知键或非法类型返回 `-32602` |
| `max_turns` | 记录为**单次 `session/prompt`**（每轮重置）的第二道保险上限（见 5.5 节） |
| `home` | 作为 `agentDir` 传给 `DefaultResourceLoader`、`SettingsManager` 与 `SessionManager`（会话放 `<home>/sessions/`） |
| `mcp_servers` | 因 `external_mcp = false`，正常情况下为空；若非空返回 `-32602` 明确报错 |
| `skill_dirs` | 传给 `DefaultResourceLoader({ noSkills: true, additionalSkillPaths: skill_dirs })` |
| `tools` | 通过内联扩展注册为 `InBand` banzi 工具并加入激活工具集 |
| `resume` | 见 5.4 节：`fork = false` 走 `SessionManager.open`，`fork = true` 走 `SessionManager.forkFrom`，找不到返回 `-32003` |

---

## 5. 核心机制详细设计

### 5.1 banzi 内带工具（`InBand`）与动态工具表热更新（`live_tool_update`）

#### 关键 SDK 发现与避坑

通过检查 `@earendil-works/pi-coding-agent` `0.76.0` 的 `dist/core/sdk.js` 与 `dist/core/agent-session.js`：

- 若向 `createAgentSession()` 传入 `options.tools` 或 `noTools: "all"`，`AgentSession` 会将 `this._allowedToolNames` 固定为初始名单；后续动态注册的新工具在 `_refreshToolRegistry()` 中会被 `isAllowedTool(name)` 过滤掉，导致 `session/set_tools` 新增工具（如审查分派追加 `diff`）失效！
- **正确做法**：
  1. 调用 `createAgentSession` 时**不传 `options.tools`**，改传 `noTools: "builtin"`（使 `this._allowedToolNames` 保持 `undefined`）。
  2. 在 `DefaultResourceLoader` 的 `extensionFactories` 中挂载我们的内联扩展 `createBanziExtension(bridge)`，保存其 `ExtensionAPI` 引用（`pi`）。
  3. 调用 `await session.bindExtensions({ onError })` 完成扩展绑定。
  4. 立即调用 `bridge.applyTools(initialTools)`：
     - 将每个 banzi `ToolSpec` 转换为 Pi `ToolDefinition`，通过 `pi.registerTool(def)` 注册（触发 `runtime.refreshTools()`）；
     - 结合当前允许的 Pi 内置工具集 `activeBuiltinTools`，调用 `session.setActiveToolsByName([...activeBuiltinTools, ...currentBanziToolNames])`，使生效工具与重建后的 system prompt 精确一致。
  5. 当收到 `session/set_tools` 时，再次调用 `bridge.applyTools(newTools)`：
     - 更新 `activeBanziToolMap`（整表替换）；
     - 对新表中的每个工具重新 `pi.registerTool(def)`（覆盖同名旧 schema/description 或注册新工具）；
     - 调用 `session.setActiveToolsByName([...activeBuiltinTools, ...newBanziToolNames])`，将已移除的旧工具移出激活集（不再发送给 LLM）。
     - 在 `tool_call` 钩子中做第二层守卫：若模型因历史上下文幻觉调用了已移除的 banzi 工具名，直接 `{ block: true, reason: "工具在当前分派中不可用" }`（不加入 `declinedToolCalls`，因此 `tool_execution_end` 映射为 `failed` 而非权限拒绝的 `declined`）。

#### ToolSpec 到 Pi `ToolDefinition` 的转换

```typescript
function toPiToolDefinition(spec: BanziToolSpec, bridge: BanziBridge): ToolDefinition {
  return {
    name: spec.name,
    label: `banzi:${spec.name}`,
    description: spec.description,
    promptSnippet: spec.description.split("\n")[0],
    // pi-ai/dist/utils/validation.js 原生支持普通 JSON Schema 对象；
    // 需做轻量规范化（确保顶层 type="object"、展开或兼容 schemars 产出的 schema）
    parameters: normalizeJsonSchema(spec.input_schema) as TSchema,
    async execute(_toolCallId, params, signal) {
      if (signal?.aborted) {
        throw new Error("本轮已取消");
      }
      // 若因取消收到 banzi 的 -32009 或 signal.aborted，抛出取消错误并由 activeTurn.cancelled 映射为 cancelled
      const res = await bridge.callBanziTool(spec.name, params ?? {}, signal);
      if (res.is_error) {
        // pi-agent-core 约定：工具业务错误通过 throw 传回 isError=true 的 ToolResultMessage
        throw new Error(res.text || "banzi 工具执行失败");
      }
      return {
        content: [{ type: "text", text: res.text }],
        details: { banziTool: true },
      };
    },
  };
}
```

> **Schema 兼容性验证项**：banzi 的 `tools/catalog.rs` 由 `schemars` 生成 JSON Schema（可能包含 `$schema`、`$defs`/`definitions`、`$ref`、`anyOf`/`oneOf`）。`pi-ai` 使用 `typebox/compile` + 自研 fallback 校验器，必须在实测阶段覆盖 `assign`、`report`、`memory_propose`、委派工具等全部真实 schema，必要时在 `normalizeJsonSchema` 中内联 `$ref` 并移除多余 `$schema` 元字段。

### 5.2 工具执行前权限拦截扩展（对接 banzi 统一授权流）

#### 运行时序核对（基于 `pi-agent-core/dist/agent-loop.js`）

在 Pi 的执行循环中，每个工具调用的真实顺序为：

1. `emit({ type: "tool_execution_start", toolCallId, toolName, args })`
2. `prepareToolCall(...)` → 参数校验 → `beforeToolCall` → **触发扩展 `pi.on("tool_call", event, ctx)`**
3. 若返回 `{ block: true, reason }`：不执行工具，直接进入 `emitToolExecutionEnd({ isError: true })`；
   若原地修改了 `event.input` 并返回 `undefined`：使用修改后的参数执行 `tool.execute(...)` → `tool_execution_update*` → `tool_execution_end`。

这个顺序与 banzi 的事件模型**天然严丝合缝**：

- 第 1 步发出 `session/update`（`tool_call_started`），建立 `call_id = toolCallId`；
- 第 2 步发出 `session/permission`（带 `tool_call_id: event.toolCallId`），banzi 的 `attention_ref` 可以准确关联到会话流里已开始的工具卡片；
- 若 banzi 返回 `deny`，边车将 `toolCallId` 记入 `declinedToolCalls: Set<string>`，第 3 步收到 `tool_execution_end` 时映射为 `ToolStatus::Declined`（而非 `Failed`），与 Codex 适配器行为一致。

#### 工具名与 `deny_actions` / `ToolAction` 双向归一表

| Pi 工具名 | 受哪个 `deny_actions` 禁用 | 归一后的 `ToolAction` | `EventPayload` 的 `ToolKind` | 显式选择 `default` 时是否发 `session/permission` |
|---|---|---|---|---|
| `read` | — | `{ kind: "read", paths: [resolvePiPath(cwd, input.path)] }` | `read` | 否（`strict` 模式下发） |
| `grep` | — | `{ kind: "search" }` | `search` | 否（`strict` 模式下发） |
| `find` | — | `{ kind: "search" }` | `search` | 否（`strict` 模式下发） |
| `ls` | — | `{ kind: "search" }` | `search` | 否（`strict` 模式下发） |
| `edit` | `edit` | `{ kind: "edit", paths: [resolvePiPath(cwd, input.path)] }` | `edit` | **是** |
| `write` | `edit` | `{ kind: "edit", paths: [resolvePiPath(cwd, input.path)] }` | `edit` | **是** |
| `bash` | `execute` | `{ kind: "execute", command: input.command }` | `command` | **是** |
| banzi 内带工具 | —（由 `tools` 列表控制） | `{ kind: "banzi_tool" }` | `banzi_tool` | **否**（协议 5.9 明确无需再问） |
| 其他未知工具 | — | `{ kind: "other" }` | `other` | **是**（交由 banzi 策略询问用户） |

#### 关键边界说明

1. **为什么 `default` 模式不对 `read`/`grep`/`find`/`ls` 发 `session/permission`？**
   - 检查 `src/orchestrator/sessions.rs:313-386`：在 **直接对话（`Direct`）** 会话中，banzi 不走 `policy::decide`，所有到达的 `PermissionRequest` 都会生成待处理项弹窗问用户。如果对 `read`/`grep`/`find`/`ls` 发权限请求，直接对话体验会被海量读文件审批淹没。
   - 在 **成员分派（`Member`）** 会话中，`worktree`/`read`/`direct` 三种模式的默认策略全部放行 `read`/`search`（且方案第 12 节已明确取消读文件拒绝清单）。
   - 而 `edit`、`write`、`bash` 与未知工具**一律**经过 `session/permission`，因此：
     - `AGENTS.md` / `CLAUDE.md` 规则文件编辑（含相对路径、嵌套路径、符号链接）会进入 `Orchestrator::session_permission` 并被 `policy::edits_rule_file` 强制拒绝；
     - `worktree` 成员的工作区内编辑、登记命令、只读 shell 子集自动放行，`git push`/网络写/越界编辑/未登记命令推送给用户审批；
     - 成员投卡权限由项目组的 `allow_delegate` 控制。禁投时工具表移除 `request_delegate`，服务端也拒绝调用。原生命令授权单独处理。
     - `superagent` 与 `memory_curator` 既由 `deny_actions` 关闭 `edit`/`write`/`bash`，又有权限层硬拒绝作为双保险。
2. **路径归一防绕过（`resolvePiPath`）**：
   - `src/orchestrator/policy.rs` 的 `edits_rule_file` 通过文件名匹配 `AGENTS.md`/`CLAUDE.md`，`path_inside` 拒绝任何 `..` 分段。而 Pi 内置 `read`/`edit`/`write` 会剥离路径前导 `@` 并展开 `~`。
   - `normalize.ts` 必须复用与 Pi 内置工具完全一致的路径解析规则（剥离前导 `@`、展开 `~`、`path.resolve(cwd, p)`）后再填入 `ToolAction.{Read,Edit}.paths`，防止 `@AGENTS.md` 或 `~/.../AGENTS.md` 绕过规则文件保护；若 `input.path` 缺失或非字符串，统一降级为 `ToolAction::Other`。
3. **关于 `read-only` 模式与 `deny_actions` 硬上限**：
   - 检查 `src/host/spec.rs:31-58`：banzi 对 `WriteMode::Read` 成员和 `Direct` 会话传入 `deny_actions = ["edit", "delegate"]`（保留 `bash` 以便执行受限只读命令并走审批策略），对 `Superagent`/`MemoryCurator` 传入 `deny_actions = ["edit", "execute", "delegate"]`，对拥有 `capabilities` 的成员追加 `"execute"`。
   - 当 `permission_mode === "read-only"` 时，边车禁用 `edit`/`write`（保留 `bash` 并通过 `session/permission` 走 banzi 策略）；当 `deny_actions` 包含 `execute` 时进一步禁用 `bash`。两者组合对齐 `HANDOFF.md` 第 8 节第 46 条。
   - **`deny_actions` 与 `deny_tools` 为会话级不可变硬上限**：即使后续通过 `session/set_mode` 从 `read-only` 切回 `default`，也不得复活被 `deny_actions` 或 `deny_tools` 禁用的内置工具。
4. **关于 `updated_input`、长等待与取消**：
   - **不设超时**：`session/permission` 可能等待用户在手机上审批数十分钟，边车严禁对其加超时定时器（协议 5.5）。
   - **`updated_input` 处理**：当 banzi 返回 `{ decision: "allow", updated_input }` 且 `updated_input` 为对象时，清空 `event.input` 原键并以 `Object.assign(event.input, updated_input)` 原地替换（符合 Pi `ToolCallEvent` 文档契约）。动手前需核验 Pi SDK `0.76.0` 中 `tool_call` 钩子与 `tool_execution_start` 的触发顺序：若 `tool_call` 先于 `tool_execution_start`，后续 `tool_execution_start` 会直接携带新输入与标题，不得提前发送 `tool_call_updated`；仅在同 `call_id` 已发出 `tool_call_started` 时才补发 `tool_call_updated { call_id, status: "running", title }`。
   - **取消联动与防死锁**：`src/engine/external.rs:905-910` 在收到 `session/cancel` 应答后才向挂起的 `session/permission` 回复 `deny("本轮已取消")`、向 `session/tool_call` 回复 `-32009`。边车必须先立即应答 `session/cancel`（`{}`）再触发 `session.abort()`；权限拦截器同时监听 `ctx.signal` 与 RPC 应答，任一先到即解除阻塞返回 `{ block: true, reason: "本轮已取消" }`，绝不泄漏 Promise。

### 5.3 会话事件模型（`banzi-05`）纯函数翻译

翻译层写成**无副作用的纯函数模块 `translate.ts`**（持最小每轮上下文如 `prevToolOutputs`、`declinedIds`），便于录制真实 Pi 事件流做契约测试。

| Pi `AgentSessionEvent` | banzi `session/update` (`EventPayload`) | 翻译细节与注意事项 |
|---|---|---|
| `message_update` (`assistantMessageEvent.type === "text_delta"`) | `assistant_delta { text }` | `delta` 非空时发送 |
| `message_update` (`assistantMessageEvent.type === "thinking_delta"`) | `thought_delta { text }` | `delta` 非空时发送 |
| `tool_execution_start` | `tool_call_started { call_id, name, title, kind, input }` | `title` 按工具生成可读摘要（如 `bash` 取首行命令、`read`/`edit`/`write` 取路径、`grep` 取 pattern）；`kind` 见 5.2 表 |
| `tool_execution_update` | `tool_call_updated { call_id, status: "running", output_delta?, log_path? }` | **关键**：Pi `bash` 的 `partialResult.content` 是累积快照而非增量！维护 `prevOutputByCallId` 计算差分（若 `next.startsWith(prev)` 发 `next.slice(prev.length)`，若因滚动截断导致前缀变化则发截取提示或尾部差异）；若 `details.fullOutputPath` 存在则带 `log_path` |
| `tool_execution_end` | `tool_call_updated { call_id, status, output_delta?, diff?, result_summary?, log_path?, exit_code? }` | `status` 判定优先级：`declinedIds.has(id)` → `"declined"`；`activeTurn.cancelled` 或 `aborted` → `"cancelled"`（含 `session/tool_call` 收到 `-32009`）；`isError` → `"failed"`；其余 → `"completed"`。`edit` 工具提取 diff 字段（动手前需对照本机 `0.76.0` `edit.d.ts` 确认字段为 `details.diff` 还是 `details.patch`）填入 `diff: [{ path, patch }]`；`bash` 若 `result.details` 含退出码则填入 `exit_code`；补充未发出的尾部输出与 `result_summary` |
| `turn_end`（`message.role === "assistant"`） | `usage_updated { turn, total }` | 从 `message.usage` 提取 `input_tokens`、`output_tokens`、`cache_read_tokens`；若价格非零附 `cost_usd`；从 `session.getSessionStats()` 与 `session.getContextUsage()` 填充 `total` 及 `context_used`/`context_window` |
| `thinking_level_changed` / `model_select` | `settings_changed { thinking? / model? }` | 引擎自主变化时发送通知。显式切换期间由对应请求的应答返回实际值，daemon 据此发布一条会话事件。 |
| `compaction_start` / `compaction_end` / `auto_retry_*` | 不发未知事件（仅记录至 stderr） | 遵守 `banzi-05` 第 4 节适配器产出边界；用户消息、轮次边界和编排卡片均由 daemon 写入 |

> **关于 `plan_updated`**：Pi 内置工具不包含计划/Todo 工具，遵守 `banzi-05`「缺失能力不伪造」原则，不伪造 `plan_updated` 事件。

### 5.4 会话持久化、Resume / Fork 与运行目录隔离

#### 运行目录（`home`）与凭据解析

banzi 的 `external` 适配器在 `prepare_home` 中仅执行 `create_dir_all(&spec.home)`，不替外部程序建凭据链接。边车按如下结构隔离每实例状态并复用凭据：

```text
<spec.home>/                       # 即 Pi 的 agentDir（每实例独占）
├── sessions/                      # 本实例全部 JSONL 会话文件（SessionManager 管理）
│   └── <timestamp>_<uuid>.jsonl
└── settings.json                  # 可选的实例私有设置（避免污染用户全局 ~/.pi/agent/settings.json）
```

- **凭据（`AuthStorage`）**：按顺序定位 `auth.json`：
  1. `<spec.home>/auth.json`（若实例目录显式放了独立凭据则优先使用）；
  2. `<auth_home>/auth.json`（`auth_home` 来自 `options.auth_home` → `PI_CODING_AGENT_DIR` → `~/.pi/agent`）。
  - 直接传入 `AuthStorage.create(resolvedAuthPath)`。已核实 Pi 的 `FileAuthStorageBackend` 内置文件锁（`withLockAsync`），多实例并发刷新 OAuth token 安全，无需复制明文凭据。
  - 环境变量（`ANTHROPIC_API_KEY`、`OPENAI_API_KEY`、`GEMINI_API_KEY` 等）继续通过 `AuthStorage` 内置回退链自动生效。
- **自定义模型（`ModelRegistry`）**：同优先级定位 `models.json`，传入 `ModelRegistry.create(authStorage, resolvedModelsPath)`。
- **资源隔离（`DefaultResourceLoader`）**：
  ```typescript
  const loader = new DefaultResourceLoader({
    cwd: spec.cwd,
    agentDir: spec.home,
    settingsManager,
    noExtensions: true,                     // 禁用全局/仓库 .pi/extensions，防止绕过拦截或注入冲突工具
    noSkills: true,                         // 禁用全局/仓库自动技能发现
    additionalSkillPaths: spec.skill_dirs,  // 仅加载 banzi 授权的技能目录（R-SKILL-1/2/5/6）
    noPromptTemplates: true,                // 禁用斜杠模板自动发现
    noThemes: true,
    noContextFiles: options.no_context_files ?? false,
    extensionFactories: [banziExtensionFactory],
    appendSystemPrompt: buildAppendSystemPrompt(spec),
  });
  await loader.reload();
  ```
  因为 `agentDir = spec.home`，即使 `noContextFiles = false`，Pi 也只会读取项目 `cwd` 内的 `AGENTS.md`（符合 banzi 现有 Codex 行为），不会意外读入用户全局 `~/.pi/agent/AGENTS.md` 或全局记忆。

#### Resume 与 Fork 寻址

- 每次 `session/start` 成功后返回 `session_id = sessionManager.getSessionId()`（Pi 生成的 UUID）。
- **跨实例 `home` 目录寻址（关键）**：`src/host/spec.rs:112-114` 按实例分配 `spec.home`（如 `.../homes/server-dev/server-dev-1` 与 `.../homes/server-dev/server-dev-2`），续接分派可能落到同成员的新实例编号。
- 当 `session/start` 带有 `resume: { session_id, fork }` 时：
  1. 用严格字符白名单（如 `^[A-Za-z0-9_-]+$`）校验 `session_id`；优先在当前实例的 `<home>/sessions/` 下按 `*_${session_id}.jsonl`（或解析文件头 `header.id === session_id`）查找。
  2. 若当前实例目录未命中，再扫描同成员兄弟实例目录 `<home>/../<member>-*/sessions/`（仅限同一父目录下，跳过符号链接并校验 `realpath` 未逃逸出 `<home>/..`）。
  3. 仍找不到对应文件 → 立即返回 JSON-RPC 错误 **`-32003`**（banzi 收到后会自动回退为新建会话并附上次结果摘要）。
  4. 找到文件 `sourceFile`：
     - 命中本实例且 `fork === false`：`SessionManager.open(sourceFile, sessionDir, spec.cwd)`，在原会话文件上续写，返回原 `session_id`；
     - `fork === true` 或命中兄弟实例目录：使用 `SessionManager.forkFrom(sourceFile, spec.cwd, sessionDir)` 落盘到当前实例的 `sessionDir`（避免多实例并发写同一 JSONL 文件），返回新 `session_id`（banzi 经 `EngineSessionId` 自动更新存储）。

### 5.5 取消、设置热切换与 `max_turns`

- **`session/prompt` 附件处理**：
  - `PromptBlock` 中 `type === "text"` 拼接为 `text`；
  - `type === "attachment"` 且 `kind === "image"` 且提供 `path`：校验文件存在性与体积上限（如 ≤ 20MiB），从本地读取并 base64 编码，`mime_type` 缺失时按扩展名推断；按 `pi-ai` 的 `ImageContent` 结构 `{ type: "image", data, mimeType }` 传入 `session.prompt(text, { images, expandPromptTemplates: false, source: "rpc" })`（注：不可套用 Anthropic 的嵌套 `source` 结构，`pi-ai/dist/types.d.ts` 规定为扁平字段）。若文件不可读、超限或无法确定 `mimeType`，记录 stderr 并安全降级为文本路径提示，不抛出未捕获异常；
  - 其他文件附件在文本中附上路径提示 `[Attachment <kind>: <name> (<path>)]`。
- **`session/prompt` 终态判定**：
  - 正常结束：`stop_reason = "end_turn"`；
  - **取消优先判定（覆盖 `adapter-check` 100ms 早取消窗口）**：只要 `activeTurn.cancelled === true` 或最终 `AssistantMessage.stopReason === "aborted"`，无论 `session.prompt()` 在首包到达前是正常 resolve 还是抛出 `AbortError`，一律返回 `stop_reason = "cancelled"`，不可落入 `-32603`；
  - 达到 `max_turns`：`stop_reason = "max_turns"`；
  - 最终 `AssistantMessage.stopReason === "error"` 或 `session.prompt()` 抛出非取消异常：返回 JSON-RPC 错误 `-32603`（带清晰 `errorMessage`，banzi 将该轮记为失败且保持会话存活，不杀进程）。
- **`max_turns` 第二道保险（按单次 `session/prompt` 计数）**：
  - 因为 banzi 会在实例存活时复用同一会话发多次分派（`assign_flow.rs`），`max_turns` 计数器**必须在每次 `session/prompt` 开始时归零**，不可跨 prompt 累计；在 `turn_end` 达到上限时调用 `session.abort()` 并将本轮 `stop_reason` 标记为 `"max_turns"`（权威的成员分派轮次计数仍在 banzi `orchestrator::limits`）。
- **`session/set_model`、`session/set_thinking`、`session/set_mode`**：
  - 均在调用前校验参数合法性（不合法回 `-32602`）；`set_mode` 切换后重新计算激活内置工具集时仍严格遵守 `deny_actions` 与 `deny_tools` 硬上限；
  - 切换模型时，应答返回完整的 `provider/modelId` 和连带变化的思考强度。切换思考强度时，应答返回 Pi 实际采用的级别。每个应答由 JSON-RPC 请求 ID 关联到本次切换。

---

## 6. 构建、部署和运行

arm64 macOS 与 x86_64 Linux 均分发一个 `banzi`。Linux 发布构建使用静态 musl 主程序。内置包包含 Node.js 22.23.5、Pi SDK 0.76.0、已编译的适配器和锁文件选定的生产依赖。Pi 的 `grep` 和 `find` 工具使用包中的 ripgrep 15.1.0 和 fd 10.3.0。Linux 还包含 Node.js 使用的 musl 加载器、libgcc 和 libstdc++。

在构建机的仓库根目录执行：

```sh
npm --prefix web ci
npm --prefix adapters/banzi-pi ci
cargo build --locked --release
```

构建脚本按 Cargo 的目标平台选取运行时。macOS 使用 nodejs.org 的 arm64 发行包，Linux 使用 Docker 官方 Node Alpine 镜像中固定摘要的 amd64 文件层。搜索工具取自各自项目的 GitHub Release。构建机直接通过 HTTPS 获取并校验 SHA-256。下载缓存在仓库 `tmp/pi-downloads/`，离线构建前可从已成功构建的机器复制。交叉编译命令见 [README](../README.md#x86_64-linux-静态版)。

构建时合并 TypeBox、OpenAI、Anthropic 和 Mistral 的 SDK 入口，保留 Pi SDK 的动态加载路径、运行资源和许可证。运行包只提供内置适配器使用的依赖和 Node.js 默认解析条件。开发所用的源文件和类型信息由 `npm ci` 安装在构建机。

将目标平台的 `banzi` 复制到部署机，按第 3.2 节登记引擎并配置模型凭据。替换旧版二进制后，先重启 daemon 以加载新版程序。以后只改配置时执行 `banzi reload`，并用 `banzi teams check` 检查运行中 daemon 的 SDK 版本和握手。原有显式启动 Node 脚本的 `external` 配置仍可运行。切换到内置版时把 `adapter` 改成 `"pi"`，移除旧的 `command` 和 JS 入口参数。

首次使用或摘要变化时，`banzi serve` 在命令行等待内置 Pi 安装与自检，完成启动恢复后才开放本地 socket 和 Web 服务。宿主给单次安装 15 分钟，覆盖等锁、清理残留、解包、校验和原子发布。适配器启动后另计 10 秒 `initialize` 时限。直接运行 `banzi pi` 也能独立安装。

- **看进度**　默认标准错误实时显示等锁、清理、解包文件数与耗时、发布和启动适配器。若安装进程连续 10 秒没有新日志，宿主会报告累计等待时间。用 `BANZI_LOG=debug banzi serve` 查看锁等待、缓存复用和握手耗时。Web 不承担安装进度展示。
- **中断启动**　自检期间按 Ctrl+C 或向 daemon 发送 `SIGTERM` 会一并终止安装子进程。下次启动的持锁进程会清理上次留下的 `.installing/`。
- **处理损坏**　发布与复用时检查关键文件及权限。若提示缓存不完整，停止使用该版本的进程，将日志指定的 `<数据目录>/runtime/pi/<SHA-256>/` 移出缓存，再启动。无需删除其他摘要目录或安装锁。详见[冷启动复测](reviews/2026-12-13-pi-cold-start.md)。

数据目录需要可写且允许执行程序。同一版本的多个实例共享运行包，实例 home 和模型凭据按第 5.4 节管理。升级后新进程使用新摘要的目录。停止使用旧版本的所有 Pi 实例后可以删除旧摘要目录。

`banzi pi` 通过标准输入输出收发协议帧，日志写到标准错误。开发时可用以下命令测试：

```sh
npm --prefix adapters/banzi-pi test
cargo build --locked
npm --prefix adapters/banzi-pi run test:daemon
```

daemon 测试使用本地 HTTP 模型服务验证内置 SDK 的完整对话，包括调用随包提供的 `find` 和 `grep`。模拟引擎覆盖工具审批、工作树和模型切换。可将 `BANZI_PI_TEST_BIN` 设为 banzi 的绝对路径以测试指定发布文件。

x86_64 Linux 发布文件已在 Alpine 3.25、Debian 12 和仅放入 `banzi` 的隔离根目录中验证。三种环境均完成适配器握手、Pi 会话创建和 daemon 引擎自检。

## 7. 分阶段实现与验收计划

### oMLX 等 OpenAI 兼容服务的动态模型发现

Pi 不要求在 `config.toml` 里维护固定的模型清单。把服务的 OpenAI 兼容根地址写入 agent 的 `options`，边车会在 `models/list` 和 `session/start` 时请求 `<base>/models`（地址没有 `/v1` 时自动补成 `<base>/v1/models`），并把响应中的模型注册到 Pi。`data` 中的模型项可以提供 `context_window`、`context_length` 和 `max_tokens`，这些值会随模型目录返回给聊天界面。服务仅返回模型 ID 或未提供级别时，动态目录省略 `thinking_levels`。明确返回 `reasoning: false` 或 `thinking_levels: []` 时保留空数组。oMLX 只返回模型 ID 时，Pi 在内部使用 `32768` 的上下文窗口和 `4096` 的输出上限作为 SDK 的兼容默认值。

```toml
[engines.pi-local]
adapter = "pi"

[agents.pi-local]
engine = "pi-local"
options = { openai_compatible_base_url = "http://127.0.0.1:8001/v1" }
```

省略 `model` 时使用服务返回的第一个模型。需要 API key 时填写 `openai_compatible_api_key_env` 环境变量名，多个兼容服务可用 `openai_compatible_provider` 指定 provider。请求有 5 秒超时，失败会把原因返回给模型目录调用方，不会回退到工作区内的命令执行。

### 阶段 P1：核心骨架与纯函数测试（不依赖真实 LLM）

1. 搭建 `adapters/banzi-pi/` 工程与严格 TypeScript 类型（与 `docs/adapter/protocol.md`、`src/event.rs` 字段逐一锁定）。
2. 实现 `protocol.ts`（stdout 隔离、16MiB 限制、并发请求表）、`normalize.ts`、`translate.ts`。
3. 编写单元测试：
   - `ToolAction` 归一（7 个内置工具 + banzi 工具 + 未知工具）与 `deny_actions` 计算；
   - `bash` 累积 `partialResult` 差分算法（含正常追加与截断窗口）；
   - `edit` 的 `details.patch` → `FileDiff` 映射；
   - `options` 未知键 `-32602` 拒绝、非法模型/思考深度 `-32602` 拒绝、非法协议版本 `-32001` 拒绝；
   - `usage_updated` 在零价格模型下省略 `cost_usd`。

### 阶段 P2：Pi SDK 集成与 Mock LLM 端到端测试

1. 实现 `extension.ts` 与 `session.ts`，对接 `@earendil-works/pi-coding-agent` `0.76.x`。
2. 在测试中通过 Pi `ModelRegistry.registerProvider` 注册一个确定性 Mock `streamSimple` 提供商，以子进程方式完整跑通协议 v4 全矩阵：
   - `initialize` → `session/start` → 文本/思考流 → `usage_updated` → `end_turn`；
   - `edit`/`write`/`bash` 权限拦截：允许、修改 `updated_input` 后生效、拒绝产生 `status = "declined"` 且未落盘；
   - `InBand` banzi 工具调用：成功读回结果、`is_error = true` 作为工具错误交给模型；
   - `session/set_tools` 动态新增/移除工具并验证 LLM 工具表随之变化；
   - `session/cancel` 中断正在等待 `session/permission`、`session/tool_call` 和长时 `bash` 的轮次；
   - `session/set_model`、`session/set_thinking`、`session/set_mode`；
   - `models/list` 返回带凭据的 Pi 模型、每个模型的推理级别和上下文元数据；切换模型后推理级别列表随之更新；
   - `resume`（续接历史）与 `fork`（独立新分支）以及未知 `session_id` 返回 `-32003`；
   - `skill_dirs` 隔离（确保全局/仓库未授权技能不被加载）；
   - `shutdown` 与 stdin EOF 无残留进程退出。
3. 目录联调覆盖模型目录缓存、并发请求合并、凭据目录切换和过期响应丢弃。模型目录缺少上下文长度时，客户端继续使用会话 `usage_updated` 的实际值，不填猜测值。

### 阶段 P3：`banzi adapter-check` 与真实模型验收

1. 运行 `banzi adapter-check` 验证 8 项一致性检查（使用真实模型与明确触发权限/工具/取消的提示词）：
   ```sh
   banzi adapter-check \
     --spec /path/to/pi-check-spec.json \
     --permission-prompt "请使用 bash 工具执行 echo pi_perm_probe" \
     --tool-prompt "请调用 probe 工具并将结果原样回复" \
     --cancel-prompt "请使用 bash 工具执行 sleep 30" \
     -- /path/to/banzi pi
   ```
2. 接入 banzi daemon 的真实场景验收（结果回填 `banzi-03` 第 13.8 节，脱敏录制归档至 `tests/fixtures/pi/0.76.0/`）：
   - **直接对话**：`read`/`grep`/`ls` 免打扰，`edit`/`bash` 触发审批；
   - **worktree 成员分派**：自动放行工作区内编辑与登记命令，拦截 `git push` 与 `AGENTS.md`/`CLAUDE.md` 修改，调用 `report_task` 完成分派，保留工作树供用户手动提交；
   - **superagent 位置**：`deny_actions` 禁用 `edit`/`write`/`bash`，仅凭 banzi 编排工具完成 `get_team` → `assign` → 唤醒 → `finish_task`；
   - **续接与恢复**：关闭进程后按 `session_id` 恢复上下文并回忆口令；
   - **技能隔离**：在用户全局 `~/.pi/agent/skills` 与仓库 `.pi/skills` 放置 canary 技能，确认 `skill_dirs` 未包含时模型不可见。
   - **模型选择**：Pi、Codex 和 agy 在对话界面使用模型与推理级别下拉列表。Pi 的上下文长度来自 `ModelRegistry`，Codex 和 agy 未提供时显示运行中 usage 的上下文窗口，不允许客户端按模型名称推断。

---

## 8. 验证状态

- P1、P2 已实现。Node.js 22.19.0 和 26.11.1 通过 13 项测试。Pi SDK 执行过的 7 项 `banzi adapter-check` 检查均通过，原生提问因未声明能力而跳过。
- P3 已完成模拟模型下的真实 daemon 联调，结果见[方案设计第 13.8 节](../design/banzi-03-方案设计与实现.md#138-pi-0760-本地验证记录2026-12-03)。真实供应商模型验收需要先配置 Pi 可用的模型与凭据。
