# banzi 配置手册

在全局 `config.toml` 里定义可复用的引擎和 agent，在 `teams/<项目组>.toml` 里决定谁带队、谁在哪个目录工作、可以调用哪些工具。两个文件都采用 TOML。首次配置可直接使用下面的最小示例。

> 本手册适用于[独立任务工作区](../architecture/workspace-and-records.md)和客户端协议 v37。部署旧实例前先读[升级说明](#升级到-v37)。新项目组请使用独立的数据仓库，无需设置 `independent`。

[独立配置编辑器](#独立配置编辑器) · [最小示例](#最小示例) · [目录与启动参数](#目录与启动参数) · [全局配置](#全局配置) · [项目组配置](#项目组配置) · [任务模板](#任务模板) · [检查与重载](#检查与重载)

## 独立配置编辑器

运行 `banzi config` 打开浏览器，编辑当前配置目录。即使目录尚未创建或原文件 TOML 有误，也可以启动编辑器。编辑器和静态页面都随 banzi 分发，使用独立的本机回环端口，无需启动 daemon 或配对设备。终端会打印本次访问的完整链接，按 Ctrl-C 关闭编辑器。

配置页默认跟随系统主题，也可在文件导航底部选择 One Light 或 One Dark。窄屏上点击左上角的导航按钮可切换文件或主题。右上角的刷新图标从磁盘重读当前文件，保存图标写入当前文件。桌面可用 `⌘S` 或 `Ctrl+S` 保存。

```sh
banzi config
banzi --config-dir /srv/banzi/config config --port 8787 --no-open
```

`--port` 默认取系统分配的空闲端口。`--no-open` 只打印地址。在远端主机运行第二条命令时，可用 `ssh -L 8787:127.0.0.1:8787 用户@主机` 转发端口，然后在自己的浏览器中打开终端打印的完整链接。

- **改配置项**：选择左侧纵向目录中的文件与子页（全局 `config.toml` 拆分为**「基础与服务、引擎、Agent 与带队人、技能、MCP、记忆、限额与策略」**七个独立配置页，共享同一草稿与跨文件检查结果；各项目组、项目组模板与任务模板文件独立管理）。在全宽的「表单编辑」中，所有配置对象卡片及内部字段**一律采用单列纵排（一行一项）**，提供全部展开/收起、按名称筛选跳转与定位首个错误；枚举统一使用自定义浮层选择器 `Picker`，其中 Agent 的**思考强度**按所选引擎和模型枚举 `thinking_levels`，**权限模式**按适配器列出有效候选并保留未知已存值，Git 记忆块的**记忆管理员**从实际挂载该项目组的 `role = "memory_curator"` 成员 ID 交集中选择。清空可选字段后会沿用加载器默认值。需要核对底层 TOML 键名、直接处理文件文本或修复语法时，一键切换到全高铺满的「TOML 源码」视图，表单修改仍通过增量补丁保留原文件注释与格式。
- **创建项目组**：点「新建」选「项目组」，输入标识。可以从空白开始，也可以选择已有项目组或项目组模板作为来源。修改成员、路径、工具或带队人后点「保存文件」，写入 `teams/<标识>.toml`。
- **创建可复用的项目组模板**：点「新建」选「项目组模板」，保存到 `team-templates/<标识>.toml`。模板采用项目组字段。从现有项目组复制时，其独立任务模板也会合入新文件的 `templates`。以后从该模板创建项目组会产生独立副本，修改来源不影响副本。daemon 的项目组名单只读取 `teams/*.toml`。
- **创建任务模板**：点「新建」选「任务模板」，选择所属项目组，填写标识和标题，再设置 `prompt`、`driver`、`members`、`reference_flow` 等字段。保存位置为 `teams/<项目组名>.templates.d/<标识>.toml`。内嵌任务模板也可从项目组的 `templates` 字段编辑。

首次使用时，先在全局配置登记引擎、定义 Agent（按需登记具名 Git 技能源）并保存。进入项目组「基本与角色」后，从顶部「受管仓库」填写仓库地址，再从「项目组成员」添加执行成员。带队人会显示继承的 Agent 和配置中的引擎、模型。成员列表默认收起展示职责与状态摘要，展开后可调整外部目录授权、命令工具及位置级技能（`skill_sources`、`skills`、`preload` 与普通成员的 `allow_skill_propose`）。

「记忆挂载」可用上下箭头调整顺序。移除全部挂载会显式保存 `blocks = []`，点击「恢复默认」则移除该字段。复制项目组或项目组模板时，显式挂载的 `team:<原组>` 和 `tasks:<原组>` 会指向新组，保留自定义块及其顺序。复制后请核对仓库地址和目录授权。

新建和编辑先写入页面草稿。列表输入和键值对需要点「添加」或按回车确认。状态为「输入未完成」时，先处理控件里的内容，再切换分组或保存。「检查配置」只读取磁盘上已保存的文件。在 Web 内嵌配置工作区中，有未保存修改时可直接点「保存并生效」一次完成写入与热加载（或点「仅保存」/`⌘S` 暂存当前文件，待多文件改完后再点「重载生效」）；在独立离线 `banzi config` 中点击「保存」写入文件并展示磁盘检查结果，随后在运行中的服务上执行 `banzi reload`（网关监听地址或套接字变更按下文说明重启）。若文件在页面打开后被其他编辑器修改，保存会提示冲突并保留页面草稿。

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

[[members]]
id = "reviewer"
agent = "worker"
```

本例只配置受管仓库。如需查阅另一份源码，可按[外部目录](#外部目录-roots目录名)示例给 `reviewer` 单独授权。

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
| `BANZI_LOG` | `info` | 标准错误及 daemon 文件日志级别。在启动时读取。可选 `error`、`warn`、`info`、`debug`、`trace`。例如 `BANZI_LOG=debug banzi serve`。 |
| `BANZI_WS_TARGET` | `ws://127.0.0.1:8765` | 仅在用 Vite 开发或预览前端时设置 WebSocket 代理目标。内置 Web 与 daemon 共用网关。 |

`banzi serve` 拿到单实例锁后同时写入标准错误和 `<数据目录>/logs/banzi.log`。文件为 JSON Lines，单份 20 MiB，另保留四份备份，权限 `0600`。请勿将 stderr 重定向到这个文件。查询启动、自检、投递、轮次和调度等待原因见[运行诊断](diagnostics.md)。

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
| `script` | 省略 | `fake` 的 JSON 脚本文件，省略时使用内置响应。例如 `"scripts/member.json"`，相对配置目录解析，也可用绝对路径。 [fake 脚本 v2 格式与示例](../api/06-fake.md) |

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
| `allow_tools`、`deny_tools` | 各为 `[]` | 引擎原生工具名列表。Pi 可写 `deny_tools = ["bash"]`。Codex 和 agy 会拒绝非空 `allow_tools`。Codex 的 `deny_tools` 支持 `shell`、`exec_command`、`shell_command`。项目组登记的命令工具在成员的 `tools` 中选择。 |

全局 `[superagent]` 只有 `agent` 一个字段，值为 agent 定义名，例如 `agent = "lead"`。全局可省略，但每个项目组必须能从自己的 `[superagent].agent` 或这个全局默认值解析出一位带队人。

**适配器专属选项**

| 适配器 | `options` 的写法和作用 |
| --- | --- |
| Codex | 作为 app-server 的会话配置传入。角色工具限制和 banzi 的记忆隔离仍然生效。例如启用 `memory.isolate_native` 时，不能用 `options` 把原生记忆重新打开。 |
| agy | 合入会话的 `settings.json`。例如 `options = { modelProvider = "gemini", permissions = { deny = ["command(*)"] } }`。`permissions.allow` 和 `permissions.deny` 均为字符串数组。角色限制也会合入。agy 的 `deny_tools` 可填命令类 `run_command`、`shell`、`bash`、`exec_command`，或编辑类 `write_to_file`、`replace_file_content`、`multi_replace_file_content`、`sed_file`、`edit`、`write`。 |
| Pi（`pi`） | `auth_home` 指定凭据与模型配置的来源，默认取 `PI_CODING_AGENT_DIR` 或 `~/.pi/agent`。`openai_compatible_base_url` 可设为 `http://127.0.0.1:8001/v1`，Pi 会在模型列表和会话启动时请求该服务的 `/models`，自动注册返回的模型，不需要把模型 ID 写死。需要 API key 时只填写环境变量名 `openai_compatible_api_key_env`，Pi 从 daemon 环境读取密钥，不把密钥写入配置文件。`openai_compatible_provider` 设置 provider 名称，默认是 `omlx`。`auto_compaction = true`、`auto_retry = false`、`no_context_files = false` 分别为自动压缩、模型请求自动重试、跳过上下文文件的默认开关。`builtin_tools` 默认为 `["read","bash","edit","write","grep","find","ls"]`，可取其子集。Pi 会拒绝未知选项和外部 MCP 服务。 [Pi 边车安装与配置](../adapter/pi.md) |
| 其他外置适配器 | 整个 `options` 表作为 `session/start.options` 交给对应程序，允许的键由该程序定义。 [外置适配器协议](../adapter/protocol.md) |

例如，在最小示例的全局文件末尾追加以下两个表，再将项目成员的 `agent` 改为 `"developer"`，即可选用已安装、已登录的 Codex。普通成员从本任务的私有目录启动引擎；附加目录和显式配置的原生工具规则会进一步约束访问。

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

# 对接 oMLX 等 OpenAI 兼容服务自动获取模型（无需固定 model 字段）：
[engines.pi-local]
adapter = "pi"
[agents.pi-local]
engine = "pi-local"
description = "使用本地 OpenAI 兼容服务"
options = { openai_compatible_base_url = "http://127.0.0.1:8001/v1", openai_compatible_api_key_env = "LOCAL_LLM_API_KEY", openai_compatible_provider = "omlx" }
```

使用 Pi 的 OpenAI 兼容发现时，配置页在保存后通过 `config/models` 自动聚合所有引用该引擎的已保存 `options` 列表；会话启动时如省略 `model`，自动选取服务返回的第一个可用模型。详见 [Pi 自动获取模型与配置](../adapter/pi.md#23-自动获取模型与-openai-兼容服务配置)。

### 修改当前会话的模型或思考强度

在 Web 会话页点击当前模型或思考强度，输入该引擎支持的值并保存。也可以用 CLI 修改同一个会话。

```sh
banzi sessions set-model s_1 gpt-5.6-luna
banzi sessions set-thinking s_1 high
```

设置在运行中的会话处于空闲时修改，下一轮使用新值。同一会话的实例回收并重新启动后仍沿用已保存的选择。其他会话及以后新建的会话继续使用配置文件的默认值。Codex 和 Pi 直接更新会话，agy 用相同的原生会话 ID 续接历史。

### 外部服务、技能源和凭据

| 表与字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `[mcp.<名称>].command` | 必填 | 外部 MCP 服务的可执行程序，例如 `"/opt/tools/docs-mcp"`。 |
| `[mcp.<名称>].args` | `[]` | 逐个传给程序的参数，例如 `["--stdio"]`。 |
| `[mcp.<名称>].env` | `{}` | 键是子进程变量名，值是 daemon 环境中的变量名。例如 `{ API_KEY = "DOCS_API_TOKEN" }`。源变量未设置时跳过该项。 |
| `[skill_sources.<名称>].url` | 必填 | 具名 Git 技能源仓库地址（SSH、HTTPS 或本地 Git 仓库路径）。内部 checkout 位于 `<数据目录>/skill-sources/<名称>/`。 |
| `[skill_sources.<名称>].branch` | `"main"` | 技能源所使用的 Git 分支。 |
| `[skill_sources.<名称>].root` | `"skills"` | 仓库内存放各技能包直接子目录的相对路径。 |
| `[skills].max_file_bytes` | `4194304`（4 MiB） | Skill 包内单文件最大字节数。 |
| `[skills].max_bundle_bytes` | `16777216`（16 MiB） | 单个 Skill 包允许的最大总字节数。 |
| `[auth].codex_home` | `"~/.codex"` | 已登录的 Codex 凭据目录。适配器将其中的 `auth.json` 链到各实例的私有 home。 |
| `[auth].claude_home` | `"~/.claude"` | 为 Claude 适配器预留的凭据来源。 |

### 限额、授权、熔断和恢复

任务设置从全局默认值和模板初始化，创建时可覆盖。任务页可修改，配置热加载不追改已有任务。

| `[limits]` 字段 | 默认值 | 控制范围 |
| --- | --- | --- |
| `idle_timeout_minutes` | `30` | 回收符合条件的空闲实例前等待的分钟数。 |
| `max_turns` | `50` | 单次分派的轮次上限 |
| `max_cards` | `20` | 任务卡总数上限 |
| `hint_dispatch` | `false` | 自动采用有效目标建议，独立于驱动模式 |

`[policies.worktree]` 处理引擎上报的权限请求。它有两个字符串数组，`allow` 自动放行指定类别，`ask` 写明希望用户处理的类别。未获放行的请求交给用户。成员还能用 `auto_approve`、`auto_approve_commands` 追加放行。`ask` 不会覆盖已有放行规则。agy headless 没有权限请求通道，应使用其引擎设置约束工具。

| 省略表时 | 默认 `allow` | 默认 `ask` |
| --- | --- | --- |
| `[policies.worktree]` | `["read", "search", "edit", "registered_commands"]` | `["git push", "network_write", "delete_outside_workdir"]` |

这些策略处理引擎实际提交的权限请求。普通执行成员的全权限模式直接执行原生工具。只读附加目录不会触发全权限自动收紧，原生命令遵守目录约定需要依赖执行成员。显式写出 `[policies.worktree]` 时，表中省略的数组取 `[]`。要保留原有放行项，应把它们一并列出。例如只给 worktree 增加一种自动放行类别时，写出完整的 `allow`。类别包括读取 `read`、搜索 `search`、工作目录内编辑 `edit`、保守只读命令子集 `registered_commands`（`repo.commands` 只用于显式工具）、推送 `git push`、网络写操作 `network_write`、越界文件操作 `delete_outside_workdir` 和其他操作 `other`。类别 `banzi` 由编排工具自身校验，策略层始终放行。

| 表与字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `[breakers].member_crash` | `{ count = 3, window_minutes = 10 }` | 同一成员在时间窗内崩溃达到阈值后暂停启动。启动失败会立即触发。自定义时须同时填次数 `count` 和分钟数 `window_minutes`。 |
| `[breakers].tool_failures` | `{ count = 3, window_minutes = 30 }` | 同一项目组的同名命令工具在时间窗内失败达到阈值后暂停调用。两个子字段均必填。可用 `banzi breakers list` 查看，例 `banzi breakers reset tool:demo/list_files`。 |
| `[records].raw_retention_days` | `90` | 已压缩的原始协议记录（`*.ndjson.zst`）保留天数，例如 `30`。清理时按文件修改时间计算。 |
| `[notify].ntfy_url` | 省略，关闭推送 | ntfy 主题 URL，例如 `"https://ntfy.example.org/banzi"`。用于发送审批、熔断等通知。 |

### 记忆 `[memory]`

自定义 Block 支持[本地只读目录](../memory/blocks-and-git.md#32-登记本地只读目录)和[独立 Git 分支](../memory/blocks-and-git.md#2-独立-git-记忆源与分支隔离)。在「记忆工作台 → 管理记忆块」全局登记后，勾选项目组需要的块并保存挂载。首次登记会核对远端，只有允许写入且确认缺失的分支才会在本地初始化。推送需单独确认。

| 表与字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `[memory].isolate_native` | `true` | 控制适配器的引擎原生记忆隔离。Codex 据此关闭原生记忆生成和读取。banzi 的项目记忆与审批单独管理。 |
| `[memory.blocks.<块名>].description` | `""` | 自定义块的简介，例如 `"已确认的发布约定"`。块名仅用小写英文字母、数字、`-`、`_`，`global` 为保留名。 |
| `[memory.blocks.<块名>].source` | `"directory"` | `"git"` 使用独立仓库，必须同时指定 `url`、`branch`，不能指定 `path`。同一仓库的不同分支分别命名 |
| `access` | `"read_only"` | Git 块可设 `"propose"` 允许提议与用户维护。凭据由宿主 Git 管理 |
| `curator` | 项目组首位记忆管理员 | 指定整理该块的成员 ID（须为 `role = "memory_curator"` 的项目组成员 ID，而非全局 Agent 定义名）；跨多个项目组共享挂载时，各挂载组均须包含该同名 `memory_curator` 成员 |
| `authority` | 未设置 | 由用户维护的块外权威快照目录，使用绝对路径。格式见[来源复核](../memory/curation-and-review.md#31-权威快照输入格式与边界) |
| `review_hours`、`sync_fields` | 关闭、`[]` | 可写 Git 块按正整数小时复核，显式列出 `status`、`fix_version` 中允许自动同步的字段。自动同步需要 `authority`，不会推送 |
| `[memory.blocks.<块名>].path` | `<数据目录>/memory/blocks/<块名>` | Markdown 目录，也可指定绝对路径、`~/` 或相对全局配置目录的路径。 |
| `[memory.blocks.<块名>].inject` | 省略，仅列简介 | `"index"` 注入该块的 `_index.md` 内容。`"search_only"` 仅显示简介，正文按需检索。实现只对字面值 `index` 开启索引注入。 |

项目组 `[memory].blocks` 指定有序挂载。`[[members]]` 和 `[superagent]` 可用 `memory_blocks` 进一步收窄。模板和任务可设 `memory = { blocks = ["jira_main"], refs = [{block="jira_main", key="PROJ-1234"}] }`。未设置范围沿用上层，空列表禁用。引用不增加权限。

例如在全局文件末尾定义一个资料块，再在使用它的项目组中挂载。项目和全局内置块默认注入索引。草稿由用户审核并可组合多个标签，标签在审核条目时填写。

```toml
[memory.blocks.release]
description = "已确认的发布约定"
path = "reference/release"
inject = "search_only"
```

## 项目组配置

在 `teams/<项目组>.toml` 中，先写顶层字段，再写各个表。`[roots.source]` 声明一个名为 `source` 的目录。`[[members]]`、`[[tools]]`、`[[templates]]` 是可重复的数组条目，每次双中括号开始一个新条目。这三个数组默认都为空。

### 项目组、记忆、技能和带队人

成员按项目组内的 ID 标识。每个任务按需为各成员创建独立实例，任务内同一成员串行，直接对话独立。运行中的实例分别分配端口段，外部设备和手工配置的共享路径由项目协调。

项目规则从资料分支根目录的 `rules.md` 读取，缺少时为空。可在 Web 项目组页面编辑、保存、重载，并单独提交项目资料。

| 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| 顶层 `name` | 必填 | 项目组唯一标识，例如 `"demo"`。使用字母、数字、短横线或下划线，CLI 的 `--team` 使用这个标识。 |
| 顶层 `aliases` | `[]` | 供客户端展示的别名，例如 `["示例项目", "演示"]`。 |
| `[memory].blocks` | `["team:<当前项目组名>", "tasks:<当前项目组名>", "global"]` | 按列出的顺序挂载。`["team:demo", "tasks:demo", "global", "release"]` 会把前例的资料块一起挂载。显式数组替换默认清单，`[]` 表示不挂载。名称不可重复，自定义块须先在全局登记。 |
| `[workspace].cache_disk_limit_gb` | 省略，不设上限 | 项目组的成员构建缓存总容量，例如 `20`，每单位为 1024³ 字节。清理时从最久未修改的空闲成员缓存开始回收。 |
| `[superagent].agent` | 继承全局默认 | 引用已登记的 Agent 定义。带队人按当前目标、委派说明及成员职责逐卡派发 |
| `[superagent].extra_rules` | 省略 | 追加到带队人提示词的文本，例如 `"交付前汇总验证结果"`。这里直接写正文。 |
| `[superagent].skill_sources` | `[]` | 本位置可浏览的具名 Git 技能源列表，如 `["common"]`。 |
| `[superagent].skills` | `[]` | 原生暴露并可读取的技能清单（格式 `source/name`，`name` 部分在同位置内必须唯一），如 `["common/orchestration"]`。 |
| `[superagent].preload` | `[]` | 要把正文预加载到首条上下文的技能名（须已列入本位置的 `skills` 并完成同步）。 |
| `[superagent].memory_blocks` | 继承项目组 | 可选，进一步收窄 `superagent` 可访问的记忆块列表。 |

> `[superagent]` 不接受 `allow_skill_propose`，带队人与 `memory_curator` 均由系统强制关闭 Skill 提议权。

### 受管仓库 `[repo]`

每个项目组配置一个 `url`。可用 Git URL、本地绝对路径、`~/` 或相对配置目录的 `./` 路径。数据分支 `branch` 默认是 `main`，资料分支 `meta_branch` 默认是 `banzi/meta`。daemon 在启动和显式重载时准备工作区。第一次克隆时检出已有资料分支，缺少时在本地创建有独立历史的分支。后续远端拉取和推送由用户通过 Git 执行。

受管数据分支检出至 `teams/<项目组>/main/`，只向普通成员与直接对话附加只读的 `main/public/`。首次克隆时创建公共目录，后续缺失时报告错误。任务工作树 `tasks/t_1/` 从空树开始，分支名为 `task/t_1`。任务外直接对话使用独立空目录 `direct-workspaces/session-<随机>/`。关闭后工作文件原地保留。

资料分支检出至同级的 `meta/`。项目规则取自 `meta/rules.md`。系统维护任务根的 `AGENTS.md`，不在外部仓库中复制或覆盖同名文件。项目长期记忆位于 `meta/memory/`。`tasks:<本组>` 是 SQLite 生成的只读任务记录，见[记忆系统设计](../memory/README.md)。

### 外部目录 `[roots.<目录名>]`

例如项目组将资料保存在 `~/src/banzi-demo`，代码项目位于宿主机已有的 `~/src/my-app`。下例可替换上面的最小项目组文件，让 `reviewer` 只读查阅源码。

```toml
name = "demo"
repo.url = "~/src/banzi-demo"

[roots.source]
path = "~/src/my-app"
max_access = "read"

[[members]]
id = "reviewer"
agent = "worker"
add_dirs = { source = "read" }
```

如需写入源码，给对应目录设置 `max_access = "write"`，并仅给需要写入的成员设置 `add_dirs = { source = "write" }`。多个任务使用同一外部路径时会直接看到彼此的文件变化。任务工作树的提交和恢复均不包含这些文件。

| 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `path` | 必填 | 宿主机已有目录，使用绝对路径或 `~/`，如 `"~/src/my-app"`。配置目录、记忆目录应放在成员可写范围之外。 |
| `max_access` | 必填 | `"read"` 只允许授予只读访问，`"write"` 允许授予只读或读写。登记目录后还需在成员名下授权。 |

### 成员 `[[members]]`

| 字段 | 默认值 | 用法与可选值 |
| --- | --- | --- |
| `id` | 必填 | 项目组内唯一成员 ID，例如 `"reviewer"`。命名规则同项目组，保留名为 `superagent`。 |
| `agent` | 必填 | 引用全局定义，例如 `"worker"`。同一定义可供多个成员使用。 |
| `description` | 继承 Agent 定义 | 普通成员的岗位职责，例如“检查发布清单”。记忆管理员始终显示固定职责 |
| `add_dirs` | `{}` | 外部目录名到权限的映射，例如 `{ spec = "read", notes = "write" }`。只附加选中的目录。权限受该目录的 `max_access` 限制。 |
| `tools` | `[]` | 本成员可用的项目命令工具名，例如 `["list_files"]`。命令键统一在 `repo.commands` 登记。卡片和分派不能覆盖该列表。 |
| `allow_delegate` | `true` | 普通成员能否调用 `request_delegate`。设为 `false` 时隐藏接口并拒绝调用，同时禁用协助和独立移交。接单、授权命令和上报不受影响。 |
| `skill_sources` | `[]` | 本成员可浏览及提议新 Skill 的具名 Git 技能源列表。 |
| `skills` | `[]` | 原生暴露并可读取的技能清单（`source/name` 格式，同一位置内 `name` 部分必须唯一）。执行 `banzi skills sync demo reviewer` 同步该成员。 |
| `preload` | `[]` | 从本成员已选择的 `skills` 中挑选预读正文的项（须已完成技能同步）。 |
| `allow_skill_propose` | `false` | 是否允许该普通成员通过 `skill_propose` 提交创建/更新/删除/重命名提议。`memory_curator` 强制禁用。 |
| `memory_blocks` | 继承项目组 | 可选，进一步收窄本成员可见的记忆块清单。 |
| `cache_env` | `{}` | 给该成员配置环境变量，值中的 `{cache}` 替换为该成员缓存目录（`cache/<成员>/<任务 ID 或 direct>/`）。例如 `{ CARGO_TARGET_DIR = "{cache}/target" }`。 |
| `role` | 省略，普通成员 | `"memory_curator"` 固定为只读记忆管理员。成员及 Agent 的职责和角色提示词不会覆盖此岗位。仅在终态任务手动提炼记忆时运行，可检索、读取及提议，不能承接普通卡。省略 `add_dirs` 和 `tools` |
| `auto_approve` | `[]` | 在模式策略之外自动放行的类别名，例如 `["registered_commands"]`。可选类别见“限额、授权、熔断和恢复”。 |
| `auto_approve_commands` | `[]` | 在模式策略之外放行的命令前缀，如 `["cargo check"]`。按整条命令或带参数边界的前缀匹配，追加的复杂 shell 表达式不能靠普通前缀放行。 |

普通成员从 `tasks/<任务>/homes/<成员>/` 启动，使用任务中的 `shared/` 交接。配置页的外部目录清单只决定所选 `roots` 的权限。取消勾选会从成员的 `add_dirs` 移除该目录。外部根不得与数据或配置目录重叠。附加目录不改变会话 `cwd`。

`add_dirs` 会传给引擎。Codex 仅在使用工作区写入沙箱时将可写附加目录加入写入范围，只读附加目录本身不会收紧全权限模式，agy 为文件工具配置目录规则，Pi 在内置编辑工具中检查附加目录权限。任意 Shell、外部 MCP 和第三方适配器的文件访问还取决于各自的沙箱与宿主账户权限。


每个任务按需启动自己的成员实例，注入 `BANZI_TEAM`、`BANZI_MEMBER` 和运行时分配的 `BANZI_PORT_BASE`。同任务同成员串行。

### 命令工具 `[[tools]]`

命令从 `[repo.commands]` 查找，只有发起该轮次时已绑定运行中分派的普通成员可调用。执行前再次检查原会话、分派、授权和目录。超时只约束该次命令。跨工作序号累计调用次数，见[命令工具迁移示例](#命令工具迁移示例)。

| `[[tools]]` 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `name` | 必填 | 工具唯一名称，如 `"list_files"`。所有内置编排工具名（如 `report_task`、`request_delegate`、`team_info`、`memory_*`、`assign_card` 等）均为保留字，配置校验禁止自定义命令工具重名覆盖。 |
| `description` | 必填 | 给调用方的用途说明，如 `"检查共享目录中的一个文件"`。 |
| `command` | 必填 | `repo.commands` 中的键，例如 `"list"`。 |
| `workdir` | `"home"` | `"home"` 跟随实际执行成员，`"shared"` 指本任务共享目录，`"root:source"` 指该成员获准写入的具名外部目录。 |
| `input_schema` | `{ type = "object", properties = {} }` | 用 TOML 表表达 JSON Schema，顶层须为 `object`。`required` 指定必填参数，`additionalProperties = false` 拒绝多余参数。 |
| `args_template` | 省略 | 在命令末尾追加参数。例如 `"-- {path}"`。占位符须单独成词并在 `properties` 声明。值逐个做 shell 转义，支持字符串、数字、布尔值。缺失或为 null 的项会跳过。 |
| `tail_lines` | `200` | 返回给调用方的输出尾部行数。命令的合并输出关闭后整体检查。无法完整检查、含疑似凭据或超过 1 MiB 时，日志仅存遮盖标记。 |
| `max_calls_per_task` | `20` | 按任务 ID 和工具名累计已入队请求。同一任务内不同成员共用该工具的次数，已入队后失败或取消的请求也计入。 |
| `timeout_minutes` | 省略，不限时 | 单次命令执行的超时分钟数，例如 `5`。 |

**给示例项目增加文件检查工具**

保留最小项目组的 `reviewer`，在 `teams/demo.toml` 顶部添加 `repo.commands.list = "ls -l"`，再追加下段。`inspector` 接单后可以在本任务的 `shared/` 检查指定文件。命令参数由用户配置的程序解释，`cwd` 本身不限制进程访问其他位置。此例只接收简单文件名。

```toml
[[members]]
id = "inspector"
agent = "worker"
tools = ["list_files"]
allow_delegate = false

[[tools]]
name = "list_files"
description = "检查共享目录中的一个文件"
command = "list"
workdir = "shared"
input_schema = { type = "object", properties = { path = { type = "string", pattern = "^[A-Za-z0-9][A-Za-z0-9._-]*$" } }, required = ["path"], additionalProperties = false }
args_template = "-- {path}"
timeout_minutes = 5
```

## 任务模板

> 模板的覆盖优先级、参数渲染、运行期成员白名单约束及 `save-template` 完整运作方式见 [任务模板 Playbook](../playbook/templates.md)。

模板可写在项目组文件的 `[[templates]]` 中，也可放在 `teams/<项目组名>.templates.d/<模板名>.toml`。独立文件从 `id` 开始，使用 `[[reference_flow]]` 定义分工示例。内联模板的示例写作 `[[templates.reference_flow]]`。同一项目组内为每个模板使用唯一 ID。

| 模板字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `id`、`title` | 均必填 | `id` 用于 `--template` 引用，如 `"inspect-path"`。`title` 是展示用标题。 |
| `driver` | `"me"` | `"me"` 由用户驱动，`"collab"` 由用户与带队人协作，`"superagent"` 由带队人驱动。单次 `--driver` 优先。 |
| `members` | `[]` | 限定该模板任务可分派的成员。省略或空数组时使用项目组成员范围。 |
| `prompt` | 必填 | 任务说明，可用 `{参数名}`。用 `--arg 参数名=值` 逐项提供替换值。创建时直接提供任务说明会覆盖模板提示词。 |
| `max_cards`、`max_turns` | 沿用全局 | 正整数，可在创建时逐项覆盖。已有请求派发不重复计卡，已结束和取消的卡仍计入 |
| `hint_dispatch` | 沿用全局 | 有效的 `target_hint` 直接派发，缺失或无效时等待选人。开关与驱动方式独立 |
| `reference_flow` | `[]` | 可选分工示例，供用户编辑模板时参考。示例不注入会话，也不触发分派 |

| 每项示例的字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `member`、`brief` | 均必填 | 执行成员 ID 及分派说明，例如 `member = "inspector"`。 |

**独立文件 `~/.config/banzi/teams/demo.templates.d/inspect-path.toml`**。先创建父目录。此例使用上面的 `reviewer`、`inspector` 和 `list_files` 工具。

```toml
id = "inspect-path"
title = "检查指定路径"
driver = "me"
members = ["reviewer", "inspector"]
prompt = "请检查 {path}，汇报受 Git 跟踪的文件。"

[[reference_flow]]
member = "reviewer"
brief = "确定要检查的范围，投递文件检查请求"

[[reference_flow]]
member = "inspector"
brief = "执行文件检查，回报清单"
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
| 修改任务卡上限 | 修改模板或全局 `max_cards` 仅影响新任务。用户通过 `tasks/settings` 单独调整尚未结束任务的 `max_cards`。 |
| 修改工具调用上限 | 修改 `teams/<项目组>.toml` 中对应 `[[tools]]` 的 `max_calls_per_task` 并显式重载。项目组配置生效后，已有任务的下一次工具请求也按新值校验，计数保留。`tasks/settings` 无此字段。 |
| 修改提示词、角色、成员或 roots | 新分派使用生效配置。启动或恢复会话时重算目录授权，外部源码的在地修改立即可见。任务分支和工作文件保留。 |
| 修改技能清单或技能内容 | 若改了配置，先 `banzi reload`，再用 `banzi skills sync demo reviewer` 发布成员副本。省略成员可同步整组（含带队人）。忙碌成员会跳过，空闲后可再同步。 |
| 修改监听端口、socket 或 daemon 进程环境 | 重启 `banzi serve`。可用 `banzi restart --drain` 等活动轮次结束，进程退出后再启动。仅更新 `gateway.public_url` 时手动重载即可，之后生成的设备链接使用新地址。 |

包含多个源码库、记忆管理员和构建请求的示例见仓库的[全局配置示例](../../config.example/config.toml)和[项目组配置示例](../../config.example/teams/zed.toml)。

## 升级到 v37

1. 停止旧实例后备份配置目录、整个数据目录和外部代码。核对 `state.sqlite`、旧 `repo/.git/`、`meta/`、成员分支与索引、未提交和被忽略的文件、`artifacts/`、`records/`、旧 `homes/` 与直接对话目录。仅复制 linked worktree 无法保留共享的 Git 对象。
2. 新项目组使用单独的 banzi 数据仓库，主分支需有提交。Git 须支持 `worktree add --orphan -b`，可用 `git worktree add -h` 检查。原代码只经 `roots` 授权。升级前先用独立配置目录、数据目录、端口与 socket 验证新实例。
3. SQLite v24 保留旧任务的第一次工作和可核实的完成记录，标记为 `legacy`。尚未准备 `main/` 时发现 `repo/` 或已有 `meta/` 会拒绝初始化该组。不要将旧库直接改名或把业务代码复制到 `public/`。旧成员工作树迁移与跨实例导入需单独处理。
4. 迁移旧命令与技能，核对下文的执行目录。运行 `banzi config check`，启动 daemon 后运行 `banzi teams check`。确认公共区只含可以向成员公开的文件。同步所需技能。CLI、Web 和外部客户端都须使用 v37，外置适配器继续使用 v4。

## 命令工具迁移示例

> `repo.setup_hook` 及非空 `roots.<名>.commands` 会使配置校验失败。保留命令时移入 `repo.commands`，并明确指定每个工具的 [`workdir`](../architecture/config-and-skills.md#14-任务命令工具与执行目录)。`check` 不再自动触发。

假设原来在代码工作树内通过 `repo.setup_hook` 准备依赖，合并后通过 `repo.commands.check` 校验。新布局中受管库只存 banzi 数据，代码在外部目录 `source`。迁移时移除旧钩子，将两个步骤分别登记为普通工具，由获授权的成员显式调用。

```toml
name = "demo"
repo.url = "~/src/banzi-demo"

[roots.source]
path = "~/src/my-app"
max_access = "write"

[repo.commands]
prepare = "cargo fetch --locked"
check = "cargo check --locked"

[[members]]
id = "dev"
agent = "worker"
add_dirs = { source = "write" }
tools = ["prepare_source", "check_source"]

[[tools]]
name = "prepare_source"
description = "为外部项目准备依赖"
command = "prepare"
workdir = "root:source"

[[tools]]
name = "check_source"
description = "检查外部项目"
command = "check"
workdir = "root:source"
```

`workdir` 只指定命令子进程的起始目录。以任务 `t_1` 为例，上面两个命令均从 `~/src/my-app` 启动，`dev` 的会话 `cwd` 始终是 `tasks/t_1/homes/dev/`。新工具省略 `workdir` 时默认用 `"home"`，命令和会话在同一私有目录启动。处理共享材料可选 `"shared"`，操作外部源码可选 `"root:<名>"`。

配置页的「仓库与外部目录」会标出旧钩子和旧命令名。先在「仓库命令」登记所需条目，再移除旧配置并为工具选择「命令工作目录」。选项只列允许读写的外部目录。如果已保存的目录已被删除或改为只读，表单保留原值并提示核对。

迁移时需逐个核对既有工具的相对路径和写入位置。遇到旧钩子或依赖原工作树根的命令时，应提示用户明确迁移选择，避免在新目录静默执行旧脚本。

示例只给 `dev` 启用两个工具，外部目录与成员两处均授权读写。只读审查者不能在该目录启动命令工具。普通成员发起调用的轮次必须绑定一个 `running` 分派，且该分派属于当前工作序号和当前会话。无活动分派的对话、任务外 `Direct`、带队人和记忆整理或复核会话均不能调用项目命令工具。引擎原生工具按各自的权限策略处理。

成员在 TOML 的 `add_dirs` 中仅选择外部 `roots`。banzi 自动将本任务可写的 `shared/`、组内只读的 `main/public/`、获准的外部路径和必要的只读技能目录加入会话的 `add_dirs`。任务外直接对话不附加任务的 `shared/`。公共资料与发布成果只存放在 Git 主工作树的 `public/` 下，不能用作命令执行目录。不得附加 `main/` 或其父目录、整个任务根或 `homes/` 父目录。会暴露 `main/.git/` 或扩大公共目录写权限的重叠授权也应拒绝。

[重开任务](../architecture/task-reopen.md)仍沿用原任务 ID，卡片数和工具请求数继续累计。若 `check_source` 已调用 20 次，重开后将项目组中该工具的 `max_calls_per_task` 改为 `25` 并显式重载，则本任务还能调用 5 次。提高 `tasks/settings` 的 `max_cards` 只增加卡片额度。
