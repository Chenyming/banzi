# 定义与挂载 Memory Block

[实战手册](README.md) · [Block 与 Git 来源](../memory/blocks-and-git.md) · [配置字段](../ops/configuration.md#记忆-memory)

本例为 `demo` 组接入一份只读硬件规格，以及同一工单库的主线和维护分支。前三节可在 v37 操作，最后一节演练[正式设计](../memory/design.md)中的新版能力。

## 1. 准备块说明

项目经验、任务摘要和全局记忆已有[内置块](../memory/design.md#22-四类-block)。要按独立来源管理资料，可以登记自定义 Block。先以主线工单库为例，在来源根目录准备 `MEMORY.md`。只读来源由原维护者补充说明。

```markdown
# Jira 问题与本地调查结论

本块对应主线 Jira 工单，不记录正在进行的开发进度。
已知工单号时直接按同名文件读取（如 PROJ-1234.md）。仅有症状时使用关键词检索正文。
「Ticket 原文」记录工单状态、修复版本与链接。「本地调查」记录复现条件、根因与验证依据。
修订同一工单时保留「本地调查」分析，不同固件版本的结果分段记录。
工单关闭不代表已通过本地回归。缺少复现日志时标明待核实。
```

## 2. 登记自定义来源并挂载

在 `~/.config/banzi/config.toml` 增加以下三个块。替换示例路径、仓库地址和分支。各块的命名约束和默认值见[配置字段](../ops/configuration.md#记忆-memory)。同一来源供多个组共享时，只登记一次，再分别挂载。

```toml
[memory.blocks.hardware_specs]
source = "directory"
description = "硬件规格与寄存器摘要，先读 MEMORY.md 再按型号读取。"
path = "reference/hardware"     # 相对配置目录、~/ 或绝对路径
inject = "search_only"          # "index" 注入 _index.md；"search_only" 仅注入简介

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

Git 来源也可以在 Web「记忆工作台 → 管理记忆块 → 登记 Git 分支」中查询并登记。若填写新分支名，先核对[初始化条件](../memory/blocks-and-git.md#22-首次登记与自动初始化分支)。`read_only` 不创建分支。

将以下节选合入 `demo` 组配置。假设 `coder` 已在全局定义，模板为成员预选一条工单记录。创建任务时的设置优先级见[模板手册](templates.md)。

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

# 3. 模板级预选与条目引用（v37 的 refs 最多 5 条，不能扩大范围）
[[templates]]
id = "fix-jira"
title = "修复指定工单"
prompt = "请结合引用记忆定位并修复问题。"
memory = { blocks = ["jira_main", "team:demo"], refs = [{ block = "jira_main", key = "PROJ-1234" }] }
```

## 3. 校验、生效与试读

示例命令假设已挂载的 `jira_main` 分支中有 `PROJ-1234.md`。若刚初始化空分支，请先核对 `MEMORY.md`，选取已有条目再试读。

```sh
banzi config check && banzi reload
banzi memory blocks demo
banzi memory sync demo jira_main
banzi memory search demo "PROJ-1234" --block jira_main
banzi memory read demo jira_main PROJ-1234
```

用 `developer` 确认可见范围。普通直接对话应可查 `hardware_specs`，但不能对该只读块提交草稿。由上面的模板新建任务且未覆盖设置时，该成员只能查 `team:demo` 和 `jira_main`。查看另一块或更换成员后，重新核对 `memory_list` 与 `memory_describe` 返回的范围和说明。

> 试读到此结束。v37 批准外部 Git 草稿后可能随即推送。操作前请核对[版本与配置](../ops/configuration.md#记忆-memory)。

## 4. 在新版工作台核实这一批工单

以下为正式设计的验收示例，v37 不支持 `[memory_curator]`。在全局定义 `librarian` 后，用[项目组位置](../ops/configuration.md#memory-target)指定本组管理员。

> **[D5 来源复核](../memory/design.md#decisions)**　新版取消 `review_hours` 定期复核、`sync_fields` 自动写回和 `review_task` 自动排卡。即使配置了 `authority`，也由用户手动发起检查，快照仅作依据。

```toml
# teams/demo.toml 节选，仅用于正式设计
[memory_curator]
agent = "librarian"
memory_blocks = ["team:demo", "jira_main", "hardware_specs"]
```

1. **文字查阅**。在直接对话中输入「先读 @memory:jira_main/PROJ-1234，再对照 @memory:hardware_specs/model-a/ 的规格」。前者提供指定条目，后者提供目录导航。若重复命中同一版本，检查[每轮记忆参考](../ui/gui-spec.md#memory-references)内的合并来源。主动重复读取仍逐次记录。
2. **明确要求沉淀**。用户说「把刚才的核查结果写成 @memory:jira_main/PROJ-1234 的修订草稿」。普通 Agent 提供完整候选、依据、适用版本和未决问题。系统绑定真实来源与基线。在本组收件箱核对候选内容，正式检索仍返回原版本。
3. **按需整理**。直接在收件箱审阅，或让管理员合并、拆分和修订。单条详情的「Dreaming」按钮和列表多选进入同一个本组对话。确认范围和版本后查看本批进度，版本变化的条目跳过。可选用[权威快照](../memory/design.md#authority)核对证据。
4. **整批调查**。在管理员对话中提出「把这些工单放在一个普通任务里核实，需要修订的交完整草稿」。确认普通新建任务表单。待执行成员交付后，按任务和工作轮次筛选本组草稿。只读规格或证据不足的项目在报告中说明。
5. **确认发布**。核对目标、Diff、共享组和可公开字段。用户确认本地归档后，其他已挂载组只看到获准发布的正式内容。原稿、基线与审阅依据可在本组查阅。需要推送时另行核对远端分支和待推提交。
6. **切换工作**。管理员窗口最大化再还原，所选内容不变。点击「新建会话」后以空上下文继续。草稿保留，旧对话仅留本组脱敏 NDJSON。未配置管理员时仍可查阅、生成草稿、手工归档和使用普通任务。

完整边界见 [记忆验收场景](../memory/design.md#tests)和[实现差异](../memory/design.md#implementation)。
