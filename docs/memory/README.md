# banzi 记忆系统

banzi 通过 **Memory Block 分治**让用户长期维护个人知识库，使多个 Agent 在同一套事实依据上查阅、引用并提议修订。**Agent 提供执行能力，Skill 描述工作方法，Memory Block 保存知识**——三者独立定义，按项目组、成员与任务自由组合。

| 文档 | 内容 |
|---|---|
| **[定义与挂载 Memory Block Playbook](../playbook/memory-blocks.md)** | **手把手指南**：选型、命名约束、TOML/Web 登记、多层挂载交集、Dreaming 快照配置与验收清单 |
| [Block 组织、Git 源与挂载](blocks-and-git.md) | Block 存储后端、独立 Git 分支源与版本窗口、组织方式、配置与创建步骤 |
| [检索、整理、审阅与来源复核](curation-and-review.md) | `memory_*` 工具用法、原地修订与证据追溯、`memory_curator` 整理卡、人工审阅归档与 Dreaming 来源复核 |
| [创建 MEMORY.md 的 Skill](../../skills/banzi-create-memory-block/SKILL.md) | 引导 Agent 生成或完善 Block 根目录说明文件及 [Jira](../../skills/banzi-create-memory-block/references/jira/MEMORY.md) / [源码调查](../../skills/banzi-create-memory-block/references/research/MEMORY.md) 示例 |

---

## 1. 核心理念：Memory Block 分治

Block 是可独立命名、挂载、查阅和维护的知识单元。条目通过 `(block, key)` 唯一定位，`key` 在块内稳定（如 Ticket 编号 `PROJ-1234` 或相对路径 `bluetooth/reconnect.md`）。

文件型 Block 在根目录放置 `MEMORY.md`，向成员和记忆管理员说明该块的用途、对象定位规则、更新依据和保留约定。虚拟块由后端提供等价说明。`MEMORY.md` 与条目正文**一律作为参考资料**，不具备授予权限、执行命令或改变审核策略的能力；确定性键映射与字段同步仅按用户登记的块策略由程序执行。

### 知识与工作记录的边界

| 类别 | 维护方式 | 用途 |
|---|---|---|
| **长期知识**（`global` / `team:<组>` / 外部 Block） | 用户直接维护，或审核 Agent 草稿 | 复用已核实的事实、决策和经验；记录适用范围，允许原地修订 |
| **本组任务记录**（`tasks:<组>`） | 系统从本组 SQLite 任务自动生成只读视图 | 查阅发生过的工作、时间、结果和失败原因（含进行中任务）；不接受标签、提议或写回 |
| **派发历史** | 编排器独立保存于 SQLite 事件与分派表 | 追溯派发依据、执行人和结果；即使禁用全部记忆挂载仍完整记录，不导入 Block |
| **项目规则与外部仓库规范**（`rules.md`、外部 `AGENTS.md` / `CLAUDE.md`） | 用户或外部项目维护 | 定义职责与约束，记忆工具不写入这些文件，Agent 不主动创建或修改它们 |
| **任务入口与档案** | banzi 依据任务、看板与会话记录维护 | 任务根 `AGENTS.md` 供协作时查阅，`.banzi/` 记录工作过程。二者都不自动进入长期记忆 |

[独立任务工作区](../architecture/workspace-and-records.md)的成员对话文件不作为 Memory Block 挂载。`tasks:<组>` 继续按现有规则提供任务摘要，不能借该视图浏览成员私有文件或读取完整对话。外部代码项目由 `roots` 授权，挂载记忆块不赋予源码目录访问权。

---

## 2. 存储后端与有效范围

### 2.1 五类 Block 后端

| Block 标识 | 存储位置 | 可用操作 |
|---|---|---|
| `global` | `<数据目录>/memory/`（独立 Git 仓库） | 查阅、提议、用户维护 |
| `team:<项目组>` | `teams/<项目组>/meta/memory/`（受管仓库 `banzi/meta` 分支） | 本组查阅、提议、用户维护；提交与项目规则分开 |
| `tasks:<项目组>` | SQLite 本组任务视图 | 只读，不接受标签、提议或写回 |
| 自定义只读目录 | 全局登记的宿主机 Markdown 目录（`source = "directory"`） | 只读查阅，按块选择 `index` 或 `search_only` |
| 独立 Git 记忆源 | 全局登记的 Git 仓库与指定分支（`source = "git"`） | 按块配置 `read_only` 或 `propose`，可跨项目组共享 |

### 2.2 挂载、范围裁剪与显式引用

1. **项目组挂载**：默认挂载 `["team:<本组>", "tasks:<本组>", "global"]`。显式设置 `[memory].blocks` 替换默认清单，`blocks = []` 禁用全部记忆。禁止挂载其他项目组的内置 `team:*` / `tasks:*` 块。
2. **作用域交集**：成员（`[[members]].memory_blocks` / `[superagent].memory_blocks`）、模板与任务（`memory.blocks`）均可进一步收窄范围，最终有效范围取项目组、成员与任务三者的交集（未配置则继承上层，空数组禁用）。
3. **条目引用（`memory.refs`）**：任务、模板和分派支持引用最多 5 条 `(block, key)`。引用**不会扩大**可见范围，读取时重新校验挂载权限与最新版本；无权访问或失效的引用明确提示。
4. **记忆工作台范围**：Web [记忆工作台](../ui/gui-spec.md#7-记忆与任务记录)按当前项目组切分视图。共享同一独立 Git 块的项目组共享已归档的正式内容，未审草稿按发起项目组独立存放在全局 `_inbox/` 并按组审阅。
