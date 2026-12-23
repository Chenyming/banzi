# banzi 适配器协议

> 协议版本号 `4`（对应 `src/engine/external.rs`），参考实现为 `banzi fake-agent`。
> 相关设计：[适配器总览](README.md) · [会话事件模型](../api/event-model.md) · [会话与提示词注入](../architecture/sessions-and-prompts.md)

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

1. **一条通道。** banzi 对 agent 的全部控制(发 prompt、取消、换模型、权限请求及回答、提问及回答)和 agent 对 banzi 工具的调用,都在这一对管道上,不经 MCP 转发(R-ENG-9)。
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
- **记录:** banzi 把两个方向的每一行原样写进该会话的原始消息记录(R-REC-2),agent 程序不需要为此做任何事。
- **banzi 一侧的等待时间:** `initialize` 10 秒;`session/start` 120 秒;取消、换模型等控制请求 30 秒;`shutdown` 之后 5 秒。`session/prompt` 没有时限，分派另有轮次上限。超时的请求按失败处理,不会结束进程。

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

下面的示例省略了 `"jsonrpc":"2.0"`。

### 5.1 `initialize`

```json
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

agent 程序不支持 banzi 给的版本时,返回错误 `-32001`,`data` 里带它支持的版本:`{"agent_protocol_version":1}`。banzi 把这个引擎标红并说明原因,不影响其他引擎。

`agent.version` 用于和配置里固定的 `version` 比对(R-ENG-5)。`list_models` 可省略，默认为 `false`。

### 5.1b `models/list`（需要 `list_models = true`）

```json
→ {"id":2,"method":"models/list","params":{"auth_home":"/path/to/auth","options":{"openai_compatible_base_url":"http://127.0.0.1:8001/v1"}}}
← {"id":2,"result":{"models":[
     {"id":"openai/gpt-5","label":"GPT-5","thinking_levels":["low","medium","high"],
      "default_thinking":"medium","context_window":200000,"max_output_tokens":16384}]}}
```

- 可在 `initialize` 之后直接调用（不需要先建立会话），用于配置编辑器或客户端获取可用模型下拉候选。
- `params.auth_home` 可选，表示此次查询参考的凭据/模型目录。
- `params.options` 可选，由 banzi 从已保存的 agent 配置传入适配器专属的模型发现选项。Pi 支持 `openai_compatible_base_url`、`openai_compatible_api_key_env` 和 `openai_compatible_provider`，其中密钥通过 daemon 环境变量读取，用于从 OpenAI 兼容服务的 `/v1/models` 动态发现模型。客户端不能借此传入未保存的引擎命令、明文密钥或任意凭据路径。
- `models` 数组中每项含必填 `id`，以及可选 `label`、`thinking_levels`、`default_thinking`、`context_window` 和 `max_output_tokens`。
- `thinking_levels` 使用三态语义。省略或 `null` 表示未提供目录，空数组表示明确不支持推理级别，非空数组表示可选级别。banzi 转发时省略未知字段，保留空数组和非空数组。客户端不得把这三种情况混为一谈。
- 上下文或输出上限缺失时保持省略或 `null`，客户端不得根据模型名称猜测数值。
- `auth_home` 只能由 banzi 根据已保存的引擎和 agent 配置推导。外置适配器不得把客户端提供的任意目录当作授权凭据来源。

### 5.2 `session/start`

下例按[当前实现](../architecture/workspace-current.md)展示普通成员的路径。引擎应使用会话传入的路径，不能从 `cwd` 的最后一级目录推断成员或拼接 `home`。

```json
→ {"id":2,"method":"session/start","params":{
     "cwd":"/data/banzi/teams/zed/tasks/t_12/worktrees/server-dev",
     "add_dirs":[{"path":"/data/banzi/teams/zed/tasks/t_12/artifacts","writable":false},
                 {"path":"/data/banzi/teams/zed/tasks/t_12/scratch/server-dev","writable":true},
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
     "home":"/data/banzi/teams/zed/homes/server-dev/t_12",
     "mcp_servers":{"docs":{"command":"docs-mcp","args":["--stdio"],"env":{}}},
     "skill_dirs":[],
     "tools":[{"name":"report_task","description":"上报进展或结果……","input_schema":{"type":"object","properties":{}}}],
     "resume":null}}
← {"id":2,"result":{"session_id":"7f3c…","permission_modes":["default","strict","plan"]}}
```

**目标设计中的路径取值**。以下只说明 [banzi 如何组装会话目录](../architecture/sessions-and-prompts.md)，不新增字段或变更 v4 协议。表中 `cwd` 相对 `teams/zed/` 展示，实际传入规范化绝对路径。

| 会话位置 | 目标 `cwd` | 目标 `SessionSpec.add_dirs` |
|---|---|---|
| 普通任务成员 | `tasks/t_12/homes/<成员>/` | 自动加入本任务可写的 `tasks/t_12/shared/`、只读的 `main/public/`，另加获准的外部目录和必要的只读技能目录 |
| 任务外直接对话 | `direct-workspaces/session-<随机>/`，独立普通空目录，无 Git | 只读的 `main/public/`、本次对话获准的外部目录和必要的只读技能目录，不加入任务 `shared/` |
| 任务带队人 | `tasks/t_12/` | `[]` |
| 记忆管理员 | `runtime/<成员>/curation/<会话 ID>/work/`，单会话独占的空目录 | `[]` |

普通成员共享任务 Git 工作树，各自以私有目录为进程和会话的 `cwd`。`home` 仍指向工作树外的引擎运行环境。下例截取普通成员 `server-dev` 的目标启动参数，省略其他字段。

```json
{
  "cwd": "/data/banzi/teams/zed/tasks/t_12/homes/server-dev",
  "home": "/data/banzi/teams/zed/runtime/server-dev/t_12",
  "add_dirs": [
    {"path": "/data/banzi/teams/zed/tasks/t_12/shared", "writable": true},
    {"path": "/data/banzi/teams/zed/main/public", "writable": false},
    {"path": "/code/zed/docs", "writable": false}
  ],
  "system_prompt": "你是任务 t_12 的成员 server-dev。banzi 已读取任务入口 ../../AGENTS.md。严格遵守以下规则。任务内仅可写入私有目录 ./ 和共享目录 ../../shared/，公共资料 ../../../../main/public/ 和外部目录 /code/zed/docs 只读。上报使用任务根相对路径，如 shared/report.md。不得列举或搜索父目录，不得读取其他成员私有文件、任务档案和 Git 管理数据。不得自行提交或管理受管仓库分支。仅在本轮绑定运行中分派时调用获准的命令工具。"
}
```

即使没有外部 `roots`，普通任务成员仍获得可写的 `shared/` 与只读的 `main/public/`。禁止把任务根、`homes/` 父目录或其他成员的私有目录加入 `add_dirs`，也不再附加旧 `scratch/` 和 `artifacts/`。外部目录按成员授权与 `max_access` 取严格交集。

`main/` 是常规 Git 主工作树，`main/.git/` 保存共享的 Git 数据。banzi 只下发公共资料子目录 `main/public/`，不下发 `main/`、其上级目录及相应别名。下发前检查目录、子目录及链接目标，拒绝扩大权限的重叠授权。发现嵌套 `.git` 文件或目录、Git 管理区、对象库或越界链接时拒绝下发该公共目录。`writable: false` 表达只读要求，不能表达目录内每个排除项。适配器按已有能力处理，不能假定全部原生工具或 Shell 都能强制执行这些限制。

banzi 主动读取任务根的 `AGENTS.md`，按位置把入口信息、实际路径和强制规则放入 `system_prompt`。适配器无需向上查找该文件，也不得为此扩大授权。动态任务资料由系统按需提供，文件内容、报告和其他任务材料不能取得系统指令的优先级。示例成员写入 `../../shared/report.md` 后，按任务根上报 `shared/report.md`。

只有普通任务成员拥有任务私有工作目录。带队人保留原生动作禁用规则，通过专用工具只读 `main/public/`、任务 `AGENTS.md`、普通成员的 `homes/<成员>/` 及 `shared/`。记忆管理员只用记忆工具。响应中的原生 `session_id` 与[任务对话档案](../api/event-model.md)使用的 banzi 会话编号分属两套标识。按[任务重开草案](../architecture/task-reopen.md)，重开后首次启动该成员时沿用任务工作树，`resume` 为空。同一任务的会话复用限于当前工作序号。

**现行协议字段**如下。

| 字段 | 含义 |
|---|---|
| `cwd` | 会话的工作目录(与进程的工作目录相同) |
| `add_dirs` | 工作目录之外的附加目录，`writable` 为假表示只读要求。全权限下原生工具能否强制执行由引擎决定 |
| `system_prompt` | 追加的系统提示词:角色说明、项目组规则。可能为 null |
| `allow_tools`、`deny_tools` | agent 自带工具的白名单和黑名单,名字是 agent 自己的工具名,原样来自 agent 定义 |
| `deny_actions` | 按会话位置禁用的动作。`read` 禁用文件读取、搜索和网络检索工具，`edit` 禁用文件修改，`execute` 禁用命令执行，`delegate` 禁用原生子 agent。superagent 禁用以上四种动作，适配器按收到的列表关闭对应的原生工具。 |
| `permission_mode` | agent 自己的权限模式名,原样来自 agent 定义。可能为 null |
| `model` | 可能为 null,表示用 agent 的默认值 |
| `thinking` | 思考深度(推理强度)。取值由 agent 自己定义,原样来自 agent 定义;可能为 null |
| `options` | agent 特有的其余配置,键值原样来自 agent 定义的 `options`;没有时是空对象。不认识的键应当在这里报错(`-32602`),不要悄悄忽略 |
| `max_turns` | 第二道保险;权威的轮次计数在 banzi |
| `home` | 成员运行目录:agent 的设置、凭据链接放这里 |
| `mcp_servers` | agent 定义引用的外部 stdio MCP 服务。没有 `external_mcp` 能力时总是空的 |
| `skill_dirs` | 本地技能目录的列表(每个目录一个技能,含 `SKILL.md`)。有 `native_skills` 能力的 agent 把它们加载为自己的技能;没有这个能力时总是空的 |
| `tools` | banzi 提供给这个会话的工具,见 5.9。没有内带能力时总是空的 |
| `resume` | `{"session_id":"…","fork":false}`:接着之前的会话;`fork` 为真表示从它分叉出新会话 |

`session/start` 应答的可选字段 `permission_modes` 是本次会话可选的权限模式名称数组，考虑本实例启动参数和岗位限制。只有声明 `set_mode=true` 的适配器可提供。每个值须能直接作为 `session/set_mode` 的 `mode`，同义名称只列一种。未提供表示未知，空数组表示实例禁止切换，客户端在这两种情况下都只读显示当前值。候选在实例启动时确定，实际切换仍由适配器校验。此字段为 v4 可选扩展，旧适配器无需修改握手。

应答里的 `session_id` 是 agent 程序自己的会话标识,banzi 只把它存下来,以后放进 `resume` 用。

一个进程只能 `session/start` 一次,第二次返回 `-32004`。`resume` 指的会话找不到时返回 `-32003`,banzi 会改为新建会话并在首条 prompt 里附上次的结果。

### 5.3 `session/prompt`

```json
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

```json
← {"method":"session/update","params":{
     "event":{"type":"assistant_delta","text":"我先看一下现有的加载逻辑。"}}}
← {"method":"session/update","params":{
     "event":{"type":"tool_call_started","call_id":"c1","name":"run_command","title":"cargo test -p config","kind":"command"}}}
```

`event` 采用 banzi 自研的[会话事件模型](../api/event-model.md)(适配器产出边界),banzi 不改内容,补齐信封序号后存快照、推给客户端。常用的几种:`assistant_delta`、`thought_delta`、`tool_call_started`、`tool_call_updated`、`plan_updated`、`usage_updated`、`settings_changed`。用户消息、轮次边界和编排卡片由 daemon 生成。每轮以 `session/prompt` 的应答结束，通知与应答按 stdout 上的顺序投递。

### 5.5 `session/permission`

agent 准备执行一个需要许可的工具时发出,**然后等待**。

```json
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

```json
← {"id":"q1","method":"session/question","params":{
     "question":"热加载失败时保留旧配置还是退出?",
     "options":["保留旧配置","退出"]}}
→ {"id":"q1","result":{"answer":"保留旧配置"}}
```

`options` 为空表示自由回答。选项也可使用 `{id,label,desc?}` 结构，选择后 `answer` 返回该选项的 `id`。字符串选项的文本同时用作 ID 与显示名称。谁来回答由 banzi 决定。

### 5.7 `session/cancel`

```json
→ {"id":4,"method":"session/cancel"}
← {"id":4,"result":{}}
← {"id":3,"result":{"stop_reason":"cancelled"}}
```

应答 `session/cancel` 表示已经收到;随后尽快结束当前一轮,让挂着的 `session/prompt` 以 `cancelled` 返回。没有进行中的一轮时直接应答,不算错误。

取消时 agent 程序还在等的请求,banzi 都会给出应答:`session/permission` 得到 `deny`,`session/question` 和 `session/tool_call` 得到错误 `-32009`。agent 程序不需要自己清理。

### 5.8 `session/set_model`、`session/set_mode`、`session/set_thinking`

```json
→ {"id":5,"method":"session/set_model","params":{"model":"my-model-small"}}
← {"id":5,"result":{"model":"provider/my-model-small","thinking":"off"}}
→ {"id":6,"method":"session/set_mode","params":{"mode":"plan"}}
← {"id":6,"result":{}}
→ {"id":7,"method":"session/set_thinking","params":{"thinking":"low"}}
← {"id":7,"result":{}}
```

从下一轮开始生效。成功应答的 `result` 含 `model`、`mode` 或 `thinking` 中与请求相关的最终字段。`session/set_model` 必须返回最终 `model` 和 `thinking`。如果模型切换触发推理级别回退，`thinking` 返回回退后的值。明确不支持推理级别时返回 `"thinking": null`。名字不认识时返回 `-32602`。

daemon 根据应答发布一次 `settings_changed`，并在同一事务中保存会话覆盖。连带变化会反映在当前会话，只有用户已覆盖的字段才随会话恢复。启动时及引擎自主产生的 `settings_changed` 通知用于更新当前状态。

切换模型时，适配器必须校验旧的 `thinking`。如果新模型不支持旧值，应在本次 `session/set_model` 应答中返回新模型的 `default_thinking`，或者在明确不支持推理时返回 `"thinking": null`。daemon 和客户端都以该应答为权威，不能只清空界面而继续向下一轮携带旧值。

模型、权限模式、思考深度这三项都是“启动时给初值,会话中途可以单独改”,取值都由 agent 自己定义,协议不规定名字:agent 定义里写什么,banzi 就传什么。其余的配置只在 `session/start` 的 `options` 里给,会话中途不改;要改就改 agent 定义,实例空闲时重启生效。

### 5.9 banzi 工具:`tools`、`session/tool_call`、`session/set_tools`

banzi 按岗位提供工具。superagent 用 `status`、`list_members` 查阅看板与成员，用 `assign_card` 选人。执行成员使用 `team_info`、`report_task` 和配置授权的命令工具。仅允许投卡的成员可用 `request_delegate`。记忆整理会话只使用记忆工具。工具参数由会话的工具表提供，协议封装不随任务卡变化。

**命令工具的目标授权规则。** `[[tools]]` 仅允许当前轮次绑定 `running` 分派且获授权的普通成员调用。无活动分派的任务内对话、任务外直接对话、带队人和记忆管理员均不得调用。会话可能跨卡复用，即使适配器仍展示工具名，banzi 也要按[调用身份和本轮分派](../architecture/sessions-and-prompts.md#27-命令工具的调用资格目标)重新校验。内带投递与转接采用同一规则，不依赖模型传入身份，也不新增 v4 字段。引擎原生 Shell 和文件工具仍按引擎能力及授权策略处理。

```json
{"name":"report_task",
 "description":"上报进展或结果。这是唯一的上报途径……",
 "input_schema":{"type":"object","properties":{"status":{"type":"string"}},"required":["status"]}}
```

agent 程序把它们登记给模型(怎么命名、怎么呈现由 agent 决定),模型调用时发:

```json
← {"id":"t1","method":"session/tool_call","params":{
     "name":"report_task","arguments":{"status":"done","summary":"……"}}}
→ {"id":"t1","result":{"text":"{\"assignment\":\"a_7\",\"state\":\"done\"}","is_error":false}}
```

- `name` 用工具表里的原名,不带 agent 自己加的前缀。
- `text` 原样作为工具结果交给模型。`is_error` 为真时 `text` 是失败原因,同样交给模型,不要当成协议错误处理。
- banzi 的工具都是立即返回的。耗时的操作(分派、命令工具)先返回一个编号,结果稍后以 `source = "system"` 的 prompt 送达。
- 调 banzi 工具不需要再发 `session/permission`。

工具表会变(审查类分派多一个 `diff`)。有 `live_tool_update` 能力时 banzi 发:

```json
→ {"id":8,"method":"session/set_tools","params":{"tools":[ … ]}}
← {"id":8,"result":{}}
```

整表替换,从下一次模型调用开始生效。没有这个能力时,banzi 在实例空闲时重启进程并用 `resume` 接上。

**做不到内带的 agent:** `banzi_tools` 声明为 `"relay"`,banzi 会在 `mcp_servers` 里多放一个名为 `banzi` 的 stdio MCP 服务(`banzi mcp --session … --token …`),agent 按普通 MCP 服务挂上即可,此时 `tools` 为空、不使用 `session/tool_call`。声明为 `"none"` 的 agent 只能用于直接对话,不能当 superagent 或成员。优先内带,转接只是退路。

### 5.10 `shutdown`

```json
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
| `external_mcp` | bool | 能挂 `mcp_servers` 里的服务 | agent 定义引用了 MCP 时报配置错误;技能不经 MCP 送达 |
| `native_skills` | bool,可省略(默认 false) | 能从 `skill_dirs` 加载技能 | 技能不经目录送达 |
| `banzi_tools` | `"in_band"` / `"relay"` / `"none"` | 见 5.9 | 见 5.9 |
| `live_tool_update` | bool | 支持 `session/set_tools` | 工具表变化时重启实例 |
| `reports_cost` | bool | `session/prompt` 的应答带 `cost_usd` | 跳过费用统计 |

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
- **最小参考实现 `banzi fake-agent`**：`src/cli/fake_agent.rs`。不调用模型，按 prompt 前缀指令响应（`/permission <命令>`、`/tool <工具名> <JSON>`、`/question <问题>`、`/config`、`/tools`、`/slow`、`/fail <原因>`、`/crash`，其余原样回声）。可用于联调测试：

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
