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
| 正在执行的任务限额设置 | 已有任务保留创建时写入的设置，需修改时使用 `tasks/settings` |
| `gateway.listen` 与 `gateway.socket` | **需重启 daemon**；重载结果在 `restart_required` 字段中持续提示 |

### 1.3 受管数据、任务工作树与外部源码（目标设计）

项目组仍用 `[repo]` 标识受管仓库，`main/` 是本地公共资料的目录名。内置目录均相对于 `<数据目录>/teams/<项目组>/`，无需在 TOML 中再次登记。

| 位置 | 数据归属与访问约定 |
|---|---|
| `main/`、`meta/` | 受管库保存 banzi 的公共资料、正式成果、项目规则与记忆。所有任务成员从 `main/` 只读查阅最新文件，`meta/` 沿用规则加载和记忆工具 |
| `tasks/<任务>/` | 仅采用 `independent`，同一任务的所有成员共用一个 orphan 分支和工作树。任务不检出公共资料副本，`AGENTS.md`、`homes/`、`shared/`、`.banzi/` 都属于任务版本管理范围。用户决定是否及何时提交 |
| `runtime/`、`cache/` | 引擎运行环境、同步到成员的技能副本与缓存独立于任务档案。任务的 `homes/<成员>/` 只存个人工作文件 |
| `[roots.<名>]` | 外部代码库或其他宿主目录。用 `max_access` 限定上限，由成员位置的 `add_dirs` 选择实际访问范围。无需外部资源的任务可以完全省略 `roots` |

代码任务在获授权的外部路径操作源码。多个任务选择同一个外部目录时看到同一份文件，任务分支的隔离仅覆盖 banzi 受管库。提交或恢复任务档案不会提交或回滚外部代码。命令、模板及技能若依赖源码位置，应区分任务 `cwd` 与外部源码目录。

以上属于[独立任务工作区设计](workspace-and-records.md)。`independent` 是设计名称，无需添加模式配置项。当前 daemon 的目录及调用方式见[现行工作区](workspace-current.md)和[配置手册](../ops/configuration.md)。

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
