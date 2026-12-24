# 配置模型、热加载与共享技能源

本文说明配置如何生效、命令工具从哪个目录执行，以及共享技能如何管理。字段与操作见 [TOML 配置手册](../ops/configuration.md)。记忆配置按[正式设计](../memory/design.md#storage)定义，部署前核对[实现范围](../memory/design.md#implementation)。

---

## 1. 配置模型与分离原则

### 1.1 定义与位置分离

- **全局配置（`config.toml`）**：定义可跨项目组复用的基础设施——网关 `[gateway]`、引擎 `[engines.<名>]`、外部服务 `[mcp.<名>]`、Agent 定义 `[agents.<名>]`、具名 Git 技能源 `[skill_sources.<名>]`、独立记忆块 `[memory.blocks.<名>]`、默认带队人 `[superagent]` 及全局策略 `[limits]` / `[policies.*]` / `[breakers]`。
- **项目组配置（`teams/<项目组>.toml`）**：定义具体项目的协作绑定——唯一受管仓库 `[repo]`、外部目录 `[roots.<名>]`、本组记忆挂载 `[memory]`、带队位置 `[superagent]`、可选的记忆管理员 `[memory_curator]`、成员位置 `[[members]]`、命令工具 `[[tools]]` 与任务模板 `[[templates]]`（支持拆分到 `teams/<项目组>.templates.d/*.toml`）。
- **单向故障隔离**：`banzi config check` 与运行时加载器对每个项目组单独校验。单个项目组配置错误时仅将该组标为损坏（`broken_teams`），不影响全局及其他有效项目组运行。

### 1.2 统一配置编辑与热加载语义

banzi 提供两个共享同一后端逻辑（`src/config/editor.rs`）的配置编辑入口：
1. **主 Web SPA 内嵌工作区（`#/config`）**：通过已认证的 WebSocket 调用 `config/*`（`config/index`、`config/schema`、`config/read`、`config/render`、`config/save`、`config/check`、`config/models`）与 `daemon/reload`。
2. **独立离线配置编辑器（`banzi config`）**：在无需启动 daemon 的情况下启动回环 HTTP 服务，直接编辑磁盘上的 TOML 文件并保留未修改注释，使用 `previous` 内容做乐观并发冲突检测。

配置编辑器保存时只写入磁盘。用户执行 `banzi reload` 或 `daemon/reload` 时，`Orchestrator::reload_config()` 串行加载配置。加载成功后替换配置并递增 `generation`，整体加载失败则保留原配置与代数。重载结果写入 `config_changed` 业务事件，并通过 `daemon/config_changed` 广播给已认证客户端。

| 配置类别 | 生效时机 |
|---|---|
| 查询、分派校验、授权策略、命令定义、`notify.ntfy_url`、`gateway.public_url` | 重载成功后立即对下一次操作生效 |
| 记忆挂载、位置范围和来源绑定 | 后续投递、检索、读取、暂存、预览与归档均按最新配置核对。共享范围或绑定变化使对应预览失效。已投递的内容无法撤回 |
| Agent 模型、模式、思考强度、系统提示词、规则与技能清单 | 对新建任务或新启动/重建的空闲会话生效；运行中会话保留启动快照 |
| 任务卡上限 `max_cards`、分派轮次上限 `max_turns` | 创建任务时按单次参数、模板、全局默认值的优先级写入任务。重载不覆盖已有任务。用户对尚未结束的任务通过 `tasks/settings` 调整 |
| 项目组 `[[tools]].max_calls_per_task` | 每次请求入队时读取该工具当前生效的上限。修改项目组配置并显式重载后，下一次请求按新上限校验，原有调用次数保留。`tasks/settings` 无此字段 |
| `gateway.listen` 与 `gateway.socket` | **需重启 daemon**；重载结果在 `restart_required` 字段中持续提示 |

### 1.3 受管数据、任务工作树与外部源码

`[repo]` 标识受管数据仓库，`independent` 由服务端记录，无需在 TOML 中设置。项目组的内置目录由 banzi 管理，禁止把它们登记为外部代码目录。目录归属、私有记忆资料与 Git 分支见[工作区布局](workspace-and-records.md#1-一个项目组的目录)。

- `[roots.<名>]` 登记外部源码或资料。成员位置的 `add_dirs` 只选择这些外部目录，取成员授权和 `max_access` 的交集。外部根不能与配置目录或数据目录重叠，声明路径与实际路径都要核验。
- 未配置 `roots` 也可执行任务。banzi 依据[会话位置组装附加目录](sessions-and-prompts.md#26-启动时组装附加目录)，按需加入任务共享目录、公共资料和技能目录。外部仓库保持自己的版本管理，多个任务可以看到同一外部目录的修改。

### 1.4 任务命令工具与执行目录

`[repo.commands]` 定义命令，`[[tools]].command` 引用命令键，`[[members]].tools` 指定获准成员。`[[tools]].workdir` 只设置命令子进程的起始目录，不改变 [Agent 会话的 `cwd`](sessions-and-prompts.md#21-位置与工作目录)。

| `[[tools]].workdir` 取值 | 命令子进程 `cwd` | 适用场景 |
|---|---|---|
| `"home"`（新工具省略时的默认值） | `tasks/<任务>/homes/<实际执行成员>/` | 与成员会话的起始目录相同，用于个人草稿、临时产物，无需配置外部目录 |
| `"shared"` | `tasks/<任务>/shared/` | 处理同任务成员共享的文件。入队和启动前均按会话授权规则检查整棵共享目录树 |
| `"root:<名>"` | 项目组 `[roots.<名>].path` 的实际目录 | 外部项目构建、测试。仅对有效权限为 `write` 的执行成员开放 |

**执行校验。** 只允许[本轮绑定运行中分派且获授权的普通成员](sessions-and-prompts.md#27-命令工具的调用资格)调用。入队时校验命令键、参数、成员授权、目录和调用次数，启动前复核调用身份、工具与目录授权。`root:<名>` 必须是该成员获得写入权的已登记外部目录。工具禁用、授权收窄或目录失效时停止并报告原因，不切换到其他目录执行。

**进程边界。** banzi 解析 `workdir` 后直接作为子进程的 `cwd`，不拼接 `cd` 脚本。调用参数不能改变起始目录或指定其他成员。禁止使用任务根、`main/` 及其子目录、`.banzi/` 或只读目录。Shell 可能访问宿主账户有权限的其他路径，配置时需核对命令内容和参数转义。引擎原生 Shell 独立执行授权检查。

**触发与计数。** 创建、恢复和完成任务不自动执行初始化或检查脚本。`check` 与其他命令一样显式调用。每次成功入队都计入本任务该工具的 `max_calls_per_task`，包括随后失败或取消的请求。跨成员、分派、会话和 `cycle` 累计。调整上限见[热加载](#12-统一配置编辑与热加载语义)和[重开时的限额](task-reopen.md#达到限额时如何继续)。

### 1.5 记忆块与项目组管理员

[Memory 配置示例](../memory/design.md#storage)给出四类 Block、默认清单和字段定义。配置加载时分开校验以下三类关系。

1. **来源登记。** 全局 `[memory.blocks.<名>]` 登记自定义 Block。`directory` 和 `git` 是两种来源。登记不自动挂载。本地目录、本地 Git 与快照在登记和重载时统一检查[真实路径与根目录重叠](../memory/blocks-and-git.md#source-boundaries)。`MEMORY.md` 的受限键映射须由用户在块外启用对应版本，来源绑定或声明变化后需重新确认。[`authority` 快照](../memory/design.md#authority)只提供手动 Dreaming 的可选依据。
2. **可见范围。** 项目组 `[memory].blocks` 省略时使用默认清单，显式设置替换默认值，`[]` 禁用全部记忆。位置以 `memory_blocks` 收窄。任务保留创建时的模板限制，后续设置不能越过该限制。解析引用、投递和调用工具都以接收方实际范围为准。
3. **管理员位置。** 每组可配置一个 `[memory_curator]`，引用全局 Agent 定义。独立于普通成员与模板，禁止作为派卡对象。系统按位置禁用外部 MCP、技能和命令工具。共享同一块的各组可选不同管理员，未配置管理员仍可检索、投稿和人工归档。

---

## 2. 共享 Git 技能源与原生加载

Skill 是独立于项目组与 Agent 定义的可复用工作方法，统一由具名 Git 技能源管理，不写入全局 `[agents.<名>]` 定义中。

### 2.1 技能源登记与唯一身份

```toml
# config.toml
[skill_sources.common]
url = "git@github.com:me/skills-common.git"
branch = "main"
root = "skills"
```

- `root` 下的每个直接子目录为一个 Skill 包，目录名必须与 `SKILL.md` frontmatter 中的 `name` 一致。
- **唯一身份**：Skill 统一使用 `source/name` 标识（如 `common/code-review`）。不同来源可存在同名 Skill，但在**同一成员或 `superagent` 位置的 `skills` 清单中 `name` 部分必须唯一**，避免原生加载时发生隐式覆盖。
- **隔离 checkout**：banzi 将各来源克隆至 `<数据目录>/skill-sources/<来源>/`。所有浏览、同步与审核提交均只作用于该内部 checkout，不直接改写用户配置指向的本地源码工作树。

### 2.2 位置级选择与权限控制

```toml
# teams/<项目组>.toml
[superagent]
agent = "lead"
skill_sources = ["common"]
skills = ["common/orchestration"]
preload = ["common/orchestration"]

[[members]]
id = "developer"
agent = "coder"
skill_sources = ["common", "release"]
skills = ["common/git-commit", "release/release-check"]
preload = ["release/release-check"]
allow_skill_propose = true
```

- `skill_sources`：授权浏览目录及作为新 Skill 提议的目标来源，本身不授予提议权。首次浏览技能目录时，服务端在来源锁内准备尚不存在的 Git 副本，已有副本按本地 HEAD 列出。每个来源独立读取，失败时通过 `source_errors` 报告来源名称和原因，保留完整的已选清单。目录部分可用时，Web 允许修改健康来源，锁定失败来源原有的选项。
- `skills`：决定可被读取（`skill_read`）并同步至成员私有目录原生加载的 Skill 清单（须属于已授权的 `skill_sources`）。
- `preload`：从 `skills` 中挑选需要在分派首条 Prompt 预加载正文的技能。
- `allow_skill_propose`：仅普通成员可选配置（默认 `false`），允许调用 `skill_propose` / `skill_proposals`。`[superagent]` 与 `[memory_curator]` 由系统强制关闭且禁止配置该字段。

### 2.3 技能包校验、提议审核与同步

1. **包规范校验**：必须包含 `SKILL.md`（frontmatter `name` 匹配目录名）；仅允许 UTF-8 文本脚本、引用与资源，禁止二进制文件、符号链接与特殊文件；默认单文件上限 4 MiB、整包上限 16 MiB（可在 `[skills]` 配置调整）；提议接收、编辑与批准阶段均执行疑似密钥扫描。
2. **提议与发布事务**：
   - 允许提议的成员通过受限的 `bundle_path` 提交创建、更新（携带基线 commit）、删除或重命名提议。
   - 预览只读取本地快照，批准时刷新来源。两者共用来源校验，非新建提议要求 HEAD 和包摘要均与基线一致，新建和重命名检查目标冲突。非删除提议另行核对提议包摘要。新建或删除时，对应的空侧使用空目录。差异按 UTF-8 完整字符截断至 256 KiB 以内，截断时界面明确提示。
   - 用户在技能工作台审核批准时，系统按固定锁序 `branch_lock -> repo_lock` 获取来源锁，并在 SQLite `intents` 写入 `skill_publish` 意图后提交来源 Git。
   - 删除仍被任何成员引用的 Skill 时阻止发布；重命名操作会校验所有受影响项目组 TOML 的基线哈希，提交来源后逐个原子替换 TOML 引用并直接刷新 daemon 内存配置（崩溃重启时由恢复流程继续核对 `skill_publish` 意图完成迁移）。
   - 本地提交与远端推送分离（`skills/decide` 可选同时 `push`，也可后续调用 `skills/push`）。
3. **原子同步到成员运行环境**：
   - 用户通过 `banzi skills sync <team> [member]` 或 Web 手动同步。完整技能包保存在 `teams/<项目组>/runtime/<成员>/synced-skills/version-*/`，`.manifest.json` 记录来源、名称、提交和 SHA-256 摘要。
   - `current` 原子切换到同级版本目录。读取清单、预加载资源和下发原生目录前均核对归属。已同步的技能按成员复用，保留在任务工作树外。
   - 存在活跃会话的成员会跳过同步并返回提示，待其空闲后再同步。
