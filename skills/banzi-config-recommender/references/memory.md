# 记忆来源与挂载

先确认知识归属、谁会查询，以及是否需要提交修订。项目组、岗位、模板和任务都能限制范围。块内的 `MEMORY.md` 负责说明如何使用资料，权限由块外配置决定。

## 选择来源

| 用户需要 | 推荐 | 维护方式 |
|---|---|---|
| 本组经验 | `team:demo`（示例组名为 `demo`） | 本组提议和归档 |
| 查以前任务的摘要 | `tasks:demo` | 从本组任务记录生成，只读 |
| 多组共用的通用经验 | `global` | 挂载组可查阅正式内容，各组草稿私有 |
| 查现有 Markdown 资料 | 自定义 `directory` | 原来源维护，banzi 只读 |
| 独立知识仓库或版本线 | 自定义 `git` | 默认 `read_only`，允许提议时设 `propose`，归档和推送分别确认 |

新增自定义块时先在全局 `config.toml` 登记。以下示例的资料目录和 Git 地址须换成用户的真实来源。合并已有表时保留其他字段。

```toml
[memory.blocks.specs]
source = "directory"
description = "硬件规格与版本适用范围"
path = "reference/hardware"
inject = "search_only"

[memory.blocks.research]
source = "git"
description = "主线源码调查与验证结论"
url = "ssh://git.example.invalid/knowledge.git"
branch = "research"
access = "propose"
inject = "index"
```

- 自定义块名只用小写 ASCII 字母、数字、`-` 和 `_`，保留名 `global`。省略 `inject` 或用 `search_only` 时默认给简介，`index` 可带入 `_index.md` 导航。全局 `[memory].isolate_native` 默认 `true`，它控制适配器的原生记忆隔离。
- 目录块用绝对路径、`~/` 或相对配置目录的路径。省略 `path` 时使用 `<数据目录>/memory/blocks/<块名>`。目录块不能填 `url`、`branch` 或 `access = "propose"`。
- 配置目录内只用显式相对路径登记独立的只读资料子目录。配置根及祖先、`teams/`、`team-templates/`、`prompts/` 和 `skills/`不可挂载。本地 Git 仓库、Git 管理目录和 `authority` 必须与配置目录分离。按真实路径排除受管私有数据和其他来源的重叠，检查父目录链接和 Git 工作树指向。
- Git 块必填 `url` 和短分支名 `branch`，不填 `path`。支持本地绝对路径、`file:///`、`ssh://`、`https://` 和 `git@host:path`。本地路径和解码后的文件 URL 不含 `..` 分量。远端地址避免空白、内嵌凭据、查询串和片段。一个仓库的同一分支只登记一次，跨组共用该块，不同分支分别命名。

## 计算实际范围

下例合入 `teams/demo.toml`。假定全局已登记 `[engines.codex]`，且 `research` 分支已有示例条目。已有同名成员或模板时更新对应位置。按需选用管理员和模板，保留原来的仓库、工具与目录配置。

```toml
[memory]
blocks = ["team:demo", "tasks:demo", "global", "specs", "research"]

[superagent]
engine = "codex"
memory_blocks = ["team:demo", "tasks:demo", "research"]

[[members]]
id = "developer"
description = "依据规格修改代码并报告结果"
engine = "codex"
memory_blocks = ["team:demo", "specs", "research"]

[memory_curator]
engine = "codex"
system_prompt = "按来源整理本组候选，明确证据和未核实项。"
memory_blocks = ["team:demo", "specs", "research"]

[[templates]]
id = "verify-reconnect"
title = "复核回连入口"
members = ["developer"]
prompt = "核对目标版本的回连入口，报告证据和未核实项。"
memory = { blocks = ["team:demo", "research"], refs = [{ block = "research", key = "bluetooth/reconnect" }] }
```

1. 省略项目组 `blocks` 时，默认依次挂载 `team:demo`、`tasks:demo`、`global`。显式清单整体替换，`[]` 全部禁用。不能引入别组的项目记忆或任务记录。
2. 位置省略 `memory_blocks` 时继承本组范围，`[]` 禁用。直接对话取项目组和位置的交集。示例中开发成员能查规格，不能查全局记忆。显式挂载共享块会向未收窄的岗位开放该块，应说明影响。
3. 普通任务再与建任务时的模板上限和任务选择取交集。示例模板中的开发成员只能看到 `team:demo` 和 `research`。模板 `memory.refs` 预选材料，文字引用和分派引用都不能扩权。只想预选条目时可省略模板 `blocks`。
4. 每组最多一个 `[memory_curator]`，填写 `engine` 和可选的通用角色参数，可用 `memory_blocks` 收窄范围。这个位置不进入成员、模板或派卡名单，不带外部 MCP、技能、命令工具或源码目录。带队人可查阅，不能调用 `memory_propose`。普通成员只在用户明确要求的当前对话或获授权分派中交稿。未配置管理员时用户仍可审稿和归档。

## 按需启用并验证

- 先用 `banzi config check` 校验。用户授权应用后运行 `banzi reload`，再用 `banzi --json memory blocks demo` 核对 `mounted` 和 `matrix`。工作台登记来源后还要另行保存挂载。用户查询和目标岗位的 `memory_list` 各查一次，验证预期能见和不能见的块。
- 用 `banzi --json memory describe demo research` 核对 `readable`、`propose`、`branch` 和 `sync`。已有 Git 分支经授权获取后，用 `banzi memory read demo research bluetooth/reconnect` 试读。新分支仅在远端可达、确定缺失、从未同步且允许提议时预览并确认初始化。只读或离线时不建分支。
- 编号映射写在来源根 `MEMORY.md` 的 YAML 头中。由用户核对工作台展示的规则后启用 `match_version`，不编造版本值。来源绑定或声明变化后重新核对。未启用映射时仍可显式引用和普通搜索。
- 需要用外部证据复核时，在对应的 `[memory.blocks.<名>]` 下设置 `authority`，使用独立、与各来源和其他快照互不重叠的绝对目录。用户在本组手动 Dreaming 时选择使用。没有定时任务或自动写回。
