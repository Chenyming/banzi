# banzi 配置手册

在全局 `config.toml` 里定义可复用的引擎和 agent，在 `teams/<项目组>.toml` 里决定谁带队、谁在哪个目录工作、可以调用哪些工具。两个文件都采用 TOML。首次配置可直接使用下面的最小示例。

[独立配置编辑器](#独立配置编辑器) · [最小示例](#最小示例) · [目录与启动参数](#目录与启动参数) · [全局配置](#全局配置) · [项目组配置](#项目组配置) · [任务模板](#任务模板) · [检查与重载](#检查与重载)

## 独立配置编辑器

运行 `banzi config` 打开浏览器，编辑当前配置目录。即使目录尚未创建或原文件 TOML 有误，也可以启动编辑器。编辑器和静态页面都随 banzi 分发，使用独立的本机回环端口，无需启动 daemon 或配对设备。终端会打印本次访问的完整链接，按 Ctrl-C 关闭编辑器。

配置页默认跟随系统主题，也可在文件导航底部选择 One Light 或 One Dark。窄屏上点击左上角的导航按钮可切换文件或主题。

```sh
banzi config
banzi --config-dir /srv/banzi/config config --port 8787 --no-open
```

`--port` 默认取系统分配的空闲端口。`--no-open` 只打印地址。在远端主机运行第二条命令时，可用 `ssh -L 8787:127.0.0.1:8787 用户@主机` 转发端口，然后在自己的浏览器中打开终端打印的完整链接。

- **改配置项**：选择左侧文件（全局 `config.toml` 与各项目组、模板文件分离管理），在「表单编辑」中按分组标签直接填写表单。引擎、Agent、MCP、项目路径、成员、工具、能力与任务模板均支持原地添加、展开编辑和删除；枚举、开关、列表和键值映射均提供对应表单控件，清空可选字段后会沿用加载器默认值。需要直接处理文件文本或修复语法时切换到「TOML 源码」，表单修改仍通过增量补丁保留原文件注释与格式。
- **创建项目组**：点「新建」选「项目组」，输入标识。可以从空白开始，也可以选择已有项目组或项目组模板作为来源。修改成员、路径、工具或带队人后点「保存文件」，写入 `teams/<标识>.toml`。
- **创建可复用的项目组模板**：点「新建」选「项目组模板」，保存到 `team-templates/<标识>.toml`。模板采用项目组字段。从现有项目组复制时，其独立任务模板也会合入新文件的 `templates`。以后从该模板创建项目组会产生独立副本，修改来源不影响副本。daemon 的项目组名单只读取 `teams/*.toml`。
- **创建任务模板**：点「新建」选「任务模板」，选择所属项目组，填写标识和标题，再设置 `prompt`、`driver`、`members`、`reference_flow` 等字段。保存位置为 `teams/<项目组名>.templates.d/<标识>.toml`。内嵌任务模板也可从项目组的 `templates` 字段编辑。

新建和编辑先写入页面草稿。「保存文件」检查 TOML 结构和字段类型后写入单个文件，并展示磁盘配置的检查结果。涉及其他文件的引用可分步补齐，再点「检查磁盘配置」。若文件在页面打开后被其他编辑器修改，保存会提示冲突并保留页面草稿。确认配置后手动执行 `banzi reload`，网关监听地址变更按下文说明重启。

## 最小示例

以下示例用于全新配置。先执行 `mkdir -p ~/.config/banzi/teams ~/src/banzi-demo`。演示需要带初始提交的 Git 仓库。对于新建的空目录，执行 `git -C ~/src/banzi-demo init -b main` 和 `git -C ~/src/banzi-demo commit --allow-empty -m "Initialize demo"`。已有配置时，只合入需要的表。演示使用内置 `fake` 引擎，无需模型账号。

**全局文件 `~/.config/banzi/config.toml`**

```toml
[engines.demo]
adapter = "fake"

[agents.lead]
engine = "demo"

[agents.worker]
engine = "demo"
description = "检查项目资料，汇报结果"

[superagent]
agent = "lead"
```

**项目组文件 `~/.config/banzi/teams/demo.toml`**

```toml
name = "demo"
repo.url = "~/src/banzi-demo"

[roots.source]
path = "~/src/banzi-demo"
max_access = "read"

[[members]]
id = "reviewer"
agent = "worker"
workdir = "source"
mode = "read"
```

执行 `banzi config check` 应显示项目组 `demo` 有 1 个成员。执行 `banzi serve` 后，在另一终端运行 `banzi teams list`，或打开 `http://127.0.0.1:8765/`，用下面的命令为浏览器生成设备链接。

```sh
banzi devices add web --url ws://127.0.0.1:8765/ws
```

## 目录与启动参数

| 内容 | 默认位置 | 用法 |
| --- | --- | --- |
| 配置目录 | `~/.config/banzi` | 须包含 `config.toml`。每个项目组一个 `teams/*.toml` 文件。 |
| 独立模板 | `<配置目录>/teams/<项目组名>.templates.d/*.toml` | 每个文件一个模板。目录名使用项目组的 `name`。 |
| 数据目录 | `~/.local/share/banzi` | 保存 `state.sqlite`、记忆、会话记录、任务工作区和成员实例目录。 |
| 本机连接 | `~/.local/state/banzi/control.sock` | CLI、ACP 和 MCP 经 Unix socket 连接。客户端优先从数据目录的 `daemon.lock` 定位运行中的实例。 |

Linux 和 macOS 使用相同的默认目录。全局选项可放在子命令前。目录选择顺序为命令行选项、环境变量、默认值。

| 选项或环境变量 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `--config-dir <目录>`、`BANZI_CONFIG_DIR` | 上表配置目录 | 指向整个目录。例如 `banzi --config-dir /srv/banzi/config teams check`。 |
| `--data-dir <目录>`、`BANZI_DATA_DIR` | 上表数据目录 | 启动和访问同一实例时使用同一值。例如 `export BANZI_DATA_DIR=/srv/banzi/data`。同机多实例还要分别设置网关端口和 socket。 |
| `--json` | 关闭 | 输出供脚本读取的完整结果，例如 `banzi --json teams check`。 |
| `-h`、`--help`、`-V`、`--version` | — | 查询子命令参数或程序版本，例如 `banzi tasks create --help`。 |
| `BANZI_LOG` | `info` | 标准错误日志级别。可选 `error`、`warn`、`info`、`debug`、`trace`。例如 `BANZI_LOG=debug banzi serve`。 |
| `BANZI_WS_TARGET` | `ws://127.0.0.1:8765` | 仅在用 Vite 开发或预览前端时设置 WebSocket 代理目标。内置 Web 与 daemon 共用网关。 |

文件字段的默认值见下表。“必填”指声明该条目时必须填写。“省略”表示程序没有为该字段配置值。动态表名如 `<引擎>` 由你命名，引用处使用同一名称。普通配置表拒绝未知字段。`options`、`env`、`commands` 和 JSON Schema 各有自己的键空间。

## 全局配置

### 网关 `[gateway]`

| 字段 | 默认值 | 用法与可选值 |
| --- | --- | --- |
| `listen` | `"127.0.0.1:8765"` | Web 页面、`/ws` 和 `/health` 共用的 TCP 地址。监听地址须为回环地址，例如 `"127.0.0.1:9000"`。 |
| `socket` | `"~/.local/state/banzi/control.sock"` | 本机 Unix socket 的文件路径，支持 `~/`。可设为 `"/srv/banzi/run/control.sock"`。 |
| `public_url` | 省略 | 生成设备链接时给客户端使用的地址，例如 `"wss://banzi.example.com/ws"`。接受 `ws`、`wss`、`http`、`https`，后两者转为对应的 WebSocket 协议。须含主机，禁止用户名、密码和片段。单次可用 `devices add --url` 覆盖。 |

### 引擎 `[engines.<引擎>]`

| 字段 | 默认值 | 用法与可选值 |
| --- | --- | --- |
| `adapter` | 必填 | `"fake"`（内置演示）、`"codex-app-server"`、`"agy-headless"`、`"pi"`（内置 Pi 运行环境）、`"external"`（自定义适配器）。解析器也识别 `"claude-headless"`，当前自检和启动尚未实现。 |
| `command` | 依适配器 | Codex 默认 `"codex"`，agy 默认 `"agy"`。外置适配器必填，例如 `"node"` 或可执行文件绝对路径。程序名从 daemon 的 `PATH` 查找。Pi 固定使用当前 banzi，配置时省略 `command`。`fake` 在进程内运行。 |
| `args` | `[]` | 外置适配器的启动参数数组，每个元素为一个参数。Pi 默认使用空数组，也支持 `["--no-permissions"]` 显式关闭逐次工具审批转发。 |
| `version` | 省略 | Codex、agy 和外置适配器自检时逐段比对版本。例如 `"0.156.0"` 或 `"0.156.x"`，单段通配符支持 `x` 和 `*`。外置适配器比对握手所报告的版本。Pi 比对内置 SDK 版本，例如 `"0.76.0"`。 |
| `script` | 省略 | `fake` 的 JSON 脚本文件，省略时使用内置响应。例如 `"scripts/member.json"`，相对配置目录解析，也可用绝对路径。 [fake 脚本 v2 格式与示例](api/06-fake.md) |

### Agent 定义 `[agents.<名称>]` 和默认带队人

| 字段 | 默认值 | 用法与可选值 |
| --- | --- | --- |
| `engine` | 必填 | 引用已登记的引擎名，例如 `"demo"`。agent 定义的名称不能取 `superagent`。 |
| `description` | 省略 | 默认职责，例如 `"开发和验证 Rust 代码"`。普通成员与其引用的定义至少一处要写，成员条目优先。 |
| `model` | 省略时使用引擎默认值 | 新会话的模型 ID。Pi 可写 `"provider/model-id"`。 |
| `mode` | 普通执行成员为 `"full-access"` | Codex、agy、Pi 默认开放全部原生工具。Codex 另支持 `"danger-full-access"`（同义）、`"workspace-write"`、`"read-only"`。agy 可显式选 `"accept-edits"`、`"auto"`、`"plan"`。Pi 可显式选 `"default"`（写入、命令请求授权）、`"strict"`、`"read-only"`。 |
| `thinking` | 省略时使用引擎默认值 | 新会话的思考强度。Codex 接受当前模型支持的推理强度。agy 接受 `low / medium / high / xhigh / max`。Pi 接受 `off / minimal / low / medium / high / xhigh`，实际等级取决于所选模型。 |
| `options` | `{}` | 适配器专属设置，可用内联表或 `[agents.<名称>.options]`。见下表。 |
| `mcp` | `[]` | 可用的外部 MCP 服务名，例如 `["docs"]`。每项须在全局 `[mcp.<名称>]` 登记，且适配器支持外部 MCP。 |
| `prompt_file` | 省略 | 角色提示词 UTF-8 文件，例如 `"prompts/reviewer.md"`。相对**全局配置目录**解析，也支持绝对路径和 `~/`。成员和带队人可引用不同定义、分别编写提示词。 |
| `skills` | `[]` | 角色自带的显式技能，例如 `["code-review"]`。项目组可追加，手动同步后供会话使用。 |
| `allow_tools`、`deny_tools` | 各为 `[]` | 引擎原生工具名列表。Pi 可写 `deny_tools = ["bash"]`。Codex 和 agy 会拒绝非空 `allow_tools`。Codex 的 `deny_tools` 支持 `shell`、`exec_command`、`shell_command`。项目组登记的命令工具在成员的 `tools` 中选择。 |

全局 `[superagent]` 只有 `agent` 一个字段，值为 agent 定义名，例如 `agent = "lead"`。全局可省略，但每个项目组必须能从自己的 `[superagent].agent` 或这个全局默认值解析出一位带队人。

**适配器专属选项**

| 适配器 | `options` 的写法和作用 |
| --- | --- |
| Codex | 作为 app-server 的会话配置传入。角色工具限制和 banzi 的记忆隔离仍然生效。例如启用 `memory.isolate_native` 时，不能用 `options` 把原生记忆重新打开。 |
| agy | 合入会话的 `settings.json`。例如 `options = { modelProvider = "gemini", permissions = { deny = ["command(*)"] } }`。`permissions.allow` 和 `permissions.deny` 均为字符串数组。角色限制也会合入。agy 的 `deny_tools` 可填命令类 `run_command`、`shell`、`bash`、`exec_command`，或编辑类 `write_to_file`、`replace_file_content`、`multi_replace_file_content`、`sed_file`、`edit`、`write`。 |
| Pi（`pi`） | `auth_home` 指定凭据与模型配置的来源，默认取 `PI_CODING_AGENT_DIR` 或 `~/.pi/agent`。`auto_compaction = true`、`auto_retry = false`、`no_context_files = false` 分别为自动压缩、模型请求自动重试、跳过上下文文件的默认开关。`builtin_tools` 默认为 `["read","bash","edit","write","grep","find","ls"]`，可取其子集。Pi 会拒绝未知选项和外部 MCP 服务。 [Pi 边车安装与配置](pi-adapter.md) |
| 其他外置适配器 | 整个 `options` 表作为 `session/start.options` 交给对应程序，允许的键由该程序定义。 [外置适配器协议](adapter-protocol.md) |

例如，在最小示例的全局文件末尾追加以下两个表，再将项目成员的 `agent` 改为 `"developer"`，即可选用已安装、已登录的 Codex。普通执行成员使用全权限，任务目录约定通过提示词传达，外部路径按宿主进程权限访问。superagent、只读成员、记忆管理员和只读的直接对话仍执行各自的工具限制。显式配置的原生工具限制仍生效。

```toml
[engines.codex]
adapter = "codex-app-server"
command = "codex"

[agents.developer]
engine = "codex"
description = "修改代码并运行验证"
mode = "full-access"
thinking = "high"
```

如果成员使用 agy 或 Pi，可将对应的一组引擎和 agent 定义加入全局文件，项目成员的 `agent` 填 `"agy-dev"` 或 `"pi-dev"`。使用 Pi 时 daemon 通过自身的绝对路径启动 `banzi pi`。运行环境由 banzi 提供，模型凭据从 `options.auth_home` 或默认位置读取。

```toml
[engines.agy]
adapter = "agy-headless"
[agents.agy-dev]
engine = "agy"
description = "使用 agy 开发"
mode = "full-access"

[engines.pi]
adapter = "pi"
[agents.pi-dev]
engine = "pi"
description = "使用 Pi 开发"
mode = "full-access"
thinking = "medium"
options = { auto_retry = false }
```

### 修改当前会话的模型或思考强度

在 Web 会话页点击当前模型或思考强度，输入该引擎支持的值并保存。也可以用 CLI 修改同一个会话。

```sh
banzi sessions set-model s_1 gpt-5.6-luna
banzi sessions set-thinking s_1 high
```

设置在运行中的会话处于空闲时修改，下一轮使用新值。同一会话的实例回收并重新启动后仍沿用已保存的选择。其他会话及以后新建的会话继续使用配置文件的默认值。Codex 和 Pi 直接更新会话，agy 用相同的原生会话 ID 续接历史。

### 外部服务、技能库和凭据

| 表与字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `[mcp.<名称>].command` | 必填 | 外部 MCP 服务的可执行程序，例如 `"/opt/tools/docs-mcp"`。 |
| `[mcp.<名称>].args` | `[]` | 逐个传给程序的参数，例如 `["--stdio"]`。 |
| `[mcp.<名称>].env` | `{}` | 键是子进程变量名，值是 daemon 环境中的变量名。例如 `{ API_KEY = "DOCS_API_TOKEN" }`。源变量未设置时跳过该项。 |
| `[skills].skit` | `"skit"` | skit 可执行文件名或绝对路径。选择技能时调用 `search`，同步时调用 `load`。 |
| `[skills].cache` | `"~/.cache/skit"` | skit 缓存目录，作为子进程的 `SKIT_CACHE`。 |
| `[auth].codex_home` | `"~/.codex"` | 已登录的 Codex 凭据目录。适配器将其中的 `auth.json` 链到各实例的私有 home。 |
| `[auth].claude_home` | `"~/.claude"` | 为 Claude 适配器预留的凭据来源。当前版本尚不能启动 Claude 会话。 |

### 限额、授权、熔断和恢复

| `[limits]` 字段 | 默认值 | 控制范围 |
| --- | --- | --- |
| `max_agents_total` | `8` | daemon 的实例进程总上限。名额用完后排队。 |
| `idle_timeout_minutes` | `30` | 回收符合条件的空闲实例前等待的分钟数。 |
| `default_assignment_max_turns` | `50` | 单次分派的轮次上限。 |
| `default_assignment_max_minutes` | `120` | 单次分派的实际经过时间上限，单位为分钟。单次分派可指定更小的轮次或时间上限。 |
| `default_task_max_wakeups` | `30` | 每任务唤醒次数上限。达到后等待用户处理。 |
| `default_task_max_assignments` | `20` | 每任务的分派总数上限。达到后拦住新的分派。 |
| `default_task_max_failed` | `5` | 每任务的失败分派数上限。达到后等待用户处理。 |
| `default_task_max_cost_usd` | 省略，不设上限 | 累计费用上限，单位美元，例如 `5.0`。只能依据引擎实际报告的费用计数。 |

`[policies.<模式>]` 处理引擎上报的权限请求。每个模式有两个字符串数组，`allow` 自动放行指定类别，`ask` 写明希望用户处理的类别。未获放行的请求交给用户。成员还能用 `auto_approve`、`auto_approve_commands` 追加放行。`ask` 不会覆盖已有放行规则。agy headless 没有权限请求通道，应使用其引擎设置约束工具。

| 省略整个模式表时 | 默认 `allow` | 默认 `ask` |
| --- | --- | --- |
| `[policies.read]` | `["read", "search"]` | `[]` |
| `[policies.worktree]` | `["read", "search", "edit", "registered_commands"]` | `["git push", "network_write", "delete_outside_workdir"]` |
| `[policies.direct]` | `["read", "search", "edit"]` | `[]` |

这些策略处理引擎实际提交的权限请求。普通执行成员的全权限模式直接执行原生工具。显式写出某个模式表时，表中省略的数组取 `[]`。要保留原有放行项，应把它们一并列出。例如只给 worktree 增加一种自动放行类别时，写出完整的 `allow`。类别包括读取 `read`、搜索 `search`、工作目录内编辑 `edit`、登记命令 `registered_commands`、推送 `git push`、网络写操作 `network_write`、越界文件操作 `delete_outside_workdir` 和其他操作 `other`。类别 `banzi` 由编排工具自身校验，策略层始终放行。

| 表与字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `[breakers].member_crash` | `{ count = 3, window_minutes = 10 }` | 同一成员在时间窗内崩溃达到阈值后暂停启动。启动失败会立即触发。自定义时须同时填次数 `count` 和分钟数 `window_minutes`。 |
| `[breakers].tool_failures` | `{ count = 3, window_minutes = 30 }` | 同一项目组的同名命令工具在时间窗内失败达到阈值后暂停调用。两个子字段均必填。可用 `banzi breakers list` 查看，例 `banzi breakers reset tool:demo/list_files`。 |
| `[recovery].auto_resume` | `false` | 设为 `true` 时，启动恢复仅自动处理符合条件的中断任务，例如原为运行或计划状态、没有待核对的外部效果。手动恢复用 `banzi recover <任务ID>`。 |
| `[records].raw_retention_days` | `90` | 已压缩的原始协议记录（`*.ndjson.zst`）保留天数，例如 `30`。清理时按文件修改时间计算。 |
| `[notify].ntfy_url` | 省略，关闭推送 | ntfy 主题 URL，例如 `"https://ntfy.example.org/banzi"`。用于发送审批、熔断等通知。 |

### 记忆 `[memory]`

| 表与字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `[memory].isolate_native` | `true` | 控制适配器的引擎原生记忆隔离。Codex 据此关闭原生记忆生成和读取。banzi 的项目记忆与审批单独管理。 |
| `[memory.blocks.<块名>].description` | `""` | 自定义块的简介，例如 `"已确认的发布约定"`。块名仅用小写英文字母、数字、`-`、`_`，`global` 为保留名。 |
| `[memory.blocks.<块名>].path` | `<数据目录>/memory/blocks/<块名>` | Markdown 目录，也可指定绝对路径、`~/` 或相对全局配置目录的路径。 |
| `[memory.blocks.<块名>].inject` | 省略，仅列简介 | `"index"` 注入该块的 `_index.md` 内容。`"search_only"` 仅显示简介，正文按需检索。实现只对字面值 `index` 开启索引注入。 |

例如在全局文件末尾定义一个资料块，再在使用它的项目组中挂载。项目和全局内置块默认注入索引。草稿由用户审核并可组合多个标签，标签在审核条目时填写。

```toml
[memory.blocks.release]
description = "已确认的发布约定"
path = "reference/release"
inject = "search_only"
```

## 项目组配置

在 `teams/<项目组>.toml` 中，先写顶层字段，再写各个表。`[roots.source]` 声明一个名为 `source` 的目录。`[[members]]`、`[[tools]]`、`[[capabilities]]`、`[[templates]]` 是可重复的数组条目，每次双中括号开始一个新条目。这四个数组默认都为空。

### 项目组、记忆、技能和带队人

| 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| 顶层 `name` | 必填 | 项目组唯一标识，例如 `"demo"`。使用字母、数字、短横线或下划线，CLI 的 `--team` 使用这个标识。 |
| 顶层 `aliases` | `[]` | 供客户端展示的别名，例如 `["示例项目", "演示"]`。 |
| 顶层 `rules_file` | 省略 | 项目组通用规则的 UTF-8 文件，例如 `"rules/demo.md"`。相对全局配置目录解析。规则进入角色提示词，并用于新建的 worktree。已有通用规则应完整保留，可以按需追加说明。 |
| `[memory].blocks` | `["team:<当前项目组名>", "global"]` | 按列出的顺序挂载。`["team:demo", "global", "release"]` 会把前例的资料块一起挂载。显式数组替换默认清单，`[]` 表示不挂载。名称不可重复，自定义块须先在全局登记。 |
| `[workspace].cache_disk_limit_gb` | 省略，不设上限 | 项目组的实例缓存容量，例如 `20`，每单位为 1024³ 字节。清理时从最久未修改的非占用实例缓存开始回收。 |
| `[superagent].agent` | 继承全局默认 | 指定本项目的带队人，如 `"lead"`。必须引用已登记的 agent 定义。 |
| `[superagent].plan_approval` | `true` | 新任务默认需要用户批准计划。单次创建可传 `--no-plan-approval`。 |
| `[superagent].max_concurrent_tasks` | `3` | 项目组同时取得运行名额的任务数，其余新任务排队。 |
| `[superagent].max_workers` | `4` | 每个任务并发执行的成员分派数，还受成员和全局实例上限约束。 |
| `[superagent].extra_rules` | 省略 | 追加到带队人提示词的文本，例如 `"合并前汇总验证结果"`。这里直接写正文。 |
| `[superagent].skills` | `[]` | 追加到带队人自身 agent 技能清单的名称，如 `["release-check"]`。 |
| `[superagent].preload` | `[]` | 要把正文预加载到上下文的技能名。必须已列入该 agent 或该位置的 `skills`，并已完成技能同步。 |

### 受管仓库 `[repo]`

每个项目组配置一个 `url`。可用 Git URL、本地绝对路径、`~/` 或相对配置目录的 `./` 路径。业务分支 `branch` 默认是 `main`，资料分支 `meta_branch` 默认是 `banzi/meta`。daemon 在启动和显式重载时准备工作区。第一次克隆时检出已有资料分支，缺少时在本地创建有独立历史的分支。后续远端拉取和推送由用户通过 Git 执行。

业务分支检出至 `teams/<项目组>/repo/`。任务固定该分支的创建时提交。`repo.setup_hook` 在新建任务工作树时执行一次，`repo.commands` 登记工作树命令，每次合并后执行其中的 `check`。独立对话使用自己的 detached worktree。停止会话后保留该工作树和其中的提交、未提交文件。若工作树丢失，可以恢复原目录后继续原会话，或新建会话从当前业务分支开始。

资料分支检出至同级的 `meta/`。优先读取 `rules.md`，缺少时读取配置的 `rules_file`。清空规则后执行 `banzi reload`，会移除工作树中仍与生成时一致的规则副本，保留手改和 Git 已跟踪的文件。项目记忆位于 `memory/`。项目技能位于 `skills/`，同步时按名称优先使用项目副本，缺少时查 skit。

### 外部路径 `[roots.<目录名>]`

| 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `path` | 必填 | 宿主机已有目录，使用绝对路径或 `~/`，如 `"~/src/my-app"`。项目组配置目录不能位于可写 root 内。 |
| `max_access` | 必填 | `"read"` 表示将该目录选作工作目录时只允许 `read` 模式，其他成员也可通过 `read` 引用它。`"write"` 允许只读或经授权的直接写模式。 |
| `direct_write` | `"off"` | `"off"` 关闭直接写。`"exclusive"` 允许 `direct` 成员取得该目录的独占写入租约。 |
| `require_clean` | `false` | 在 Git 源码目录上设为 `true` 时，发放直接写租约前检查 `git status --porcelain`，目录有未提交改动则等待。非 Git 目录保留默认值。 |
| `commands` | `{}` | 将命令键映射到 shell 命令，例如 `{ test = "cargo test", check = "cargo check" }`。工具按成员实际工作目录查键。 |

### 成员 `[[members]]`

| 字段 | 默认值 | 用法与可选值 |
| --- | --- | --- |
| `id` | 必填 | 项目组内唯一成员 ID，例如 `"reviewer"`。命名规则同项目组，保留名为 `superagent`。 |
| `agent` | 必填 | 引用全局定义，例如 `"worker"`。同一定义可供多个成员使用。 |
| `description` | 继承 agent 定义 | 覆盖本岗位职责，例如 `"检查发布清单"`。 |
| `workdir` | `read` / `direct` 成员二选一 | 固定工作目录的 **root 名**，例如 `"source"`。 |
| `workdirs` | `[]` | 候选 root 名列表，例如 `["server", "app"]`。与 `workdir` 互斥。使用候选列表时每次分派传 `--workdir <目录名>`。 |
| `mode` | 普通成员必填 | `"read"` 直接读取源码目录，禁止配置命令工具。`"worktree"` 在独立的 Git 工作树中开发，系统分配成员实例的私有目录，省略 `workdir` 和 `workdirs`。`"direct"` 在登记目录原地写入，要求 `max_access = "write"` 和 `direct_write = "exclusive"`。 |
| `read` | `[]` | 追加的只读 root 名，例如 `["spec"]`，作为附加目录传给适配器。 |
| `tools` | `[]` | 本成员可用的项目命令工具名，例如 `["list_files"]`。每个候选 root 都要登记工具引用的命令。单次分派还可缩小工具范围。 |
| `capabilities` | `[]` | 本成员能**承接**的能力 ID，如 `["inspect"]`。能**发起**请求的成员在能力的 `requesters` 中指定。 |
| `skills` | `[]` | 项目专属技能，追加到 agent 的显式技能清单。执行 `banzi skills sync demo reviewer` 同步该成员。 |
| `preload` | `[]` | 从 agent 和成员已选择、已同步的技能中挑选要预读正文的项，如 `["code-review"]`。 |
| `max_instances` | `1` | 该成员可同时占用的实例数，最小为 `1`。多个实例各有运行 home 和缓存。例如设 `2` 可让两次独立分派并发。 |
| `cache_env` | `{}` | 给实例配置环境变量，值中的 `{cache}` 替换为该实例缓存目录。例如 `{ CARGO_TARGET_DIR = "{cache}/target" }`。 |
| `role` | 省略，普通成员 | 可选 `"memory_curator"`，供 `banzi memory extract <任务ID>` 从已结束任务提炼待审核的记忆。记忆管理员省略 `workdir`、`workdirs`、`mode`、`tools`。 |
| `auto_approve` | `[]` | 在模式策略之外自动放行的类别名，例如 `["registered_commands"]`。可选类别见“限额、授权、熔断和恢复”。 |
| `auto_approve_commands` | `[]` | 在模式策略之外放行的命令前缀，如 `["cargo check"]`。按整条命令或带参数边界的前缀匹配，追加的复杂 shell 表达式不能靠普通前缀放行。 |

程序向成员实例注入 `BANZI_TEAM`（项目组名）、`BANZI_MEMBER`（成员 ID）、`BANZI_INSTANCE`（如 `reviewer-1`）、`BANZI_PORT_BASE`（该实例 100 个端口的起点，从 20000 起按槽位分配）。例如在构建脚本中用 `"$BANZI_INSTANCE"` 区分日志。

### 命令工具 `[[tools]]` 和能力请求 `[[capabilities]]`

成员调用命令工具时，banzi 在该成员的工作目录执行登记的命令。成员发起能力请求时，banzi 记录所需工作，驱动方可选择具备该能力的成员来执行并回报结果。实例如下表之后所示。

| `[[tools]]` 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `name` | 必填 | 工具唯一名称，如 `"list_files"`。避开系统工具名（如 `report`、`assign`）及能力生成的工具名。 |
| `description` | 必填 | 给调用方的用途说明，如 `"列出给定路径下受 Git 跟踪的文件"`。 |
| `command` | 必填 | 受管仓库 `repo.commands` 或外部目录 `roots.<目录名>.commands` 中的键，例如 `"list"`。 |
| `input_schema` | `{ type = "object", properties = {} }` | 用 TOML 表表达 JSON Schema，顶层须为 `object`。`required` 指定必填参数，`additionalProperties = false` 拒绝多余参数。 |
| `args_template` | 省略 | 在命令末尾追加参数。例如 `"-- {path}"`。占位符须单独成词并在 `properties` 声明。值逐个做 shell 转义，支持字符串、数字、布尔值。缺失或为 null 的项会跳过。 |
| `tail_lines` | `200` | 返回给调用方的输出尾部行数。完整输出写入任务日志。 |
| `max_calls_per_task` | `20` | 同一任务内对这个命令工具的调用总上限。 |
| `timeout_minutes` | 省略，不限时 | 单次命令执行的超时分钟数，例如 `5`。 |

| `[[capabilities]]` 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `id` | 必填 | 唯一 ID，限英文字母、数字、短横线、下划线，保留 `access`。例如 `"inspect"` 会生成工具 `request_inspect`。 |
| `description` | 必填 | 给请求方的用途说明，宜写清需要提供什么以及能收到什么。 |
| `requesters` | 必填 | 允许发起请求的成员 ID 数组，如 `["reviewer"]`。只读请求方额外禁用原生命令执行。 |
| `input_schema` | 必填 | 对请求参数的 JSON Schema，顶层必须为 `object`。 |
| `result_schema` | 必填 | 对执行成员上报的 `result` 的 JSON Schema。例如要求返回 `files` 字符串数组。 |
| `history_match_fields` | 省略，比对完整参数 | 开启历史代分派时，可只比较指定的输入属性，例如 `["path"]`。属性必须在 `input_schema.properties` 声明。`[]` 会跳过参数字段比较，仍须匹配能力、请求方并得出唯一选择。 |
| `timeout_minutes` | 省略，不设截止时间 | 从**请求受理**起算的分钟数，包含等待分派和排队的时间。 |
| `max_calls_per_task` | `20` | 每个任务对这项能力发起请求的总上限，独立于命令工具的调用计数。 |

**给示例项目增加文件检查能力**

保留最小项目组的 `reviewer`，将下段追加到 `teams/demo.toml`。把 `~/src/my-app` 换成已有提交的 Git 仓库。这样 `reviewer` 能请求检查，`inspector` 能接单，并通过 `list_files` 在独立 worktree 内执行 `git ls-files -- <path>`。

```toml
[roots.code]
path = "~/src/my-app"
max_access = "write"
commands = { list = "git ls-files" }

[[members]]
id = "inspector"
agent = "worker"
workdir = "code"
mode = "worktree"
tools = ["list_files"]
capabilities = ["inspect"]

[[tools]]
name = "list_files"
description = "列出给定路径下受 Git 跟踪的文件"
command = "list"
input_schema = { type = "object", properties = { path = { type = "string" } }, required = ["path"], additionalProperties = false }
args_template = "-- {path}"
timeout_minutes = 5

[[capabilities]]
id = "inspect"
description = "请求执行成员列出指定路径下的文件，结果放在 files 数组中"
requesters = ["reviewer"]
input_schema = { type = "object", properties = { path = { type = "string" } }, required = ["path"], additionalProperties = false }
result_schema = { type = "object", properties = { files = { type = "array", items = { type = "string" } } }, required = ["files"] }
history_match_fields = ["path"]
timeout_minutes = 10
```

## 任务模板

模板可写在项目组文件的 `[[templates]]` 中，也可放在 `teams/<项目组名>.templates.d/<模板名>.toml`。独立文件从 `id` 开始，使用 `[[reference_flow]]` 定义步骤。内联模板的步骤写作 `[[templates.reference_flow]]`。同一项目组内为每个模板使用唯一 ID。

| 模板字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `id`、`title` | 均必填 | `id` 用于 `--template` 引用，如 `"inspect-path"`。`title` 是展示用标题。 |
| `driver` | `"me"` | `"me"` 由用户驱动，`"collab"` 由用户与带队人协作，`"superagent"` 由带队人驱动。单次 `--driver` 优先。 |
| `members` | `[]` | 限定该模板任务可分派的成员。省略或空数组时使用项目组成员范围。 |
| `prompt` | 必填 | 任务说明，可用 `{参数名}`。用 `--arg 参数名=值` 逐项提供替换值。创建时直接提供任务说明会覆盖模板提示词。 |
| `reference_flow` | `[]` | 给带队人参考的步骤数组。实际分派由驱动方决定。 |

| 每个参考步骤的字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `member`、`brief` | 均必填 | 执行成员 ID 及分派说明，例如 `member = "inspector"`。 |
| `after` | `[]` | 建议在所列步骤之后执行。下标从 **0** 开始，`[0]` 表示在第一步之后。 |
| `continue_of` | 省略 | 记录续接哪个先前步骤的会话，使用从 0 开始的下标，例如 `0`。 |
| `request` | 省略 | 若步骤对应一次明确的能力分派，可记录下列字段供历史代分派匹配。 |
| `request.capability`、`request.requester` | 写 `request` 时均必填 | 能力 ID 和发起请求的成员 ID。步骤的 `member` 是承接方。 |
| `request.args` | 写 `request` 时必填 | 内容为 JSON 对象的 **TOML 字符串**，例如 `'{"path":"{path}"}'`。字符串值支持任务模板参数替换。 |
| `request.workdir` | 省略 | 执行成员使用的 root 名。使用候选工作目录的成员应记录具体选择。 |

**独立文件 `~/.config/banzi/teams/demo.templates.d/inspect-path.toml`**。先创建父目录。此例使用上面的 `reviewer`、`inspector` 和 `inspect` 能力。

```toml
id = "inspect-path"
title = "检查指定路径"
driver = "me"
members = ["reviewer", "inspector"]
prompt = "请检查 {path}，汇报受 Git 跟踪的文件。"

[[reference_flow]]
member = "reviewer"
brief = "确定要检查的范围，提交 inspect 请求"

[[reference_flow]]
member = "inspector"
brief = "执行文件检查，回报清单"
after = [0]
request = { capability = "inspect", requester = "reviewer", args = '{"path":"{path}"}', workdir = "code" }
```

重载后用模板创建任务。可重复传 `--arg`。也可以用 `banzi tasks save-template <任务ID> --id <模板名>` 将已有任务的分派记录保存为独立模板。

```sh
banzi tasks create --team demo --template inspect-path --arg path=src
```

## 检查与重载

| 操作 | 何时生效 |
| --- | --- |
| `banzi config check` | 在本机读取 `config.toml`、`teams/*.toml` 和项目组模板，按 daemon 加载配置时的规则校验 TOML、引用、路径、提示词和规则文件。命令只读，可在启动或重载前执行。同时检查可复用项目组模板的 TOML 结构。配置有效时退出码为 0，发现错误时为 1。 |
| `banzi --config-dir /srv/banzi/config --json config check` | 检查指定配置目录并输出 JSON。`ok` 表示整体结果，`teams` 列出项目组及各自的错误。项目组模板的结构错误列入 `blueprint_errors`。全局加载失败时，`error` 给出原因，`teams` 为空。 |
| `banzi teams check` | 执行相同的磁盘校验，连得上 daemon 时还会检查当前引擎。可加 `--json`，检查失败时命令返回非零。 |
| `banzi reload` 或 Web 的「重载配置」 | 保存文件后手动执行。全局配置无效时保留上一份。单个项目组有错会列入 `broken_teams`，其他有效项目组可用。 |
| 修改提示词、角色、成员或 roots | 新分派按已生效配置执行，新启动的会话读取新提示词。源码目录原地的文件变化直接可见。已建 worktree 保留原分支与基准，无需为登记路径做 Git rebase。新增外部目录可用于后续分派。 |
| 修改技能清单或技能内容 | 若改了配置，先 `banzi reload`，再用 `banzi skills sync demo reviewer` 发布成员副本。省略成员可同步整组（含带队人）。忙碌成员会跳过，空闲后可再同步。 |
| 修改监听端口、socket 或 daemon 进程环境 | 重启 `banzi serve`。可用 `banzi restart --drain` 等活动轮次结束，进程退出后再启动。仅更新 `gateway.public_url` 时手动重载即可，之后生成的设备链接使用新地址。 |

包含多个源码库、直接写成员、记忆管理员和构建请求的示例见仓库的[全局配置示例](../config.example/config.toml)和[项目组配置示例](../config.example/teams/zed.toml)。
