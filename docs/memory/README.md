# banzi 记忆块使用指南

一个 Memory Block 是一组能独立查阅和维护的知识。先想一个下次希望 Agent 能回答的问题，再决定这组知识如何存放。

| 想做什么 | 从哪里开始 |
|---|---|
| 决定按编号、目录还是主题存放 | [组织记忆块](organization.md) |
| 创建 `MEMORY.md`，把资料挂到项目组 | [创建与挂载](create.md) |
| 指导 Agent 查阅、核对和修订 | [使用与维护](usage.md) |
| 让 Agent 一边提问一边写说明 | [创建记忆块 Skill](banzi-create-memory-block/SKILL.md) |
| 预览切换项目组、检索和草稿审阅 | [记忆工作台原型](../prototypes/memory-desk.html)（模拟数据，刷新重置） |

**最快的试用方式**是复制 [Jira 示例块](banzi-create-memory-block/references/jira/MEMORY.md)，按[创建指南](create.md)挂载，再问 Agent “PROJ-1234 已经关闭，能否证明 2.1 版通过回归？” 示例中没有回归证据，正确回答应保留这个未知项。所有示例条目均为虚构数据，请勿直接并入正式知识库。

## 两个可以直接打开的示例

| 场景 | 块的使用说明 | 一条实际格式的示例 |
|---|---|---|
| 已知 Ticket 编号 | [Jira 的 MEMORY.md](banzi-create-memory-block/references/jira/MEMORY.md) | [PROJ-1234.md](banzi-create-memory-block/references/jira/PROJ-1234.md) |
| 只知道模块或函数名 | [源码调查的 MEMORY.md](banzi-create-memory-block/references/research/MEMORY.md) | [bluetooth/reconnect.md](banzi-create-memory-block/references/research/bluetooth/reconnect.md) |

## 版本范围

本指南的可执行步骤对应 banzi 客户端协议 v30。自定义 Block 可以挂载本地 Markdown 目录，Agent 通过记忆工具只读查阅。`MEMORY.md` 是放在块根目录的使用说明，可用 `memory_describe` 查看。创建说明、挂载目录、归档一条知识是三个独立操作。

独立 Git 记忆源见[分支配置](../memory-system.md#31-配置示例)。使用 `banzi memory blocks demo` 查看有效挂载，`banzi memory read demo jira PROJ-1234` 按键读取。当前能力清单见[实现与验收](../memory-system.md#8-当前实现与验收)。
