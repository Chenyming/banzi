# 配置模型、热加载与共享技能源

本文说明 banzi 的配置架构、Web 主界面的配置集成与热加载语义，以及基于具名 Git 技能源的 Skill 管理与同步机制。具体字段清单见 [TOML 配置手册](../ops/configuration.md)。

---

## 1. 配置模型与分离原则

### 1.1 定义与位置分离

- **全局配置（`config.toml`）**：定义可跨项目组复用的基础设施——网关 `[gateway]`、引擎 `[engines.<名>]`、外部服务 `[mcp.<名>]`、Agent 定义 `[agents.<名>]`、具名 Git 技能源 `[skill_sources.<名>]`、独立记忆块 `[memory.blocks.<名>]`、默认带队人 `[superagent]` 及全局策略 `[limits]` / `[policies.*]` / `[breakers]`。
- **项目组配置（`teams/<项目组>.toml`）**：定义具体项目的协作绑定——唯一受管仓库 `[repo]`、外部目录 `[roots.<名>]`、本组记忆挂载 `[memory]`、带队位置 `[superagent]`、成员位置 `[[members]]`、命令工具 `[[tools]]` 与任务模板 `[[templates]]`（支持拆分到 `teams/<项目组>.templates.d/*.toml`）。
- **单向故障隔离**：`banzi config check` 与运行时加载器对每个项目组单独校验。单个项目组配置错误时仅将该组标为损坏（`broken_teams`），不影响全局及其他有效项目组运行。

### 1.2 统一配置编辑与热加载语义

banzi 提供两个共享同一后端逻辑（`src/config/editor.rs`）的配置编辑入口：
1. **主 Web SPA 内嵌工作区（`#/config`）**：通过已认证的 WebSocket 调用 `config/*`（`config/index`、`config/schema`、`config/read`、`config/render`、`config/save`、`config/check`、`config/models`）与 `daemon/reload`。
2. **独立离线配置编辑器（`banzi config`）**：在无需启动 daemon 的情况下启动回环 HTTP 服务，直接编辑磁盘上的 TOML 文件并保留未修改注释，使用 `previous` 内容做乐观并发冲突检测。

**热加载生效边界（`banzi reload` / `daemon/reload`）**：
保存文件只写入磁盘，**用户显式触发重载后**由 `Orchestrator::reload_config()` 在互斥锁内加载新配置、递增配置代数（`generation`）、写入 `config_changed` 业务事件并向所有已认证客户端广播 `daemon/config_changed` 通知：

| 配置类别 | 生效时机 |
|---|---|
| 查询、分派校验、授权策略、命令定义、`notify.ntfy_url`、`gateway.public_url` | 重载成功后立即对下一次操作生效 |
| 记忆挂载清单 `[memory].blocks` | 立即对后续记忆工具调用与校验生效 |
| Agent 模型、模式、思考强度、系统提示词、规则与技能清单 | 对新建任务或新启动/重建的空闲会话生效；运行中会话保留启动快照 |
| 任务卡上限 `max_cards`、分派轮次上限 `max_turns` | 创建任务时按单次参数、模板、全局默认值的优先级写入任务。重载不覆盖已有任务。用户对尚未结束的任务通过 `tasks/settings` 调整 |
| 项目组 `[[tools]].max_calls_per_task` | 每次请求入队时读取该工具当前生效的上限。修改项目组配置并显式重载后，下一次请求按新上限校验，原有调用次数保留。`tasks/settings` 无此字段 |
| `gateway.listen` 与 `gateway.socket` | **需重启 daemon**；重载结果在 `restart_required` 字段中持续提示 |

### 1.3 受管数据、任务工作树与外部源码（目标设计）

项目组仍用 `[repo]` 标识受管仓库。`main/` 保留为 Git 主工作树，公共文档和正式成果统一放在 `main/public/`，任务成果也只向该子目录发布。内置目录均相对于 `<数据目录>/teams/<项目组>/`，无需在 TOML 中再次登记。

| 位置 | 数据归属与访问约定 |
|---|---|
| `main/public/`、`meta/` | 普通任务成员和任务外直接对话启动时，banzi 自动把 `main/public/` 的绝对路径作为只读项注入运行时 `add_dirs`。带队人经专用只读工具访问公共资料。`meta/` 沿用规则加载和记忆工具 |
| `tasks/<任务>/` | 仅采用 `independent`，同一任务的所有成员共用一个 orphan 分支和工作树。任务不检出公共资料副本，`AGENTS.md`、`homes/`、`shared/`、`.banzi/` 都属于任务版本管理范围。用户决定是否及何时提交 |
| `runtime/`、`cache/` | 引擎运行环境、同步到成员的技能副本与缓存独立于任务档案。任务的 `homes/<成员>/` 只存个人工作文件 |
| `[roots.<名>]` | 外部代码库或其他宿主目录。用 `max_access` 限定上限，由成员位置的 `add_dirs` 选择实际访问范围。无需外部资源的任务可以完全省略 `roots` |

普通任务成员的会话 `cwd` 为 `tasks/<任务>/homes/<成员>/`。同一任务的成员共用 Git 工作树，各自在自己的目录启动。banzi 主动读取任务根的 `AGENTS.md`，向会话注入目录规则与任务入口信息，成员无需向上遍历查找规则文件。

banzi 自动组装普通任务成员的运行时 `add_dirs`，包括本任务 `shared/`（可写）、项目组 `main/public/`（只读）、成员获准的外部 `roots` 以及必要的只读技能目录。前两项无需用户在 TOML 中登记。即使未配置外部目录，成员仍能访问这两处。任务外直接对话不附加任务的 `shared/`。

校验附加目录时先规范化路径，检查同路径、父子目录及符号链接重叠。不得把 `main/` 或其父目录、整个任务根、`homes/` 父目录或其他成员目录加入 `add_dirs`。拒绝会暴露 `main/.git/` 或使公共资料可写的重叠授权，即便外部目录以其他名称登记。目录限制的实际执行能力取决于引擎。

代码任务在获授权的外部路径操作源码。多个任务选择同一个外部目录时看到同一份文件，任务分支的隔离仅覆盖 banzi 受管库。提交或恢复任务档案不会提交或回滚外部代码。命令、模板及技能若依赖源码位置，应区分成员会话 `cwd` 与外部源码目录。

以上属于[独立任务工作区设计](workspace-and-records.md)。`independent` 是设计名称，无需添加模式配置项。当前 daemon 的目录及调用方式见[现行工作区](workspace-current.md)和[配置手册](../ops/configuration.md)。

### 1.4 任务命令工具与执行目录（目标设计）

**现行行为。** 命令工具从 `[repo.commands]` 取命令，在调用成员的独立工作树根目录执行。配置了 `repo.setup_hook` 时在新建成员工作树时执行，配置了 `repo.commands.check` 时在合并成员分支后执行检查。当前 `[[tools]]` 不接受 `workdir` 字段。

**已确认的设计。** `[[tools]].workdir` 只设置 banzi 启动的命令子进程的 `cwd`，不改变 [Agent 会话的 `cwd`](sessions-and-prompts.md#21-位置与工作目录) 或引擎原生工具的起始路径。`[repo.commands]` 定义命令，`[[tools]].command` 引用命令键，`[[members]].tools` 指定有权调用的成员。每个工具只允许使用下表中的目录引用。

| `[[tools]].workdir` 取值 | 命令子进程 `cwd` | 适用场景 |
|---|---|---|
| `"home"`（新工具省略时的默认值） | `tasks/<任务>/homes/<实际执行成员>/` | 与成员会话的起始目录相同，用于个人草稿、临时产物，无需配置外部目录 |
| `"shared"` | `tasks/<任务>/shared/` | 处理需要同任务成员共享的文件 |
| `"root:<名>"` | 项目组 `[roots.<名>].path` 的实际目录 | 外部项目构建、测试。仅对有效权限为 `write` 的执行成员开放 |

**项目命令工具的调用资格。** 只有普通成员可在任务的当前工作序号（`cycle`）内发起调用。必须核对发起轮次所属会话、成员和该轮次绑定的分派，分派须处于 `running` 且与当前工作序号一致。禁止用同一会话后来启动的分派替旧轮次补授权。无活动分派的任务内对话、任务外 `Direct`、带队人及记忆整理或复核会话均不可调用 `[[tools]]`。即使工具仍在会话工具表中，服务端也须拒绝不满足条件的请求。这项校验只适用于项目命令工具，引擎原生工具另按其权限策略处理。

1. **配置与调用校验。** 检查命令键、工作目录引用和每个启用该工具的成员。外部目录必须已登记，成员选择该目录且有效权限为 `write`，包括[附加目录重叠检查](sessions-and-prompts.md#26-启动时组装附加目录目标)。入队时复核调用资格、成员工具清单和调用上限，按实际任务、分派和成员解析路径。启动前复核授权和目录，若工具被禁用、目录缺失、路径越界或权限被收回，停止并报告原因，不切换到其他目录执行。
2. **进程边界。** 目录由 banzi 解析后作为子进程的工作目录传入，不拼接 `cd` 脚本。调用参数不能重选工作目录，`workdir` 不接受任意路径或其他成员的 ID。保留现有工具参数校验、转义、超时和取消机制。禁止选择任务根、`main/` 及其子目录（含 `main/public/`）、`.banzi/` 或只读外部目录作为执行目录。命令即使名为「检查」也可能写缓存或执行构建脚本。设置 `cwd` 只确定起始位置，Shell 仍可访问宿主账户有权限的其他路径，配置时需核对命令内容。引擎原生 Shell 不经此工具调度，不能仅凭命令已登记就推断具备对应的目录授权。
3. **触发与迁移。** 取消成员分支合并后的隐式 `check`，保留同名命令供显式工具引用。停用隐式 `repo.setup_hook`，遇到旧配置时提示将必要步骤转成显式工具。迁移时逐项核对原先依赖工作树根目录的命令，明确选定新位置，不能直接套用新工具默认值。创建、恢复任务或调用其他工具时都不自动初始化外部源码。参见[命令工具迁移示例](../ops/configuration.md#命令工具迁移示例目标设计)。

**[任务重开](task-reopen.md)后的限额。** 工作序号递增不重置已用卡数，也不重置工具调用数。工具按任务 ID 与工具名统计已入队的请求，跨成员、分派、会话和工作序号累计，失败或取消的已入队请求也计入。重新开放的任务可通过 `tasks/settings` 调整 `max_cards`。调整工具调用上限需按第 1.2 节修改项目组的 `[[tools]].max_calls_per_task` 并显式重载。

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
- `allow_skill_propose`：仅普通成员可选配置（默认 `false`），允许调用 `skill_propose` / `skill_proposals`。`[superagent]` 与 `memory_curator` 由系统强制关闭且禁止配置该字段。

### 2.3 技能包校验、提议审核与同步

1. **包规范校验**：必须包含 `SKILL.md`（frontmatter `name` 匹配目录名）；仅允许 UTF-8 文本脚本、引用与资源，禁止二进制文件、符号链接与特殊文件；默认单文件上限 4 MiB、整包上限 16 MiB（可在 `[skills]` 配置调整）；提议接收、编辑与批准阶段均执行疑似密钥扫描。
2. **提议与发布事务**：
   - 允许提议的成员通过受限的 `bundle_path` 提交创建、更新（携带基线 commit）、删除或重命名提议。
   - 预览只读取本地快照，批准时刷新来源。两者共用来源校验，非新建提议要求 HEAD 和包摘要均与基线一致，新建和重命名检查目标冲突。非删除提议另行核对提议包摘要。新建或删除时，对应的空侧使用空目录。差异按 UTF-8 完整字符截断至 256 KiB 以内，截断时界面明确提示。
   - 用户在技能工作台审核批准时，系统按固定锁序 `branch_lock -> repo_lock` 获取来源锁，并在 SQLite `intents` 写入 `skill_publish` 意图后提交来源 Git。
   - 删除仍被任何成员引用的 Skill 时阻止发布；重命名操作会校验所有受影响项目组 TOML 的基线哈希，提交来源后逐个原子替换 TOML 引用并直接刷新 daemon 内存配置（崩溃重启时由恢复流程继续核对 `skill_publish` 意图完成迁移）。
   - 本地提交与远端推送分离（`skills/decide` 可选同时 `push`，也可后续调用 `skills/push`）。
3. **原子同步到成员运行环境**：
   - 用户通过 `banzi skills sync <team> [member]` 或 Web 手动同步。当前实现将完整 Skill 包拷贝至 `teams/<项目组>/homes/<成员>/synced-skills/` 并写入 `.manifest.json`（记录 `source`、`name`、`commit` 与 SHA-256 摘要），执行原子目录切换。
   - 目标布局将该位置迁至 `teams/<项目组>/runtime/<成员>/synced-skills/`，同一成员跨任务复用已同步的技能，避免把技能和引擎文件写进任务分支。
   - 存在活跃会话的成员会跳过同步并返回提示，待其空闲后再同步。
