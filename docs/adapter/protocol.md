# banzi 适配器协议

> 协议版本号 `4`（对应 `src/engine/external.rs`），参考实现为 `banzi fake-agent`。
> 相关设计：[适配器总览](README.md) · [会话事件模型](../api/event-model.md) · [会话与提示词注入](../architecture/sessions-and-prompts.md)
>
> [记忆参考与管理员会话边界](#memory-target)见第 5.2 节。客户端协议 v44。[项目角色与重载](../api/README.md#role-api)沿用适配器 v4 的字段。

## 1. 定位

banzi 通过引擎适配器接入 agent。适配器有两种写法:

- **内置适配器**:写在 banzi 里的 Rust 模块,把某个引擎的官方接口翻译成 banzi 的统一模型。Claude Code、Codex 用这种。
- **外置适配器**:一个独立的程序,在 stdin / stdout 上说本文定义的协议。banzi 里只有一个通用的 `external` 适配器负责启动它、转发消息。

本协议就是把 banzi 内部的适配器接口(会话参数、会话操作、统一事件)原样搬到线上。说这套协议的程序下文叫 **agent 程序**,它可以是:

| 用途 | 说明 |
|---|---|
| 自研 agent | agent 自己直接实现本协议,不需要中间层 |
| 边车 | 一个小程序包住某个引擎的 SDK,对 banzi 说本协议。例如 Node 程序调 Claude Agent SDK(Claude Code 内置适配器走不通时的退路),或者包住 pi、opencode |

**设计原则:**

1. **控制通道。** banzi 对 agent 的控制（发送 prompt、取消、换模型、权限请求与提问及其回答）全部走适配器，不经 MCP 转发（R-ENG-9）。banzi 工具默认经同一通道调用，缺少内带能力时才按第 5.9 节转接。
2. **只定义 banzi 用得到的东西。** 一个进程一个会话;没有多会话、没有客户端提供的文件系统和终端、没有认证。
3. **完全自研内容类型,不依赖 ACP。** 会话流的事件与 prompt 输入块统一使用 banzi 自研的[会话事件模型](../api/event-model.md),banzi 内部、客户端协议与外置适配器共用同一套结构,零外部 ACP schema 依赖。
4. **按能力实现。** agent 程序在握手时声明能力;没有的能力不用实现,banzi 不会调用。**没有权限控制的 agent 不需要实现权限请求**,banzi 也不为它另做权限功能。

## 2. 进程与传输

- banzi 按配置启动 agent 程序,每个成员实例一个进程,一个进程只承载一个会话。

  ```toml
  [engines.myagent]
  adapter = "external"
  command = "/usr/local/bin/myagent"
  args = ["--banzi"]
  ```

- **输入限制:** banzi 接收的单行最多 16MiB UTF-8 字节,不含 LF(CRLF 的 CR 计入)。即使没有换行也立即检测上限;超限或非法 UTF-8 结束适配器进程组,等待中的请求失败,不把后续片段当新帧。ACP/MCP 转接也采用同一上限。
- **帧:** stdin 和 stdout 上一行一个 JSON 对象(UTF-8,对象内不含换行),格式是 JSON-RPC 2.0。stdout 只能出现协议帧;日志写 stderr,banzi 把它收进该实例的进程日志。
- **双向:** 两边都会发请求,也都会收请求。请求可以并发,应答按 `id` 对应,不保证顺序。agent 程序在一轮进行中必须仍能收 `session/cancel`。
- **进程环境**由 banzi 在启动时设好,不在协议里重复:工作目录是会话的 cwd;环境变量有 `BANZI_TEAM`、`BANZI_MEMBER`、`BANZI_PORT_BASE` 和成员配置的缓存变量。同一任务同一成员共用一个会话，不同任务独立分配运行目录和端口段。
- **字段命名:** 协议与事件载荷统一采用 snake_case,与 banzi 协议及[会话事件模型](../api/event-model.md)一致。
- **记录。** daemon 负责[档案脱敏和诊断过滤](../api/event-model.md#memory-reference)。管理员不保存原始协议帧，普通成员及直接对话只保留协议定位。适配器不另存私有载荷，不上报 `memory_reference`。
- **banzi 一侧的等待时间。** `initialize` 10 秒，`session/start` 120 秒，取消、换模型等控制请求 30 秒，`shutdown` 之后 5 秒。`session/prompt` 没有墙钟时限，分派另有轮次上限。超时的控制请求按失败处理，不会结束进程。

## 3. 生命周期

```mermaid
sequenceDiagram
    participant B as banzi(external 适配器)
    participant A as agent 程序
    B->>A: 启动进程
    B->>A: initialize
    A-->>B: 协议版本、能力
    B->>A: session/start(会话参数、工具表)
    A-->>B: session_id
    loop 每一轮
        B->>A: session/prompt
        A--)B: session/update(通知,多条)
        A->>B: session/permission(可选)
        B-->>A: 允许 / 拒绝
        A->>B: session/tool_call(可选)
        B-->>A: 工具结果
        A-->>B: session/prompt 的应答:stop_reason
    end
    B->>A: shutdown
    A-->>B: 应答后退出
```

- `initialize` 之后不一定跟着 `session/start`:banzi 在 daemon 启动和 `teams check` 时会做一次**探测**(启动、`initialize`、`shutdown`),用来确认版本和能力。所以 `initialize` 里不要做昂贵的事。
- 一轮 = 一次 `session/prompt` 请求。banzi 保证上一轮结束前不发下一个 prompt。
- stdin 被关闭而没有收到 `shutdown`,说明 banzi 已经不在了,agent 程序应当退出。

## 4. 方法一览

**banzi → agent 程序**

| 方法 | 类型 | 需要的能力 | 说明 |
|---|---|---|---|
| `initialize` | 请求 | — | 握手:版本、能力 |
| `models/list` | 请求 | `list_models` | 枚举当前可用模型（可在 `initialize` 后直接调用，无需 `session/start`） |
| `session/start` | 请求 | — | 建立会话;带 `resume` 时需要 `resume` |
| `session/prompt` | 请求 | — | 开始一轮;应答即本轮结束 |
| `session/cancel` | 请求 | `cancel` | 取消当前一轮 |
| `session/set_model` | 请求 | `set_model` | 会话中途换模型 |
| `session/set_mode` | 请求 | `set_mode` | 会话中途换权限模式 |
| `session/set_thinking` | 请求 | `set_thinking` | 会话中途换思考深度 |
| `session/set_tools` | 请求 | `live_tool_update` | 替换 banzi 工具表 |
| `shutdown` | 请求 | — | 结束 |

**agent 程序 → banzi**

| 方法 | 类型 | 需要的能力 | 说明 |
|---|---|---|---|
| `session/update` | 通知 | — | 会话流事件 |
| `session/permission` | 请求 | `permission_requests` | 权限请求,等 banzi 的决定 |
| `session/question` | 请求 | `questions` | 向驱动方提问,等回答 |
| `session/tool_call` | 请求 | `banzi_tools = "in_band"` | 调用 banzi 提供的工具 |

没有声明的能力,banzi 不会调对应的方法,agent 程序也不要发对应的请求。

## 5. 方法详述

本节按交互顺序展示报文。`→` 表示 banzi 发给适配器，`←` 表示适配器发给 banzi。示例省略 `"jsonrpc":"2.0"` 并按需换行。实际传输时每帧为单行 JSON，不包含箭头。

### 5.1 `initialize`

```text
→ {"id":1,"method":"initialize","params":{
     "protocol_version":4,
     "host":{"name":"banzi","version":"0.1.0"}}}
← {"id":1,"result":{
     "protocol_version":4,
     "agent":{"name":"myagent","version":"0.3.0"},
     "capabilities":{
       "permission_requests":true,"questions":false,
       "cancel":true,"set_model":true,"set_mode":false,"set_thinking":true,
       "resume":true,"fork":false,
       "external_mcp":false,"banzi_tools":"in_band","live_tool_update":true,
       "reports_cost":true,"list_models":false}}}
```

agent 程序不支持 banzi 给的版本时,返回错误 `-32001`，在 `data.agent_protocol_version` 中给出自身支持的版本。banzi 把这个引擎标红并说明原因,不影响其他引擎。

`agent.version` 用于和配置里固定的 `version` 比对(R-ENG-5)。`list_models` 可省略，默认为 `false`。

### 5.1b `models/list`（需要 `list_models = true`）

```text
→ {"id":2,"method":"models/list","params":{"auth_home":"/path/to/auth","options":{"openai_compatible_base_url":"http://127.0.0.1:8001/v1"}}}
← {"id":2,"result":{"models":[
     {"id":"openai/gpt-5","label":"GPT-5","thinking_levels":["low","medium","high"],
      "default_thinking":"medium","context_window":200000,"max_output_tokens":16384}]}}
```

- 可在 `initialize` 之后直接调用（不需要先建立会话），用于配置编辑器或客户端获取可用模型下拉候选。
- `params.auth_home` 可选，表示此次查询参考的凭据/模型目录。
- 角色环境在实例启动时传给引擎进程，工具与 Hook 的分派变量只传给各自子进程，均不增加协议字段。详见[环境变量](../architecture/tools-and-hooks.md#31-变量来源)。

- `params.options` 可选，由 banzi 提供适配器专属的模型发现选项，具体示例见 [Pi 模型目录](pi.md#23-自动获取模型与-openai-兼容服务配置)。客户端不能借此传入未保存的引擎命令、明文密钥或任意凭据路径。
- `models` 数组中每项含必填 `id`，以及可选 `label`、`thinking_levels`、`default_thinking`、`context_window` 和 `max_output_tokens`。
- `thinking_levels` 使用三态语义。省略或 `null` 表示未提供目录，空数组表示明确不支持推理级别，非空数组表示可选级别。banzi 转发时省略未知字段，保留空数组和非空数组。客户端不得把这三种情况混为一谈。
- 上下文或输出上限缺失时保持省略或 `null`，客户端不得根据模型名称猜测数值。
- 按[项目角色接口](../api/README.md#role-api)，banzi 对 `config/models` 仅在 `team`、`member` 成对提供且已保存角色的引擎与 `engine_name` 匹配时传入该角色的选项。省略角色时采用引擎默认值。`sessions/models` 使用实例启动时的受信配置。两者的 `auth_home` 均由 banzi 推导，适配器不得把客户端提供的任意目录当作授权凭据来源。

### 5.2 `session/start`

下例按[任务工作区](../architecture/workspace-and-records.md)展示普通成员路径。引擎直接使用会话传入的值，不从 `cwd` 推断成员或拼接 `home`。

```text
→ {"id":2,"method":"session/start","params":{
     "cwd":"/data/banzi/teams/zed/tasks/t_12/homes/server-dev",
     "add_dirs":[{"path":"/data/banzi/teams/zed/tasks/t_12/shared","writable":true},
                 {"path":"/data/banzi/teams/zed/main/public","writable":false},
                 {"path":"/code/zed/docs","writable":false}],
     "system_prompt":"你是 zed 项目组的 server-dev……",
     "allow_tools":[],
     "deny_tools":["web_search"],
     "deny_actions":[],
     "permission_mode":"default",
     "model":"my-model-large",
     "thinking":"high",
     "options":{"verbosity":"low"},
     "max_turns":50,
     "home":"/data/banzi/teams/zed/runtime/server-dev/t_12",
     "mcp_servers":{"docs":{"command":"docs-mcp","args":["--stdio"],"env":{}}},
     "skill_dirs":[],
     "tools":[{"name":"report_task","description":"上报进展或结果……","input_schema":{"type":"object","properties":{}}}],
     "resume":null}}
← {"id":2,"result":{"session_id":"7f3c…","permission_modes":["default","strict","plan"],"settings":{"model":"provider/actual","thinking":"medium"}}}
```

`cwd` 是会话进程的工作目录，`home` 是工作树外的引擎运行环境。banzi 传入规范化的绝对路径，按[会话位置](../architecture/sessions-and-prompts.md#21-位置与工作目录)和[附加目录规则](../architecture/sessions-and-prompts.md#26-启动时组装附加目录)生成 `add_dirs`。`writable: false` 表达只读要求，具体执行能力取决于引擎。适配器不得自行扩大目录范围。

banzi 主动读取任务入口，将路径和岗位约束写入 `system_prompt`。上例成员在 `../../shared/report.md` 写入交付材料，按任务根上报 `shared/report.md`。适配器无需向上查找 `AGENTS.md`。同一任务的会话复用限于当前工作序号。[任务重开](../architecture/task-reopen.md)后保留工作树，新会话的 `resume` 为空。

**现行协议字段**如下。

| 字段 | 含义 |
|---|---|
| `cwd` | 会话的工作目录(与进程的工作目录相同) |
| `add_dirs` | 工作目录之外的附加目录，`writable` 为假表示只读要求。全权限下原生工具能否强制执行由引擎决定 |
| `system_prompt` | Banzi 组装的系统提示词，含角色正文、身份与职责、平台限制、适用的项目规则、记忆约定及工作目录说明。任务外直接对话还包含预加载技能正文。任务成员与带队人的预加载正文在首条分派或任务消息中。供[完整预览](../architecture/sessions-and-prompts.md#prompt-preview)核对，可为 `null` |
| `allow_tools`、`deny_tools` | 项目角色配置的原生工具允许和禁止清单，工具名由引擎定义 |
| `deny_actions` | 按会话位置禁用的动作。`read` 禁用文件读取、搜索和网络检索工具，`edit` 禁用文件修改，`execute` 禁用命令执行，`delegate` 禁用原生子 agent。带队人和项目组记忆管理员均禁用以上四种动作，适配器按收到的列表关闭对应原生工具。 |
| `permission_mode` | 角色选择的引擎权限模式名。带队人和管理员省略 `mode` 时传 `null`，由引擎采用默认模式。任何模式都不能放开 `deny_actions` |
| `model` | 为 `null` 时使用引擎默认值 |
| `thinking` | 角色选择的思考强度，由引擎定义可用值，可能为 null |
| `options` | 引擎特有的其余配置，键值来自角色的 `options`;没有时是空对象。不认识的键应当在这里报错(`-32602`),不要悄悄忽略 |
| `max_turns` | 第二道保险;权威的轮次计数在 banzi |
| `home` | 成员运行目录，存放引擎设置与凭据链接 |
| `mcp_servers` | 普通角色选择并获准的外部 stdio MCP 服务，以及 `banzi_tools = "relay"` 时由宿主注入的内部 `banzi` 转接服务。`external_mcp` 只约束外部服务，未声明支持时选择外部服务会报错。带队人和管理员禁止外部服务，仍可使用内部转接 |
| `skill_dirs` | 本实例固定版本的只读技能目录，每项对应一个已选包，含 `SKILL.md`。只有 `native_skills = true` 时才可下发，带队人可用，管理员始终为 `[]` |
| `tools` | banzi 提供给这个会话的工具，包括按成员选用的自定义命令工具，见 5.9。分派 Hook 在宿主执行，不出现在这张表中。没有内带能力时总是空的 |
| `resume` | `{"session_id":"…","fork":false}`:接着之前的会话;`fork` 为真表示从它分叉出新会话 |

**[技能读取通道](../architecture/sessions-and-prompts.md#skill-access)的约束。** 宿主核对实例、授权、版本及目录归属，准备只读副本并限制文件权限。适配器仅按传入清单加载，不得修改包内文件、扫描或暴露父目录及相邻包，也不得将技能目录加入 `add_dirs` 或放宽 `deny_actions`。带队人即使加载原生技能，仍禁用原生文件读取工具。只读约定适用于宿主和适配器管理的访问，全权限 Shell 等进程的隔离依赖引擎沙箱与宿主机权限。

`session/start` 应答的可选字段 `settings` 表示启动后实际采用的设置，字段语义与 `session/set_*` 的应答相同。`model`、`mode` 和 `thinking` 可以省略，省略时沿用请求值，`thinking: null` 表示清除。daemon 在登记会话代次的同一事务中保存当前设置，不写入用户覆盖记录。适配器应在启动应答中报告已知的校正值，不再为同一初值另发通知，避免迟到的启动通知覆盖用户已确认的手动切换。这是 v4 的可选扩展。

`session/start` 应答的可选字段 `permission_modes` 是本次会话可选的权限模式名称数组，考虑本实例启动参数和岗位限制。只有声明 `set_mode=true` 的适配器可提供。每个值须能直接作为 `session/set_mode` 的 `mode`，同义名称只列一种。未提供表示未知，空数组表示实例禁止切换，客户端在这两种情况下都只读显示当前值。候选在实例启动时确定，实际切换仍由适配器校验。此字段为 v4 可选扩展，旧适配器无需修改握手。

应答里的 `session_id` 是引擎原生会话标识，续接时放入 `resume`。它与[会话档案](../api/event-model.md)使用的 banzi 会话 ID 分开。

按[主动重载设计](../architecture/sessions-and-prompts.md#instance-reload)，旧进程停止后另启新进程，`resume = null`。不传历史、摘要或旧的临时模型覆盖。即使适配器支持恢复或分叉，也不得续接原线程。用户更新技能源不会更换已启动实例的技能目录。角色配置、预览、差异比较和重载均由上游完成，适配器无额外的角色管理方法。

一个进程只能 `session/start` 一次，第二次返回 `-32004`。`resume` 指向的会话找不到时返回 `-32003`。由 banzi 按[会话位置与恢复规则](../architecture/sessions-and-prompts.md)处理后续操作。适配器不自行重建历史或重发消息。

<a id="memory-target"></a>

#### 记忆参考与管理员会话边界

按[正式设计](../memory/design.md#curator)，项目组可独立配置一个 `[memory_curator]` 位置。banzi 核对位置并生成受限的 `session/start` 参数。适配器按参数执行，不从任务 ID、工作目录或自然语言推断身份。位置与投递归属留在 banzi 内部，v4 无需增加角色字段。

| 位置或资料 | 对适配器的要求 |
|---|---|
| 普通成员、带队人、普通直接对话 | 沿用对应位置的目录、工具和恢复规则。系统提示词说明使用方式，banzi 在投递前解析 `@memory:`，按范围和预算单独附加动态参考资料。适配器按收到的 `system_prompt` 与 `session/prompt` 内容传递，不自行展开、跟随链接或读取 Block 文件 |
| 项目组记忆管理员 | 独占空目录 `runtime/<成员>/curation/<会话 ID>/work/`，`add_dirs = []`、`skill_dirs = []`，无外部 MCP。`deny_actions = ["read","edit","execute","delegate"]`，切换模式不能放开。仅提供获准的记忆和本组待审草稿工具，不提供任务派发、命令、工作区、审批或推送工具。不单独设置五轮上限 |
| 管理员启动与结束 | 每次启动 `resume = null`。沿用[适配器等待时间](#2-进程与传输)，不额外设置管理员墙钟时限。同组可重订仍在运行的会话。关闭、回收或异常退出后不续接、不分叉、不加载旧上下文、不重放。即使引擎支持恢复也不传旧标识。核对[脱敏对话档案](../api/event-model.md#memory-reference)后清理临时目录、原生历史和诊断副本，残留不得复用 |

记忆及草稿工具按[客户端协议](../api/README.md#memory-target)和本次实际工具表提供。默认走内带通道，仅在需要转接时保留 banzi 自己的 MCP 服务。缺少工具投递能力的适配器不能承担管理员位置。控制与提问始终走适配器。[原生权限请求](../architecture/sessions-and-prompts.md#41-现行权限请求处理)由 banzi 直接拒绝，不能借 `session/permission` 追加授权。引擎未声明的能力不得假定可用。

`memory_reference` 由 daemon 生成，适配器不得通过 `session/update` 上报。草稿工具的起止与增量须保留同一 `call_id`，供 banzi [按整次调用省略私有载荷](../api/event-model.md#memory-reference)。实现时若改动共享序列化类型，须同步本协议与 `banzi fake-agent`，不兼容变更须提升 `ADAPTER_PROTOCOL_VERSION`。

### 5.3 `session/prompt`

```text
→ {"id":3,"method":"session/prompt","params":{
     "source":"superagent",
     "content":[{"type":"text","text":"实现配置热加载,完成标准:……"}]}}
   …(本轮进行中:session/update、session/permission、session/tool_call)…
← {"id":3,"result":{"stop_reason":"end_turn","cost_usd":0.42}}
```

| 字段 | 含义 |
|---|---|
| `source` | 谁发的:`me`(我)、`superagent`、`system`(唤醒、恢复说明)。只是告知,agent 程序可以忽略 |
| `content` | banzi 的 `PromptBlock` 数组。文本为 `{"type":"text","text":"…"}`，附件为 `{"type":"attachment","kind":"image","name":"图","path":"…","mime_type":"image/png"}` |
| `stop_reason` | banzi 的 `StopReason`，取 `end_turn`、`max_turns`、`timeout`、`error` 或 `cancelled` |
| `cost_usd` | 这一轮的费用。没有 `reports_cost` 能力或算不出来时不带 |

这一轮因为 agent 自身的故障没法完成时,返回 JSON-RPC 错误;banzi 把它当作一轮失败,会话仍然可用。进程直接退出则按中断处理。

### 5.4 `session/update`(通知)

```text
← {"method":"session/update","params":{
     "event":{"type":"assistant_delta","text":"我先看一下现有的加载逻辑。"}}}
← {"method":"session/update","params":{
     "event":{"type":"tool_call_started","call_id":"c1","name":"run_command","title":"cargo test -p config","kind":"command"}}}
```

`event` 采用[会话事件模型](../api/event-model.md)中的适配器事件。由 daemon 补齐信封序号、保存快照并推给客户端。常见类型有 `assistant_delta`、`thought_delta`、`tool_call_started`、`tool_call_updated`、`plan_updated`、`usage_updated`、`settings_changed`。用户消息、轮次边界和编排卡片由 daemon 生成。每轮以 `session/prompt` 的应答结束，通知与应答按 stdout 上的顺序投递。

`usage_updated` 可带 `turn`、`total` 或两者。`turn` 覆盖一次 `session/prompt` 中的所有模型请求，`total` 是原生会话累计值。每次发送当前快照，接收方按范围覆盖。只提供累计值的引擎省略 `turn`。窗口取最近一次有效占用和明确的上限。引擎没有提供的计数和金额请省略。

`UsageStats` 保留原始的 `input_tokens` 和 `output_tokens`。适配器 v4 可选报 `cache_read_tokens`、`cache_write_tokens`、`reasoning_tokens` 以及 `input_includes_cache_read`。输入已包含缓存读取时必须设置 `input_includes_cache_read=true`，默认值为 `false`。`cache_write_tokens` 只填写输入以外另计的缓存写入。推理已包含在输出中。

daemon 根据 Token 计算 [`reference_cost_usd`](../api/event-model.md#33-计划设置与用量)，不采用适配器传入的折算值。所有模型每百万 Token 的参考价为输入 $1、输出 $5、缓存读取 $0.10。`reports_cost=false` 的引擎只需上报 Token 就能参与这项统计。

`session/prompt` 最终应答与 `turn.cost_usd` 都有金额时，daemon 只计最终应答。没有最终金额时取相同轮次最后上报的 `turn.cost_usd`。`total.cost_usd` 不作为单轮费用。

适配器按实际工具调用报告事件，不上报 `memory_reference`。daemon 根据实际投递和访问生成参考事件，并在写档前执行脱敏。

### 5.5 `session/permission`

agent 准备执行一个需要许可的工具时发出,**然后等待**。

```text
← {"id":"p1","method":"session/permission","params":{
     "tool_call_id":"c1",
     "tool_name":"shell",
     "input":{"command":"cargo test -p config"},
     "action":{"kind":"execute","command":"cargo test -p config"}}}
→ {"id":"p1","result":{"decision":"allow"}}
```

| 字段 | 含义 |
|---|---|
| `tool_call_id` | 对应会话流里的哪个工具调用。可以不带 |
| `tool_name`、`input` | agent 自己的工具名和完整输入。banzi 只用来展示和记录 |
| `action` | **归一后的动作**,banzi 的授权策略只看它,见下表 |
| `proposed_diff` | 可选拟改动预览，数组元素为 `{path,old_path?,patch?}` |

`action` 的取值:

| `kind` | 其他字段 | 含义 |
|---|---|---|
| `read` | `paths` | 读文件 |
| `search` | — | grep、glob、列目录 |
| `edit` | `paths` | 新建、修改、删除、移动文件 |
| `execute` | `command` | 执行命令,带命令全文 |
| `fetch` | — | 网络读取 |
| `banzi_tool` | — | 调 banzi 的工具(一般不需要为它发权限请求) |
| `other` | — | 其余;策略默认交给我 |

应答:

```json
{"decision":"allow"}
{"decision":"allow","updated_input":{"command":"cargo test -p config -- --nocapture"}}
{"decision":"deny","message":"未登记的命令,需要我确认后在配置里登记"}
```

- `updated_input` 存在时,用它代替原输入执行。
- `deny` 的 `message` 是给模型看的,应当作为工具结果交给它。
- 这个请求可能挂很久(等我在手机上回答)。**agent 程序不要给它设超时。**
- banzi 的默认策略会自动放行大部分请求(工作目录内的修改、登记过的命令),所以该问就问,不用为了减少打扰而自己判断。

没有 `permission_requests` 能力的 agent 不发这个请求,banzi 的授权策略对它不起作用;能做什么完全由 `allow_tools` / `deny_tools`、工作目录和 agent 自己的沙箱决定。

### 5.6 `session/question`

```text
← {"id":"q1","method":"session/question","params":{
     "question":"热加载失败时保留旧配置还是退出?",
     "options":["保留旧配置","退出"]}}
→ {"id":"q1","result":{"answer":"保留旧配置"}}
```

`options` 为空表示自由回答。选项也可使用 `{id,label,desc?}` 结构，选择后 `answer` 返回该选项的 `id`。字符串选项的文本同时用作 ID 与显示名称。谁来回答由 banzi 决定。

### 5.7 `session/cancel`

```text
→ {"id":4,"method":"session/cancel"}
← {"id":4,"result":{}}
← {"id":3,"result":{"stop_reason":"cancelled"}}
```

应答 `session/cancel` 表示已经收到;随后尽快结束当前一轮,让挂着的 `session/prompt` 以 `cancelled` 返回。没有进行中的一轮时直接应答,不算错误。

取消时 agent 程序还在等的请求,banzi 都会给出应答:`session/permission` 得到 `deny`,`session/question` 和 `session/tool_call` 得到错误 `-32009`。agent 程序不需要自己清理。

### 5.8 `session/set_model`、`session/set_mode`、`session/set_thinking`

```text
→ {"id":5,"method":"session/set_model","params":{"model":"my-model-small"}}
← {"id":5,"result":{"model":"provider/my-model-small","thinking":"off"}}
→ {"id":6,"method":"session/set_mode","params":{"mode":"plan"}}
← {"id":6,"result":{}}
→ {"id":7,"method":"session/set_thinking","params":{"thinking":"low"}}
← {"id":7,"result":{}}
```

从下一轮开始生效。成功应答的 `result` 含 `model`、`mode` 或 `thinking` 中与请求相关的最终字段。`session/set_model` 必须返回最终 `model` 和 `thinking`。如果模型切换触发推理级别回退，`thinking` 返回回退后的值。明确不支持推理级别时返回 `"thinking": null`。名字不认识时返回 `-32602`。

daemon 根据应答发布一次 `settings_changed`，并在同一事务中保存会话覆盖。连带变化会反映在当前会话，只有用户已覆盖的字段才随会话恢复。启动校正值随 `session/start` 的 `settings` 返回。运行中引擎自主产生的 `settings_changed` 通知只更新当前状态。

切换模型时，适配器必须校验旧的 `thinking`。如果新模型不支持旧值，应在本次 `session/set_model` 应答中返回新模型的 `default_thinking`，或者在明确不支持推理时返回 `"thinking": null`。daemon 和客户端都以该应答为权威，不能只清空界面而继续向下一轮携带旧值。

模型、权限模式和思考深度的初值取自项目角色，具体取值由引擎规定。会话中途只能按适配器声明的能力临时切换。会话的 `options` 在 `session/start` 时确定，不能通过 `session/set_*` 修改。修改角色配置后，由用户主动重载运行实例或在后续新会话使用。

### 5.9 banzi 工具:`tools`、`session/tool_call`、`session/set_tools`

banzi 按岗位提供工具。superagent 用 `status`、`list_members` 查阅看板与成员，用 `assign_card` 选人。执行成员使用 `team_info`、`report_task` 和配置授权的命令工具。仅允许投卡的成员可用 `request_delegate`。项目组管理员只使用本组授权的记忆工具，见[会话边界](#memory-target)。工具参数由会话的工具表提供，协议封装不随任务卡变化。

按[技能读取通道](../architecture/sessions-and-prompts.md#skill-access)，带队人、任务成员以及有内带或转接能力的普通直接对话可以使用 `skill_read`。服务端逐次核对实例固定版本和当前授权。管理员不提供该工具。仅支持直接对话且不能投递工具的引擎若也没有原生技能能力，只能使用预加载正文。

**命令工具的目标授权规则。** `[[tools]]` 仅允许当前轮次绑定 `running` 分派且获授权的普通成员调用。无活动分派的任务内对话、任务外直接对话、带队人和记忆管理员均不得调用。会话可能跨卡复用，即使适配器仍展示工具名，banzi 也要按[调用身份和本轮分派](../architecture/sessions-and-prompts.md#27-命令工具的调用资格)重新校验。内带投递与转接采用同一规则，不依赖模型传入身份，也不新增 v4 字段。引擎原生 Shell 和文件工具仍按引擎能力及授权策略处理。

```json
{"name":"report_task",
 "description":"上报进展或结果。这是唯一的上报途径……",
 "input_schema":{"type":"object","properties":{"status":{"type":"string"}},"required":["status"]}}
```

agent 程序把它们登记给模型(怎么命名、怎么呈现由 agent 决定),模型调用时发:

```text
← {"id":"t1","method":"session/tool_call","params":{
     "name":"report_task","arguments":{"status":"done","summary":"……"}}}
→ {"id":"t1","result":{"text":"{\"assignment\":\"a_7\",\"state\":\"done\"}","is_error":false}}
```

- `name` 用工具表里的原名,不带 agent 自己加的前缀。
- `text` 原样作为工具结果交给模型。`is_error` 为真时 `text` 是失败原因,同样交给模型,不要当成协议错误处理。
- banzi 的工具都是立即返回的。耗时的操作(分派、命令工具)先返回一个编号,结果稍后以 `source = "system"` 的 prompt 送达。
- 调 banzi 工具不需要再发 `session/permission`。

工具表会变(审查类分派多一个 `diff`)。有 `live_tool_update` 能力时 banzi 发:

```text
→ {"id":8,"method":"session/set_tools","params":{"tools":[ … ]}}
← {"id":8,"result":{}}
```

整表替换,从下一次模型调用开始生效。没有这个能力时,banzi 在实例空闲时重启进程并用 `resume` 接上。

**工具转接。** `banzi_tools` 声明为 `"relay"` 时，banzi 会在 `mcp_servers` 中加入名为 `banzi` 的 stdio MCP 服务（`banzi mcp --session … --token …`）。适配器按普通 MCP 服务挂载，此时 `tools` 为空，不使用 `session/tool_call`。声明为 `"none"` 的 agent 只能用于普通直接对话，不能当带队人、任务成员或记忆管理员。优先使用内带通道。

### 5.10 `shutdown`

```text
→ {"id":9,"method":"shutdown"}
← {"id":9,"result":{}}
```

应答后退出,退出码 0。banzi 随后关闭 stdin;5 秒内没退出就结束进程。

## 6. 能力

`initialize` 应答里的 `capabilities`。全部必填,做不到就填 `false`,**不用为了凑能力去实现**。

| 字段 | 取值 | 为真表示 | 为假时 banzi 怎么做 |
|---|---|---|---|
| `permission_requests` | bool | 执行工具前发 `session/permission` | 授权策略不起作用;不为这种 agent 做任何权限功能 |
| `questions` | bool | 会发 `session/question` | 无影响 |
| `cancel` | bool | 支持 `session/cancel` | 取消 = 结束进程,需要时再 `resume` |
| `set_model` | bool | 支持会话中途换模型 | 只在 `session/start` 时生效 |
| `set_mode` | bool | 支持会话中途换权限模式 | 同上 |
| `set_thinking` | bool | 支持会话中途换思考深度 | 同上 |
| `resume` | bool | `session/start` 接受 `resume` | 续接和恢复改为新建会话并附上次结果 |
| `fork` | bool | `resume.fork` 可用 | 不使用分叉 |
| `external_mcp` | bool | 能挂载 `mcp_servers` 中的外部服务 | 角色选用外部 MCP 时报配置冲突。内部 `banzi` 转接由 `banzi_tools` 决定 |
| `native_skills` | bool，可省略，默认 `false` | 能从 `skill_dirs` 加载技能 | `skill_dirs = []`，按位置及工具能力使用 `skill_read` 或预加载 |
| `banzi_tools` | `"in_band"` / `"relay"` / `"none"` | 见 5.9 | 见 5.9 |
| `live_tool_update` | bool | 支持 `session/set_tools` | 工具表变化时重启实例 |
| `reports_cost` | bool | 已知时在 `session/prompt` 应答或 `usage_updated.turn` 报告 `cost_usd` | 无金额时仍可报告 Token |

## 7. 错误

JSON-RPC 错误对象:`{"code":…,"message":"…","data":…}`。`message` 会显示给我或交给模型,写清楚发生了什么。

| 码 | 含义 | 谁会返回 |
|---|---|---|
| `-32601` | 方法不存在(包括没声明能力的方法) | 双方 |
| `-32602` | 参数不合法 | 双方 |
| `-32603` | 内部错误 | 双方 |
| `-32001` | 协议版本不支持 | agent 程序 |
| `-32003` | 找不到(`resume` 指的会话) | agent 程序 |
| `-32004` | 状态不对(重复 `session/start`、上一轮没结束又来 prompt) | agent 程序 |
| `-32009` | 请求因取消或会话结束而作废 | banzi |

前几个码与 banzi 协议的错误码一致(同一个含义用同一个数);`-32009` 是本协议新增的。

## 8. 版本与兼容

- `protocol_version` 为整数，当前固定为 `4`。不兼容变更会提升版本号并要求服务端与外部程序同步升级。
- 兼容扩展（新增可选字段或受能力开关控制的方法）要求双方忽略未知字段。
- 每个对象可附带 `_meta` 字段存放自定义元数据，双方原样透传或忽略。

## 9. 完整示例

一个成员会话的一轮:收到分派,跑一条命令(问了权限),上报结果。`→` 是 banzi 发出,`←` 是 agent 程序发出。

```text
→ {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":4,"host":{"name":"banzi","version":"0.1.0"}}}
← {"jsonrpc":"2.0","id":1,"result":{"protocol_version":4,"agent":{"name":"myagent","version":"0.3.0"},"capabilities":{"permission_requests":true,"questions":false,"cancel":true,"set_model":true,"set_mode":false,"set_thinking":true,"resume":true,"fork":false,"external_mcp":false,"banzi_tools":"in_band","live_tool_update":true,"reports_cost":true}}}
→ {"jsonrpc":"2.0","id":2,"method":"session/start","params":{"cwd":"/w/server-dev","add_dirs":[],"system_prompt":"……","allow_tools":[],"deny_tools":[],"deny_actions":[],"permission_mode":null,"model":null,"thinking":"high","options":{},"max_turns":50,"home":"/h/server-dev","mcp_servers":{},"skill_dirs":[],"tools":[{"name":"report_task","description":"……","input_schema":{"type":"object"}}],"resume":null}}
← {"jsonrpc":"2.0","id":2,"result":{"session_id":"7f3c"}}
→ {"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"source":"superagent","content":[{"type":"text","text":"给 config 加热加载……"}]}}
← {"jsonrpc":"2.0","method":"session/update","params":{"event":{"type":"assistant_delta","text":"先跑一遍现有测试。"}}}
← {"jsonrpc":"2.0","method":"session/update","params":{"event":{"type":"tool_call_started","call_id":"c1","name":"shell","title":"cargo test -p config","kind":"command"}}}
← {"jsonrpc":"2.0","id":"p1","method":"session/permission","params":{"tool_call_id":"c1","tool_name":"shell","input":{"command":"cargo test -p config"},"action":{"kind":"execute","command":"cargo test -p config"}}}
→ {"jsonrpc":"2.0","id":"p1","result":{"decision":"allow"}}
← {"jsonrpc":"2.0","method":"session/update","params":{"event":{"type":"tool_call_updated","call_id":"c1","status":"completed"}}}
← {"jsonrpc":"2.0","id":"t1","method":"session/tool_call","params":{"name":"report_task","arguments":{"status":"done","summary":"热加载已实现,测试通过"}}}
→ {"jsonrpc":"2.0","id":"t1","result":{"text":"{\"assignment\":\"a_7\",\"state\":\"done\"}","is_error":false}}
← {"jsonrpc":"2.0","id":3,"result":{"stop_reason":"end_turn","cost_usd":0.42}}
→ {"jsonrpc":"2.0","id":4,"method":"shutdown"}
← {"jsonrpc":"2.0","id":4,"result":{}}
```

## 10. 与 banzi 内部类型的对应

协议就是这些 Rust 类型的 JSON 形式,字段名一一对应。`src/engine/external.rs` 里有测试锁定这一点:改这些类型的字段时测试会失败,要同步改本文;不兼容的变化要提升协议版本。

| 协议 | banzi 内部(`src/`) |
|---|---|
| `capabilities` | `engine::Capabilities`、`engine::ToolDelivery` |
| `session/start` 的参数 | `engine::SessionSpec`(`env` 不上线,在进程环境里) |
| `tools` 的元素 | `engine::ToolSpec` |
| `session/prompt` | `EngineSession::prompt` + `EngineEvent::TurnEnded` |
| `session/update` | `EngineEvent::Event` |
| `session/permission` | `EngineEvent::Permission`、`event::ToolAction`、`event::PermissionDecision` |
| `session/question` | `EngineEvent::Question` |
| `session/tool_call` | `EngineEvent::ToolCall`、`event::ToolCallResult` |
| `session_id` | `EngineEvent::EngineSessionId` |
| `session/cancel`、`set_model`、`set_mode`、`set_thinking`、`set_tools`、`shutdown` | `EngineSession` 的同名方法 |
| 进程退出 | `EngineEvent::Exited` |
| 两个方向的每一行 | `EngineEvent::Raw` |

## 11. 参考实现与一致性检查

- **banzi 外置适配器主机**：`src/engine/external.rs`
- **最小参考实现 `banzi fake-agent`**：`src/cli/fake_agent.rs`。不调用模型，按 prompt 前缀指令响应（`/permission <命令>`、`/tool <工具名> <JSON>`、`/question <问题>`、`/usage`、`/config`、`/tools`、`/slow`、`/fail <原因>`、`/crash`，其余原样回声）。可用于联调测试：

```toml
[engines.fake-agent]
adapter = "external"
command = "banzi"
args = ["fake-agent"]
```

- **内置 Pi 边车**：`banzi pi`，通过协议 v4 运行，详见 [Pi 适配器](pi.md)。
- **一致性自检工具 `banzi adapter-check`**：校验握手、会话、权限允许/拒绝、工具调用、提问、取消与关闭流程：

```sh
banzi adapter-check \
  --permission-prompt '/permission printf probe' \
  --tool-prompt '/tool probe {}' \
  --question-prompt '/question 请选择颜色' \
  --cancel-prompt '/slow' \
  -- /绝对路径/banzi fake-agent
```

`--timeout` 默认 60 秒（1–600），自检报告与 stderr 输出至工作目录下 `tmp/adapter-check-*`。可用 `--spec` 传入 JSON 指定 `cwd`/`home`/`model`/`thinking`/`permission_mode`/`env`/`options`。未声明的能力与未提供的触发场景标记为 `skipped`。
