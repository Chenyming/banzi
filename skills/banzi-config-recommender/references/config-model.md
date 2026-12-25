# banzi 配置模型速查

本参考只保留配置推荐需要的字段。仅当当前工作区是 banzi 源码仓库时，才核对 `docs/ops/configuration.md`、`docs/architecture/config-and-skills.md` 和 `docs/README.md`。其他项目中直接以本参考和本 skill 的规则为准。

## 全局 `config.toml`

```toml
[gateway]
listen = "127.0.0.1:8765"
socket = "~/.local/state/banzi/control.sock"

[engines.codex]
adapter = "codex-app-server"
command = "codex"
version = "0.156.x"

[agents.lead]
engine = "codex"
model = "<model-id>"
description = "负责理解目标、拆卡、派发和汇总"
prompt_file = "prompts/lead.md"
thinking = "high"

[agents.developer]
engine = "codex"
description = "修改代码并运行验证"
mode = "full-access"

[agents.reviewer]
engine = "codex"
description = "只读审查改动并报告风险"
mode = "read-only"

[superagent]
agent = "lead"

[mcp.docs]
command = "<executable>"
args = ["<arg>"]

[limits]
idle_timeout_minutes = 30
max_turns = 50
max_cards = 20
hint_dispatch = false

[policies.worktree]
allow = ["read", "search", "edit", "registered_commands"]
ask = ["git push", "network_write", "delete_outside_workdir"]

[skill_sources.common]
url = "<git-url>"
branch = "main"
root = "skills"
```

仅在有真实来源时填写 `skill_sources`。Skill 不放进 agent 定义。

## 项目组 `teams/<team>.toml`

```toml
name = "<team>"
aliases = ["<optional-alias>"]

[repo]
url = "<git-url-or-local-path>"
branch = "main"
meta_branch = "banzi/meta"
commands = { check = "<command>", test = "<command>", build = "<command>" }

[roots.source]
path = "<absolute-source-path>"
max_access = "write"

[roots.reference]
path = "<absolute-or-home-path>"
max_access = "read"

[workspace]
cache_disk_limit_gb = 200

[superagent]
agent = "lead"
skill_sources = ["common"]
skills = ["common/<skill-name>"]
preload = ["common/<skill-name>"]

[[members]]
id = "developer"
agent = "developer"
description = "修改代码并运行验证"
tools = ["check"]
skill_sources = ["common"]
skills = ["common/<skill-name>"]
preload = ["common/<skill-name>"]
add_dirs = { source = "write", reference = "read" }
allow_delegate = true

[[members]]
id = "reviewer"
agent = "reviewer"
description = "只读审查改动并报告风险"
add_dirs = { source = "read", reference = "read" }

[[tools]]
name = "check"
description = "执行项目静态检查"
command = "check"
workdir = "root:source"
input_schema = { type = "object", properties = {}, additionalProperties = false }
tail_lines = 200
max_calls_per_task = 20

[[templates]]
id = "review-and-fix"
title = "审查并修复"
driver = "superagent"
members = ["reviewer", "developer"]
prompt = "审查 {target}，修复确认的问题并报告验证结果"
```

## 推荐时必须保持的关系

- `agents.<name>.engine` 必须引用一个已登记的 `engines.<name>`。
- `[superagent].agent` 和每个 `[[members]].agent` 必须引用 agent 定义。
- 成员 `tools` 必须引用本项目组的 `[[tools]].name`，工具的 `command` 必须引用 `repo.commands` 的键。
- `add_dirs` 的键必须来自 `[roots.<name>]`，成员访问级别不能超过 `max_access`。
- `preload` 中的 Skill 必须同时出现在同一位置的 `skills` 中，Skill 身份必须是 `source/name`。
- 同一成员位置的 Skill 名称部分必须唯一。`superagent` 和 `memory_curator` 不配置 `allow_skill_propose`。
- `mode = "read-only"` 的成员不要配置会产生写入的命令工具。agy 不接受 `read-only`，应使用 `mode = "plan"`。
- `repo.url` 指向受管数据仓库，需有初始提交。业务源码由 `roots` 独立登记。一个任务一个工作树，普通成员从 `homes/<成员>/` 启动，交付使用 `shared/`，`main/public/` 只读。

## 高频字段与校验陷阱

- 工具名称不能使用系统保留名，例如 `report_task`、`request_delegate`、`team_info`、`assign_card`、`workspace_list`、`workspace_read`、`status`、`cancel`、`finish_task`、`get_result` 和 `memory_*`。
- agent 定义名称和成员 `id` 不能使用 `superagent`，成员 `id` 还需避开 `memory_curator`。外部目录名称 `@repo` 是受管仓库保留名，不能在 `[roots.<name>]` 中使用。`skill_sources` 名称只能包含小写 ASCII 字母、数字、`-` 和 `_`。
- `repo.setup_hook` 与 `roots.<名>.commands` 已停用。工具的 `workdir` 默认 `home`，还可用 `shared` 或有写授权的 `root:<名>`。`check` 只随显式调用执行。成员的 `cache_env` 可使用 `{cache}`，例如 `CARGO_TARGET_DIR = "{cache}/target"`。`[superagent].extra_rules` 追加带队人提示词正文。
- `members.allow_skill_propose` 默认关闭，只能出现在普通成员位置。superagent 和 `memory_curator` 不配置该字段。
- 记忆块在全局配置中登记，项目组按顺序挂载，成员、superagent 和独立的 `[memory_curator]` 位置可用 `memory_blocks` 进一步收窄。未指定的项目组默认挂载项目记忆、任务记录和全局记忆，显式 `blocks = []` 停用所有挂载。管理员按需设置，复用全局 agent 定义，不放入 `[[members]]`。以下示例假定已定义 `developer`：

```toml
# 全局 config.toml
[memory]
isolate_native = true

[memory.blocks.release]
description = "已确认的发布约定"
source = "directory"
path = "reference/release"
inject = "search_only"
```

```toml
# teams/<team>.toml
[memory]
blocks = ["global", "release"]

[superagent]
memory_blocks = ["release"]

[memory_curator]
agent = "developer"
memory_blocks = ["release", "global"]

[[members]]
id = "developer"
agent = "developer"
memory_blocks = ["release"]
```

记忆块名称不能是 `global`，只能使用小写 ASCII 字母、数字、`-` 和 `_`。Git 记忆块需要同时提供合法的 `url`、`branch` 和 `source = "git"`，目录记忆块保持只读。

## 引擎能力提示

- `codex-app-server`、`agy-headless`、`pi` 和 `external` 的可用能力以本机 `teams check` 或适配器握手为准。
- `pi` 不支持外部 MCP。它的 `options` 由 Pi 适配器定义，常见字段包括 `auth_home`、`auto_compaction`、`auto_retry`、`no_context_files` 和 `builtin_tools`。
- `external` 必须有 `command`，并且外部程序实现适配器协议。协议细节可在 banzi 源码仓库的 `docs/adapter/protocol.md` 查阅，其他项目工作区不一定包含该文件。
- `fake` 是测试引擎。省略脚本时可用作最小演示，但不代表生产执行能力。
- 各引擎的 `mode` 取值必须按适配器选择：Codex 支持 `full-access`、`danger-full-access`、`workspace-write`、`read-only`，agy 支持 `full-access`、`accept-edits`、`auto`、`plan`，Pi 支持 `full-access`、`default`、`strict`、`read-only`。
- `claude-headless` 在当前实现状态下不能按已验证生产引擎推荐。
