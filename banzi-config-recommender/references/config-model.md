# banzi 配置模型速查

本参考只保留配置推荐需要的字段。字段含义以仓库中的 `docs/configuration.md`、`docs/skills-integration.md` 和方案设计为准。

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
tools = ["check", "test"]
skill_sources = ["common"]
skills = ["common/<skill-name>"]
preload = ["common/<skill-name>"]
add_dirs = { reference = "read" }
allow_delegate = true

[[tools]]
name = "check"
description = "执行项目静态检查"
command = "check"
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
- `mode = "read-only"` 的成员不要配置会产生写入的命令工具。
- 项目组使用的仓库必须是可定位的 Git 工作区。全新空目录先初始化并创建初始提交。

## 引擎能力提示

- `codex-app-server`、`agy-headless`、`pi` 和 `external` 的可用能力以本机 `teams check` 或适配器握手为准。
- `pi` 不支持外部 MCP。它的 `options` 由 Pi 适配器定义，常见字段包括 `auth_home`、`auto_compaction`、`auto_retry`、`no_context_files` 和 `builtin_tools`。
- `external` 必须有 `command`，并且外部程序实现 `docs/adapter-protocol.md` 的适配器协议。
- `fake` 是测试引擎。省略脚本时可用作最小演示，但不代表生产执行能力。
- `claude-headless` 在当前实现状态下不能按已验证生产引擎推荐。
