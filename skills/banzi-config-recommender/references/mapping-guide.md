# 从工作流到 banzi 结构

## 先画责任边界

把工作流改写为“输入 → 责任 → 产物 → 接收者 → 人工决策点”。只有长期稳定的责任才成为成员岗位。一次性的目标、文件名和版本号放进任务卡或模板变量。

| 工作流特征 | banzi 配置落点 |
| --- | --- |
| 统一理解目标、拆分工作、收集报告 | 项目组的 `[superagent]` 角色 |
| 持续修改外部源码 | 普通成员 + `[roots.source]` + `add_dirs = { source = "write" }` |
| 只读调查或审查 | 成员 + 按引擎选择只读/计划模式，配合只读附加目录 |
| 固定构建、测试、检查命令 | `repo.commands` + `[[tools]]` + 成员 `tools` |
| 需要外部资料目录 | `[roots.<name>]` + 成员 `add_dirs` |
| 可重复的多岗位协作 | `[[templates]]` 或独立任务模板文件 |
| 共享工作方法 | 全局 `skill_sources`，角色 `skills` 和 `preload` |
| 本组长期经验、既往任务摘要 | 分别使用 `team:<本组>` 和只读 `tasks:<本组>`，已有默认挂载时无需额外声明 |
| 外部资料或多组共用的知识库 | 全局登记只读目录或 Git 分支，各组分别挂载。需要投稿时选允许提议的块 |
| 审稿、合并相近建议、手动 Dreaming | 按需配置项目组 `[memory_curator]`，外部调查另建普通任务 |
| 需要用户判断的动作 | 保留默认 `policies.worktree.ask`，在结果中列出人工节点 |

## 岗位设计规则

- `superagent` 只负责理解目标、按卡选人、接收报告和汇总，通过 `workspace_list` 和 `workspace_read` 检查任务材料与公共资料。提交和发布由用户确认。
- 开发岗位在任务的私有目录工作，通过 `shared/` 交付。对外部源码的写入会直接影响该目录，不随任务切换或重开而撤销。构建岗位若只运行登记命令，可以禁止继续投卡并只配置需要的工具。
- 审查岗位看报告、共享交付件或获授权的外部源码，不因 `review_of` 获得其他成员的私有目录。若需审查多个目录，逐项登记 `roots` 和 `add_dirs`，不要把整个主目录写成无界限路径。
- 文档岗位只有在确实需要外部笔记目录时才获得写权限。不存在的目录不要作为“可能有用”而加入。
- `memory_curator` 是可选的独立位置，单独选择引擎、模型和提示词。需要运行构建或查外部源码时，由用户确认普通调查任务，派给已获授权的普通成员。

## 工具设计规则

登记工具前确认命令在目标工作目录内可以运行、已在 `repo.commands` 登记、参数可用 JSON Schema 校验。工具的 `workdir` 可选 `home`（默认）、`shared` 或有写授权的 `root:<名>`。下例要求成员有 `source` 写授权。自定义工具名称不能使用系统保留名，例如 `status`、`workspace_list`、`workspace_read`、`cancel`、`assign_card`、`report_task` 和 `memory_*`。推荐把确定性检查交给工具，把判断和总结留给 agent。

```toml
[repo]
commands = { check = "./scripts/check.sh", test = "cargo test" }

[[tools]]
name = "check"
description = "运行静态检查并返回退出码和日志尾部"
command = "check"
workdir = "root:source"
input_schema = { type = "object", properties = {}, additionalProperties = false }
tail_lines = 200
max_calls_per_task = 10
```

用户没有提供命令时，输出工具接口草案并列出待确认命令，不填 `./check`、`make test` 等猜测值。不要把 `git push`、删除目录或任意网络写操作包装成默认自动工具。

## 权限与人工介入

默认 `allow` 中的 `registered_commands` 只放行一组保守的只读命令。`repo.commands` 中的命令由显式调用的登记工具执行。对引擎提交的推送、网络写入和越界删除请求，保留人工确认。只读/计划模式必须按引擎选择，Codex 和 Pi 支持 `read-only`，agy 使用 `plan`。对 `agy` 等没有权限请求通道的引擎，必须依靠该引擎自己的工具设置和目录约束，并在推荐中明确这一点。普通成员的全权限模式不会因为只读附加目录而自动收紧原生命令能力。

## 技能与记忆

Skill 是工作方法，Memory Block 是长期知识。用户说“有一套代码审查规范”时，先判断它是 Skill 还是 Memory Block。若是 Skill，询问 Git 技能源和完整身份，例如 `common/code-review`。若只有本地草稿，建议先整理成技能包并由用户审核发布，不把它悄悄写进项目组配置。

只给普通成员和带队人启用所需的 Skill。`preload` 用于把已选 Skill 正文放进任务首条消息或直接对话的系统提示词，不能用它扩大 `skills` 范围。登记来源后重读配置，用户显式执行 `banzi skills refresh <source>` 从分支导入已提交版本。用 `banzi skills catalog` 核对名称和摘要。运行实例固定启动时的副本，要立即切换须确认并重载指定实例。

若同一资料同时包含操作办法和事实，例如排查流程与固件验证结论，可把流程保留在 Skill，把版本化结论放入记忆块。按[记忆来源与挂载](memory.md)核对成员的实际范围。

## 结果中的不确定性

推荐结果应把不确定性分为三档：

- **已知**：用户给出，或仓库文档明确支持，可以写入配置。
- **合理推断**：不影响结构但仍需确认，例如成员描述或模板标题。写入时加注释或在假设表中说明。
- **阻塞项**：会导致 `config check` 失败、权限扩大或运行时不兼容，例如未知引擎、仓库路径、命令、模型 ID、Skill 来源。先提问或输出带占位符的非运行草案。

不要为了让 TOML 看起来完整而填入不存在的命令、版本、模型、来源或路径。
