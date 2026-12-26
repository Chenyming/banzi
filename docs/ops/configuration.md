# banzi 配置手册

在全局 `config.toml` 登记引擎、MCP 服务、Git 技能源和记忆块。在 `teams/<项目组>.toml` 为每个角色直接选择引擎、模型、提示词及资源。一个普通角色对应一个成员，多个角色可以选择同一引擎并独立配置。

> **版本范围**　客户端协议 v44 使用[项目角色](../architecture/config-and-skills.md#roles)、只读技能库和按实例重载。请按下列示例编写新配置，旧项目的全局 Agent 引用不会自动转换。项目设置和资料提交入口见[项目工作区](../ui/web-guide.md#project-workspace)。

[独立配置编辑器](#独立配置编辑器) · [最小示例](#最小示例) · [目录与启动参数](#目录与启动参数) · [全局配置](#全局配置) · [技能库](#skills-library) · [项目组配置](#项目组配置) · [角色管理](#role-settings) · [任务模板](#任务模板) · [检查与重载](#检查与重载) · [部署前检查](#部署前检查)

## 独立配置编辑器

运行 `banzi config` 打开浏览器，编辑当前配置目录。即使目录尚未创建或原文件 TOML 有误，也可以启动编辑器。编辑器和静态页面都随 banzi 分发，使用独立的本机回环端口，无需启动 daemon 或配对设备。终端会打印本次访问的完整链接，按 Ctrl-C 关闭编辑器。

```sh
banzi config
banzi --config-dir /srv/banzi/config config --port 8787 --no-open
```

`--port` 默认取系统分配的空闲端口。`--no-open` 只打印地址。在远端主机运行第二条命令时，可用 `ssh -L 8787:127.0.0.1:8787 用户@主机` 转发端口，然后在自己的浏览器中打开终端打印的完整链接。

- **新建**　可从空白、已有项目组或项目组模板生成 `teams/<标识>.toml`。复制后核对受管仓库、目录授权和记忆挂载。内置块 `team:<组>`、`tasks:<组>` 的组名随副本变更，自定义块和顺序保留。项目组模板、独立任务模板的文件规则见[模板手册](../playbook/templates.md)。
- **编辑**　选择表单或 TOML 源码。列表项和键值对用「添加」或回车确认。切换文件前处理「输入未完成」提示。外部编辑导致保存冲突时，页面保留草稿。在线和独立编辑器共用[角色字段](#role-settings)。离线时可以编辑角色和检查配置，连接 daemon 后可在工作台管理运行实例及更新来源。
- **生效**　「检查配置」读取已保存文件。在线「保存角色」写入并刷新配置。独立编辑器保存后显示磁盘检查结果，另在运行中的服务执行 `banzi reload`。要让现有实例采用新配置，使用[重载角色](#role-reload)。

## 最小示例

以下示例用于全新配置。先执行 `mkdir -p ~/.config/banzi/teams ~/src/banzi-demo`。演示需要带初始提交的 Git 仓库。对于新建的空目录，执行 `git -C ~/src/banzi-demo init -b main` 和 `git -C ~/src/banzi-demo commit --allow-empty -m "Initialize demo"`。已有配置时，只合入需要的表。演示使用内置 `fake` 引擎，无需模型账号。

**全局文件 `~/.config/banzi/config.toml`**

```toml
[engines.demo]
adapter = "fake"
```

**项目组文件 `~/.config/banzi/teams/demo.toml`**

```toml
name = "demo"
repo.url = "~/src/banzi-demo"

[superagent]
engine = "demo"
system_prompt = "派卡前核对执行范围和验收条件。"

[[members]]
id = "reviewer"
display_name = "资料审查"
description = "检查项目资料，汇报结果"
engine = "demo"
system_prompt = "按风险大小列出问题，每项附文件路径和核实依据。"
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

文件字段的默认值见下表。“必填”指声明该条目时必须填写。“省略”表示程序没有为该字段配置值。动态表名如 `<引擎>` 由你命名，引用处使用同一名称。普通配置表拒绝未知字段。`options`、`env` 和 JSON Schema 各有自己的键空间。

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

引擎在全局只登记一次。使用真实引擎时，将适用的引擎表追加到 `config.toml`，然后在[项目角色](#role-settings)里选择对应的 `engine`。Pi 使用 banzi 自带的运行环境，模型和凭据从角色的 `options.auth_home` 或默认位置读取。

```toml
[engines.codex]
adapter = "codex-app-server"
command = "codex"

[engines.agy]
adapter = "agy-headless"

[engines.pi]
adapter = "pi"
```

### 外部服务、技能源和凭据

| 表与字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `[mcp.<名称>].command` | 必填 | 外部 MCP 服务的可执行程序，例如 `"/opt/tools/docs-mcp"`。 |
| `[mcp.<名称>].args` | `[]` | 逐个传给程序的参数，例如 `["--stdio"]`。 |
| `[mcp.<名称>].env` | `{}` | 键是子进程变量名，值是 daemon 环境中的变量名。例如 `{ API_KEY = "DOCS_API_TOKEN" }`。源变量未设置时跳过该项。 |
| `[skill_sources.<名称>]` | 必填名称 | 名称只能包含小写英文字母、数字、下划线和短横线，不能以短横线开头。 |
| `[skill_sources.<名称>].url` | 必填 | 远端 Git 仓库地址（SSH、HTTPS）或配置和数据目录以外的本地 Git 仓库路径（含 `file:///`）。普通目录和指向私有仓库的链接工作树均不可用。 |
| `[skill_sources.<名称>].branch` | `"main"` | 技能源所使用的 Git 分支。 |
| `[skill_sources.<名称>].root` | `"skills"` | 仓库内存放各技能包直接子目录的相对路径。 |
| `[skills].max_file_bytes` | `4194304`（4 MiB） | Skill 包内单文件最大字节数。 |
| `[skills].max_bundle_bytes` | `16777216`（16 MiB） | 单个 Skill 包允许的最大总字节数。 |
| `[auth].codex_home` | `"~/.codex"` | 已登录的 Codex 凭据目录。适配器将其中的 `auth.json` 链到各实例的私有 home。 |
| `[auth].claude_home` | `"~/.claude"` | 为 Claude 适配器预留的凭据来源。 |

<a id="skills-library"></a>

### 导入和更新只读技能库

下面在 `config.toml` 登记一个 Git 技能源和一项外部 MCP 服务。替换示例仓库和程序路径。MCP 的凭据只登记环境变量名。

```toml
[skill_sources.common]
url = "git@github.com:me/skills.git"
branch = "main"
root = "skills"

[mcp.docs]
command = "/opt/tools/docs-mcp"
args = ["--stdio"]
env = { API_KEY = "DOCS_API_TOKEN" }
```

编辑器在写入全局配置前检查记忆块和本地技能源的路径。目录重叠、链接越界或 Git 管理目录无效时，保留原文件。暂未挂载的外部路径可以先登记，导入前须使其可用。实际位置改变时，请先核对来源并重读配置。

1. 让全局登记生效。在[全局技能库](../ui/web-guide.md#skill-library)选择 `common` 并点击「导入」。`skills/rust-review/SKILL.md` 的 `name` 应为 `rust-review`，导入后的标识为 `common/rust-review`。
2. 在技能详情查看正文、原文、包内文件、版本和使用此技能的角色。在「项目 → 角色管理」中选用，可额外勾选预加载正文。
3. 需要更新时，由用户在来源仓库提交修改，再在技能库点击「更新来源」。本地 Git 也读取所选分支已提交的版本。Banzi 只读来源，Agent 无技能投稿入口。记忆块的草稿和发布流程独立。
4. 检查导入结果和受影响的实例。同一来源绑定更新失败时保留上一次可用版本。更换仓库、分支或包根目录后需重新导入。包被删除或改名时，原角色引用显示缺失，需在角色页改选或移除后才能启动或重载该角色。

Banzi 按实例准备已启用技能的[只读副本](../architecture/workspace-and-records.md#skill-snapshots)，无需手动同步成员。仅来源提交号变化、未启用的技能变化均不触发待重载。详见[技能加载与版本管理](../architecture/config-and-skills.md#skills)。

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

这些策略处理引擎实际提交的权限请求。普通执行成员的全权限模式直接执行原生工具。只读附加目录不会触发全权限自动收紧，原生命令遵守目录约定需要依赖执行成员。显式写出 `[policies.worktree]` 时，表中省略的数组取 `[]`。要保留原有放行项，应把它们一并列出。例如只给 worktree 增加一种自动放行类别时，写出完整的 `allow`。类别包括读取 `read`、搜索 `search`、工作目录内编辑 `edit`、保守只读命令子集 `registered_commands`、推送 `git push`、网络写操作 `network_write`、越界文件操作 `delete_outside_workdir` 和其他操作 `other`。类别 `banzi` 由编排工具自身校验，策略层始终放行。

| 表与字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `[breakers].member_crash` | `{ count = 3, window_minutes = 10 }` | 同一成员在时间窗内崩溃达到阈值后暂停启动。启动失败会立即触发。自定义时须同时填次数 `count` 和分钟数 `window_minutes`。 |
| `[breakers].tool_failures` | `{ count = 3, window_minutes = 30 }` | 同一项目组的同名命令工具在时间窗内失败达到阈值后暂停调用。两个子字段均必填。可用 `banzi breakers list` 查看，例 `banzi breakers reset tool:demo/list_files`。 |
| `[records].raw_retention_days` | `90` | 已压缩的原始协议记录（`*.ndjson.zst`）保留天数，例如 `30`。清理时按文件修改时间计算。 |
| `[notify].ntfy_url` | 省略，关闭推送 | ntfy 主题 URL，例如 `"https://ntfy.example.org/banzi"`。用于发送审批、熔断等通知。 |

### 记忆 `[memory]`

自定义 Block 先在全局登记，再按项目组挂载。可以在 TOML 或工作台「管理记忆块」中登记[只读目录](../memory/blocks-and-git.md#32-登记本地只读目录)和 [Git 分支](../memory/blocks-and-git.md#2-独立-git-记忆源与分支隔离)。保存登记后单独核对并保存挂载顺序。已有分支点击「获取远端更新」，空的可写分支先预览并确认初始化。

| 表与字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `[memory].isolate_native` | `true` | 控制适配器的引擎原生记忆隔离。Codex 据此关闭原生记忆生成和读取。banzi 的项目记忆与审批单独管理。 |
| `[memory.blocks.<块名>].description` | `""` | 自定义块的简介，例如 `"已确认的发布约定"`。块名仅用小写英文字母、数字、`-`、`_`，`global` 为保留名。 |
| `[memory.blocks.<块名>].source` | `"directory"` | `"git"` 使用独立仓库，必须同时指定 `url`、`branch`，不能指定 `path`。同一仓库的不同分支分别命名 |
| `[memory.blocks.<块名>].url` | Git 来源必填 | 不含凭据的仓库地址或绝对路径。凭据由宿主 Git 管理 |
| `[memory.blocks.<块名>].branch` | Git 来源必填 | Git 分支名，例如 `"release/2.x"`。与 `url` 一起确定来源 |
| `[memory.blocks.<块名>].access` | `"read_only"` | Git 块可设 `"propose"` 允许提议与用户维护。目录块只读 |
| `[memory.blocks.<块名>].match_version` | 未启用 | 在工作台查看 `MEMORY.md` 的匹配声明，确认后由 `memory/configure` 写入绑定与声明版本。版本变化后须重新确认 |
| `[memory.blocks.<块名>].authority` | 未设置 | 由用户维护的块外权威快照目录，使用绝对路径。格式见[快照字段](../memory/design.md#authority) |
| `[memory.blocks.<块名>].path` | `<数据目录>/memory/blocks/<块名>` | Markdown 目录，可指定绝对路径或 `~/`。配置目录内只允许显式相对路径指向独立资料子目录，例如 `reference/hardware`。见[目录边界](../memory/blocks-and-git.md#source-boundaries)。 |
| `[memory.blocks.<块名>].inject` | 省略，仅列简介 | `"index"` 注入该块的 `_index.md` 内容。`"search_only"` 仅显示简介，正文按需检索。实现只对字面值 `index` 开启索引注入。 |

模板和任务可设 `memory = { blocks = ["jira_main"], refs = [{block="jira_main", key="PROJ-1234"}] }`。任务继承创建时的模板上限，`blocks = []` 禁用记忆。显式引用可超过五条，按预算展开。每次主动批量读取限五条，详见[工作台示例](../playbook/memory-blocks.md)。

`authority` 只供用户在[手动 Dreaming](../memory/design.md#authority)中选作依据。没有周期任务或自动写回。本地归档与远端推送分开确认。单独备份[本组私有数据](deployment.md#memory-backup)。

## 项目组配置

从项目页眉进入「项目设置」，自动定位到本组的配置文件。仓库、外部目录、命令工具、分派钩子、记忆和任务模板在这里调整。角色使用与「角色管理」相同的编辑器。无法加载项目时，可从总览或项目页的「修复配置」直接打开出错文件。

在 `teams/<项目组>.toml` 中，先写顶层字段，再写各个表。`[roots.source]` 声明一个名为 `source` 的目录。`[[members]]`、`[[tools]]`、`[[hooks]]`、`[[templates]]` 是可重复的数组条目，每次双中括号开始一个新条目。这些数组默认都为空。

### 项目组、记忆和缓存

成员按项目组内的 ID 标识。每个任务按需为各成员创建独立实例，任务内同一成员串行，直接对话独立。运行中的实例分别分配端口段，外部设备和手工配置的共享路径由项目协调。

| 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| 顶层 `name` | 必填 | 项目组唯一标识，例如 `"demo"`。使用字母、数字、短横线或下划线，CLI 的 `--team` 使用这个标识。 |
| 顶层 `aliases` | `[]` | 供客户端展示的别名，例如 `["示例项目", "演示"]`。 |
| `[memory].blocks` | `["team:<本组>", "tasks:<本组>", "global"]` | 按顺序挂载。显式清单替换默认值，`[]` 禁用。名称不可重复，自定义块须先在全局登记。各角色可用 `memory_blocks` 进一步收窄 |
| `[workspace].cache_disk_limit_gb` | 省略，不设上限 | 项目组的成员构建缓存总容量，例如 `20`，每单位为 1024³ 字节。清理时从最久未修改的空闲成员缓存开始回收。 |

<a id="role-settings"></a>

### 角色管理

在[项目 → 角色管理](../ui/web-guide.md#role-management)选择带队人、普通成员或记忆管理员。普通角色可新建或复制。复制后独立保存，跨项目复制时核对目标项目的目录、工具和记忆挂载。更换引擎保留角色 ID、职责、技能及 MCP 选择，逐项处理不支持的配置。

普通成员的 `id` 首次保存后固定，改名使用 `display_name`。需要更换 ID 时先建新角色，再处理旧角色的实例、分派、排队或暂停的卡片及模板引用。移除旧角色保留工作文件与历史档案。移除管理员须先关闭会话并核对档案。具体限制见[成员身份与角色移除](../architecture/config-and-skills.md#role-lifecycle)。

| 项目组位置 | 数量与职责 | 可选资源 |
|---|---|---|
| `[superagent]` | 每组必填一位，按目标、委派说明及成员职责派卡 | 技能、预加载、记忆范围。通过带队工具查看允许的文件，不授予外部目录、外部 MCP 和项目命令 |
| `[[members]]` | 每名普通成员一个独立角色 | 技能、预加载、外部 MCP、原生工具限制、项目命令、目录、记忆、委派、缓存及审批规则 |
| `[memory_curator]` | 每组至多一位，独立处理本组记忆 | 仅可收窄记忆范围，详见[管理员配置](#memory-target) |

**三类位置的共同字段**

| 字段 | 默认值 | 用法与可选值 |
| --- | --- | --- |
| `engine` | 必填 | 引用已登记的引擎名，例如 `"demo"`。带队人也须在本组指定引擎 |
| `model` | 引擎默认值 | 新会话的模型 ID。Pi 可写 `"provider/model-id"` |
| `mode` | 普通成员的任务会话和直接对话均为 `"full-access"`。带队人和管理员使用引擎默认模式（`permission_mode = null`） | Codex 另支持 `"danger-full-access"`（同义）、`"workspace-write"`、`"read-only"`。agy 可显式选 `"accept-edits"`、`"auto"`、`"plan"`。Pi 可显式选 `"default"`、`"strict"`、`"read-only"`。任何模式均不能解除带队人和管理员的原生读、写、执行及委派禁令 |
| `thinking` | 引擎默认值 | 新会话的思考强度。Codex 接受当前模型支持的推理强度。agy 接受 `low / medium / high / xhigh / max`。Pi 接受 `off / minimal / low / medium / high / xhigh`，实际等级取决于所选模型 |
| `options` | `{}` | 适配器专属设置，可用内联表，例如 `options = { auto_retry = false }` |
| `env` | `{}` | 角色环境，缺失宿主变量时阻止重载并保留原实例。支持 `{ctx.cache}` 等[会话变量](../architecture/tools-and-hooks.md#31-变量来源)和宿主变量引用 `{env.NAME}`。例如 `env = { LANG = "zh_CN.UTF-8" }` |
| `system_prompt` | 省略 | 本角色自定义系统提示词正文。可用 TOML 多行字符串。平台强制约束和项目统一规则由 Banzi 另行组装 |
| `memory_blocks` | 继承本组挂载 | 只可收窄记忆范围。例如 `["team:demo", "global"]`，空数组禁用 |

**普通成员和带队人可选技能**

| 字段 | 默认值 | 用法 |
|---|---|---|
| `skills` | `[]` | 从全局技能库直接选择 `source/name`，例如 `["common/rust-review"]`。同一角色内短名须唯一。任务成员、带队人和普通直接对话在 `banzi_tools` 为 `"in_band"` 或 `"relay"` 时均可用 `skill_read` 查阅包内文件 |
| `preload` | `[]` | 选自同一角色的 `skills`。任务分派首条消息或带队人首条消息带入正文，任务外直接对话在系统提示词中带入。取消启用时一并取消预加载 |

引擎声明 `native_skills = true` 时，通过独立的 `skill_dirs` 加载所选技能。带队人仍保持 `add_dirs = []`。仅直接对话可选择 `banzi_tools = "none"` 的引擎。若它也不支持原生技能，只有预加载的 `SKILL.md` 正文可用。预览会标出无法按需读取的内容，详见[技能读取通道](../architecture/sessions-and-prompts.md#skill-access)。

从角色移除技能并生效后，`skill_read` 立即拒绝该包，后续分派不再注入其正文。已经进入上下文的内容无法撤回，原生目录可能仍可读取。需要立即清除这些访问时，停止或[重载相应实例](#role-reload)。

**配置和预览示例**

在最小示例的项目文件末尾追加以下成员。先登记 `codex` 和 `docs`，导入 `common/rust-review`，并确认引擎支持所选模型参数和外部 MCP。

```toml
[[members]]
id = "rust-reviewer"
description = "审查 Rust 改动，核对边界和测试覆盖"
engine = "codex"
mode = "read-only"
thinking = "high"
mcp = ["docs"]
skills = ["common/rust-review"]
preload = ["common/rust-review"]
system_prompt = """
优先检查可能导致数据损坏或状态不一致的改动。
给出复现条件、受影响的文件和建议测试。
"""
```

点击「预览」查看未保存的角色草稿。选适用的会话场景，在线时可选择已有任务和分派代入实际数据。缺少真实值时显示占位符。核对[完整系统提示词、首次任务消息和有效能力](../ui/gui-spec.md#role-preview)。系统提示词与实际启动共用组装逻辑，可查看分段来源、复制全文，范围止于 Banzi 交给适配器的内容。

**适配器专属选项**

| 适配器 | `options` 的写法和作用 |
| --- | --- |
| Codex | 作为 app-server 的会话配置传入。角色工具限制和 banzi 的记忆隔离仍然生效。例如启用 `memory.isolate_native` 时，不能用 `options` 把原生记忆重新打开。 |
| agy | 合入会话的 `settings.json`。例如 `options = { modelProvider = "gemini", permissions = { deny = ["command(*)"] } }`。`permissions.allow` 和 `permissions.deny` 均为字符串数组。角色限制也会合入。agy 的 `deny_tools` 可填命令类 `run_command`、`shell`、`bash`、`exec_command`，或编辑类 `write_to_file`、`replace_file_content`、`multi_replace_file_content`、`sed_file`、`edit`、`write`。 |
| Pi（`pi`） | `auth_home` 指定模型和凭据目录，默认取 `PI_CODING_AGENT_DIR` 或 `~/.pi/agent`。拒绝未知选项和外部 MCP 服务。详见[选项白名单与默认值](../adapter/pi.md#22-配置示例与-options-白名单)和[OpenAI 兼容服务配置](../adapter/pi.md#23-自动获取模型与-openai-兼容服务配置) |
| 其他外置适配器 | 整个 `options` 表作为 `session/start.options` 交给对应程序，允许的键由该程序定义。 [外置适配器协议](../adapter/protocol.md) |

### 修改当前会话的模型或思考强度

按[角色接口](../api/README.md#role-api)，角色页面查询模型时，只有已保存角色的 `engine` 与所选 `engine_name` 匹配，才传入 `team` 和 `member`，使用该角色已保存的选项。新角色或切换引擎中的草稿只按引擎默认选项查询。运行中会话采用实例启动时的受信选项，避免混用不同角色的凭据目录和服务地址。

在 Web 会话页点击当前模型或思考强度，输入该引擎支持的值并保存。也可以用 CLI 修改同一个会话。

```sh
banzi sessions set-model s_1 gpt-5.6-luna
banzi sessions set-thinking s_1 high
```

设置在运行中的会话处于空闲时修改，下一轮使用新值。Codex 和 Pi 直接更新会话，agy 用相同的原生会话 ID 续接历史。同一个会话的实例回收并恢复后仍沿用已保存的选择。[重载角色](#role-reload)会新开会话，使用角色配置中的默认值。

<a id="memory-target"></a>

### 项目组记忆管理员

在项目角色页按需启用记忆管理员。共享同一 Block 的项目组可分别选用不同的引擎和提示词。管理员不列入普通成员和派卡名单，系统关闭其技能、外部 MCP、项目命令及外部目录。不配置时仍可浏览、投稿和人工审阅。

```toml
[memory_curator]
engine = "demo"
system_prompt = "整理时保留证据出处，标记尚未解决的矛盾。"
memory_blocks = ["team:demo", "global"]
```

### 受管仓库 `[repo]`

每个项目组配置一个 `url`。可用 Git URL、本地绝对路径、`~/` 或相对配置目录的 `./` 路径。数据分支 `branch` 默认是 `main`，资料分支 `meta_branch` 默认是 `banzi/meta`。daemon 在启动和显式重载时准备工作区。第一次克隆时检出已有资料分支，缺少时在本地创建有独立历史的分支。后续远端拉取和推送由用户通过 Git 执行。

首次克隆时创建 `main/public/`，后续缺失时报告错误。外部源码仓库通过已登记的 `roots` 浏览，不纳入[受管工作树总览](../architecture/workspace-and-records.md#project-worktrees)。

项目规则 `meta/rules.md` 缺省为空，在[项目设置 → 项目规则](../ui/gui-spec.md#project-rules)单独保存。服务重读成功后，新会话使用最新规则，受影响的运行实例提示[待重载](#role-reload)。保存规则不会提交 Git。需要提交时从「项目 → 工作区 → 工作树」的资料工作树选择「提交项目资料」，预览差异后确认。`meta/memory/` 下的正式记忆只在[记忆工作台](../ui/web-guide.md#memory-workbench)处理。

### 外部目录 `[roots.<目录名>]`

例如项目组将资料保存在 `~/src/banzi-demo`，代码项目位于宿主机已有的 `~/src/my-app`。下例可替换上面的最小项目组文件，让 `reviewer` 只读查阅源码。

```toml
name = "demo"
repo.url = "~/src/banzi-demo"

[superagent]
engine = "demo"

[roots.source]
path = "~/src/my-app"
max_access = "read"

[[members]]
id = "reviewer"
engine = "demo"
description = "只读查阅源码并汇报风险"
add_dirs = { source = "read" }
```

如需写入源码，给对应目录设置 `max_access = "write"`，并仅给需要写入的成员设置 `add_dirs = { source = "write" }`。多个任务使用同一外部路径时会直接看到彼此的文件变化。任务工作树的提交和恢复均不包含这些文件。

| 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `path` | 必填 | 宿主机已有目录，使用绝对路径或 `~/`，如 `"~/src/my-app"`。配置目录、记忆目录应放在成员可写范围之外。 |
| `max_access` | 必填 | `"read"` 只允许授予只读访问，`"write"` 允许授予只读或读写。登记目录后还需在成员名下授权。 |

### 成员 `[[members]]`

下载、独立翻译等任务可以设置[按分派新建会话](../architecture/sessions-and-prompts.md#session-policy)。例如，两个下载链接各派一张卡。每张卡内的命令完成通知和结果上报仍在该卡的会话中处理。下载工具和访问权限由项目另行配置。

```toml
[[members]]
id = "downloader"
engine = "codex"
description = "按链接下载文件，保存到 shared/ 下以分派 ID 命名的目录并上报路径"
session_policy = "per_assignment"
```

每个条目须填写 `engine`、`id` 和 `description`。模型、系统提示词、记忆和技能等见[角色管理](#role-settings)，下表列出普通成员专用字段。

| 字段 | 默认值 | 用法与可选值 |
| --- | --- | --- |
| `id` | 必填 | 项目组内唯一成员 ID，例如 `"reviewer"`。命名规则同项目组，保留名为 `superagent` 和 `memory_curator`。首次保存后[不可直接修改](../architecture/config-and-skills.md#role-lifecycle) |
| `display_name` | 显示成员 ID | 可读名称，例如 `"资料审查"`。派卡及任务模板仍引用 `id` |
| `description` | 必填 | 普通成员职责，例如“检查发布清单”。可供用户和带队人选人 |
| `mcp` | `[]` | 可用的外部 MCP 服务名，例如 `["docs"]`。每项须在全局 `[mcp.<名称>]` 登记，且适配器支持外部 MCP |
| `allow_tools`、`deny_tools` | 各为 `[]` | 引擎原生工具名列表。Pi 可写 `deny_tools = ["bash"]`。Codex 和 agy 会拒绝非空 `allow_tools`。Codex 的 `deny_tools` 支持 `shell`、`exec_command`、`shell_command`。项目命令工具在 `tools` 中选择 |
| `add_dirs` | `{}` | 外部目录名到权限的映射，例如 `{ spec = "read", notes = "write" }`。只附加选中的目录。权限受该目录的 `max_access` 限制。 |
| `tools` | `[]` | 本成员可用的项目命令工具名，例如 `["list_files"]`。卡片和分派不能覆盖该列表。 |
| `hooks` | `[]` | 有序的分派钩子名称，例如 `["verify_downloads"]`。只执行本角色选定的钩子。 |
| `session_policy` | `"persistent"` | 默认在同一任务的同一次工作中复用会话。`"per_assignment"` 每次新分派都用新会话，不延续上一张卡的对话，结束后释放实例。仅普通成员可配置。 |
| `allow_delegate` | `true` | 普通成员能否调用 `request_delegate`。设为 `false` 时隐藏接口并拒绝调用，同时禁用协助和独立移交。接单、授权命令和上报不受影响。 |
| `auto_approve` | `[]` | 在模式策略之外自动放行的类别名，例如 `["registered_commands"]`。可选类别见“限额、授权、熔断和恢复”。 |
| `auto_approve_commands` | `[]` | 在模式策略之外放行的命令前缀，如 `["cargo check"]`。按整条命令或带参数边界的前缀匹配，追加的复杂 shell 表达式不能靠普通前缀放行。 |

普通成员从 `tasks/<任务>/homes/<成员>/` 启动，使用任务中的 `shared/` 交接。配置页的外部目录清单只决定所选 `roots` 的权限。取消勾选会从成员的 `add_dirs` 移除该目录。外部根不得与数据或配置目录重叠。附加目录不改变会话 `cwd`。

`add_dirs` 会传给引擎。Codex 仅在使用工作区写入沙箱时将可写附加目录加入写入范围，只读附加目录本身不会收紧全权限模式，agy 为文件工具配置目录规则，Pi 在内置编辑工具中检查附加目录权限。任意 Shell、外部 MCP 和第三方适配器的文件访问还取决于各自的沙箱与宿主账户权限。

启动成员实例时注入 `BANZI_TEAM`、`BANZI_MEMBER` 和运行时分配的 `BANZI_PORT_BASE`。

### 命令工具 `[[tools]]`

在 `[[tools]]` 直接声明命令，用 `[[members]].tools` 授权给普通成员。只有本轮已绑定运行中分派时才可调用。Tool 和 Hook 的公用字段如下。

| 字段 | 默认值 | 用法与示例 |
| --- | --- | --- |
| `name` | 必填 | 同一项目中唯一，不能覆盖内置工具 |
| `description` | Tool 必填 | 给 Agent 的工具说明。Hook 可选 |
| `program` | 必填 | 固定程序名（先在 `main/tools/` 查找）或绝对路径，不能在这里拼参数 |
| `args` | `[]` | 每个元素对应一个参数，如 `["--", "{args.path}"]`。不做 Shell 展开 |
| `env` | `{}` | 本次子进程专用的环境覆盖，如 `{ OUTPUT_DIR = "{ctx.shared}/{ctx.assignment_id}" }` |
| `workdir` | `"home"` | `"home"` 跟随实际执行成员，`"shared"` 指本任务共享目录，`"root:source"` 指该成员获准写入的外部目录 |
| `output_format` | `"text"` | 可选 `"json"`，标准输出只写一个 `{message?,artifacts?,data?}` 对象 |
| `tail_lines` | `200` | 返回的诊断输出尾部行数。完整日志经检查后存入任务档案 |
| `timeout_seconds` | Tool 不限时，Hook 60 秒 | 正整数，超时后结束本次进程组 |

Tool 专用字段为 `input_schema`（默认空属性的对象 Schema）和 `max_calls_per_task`（默认 20，按任务 ID 和工具名跨成员、跨工作序号累计）。`input_schema.properties` 中声明的字段可在参数和环境中以 `{args.<名>}` 引用。权限、变量和输出校验见[运行规则](../architecture/tools-and-hooks.md)。

```toml
[[tools]]
name = "list_files"
description = "检查共享目录中的一个文件"
program = "ls"
workdir = "shared"
input_schema = { type = "object", properties = { path = { type = "string", pattern = "^[A-Za-z0-9][A-Za-z0-9._-]*$" } }, required = ["path"], additionalProperties = false }
args = ["-l", "--", "{args.path}"]
timeout_seconds = 30
```

### 分派钩子 `[[hooks]]`

必填 `trigger` 可选 `before_assignment_start`、`before_assignment_done`、`after_assignment_done`、`after_assignment_failed` 和 `after_assignment_cancelled`。按角色 `hooks` 顺序触发，无 Agent 参数。前置钩子可阻止启动或完成。后置钩子记录执行结果，不逆转终态。详见[触发条件](../architecture/tools-and-hooks.md#4-分派生命周期)。

<a id="download-hook"></a>

**示例：在 Agent 自行下载后检查交付**

在「工作区 → 主工作树 → 管理工具」新建 `verify-downloads`，勾选可执行并保存。宿主需要 `python3`。脚本只检查交付结果，不负责访问网站。以下例子要求至少一个非空 PDF，仅按扩展名和大小检查。

```python
#!/usr/bin/env python3
import json
import os
from pathlib import Path

folder = Path(os.environ["OUTPUT_DIR"])
shared = Path(os.environ["BANZI_SHARED"])
if folder.is_symlink() or folder.parent.is_symlink() or not folder.is_dir():
    raise SystemExit("请将文件保存到本分派的交付目录")
files = sorted(folder.glob("*.pdf"))
if not files or any(p.is_symlink() or not p.is_file() or not p.stat().st_size for p in files):
    raise SystemExit("缺少有效的 PDF，请补全后重新上报")
print(json.dumps({"artifacts": [str(p.relative_to(shared.parent)) for p in files]}))
```

在项目配置中选择实际可用的引擎。下载和浏览能力仍按引擎、角色及项目配置提供。工具目录只存受信任程序，下载物放在 `shared/`。

```toml
[[members]]
id = "pdf_worker"
engine = "demo"
description = "按链接收集 PDF"
session_policy = "per_assignment"
env = { DOWNLOAD_LANG = "zh-CN", APP_CACHE = "{ctx.cache}/pdf" }
hooks = ["prepare_downloads", "verify_downloads"]
system_prompt = "自主选择下载方式。文件保存到 ../../shared/downloads/<分派 ID>/，再上报完成。分派 ID 可从 team_info 读取。"

[[hooks]]
name = "prepare_downloads"
trigger = "before_assignment_start"
program = "mkdir"
workdir = "shared"
args = ["-p", "downloads/{ctx.assignment_id}"]

[[hooks]]
name = "verify_downloads"
trigger = "before_assignment_done"
program = "verify-downloads"
workdir = "shared"
env = { OUTPUT_DIR = "{ctx.shared}/downloads/{ctx.assignment_id}" }
output_format = "json"
timeout_seconds = 15
```

派两张卡，每次都先准备独立目录。没有文件时 `report_task(done)` 返回错误，分派保留。文件补齐后再次明确上报，检查结果中的 `shared/downloads/a_1/example.pdf` 等路径进入最终报告。可以按项目需要用脚本进一步核对格式、文件数量和内容。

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
| `memory` | 继承挂载 | 可指定 `blocks` 和 `refs`，见[记忆字段](#记忆-memory) |
| `reference_flow` | `[]` | 可选分工示例，每项必填 `member` 和 `brief`。仅供编辑模板时参考，不注入会话或触发分派 |

## 检查与重载

Web 全局「配置 → 检查配置」调用 `config/check` 校验磁盘文件。「配置 → 引擎 → 检查引擎」用 `teams/check` 查看当前服务加载的全部引擎及失败原因。这两项均不改变运行状态。

| 操作 | 何时生效 |
| --- | --- |
| `banzi config check` | 在本机读取 `config.toml`、`teams/*.toml` 和项目组模板，按 daemon 加载配置时的规则校验 TOML、角色资源引用、目录、提示词正文和规则文件。命令只读，可在启动或重载前执行。同时检查可复用项目组模板的 TOML 结构。配置有效时退出码为 0，发现错误时为 1。 |
| `banzi --config-dir /srv/banzi/config --json config check` | 检查指定配置目录并输出 JSON。`ok` 表示整体结果，`teams` 列出项目组及各自的错误。项目组模板的结构错误列入 `blueprint_errors`。全局加载失败时，`error` 给出原因，`teams` 为空。 |
| `banzi teams check` | 执行相同的磁盘校验，连得上 daemon 时还会检查当前引擎。可加 `--json`，检查失败时命令返回非零。 |
| `banzi reload` 或 Web 总览、全局配置中的「重读配置」 | 独立编辑器、手写 TOML 或在线「仅保存」后手动执行。该操作只刷新配置，不拉取技能源或替换运行实例。全局配置无效时保留上一份。单个项目组有错会列入 `broken_teams`，其他有效项目组可用。 |
| 修改任务卡上限 | 修改模板或全局 `max_cards` 仅影响新任务。用户通过 `tasks/settings` 单独调整尚未结束任务的 `max_cards`。 |
| 修改工具调用上限 | 修改 `teams/<项目组>.toml` 中对应 `[[tools]]` 的 `max_calls_per_task` 并显式重载。项目组配置生效后，已有任务的下一次工具请求也按新值校验，计数保留。`tasks/settings` 无此字段。 |
| 在线「保存角色」 | 分别检查写盘和服务重读结果，确认本组未列入 `broken_teams`。新实例使用生效配置。角色、项目规则、MCP、目录及技能选择有变化时，受影响的实例标记为「待重载」。服务端收窄权限从下一次操作起执行 |
| 技能库「更新来源」 | 读入用户在 Git 中提交的版本。仅影响启用相关技能的角色。运行实例保留已有副本，直到用户主动重载或实例退出 |
| 「重载角色」 | 只停止已确认的实例，按最新有效配置和已导入技能新建会话，丢弃旧模型上下文 |
| 修改监听端口、socket 或 daemon 进程环境 | 重启 `banzi serve`。可用 `banzi restart --drain` 等活动轮次结束，进程退出后再启动。仅更新 `gateway.public_url` 时手动重载即可，之后生成的设备链接使用新地址。 |

<a id="role-reload"></a>

### 让运行实例采用最新配置

项目列入 [`broken_teams`](../architecture/config-and-skills.md#broken-teams) 时，现有实例不会自动停止，但不能启动、唤醒、派发、重载或继续需要本组授权的投递及工具调用。先修复本组配置并重读成功，再查看启动快照与当前生效配置的差异，重新确认重载目标。

1. 进入「项目 → 角色管理 → 具体角色 → 运行实例」，核对变更项和实例所属的任务或直接对话。选择单个或此角色的全部运行实例。也可从任务工作台的成员菜单、会话页[重载当前实例](../ui/web-guide.md#role-reload)。没有配置变化时也可以重载以清空上下文。
2. 确认立即停止并重载，或取消操作。批量重载按实例分别处理，目标或配置已变更时需重新核对并确认。执行中的分派会标为中断，已有外部操作可能已经产生结果。预检失败时保留原实例。旧实例已停止但新实例启动失败时，按[诊断说明](diagnostics.md#role-reload)逐项核对原因。
3. 新会话使用最新角色设置，等待用户操作。只有任务会话接收任务派发。旧对话按原档案规则保留，不续接原生线程，不注入历史或摘要，不重放旧消息或审批。任务卡、工作树、未提交文件和 `cycle` 保留。任务外直接对话沿用原目录。

管理员停机后先核对旧会话档案。写档或核对失败时，本项返回 `start_failed` 和 `error.code=archive_error`，没有活动管理员会话。保留旧临时目录与待核对数据，通过记忆工作台「重新核对档案」处理。核对成功后才能由用户新建会话，使用新的空目录。

例如，某个已启用的技能更新后，成员在任务 A、B 的实例均提示待重载。只重载任务 A 的实例，任务 B 保持原会话和原技能版本，仍可看到「待重载」。详见[按实例重载](../architecture/config-and-skills.md#role-reload)。

## 部署前检查

1. 使用独立的配置目录、数据目录、端口和 socket。受管数据仓库主分支须有提交，Git 须支持 `worktree add --orphan -b`。源码经 `roots` 授权，核对 `main/public/` 中可公开的内容及命令执行目录。
2. 核对引擎、带队人、各角色的运行参数及资源选择。使用带技能的角色前，确认来源已导入、所选技能可用。检查[管理员](#memory-target)及本组记忆挂载。
3. 运行 `banzi config check`。启动 daemon 后运行 `banzi teams check`，确认客户端与服务端协议版本一致。现行实现基线为客户端协议 v44、外置适配器协议 v4、SQLite v29。

## 命令工具示例

逐项核对相对路径、写入位置及 `workdir`。以下两个工具仅由获授权的 `dev` 显式调用，均在可写外部目录执行。

```toml
name = "demo"
repo.url = "~/src/banzi-demo"

[superagent]
engine = "demo"

[roots.source]
path = "~/src/my-app"
max_access = "write"

[[members]]
id = "dev"
engine = "demo"
description = "准备构建依赖并验证外部源码"
add_dirs = { source = "write" }
tools = ["prepare_source", "check_source"]

[[tools]]
name = "prepare_source"
description = "为外部项目准备依赖"
program = "cargo"
args = ["fetch", "--locked"]
workdir = "root:source"

[[tools]]
name = "check_source"
description = "检查外部项目"
program = "cargo"
args = ["check", "--locked"]
workdir = "root:source"
```

两个命令从 `~/src/my-app` 启动，`dev` 的会话 `cwd` 仍是 `tasks/t_1/homes/dev/`。配置页的「命令工作目录」只列可写外部目录。若已保存的目录被删除或改为只读，表单保留原值并提示核对。详见[命令工具与执行目录](../architecture/config-and-skills.md#14-任务命令工具与执行目录)。
