# Playbook：任务模板与项目组模板

[Playbook 首页](README.md) · [TOML 配置手册](../ops/configuration.md#任务模板) · [编排与任务看板](../architecture/orchestration.md)

banzi 提供两类模板：**任务模板**（运行时直接用于创建任务与约束分派）和**项目组模板**（仅用于配置编辑时复制新项目组）。

---

## 1. 任务模板的核心作用

| 作用 | 解决的问题 | 生效阶段 |
|---|---|---|
| **参数化复用任务目标** | 避免每次重复写发版检查、回归验证、故障排查等固定任务说明 | 创建任务时（`tasks/create`） |
| **预置驱动方与运行上限** | 固化该类任务默认的 `driver`、`max_turns`、`max_cards`、`hint_dispatch` | 创建任务时（可被单次显式参数覆盖） |
| **限定记忆范围** | `memory.blocks` 限定可见块，`memory.refs` 指定关注条目 | 建任务时固化模板范围上限，后续设置只能在范围内调整 |
| **约束任务内可执行成员** | 通过 `members` 白名单限制任务只能派给指定岗位，防止误派或越权 | **整个任务运行期**（所有派发/改派/建议入口强制校验） |
| **沉淀既有任务的分工参考** | 通过 `save-template` 将成功跑通的任务导出为 TOML 与 `reference_flow` 分工示例 | 导出后供人工编辑模板参考 |

---

## 2. 存放位置与加载规则

一个项目组的模板由以下两处合并加载（同一项目组内 `id` 不可重复）：

1. **内嵌模板**：写在 `teams/<项目组>.toml` 的 `[[templates]]` 数组中。
2. **独立模板文件**：放在 `<配置目录>/teams/<项目组>.templates.d/<模板名>.toml`（按文件名顺序读取，适合较长模板或 `save-template` 导出）。

修改或新增模板后，执行 `banzi config check && banzi reload`（或 Web 点击重载）使其对后续新建任务生效。已创建的任务保留创建时写入的设置。

---

## 3. 运作方式全流程

### 3.1 创建任务：覆盖优先级与参数渲染

执行 `banzi tasks create --team <项目组> --template <模板 ID> [--arg 键=值 ...]`（或 Web 选模板新建）时：

1. **提示词（`prompt`）**：
   - 未传显式 `prompt`：系统用 `--arg` 渲染模板 `prompt` 中的 `{参数名}` 占位符；**任一占位符缺失参数会直接报错拒绝创建**。
   - 传入非空显式 `prompt`：**直接覆盖**模板 `prompt`，不执行占位符检查与渲染。
2. **设置覆盖优先级**（均为 **创建时显式参数 > 模板设置 > 默认值**）：
   - `driver`：显式 `--driver` > `template.driver` > `"me"`。
   - `max_turns` / `max_cards` / `hint_dispatch`：显式参数 > 模板配置 > 全局 `[limits]`。
   - `memory.blocks` 只能在模板允许范围内收窄，缺省时继承，空数组禁用。模板和任务引用在实际投递时统一解析。
3. **固化入库**：解析结果连同 `template` 名称一起写入 SQLite `tasks` 表。

**[Memory 正式设计](../memory/design.md#storage)的模板规则**。建任务时保留模板规定的记忆范围，投递按当前项目组、接收位置、模板限制和本次任务限制取交集。`memory.blocks = []` 显式禁用，省略则继承。即使改写任务说明也不能扩大模板允许的范围。

例如模板允许 `team:demo`、`jira_main`，本次任务只选 `jira_main`。执行成员若只获准查 `team:demo`，两者交集为空，`@memory:jira_main/PROJ-1234` 只能提示不可用。带空格的完整引用与模板参数并存时，遵循[模板中的引用语法](../memory/design.md#reference)。

### 3.2 运行期约束：`members` 白名单强制生效

只要模板设置了非空的 `members` 数组，banzi 在任务**整个生命周期**的每一处选人节点都会校验目标成员是否属于该范围（不在范围内报错 `"成员不在任务模板范围内"`）：

- 任务树返回的 `eligible_members` 只保留白名单内的普通成员。记忆管理员不参与普通派卡。
- 用户手工/批量 `tasks/assign`、带队人 `assign_card` 与启动前复检；
- 看板改派 `tasks/control_card`；
- 开启 `hint_dispatch` 时成员提交的 `target_hint` 自动匹配。

若模板省略 `members` 或设为 `[]`，则允许项目组内全部普通成员参与。模板的 `members` 与 `reference_flow.member` 都填写项目内稳定的成员 ID。[项目角色设计](../architecture/config-and-skills.md#roles)中，更换引擎或显示名不改变模板引用。模板的 `prompt` 提供任务说明，角色的 `system_prompt` 保留在项目配置内。

### 3.3 `reference_flow` 的边界

`[[reference_flow]]`（内嵌写法 `[[templates.reference_flow]]`）只保存 `{ member, brief }` 分工示例，供配置编辑器展示与维护人员参考：

- **不会**自动创建任务卡或自动派发；
- **不会**强制限制执行顺序；
- **不会**注入 `superagent` 或执行成员的会话上下文。

### 3.4 从跑通的任务反向导出（`save-template`）

当某次任务探索出理想的分工方式后，可直接将其固化为独立模板文件：

```sh
banzi tasks save-template t_1 --id release-check
```

系统从 `tasks` 与 `assignments` 表提取该任务的 `title`、`prompt`、`driver`、`max_turns`、`max_cards`、`hint_dispatch`、`memory` 配置，将实际分派过的成员去重填入 `members`，并按分派顺序将 `member` 与 `brief`（若含 `done_criteria` 则一并附上）写入 `[[reference_flow]]`，输出到 `teams/<项目组>.templates.d/release-check.toml`。

- 若同名文件已存在会拒绝覆盖。
- 导出仅保留分工参考，**不复制**委派来源链（`request_id`）、执行顺序依赖或历史产物路径。

---

## 4. 完整实战示例

### 4.1 编写参数化任务模板

确认 `demo` 组已配置 `developer`、`reviewer` 和 `builder` 三名普通成员，再创建 `~/.config/banzi/teams/demo.templates.d/release-check.toml`。

```toml
id = "release-check"
title = "发版前检查"
driver = "collab"
members = ["developer", "reviewer", "builder"]
max_cards = 15
max_turns = 40
hint_dispatch = true
prompt = "核对版本 {version} 相对 {base_tag} 的变更，完成构建校验与风险审查。"

[memory]
blocks = ["team:demo", "tasks:demo", "global"]

[[reference_flow]]
member = "developer"
brief = "整理变更清单与构建补丁并交付"

[[reference_flow]]
member = "builder"
brief = "执行发版构建并上报日志"

[[reference_flow]]
member = "reviewer"
brief = "复核改动与构建结果，列出上线风险"
```

### 4.2 校验、重载并触发任务

```sh
# 1. 校验并重载配置
banzi config check && banzi reload

# 2. 按模板渲染参数发起任务
banzi tasks create --team demo --template release-check \
  --arg version=v1.4.0 \
  --arg base_tag=v1.3.2

# 3. 覆盖默认驱动方与任务说明发起变体任务（仍沿用模板 members 与 limits 约束）
banzi tasks create --team demo --template release-check \
  --driver me "仅复核热修复分支的构建风险"
```

---

## 5. 项目组模板（`team-templates/*.toml`）

配置编辑器（`banzi config` 或 Web `#/config`）支持将项目组配置保存为可复用蓝图 `team-templates/<蓝图名>.toml`：

- **作用**：在「新建项目组」时选择某份项目组模板作为初始副本，生成独立的 `teams/<新项目组>.toml`。
- **与任务模板的合并**：若从现有项目组生成项目组模板，系统会将其 `teams/<组>.templates.d/*.toml` 中的独立任务模板一并合入蓝图的 `[[templates]]`，并在复制记忆挂载时自动将原 `team:<旧组>` / `tasks:<旧组>` 映射为新组名。
- **隔离性**：`daemon` 加载活跃项目组时**只读取 `teams/*.toml`**，不会把 `team-templates/*.toml` 作为项目组运行；生成后修改蓝图不影响已创建的项目组。

按[项目角色设计](../ops/configuration.md#role-settings)，新组独立保存带队人、普通成员及可选的[记忆管理员](../memory/design.md#curator)配置。复制后重新核对本组目录、命令工具、记忆范围、MCP 服务及技能引用。每个新组独立创建自己的草稿箱和会话，不复制原组草稿、私有证据、对话或运行实例。挂载相同的 `global` 或自定义 Block 时，共用该块的正式知识。复制后核对模板正文中的显式引用，旧组的私有引用不能作为访问原组数据的授权。
