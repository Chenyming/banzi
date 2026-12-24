# Playbook：定义与挂载 Memory Block

[Playbook 首页](README.md) · [记忆总览](../memory/README.md) · [Git 分支源与版本窗口](../memory/blocks-and-git.md) · [配置手册](../ops/configuration.md#记忆-memory)

本手册说明如何从零定义一个自定义的 Memory Block（本地只读目录或独立 Git 分支记忆源），编写 `MEMORY.md`，将其挂载到项目组/成员/任务，并按需接入来源复核。

---

## 1. 先选择正确的 Block 类型

每个项目组默认已自带三个内置块，无需手动在全局定义：
- `team:<项目组>`：项目长期经验（存放在受管仓库 `banzi/meta` 分支的 `memory/`，可提议与审阅）。
- `tasks:<项目组>`：SQLite 生成的本组只读任务记录。
- `global`：全局长期经验（存放在 `<数据目录>/memory/`，可提议与审阅）。

当需要挂载**独立的外部知识库**或**跨项目组共享知识**时，在全局配置定义自定义 Block（二选一）：

| 类型 | `source` 值 | 适用场景 | 可写 / 提议 |
|---|---|---|---|
| **本地只读目录** | `"directory"`（可省略） | 本机已有 Markdown 资料目录，只供 Agent 查阅 | 仅只读（`read_only`） |
| **独立 Git 记忆源** | `"git"` | 需要版本追踪、跨组共享、Agent 提交草稿或来源复核 | 支持 `read_only` 或 `propose` |

---

## 2. 命名与配置硬规则

定义前先核对 `src/config/global.rs` 校验约束，避免加载报错：

1. **Block 名称**：只能使用小写英文字母 `a-z`、数字 `0-9`、`-` 和 `_`；`"global"` 为保留名。
2. **目录与 Git 互斥**：`source = "git"` 必须填写 `url` 和 `branch`，**不能**填写 `path`；目录块不能填写 `url`、`branch` 或 `access = "propose"`。
3. **同仓多分支允许，同仓同分支禁重**：同一个 Git 仓库的不同分支可以分别登记为不同 Block（各自隔离工作树与历史）；同一 `(url, branch)` 在全局只能登记一次，多项目组直接共享同一 Block 名即可。
4. **安全与分支名校验**：`url` 必须是绝对路径或不含明文凭据/query/fragment 的 `ssh://`、`https://`、`file:///`、`git@` 地址；`branch` 必须是合法 Git 分支名（不可为 `HEAD`、含 `..` 或空白字符）。

---

## 3. 步骤一：规划条目结构并编写 `MEMORY.md`

### 3.1 根据检索线索设计键映射

| 下次查询手里有什么 | 条目键示例 | 存放路径 |
|---|---|---|
| 唯一编号（工单 / Bug / 设备号） | `PROJ-1234` | `PROJ-1234.md` |
| 模块名 / 故障现象 | `bluetooth/reconnect` | `bluetooth/reconnect.md` |
| 型号 + 多固件版本 | `model-a/power` | `model-a/power.md`（正文按版本分段） |

### 3.2 准备 `MEMORY.md`（块根目录说明）

`MEMORY.md` 告诉初次阅读的成员和记忆管理员“该块存什么、如何查、新证据改哪条”。可以用文本编辑器手写，也可以启用仓库内置 Skill [banzi-create-memory-block](../../skills/banzi-create-memory-block/SKILL.md) 让 Agent 交互式生成：

```markdown
# Jira 问题与本地调查结论

本块对应主线 Jira 工单，不记录正在进行的开发进度。
已知工单号时直接按同名文件读取（如 PROJ-1234.md）；仅有症状时使用关键词检索正文。
「Ticket 原文」记录工单状态、修复版本与链接；「本地调查」记录复现条件、根因与验证依据。
来源字段更新时保留人工「本地调查」分析。工单关闭不代表已通过本地回归。
```

> **安全边界**：`MEMORY.md` 与条目正文仅是参考资料，不能授予命令执行、文件写回或修改审核策略的权限。需要自动在聊天时注入导航的块可同时维护根目录 `_index.md` 并设置 `inject = "index"`；仅在检索时读取则设为 `"search_only"`。

---

## 4. 步骤二：在全局登记 Block

### 方式 A：通过 Web 工作台登记 Git 块（推荐）

打开「记忆工作台 → 管理记忆块 → 登记 Git 分支」：
1. 输入不含凭据的仓库 URL，点击「查询远端分支」选择已有分支（或输入一个全新的分支名）。
2. 选择 `read_only` 或 `propose`。
   - 若填写的是新分支且设为 `propose`，首次确认时 banzi 会在远端可访问且确认缺失的前提下，**自动在本地初始化一个仅含 `MEMORY.md` 的独立 orphan 分支**（不复制其他分支内容，等待用户后续手动确认推送）。
   - 只读块缺少远端分支时不会创建分支。

### 方式 B：直接编辑 `~/.config/banzi/config.toml`

**示例 1：挂载本地只读资料目录**

```toml
[memory.blocks.hardware_specs]
description = "硬件规格与寄存器摘要，先读 MEMORY.md 再按型号读取。"
path = "reference/hardware"     # 相对配置目录、~/ 或绝对路径
inject = "search_only"          # "index" 注入 _index.md；"search_only" 仅注入简介
```

**示例 2：同仓库多分支 Git 记忆源**

```toml
[memory.blocks.jira_main]
source = "git"
url = "ssh://git.example.com/knowledge.git"
branch = "jira"
description = "主线工单与本地验证结论"
access = "propose"
inject = "index"

[memory.blocks.jira_v2]
source = "git"
url = "ssh://git.example.com/knowledge.git"
branch = "release/2.x"
description = "2.x 维护线工单记录"
access = "read_only"
inject = "search_only"
```

---

## 5. 步骤三：挂载到项目组、成员与任务模板

可见范围按 **项目组 → 成员 → 任务/模板** 取交集（未配置则继承上层，设为空数组 `[]` 则禁用）：

```toml
# ~/.config/banzi/teams/demo.toml

# 1. 项目组显式挂载（设置后替换默认的 ["team:demo", "tasks:demo", "global"]）
[memory]
blocks = ["team:demo", "tasks:demo", "global", "jira_main", "jira_v2", "hardware_specs"]

# 2. 按位置收窄（可选）：只允许特定成员查阅指定块
[[members]]
id = "developer"
agent = "coder"
description = "负责主线开发与问题修复"
memory_blocks = ["team:demo", "tasks:demo", "jira_main", "hardware_specs"]

# 3. 模板级预选与具体条目引用（可选，refs 最多 5 条且不可超出 allowed 范围）
[[templates]]
id = "fix-jira"
title = "修复指定工单"
prompt = "请结合引用记忆定位并修复问题。"
memory = { blocks = ["jira_main", "team:demo"], refs = [{ block = "jira_main", key = "PROJ-1234" }] }
```

- 禁止在项目组挂载其他项目组的 `team:<他组>` 或 `tasks:<他组>`。
- 需要完全关闭某成员或某任务的记忆访问时，将该层 `memory_blocks` / `memory.blocks` 设为 `[]`。

---

## 6. 步骤四（可选）：接入 Dreaming 来源复核与字段同步

如果某块是**可写 Git 块（`access = "propose"`）**，且希望系统定期或按需核对外部权威快照，可追加以下策略字段：

```toml
[memory.blocks.jira_main]
source = "git"
url = "ssh://git.example.com/knowledge.git"
branch = "jira"
description = "主线工单与本地验证结论"
access = "propose"
curator = "curator"                    # 可选：指定负责语义核对的本组 memory_curator 成员 ID
authority = "/srv/banzi/authority/jira" # 须为块外独立的绝对路径目录
review_hours = 24                      # 正整数小时：启用周期自动复核
sync_fields = ["status", "fix_version"] # 目前仅允许这两个权威字段自动写入 YAML
```

在 `authority` 目录下按条目键放置对应 `.json` 快照（如 `PROJ-1234.md` 对应 `/srv/banzi/authority/jira/PROJ-1234.json`，单文件 ≤ 256 KiB、不可为符号链接、不可在记忆仓库内部）：

```json
{
  "key": "PROJ-1234",
  "version": "42",
  "evidence": "工单变更记录 42",
  "fields": { "status": "已关闭", "fix_version": "2.1" }
}
```

- **只同步授权字段**：`sync_fields` 仅更新条目的 `metadata.authority.*`，人工正文保持不动，且自动归档**绝不自动推送**远端。
- **语义复核**：若在快照中附带 `"review_task": "t_42"` 和 `"entry_version": "<当前 version>"`（且 `t_42` 为本组已结束任务），复核会向该任务看板排入专用整理卡由 `curator` 生成待审草稿。
- 若挂载了指定 `curator` 的块，各挂载项目组中必须存在对应 ID 且 `role = "memory_curator"` 的成员，否则配置校验报错。

---

## 7. 步骤五：校验、生效与试读

```sh
# 1. 校验并重载配置
banzi config check && banzi reload

# 2. 查看项目组当前生效挂载
banzi memory blocks demo

# 3. 同步 / 检索 / 按键读取 / 复核 / 推送
banzi memory sync demo jira_main
banzi memory search demo "PROJ-1234"
banzi memory read demo jira_main PROJ-1234
banzi memory review demo jira_main PROJ-1234
# 确认待推送提交后由用户显式推送（或直接在 Web 记忆工作台操作）
```

### 试读验收检查清单

在挂载了目标块的成员会话中测试以下动作：
1. 发送提示要求其先调用 `memory_list` 和 `memory_describe` 查看块说明，再调用 `memory_read` 读取一条已知条目。
2. 对只读块或未挂载块发起 `memory_propose` / `memory_read` 时，应被服务端明确拒绝。
3. 对可写块提交一条 `memory_propose`（附 `evidence`），确认正式检索在用户审核归档前**不会**返回该草稿。
