# banzi 实战手册（Playbook）

本目录提供面向日常配置与任务编排的可操作指南，帮助使用者与 AI 助手按推荐实践快速搭建项目组并运行任务。

| Playbook | 适用场景 |
|---|---|
| **[任务模板与项目组模板](templates.md)** | 复用重复任务流程、参数化提示词、限定可执行成员范围、从跑通的任务沉淀模板、复制项目组蓝图 |
| **[定义与挂载 Memory Block](memory-blocks.md)** | 选择自定义块来源、编写 `MEMORY.md`、验证挂载，演练文字引用、手动 Dreaming 与批量核实 |

---

## 1. 从项目配置角色

> 角色与技能的配置范围见[项目角色](../architecture/config-and-skills.md#roles)。手写示例见[配置手册](../ops/configuration.md#最小示例)。

1. 在全局 `[engines.<名>]` 登记引擎，按需登记 MCP 服务和 Git 技能源。先在[技能库](../ops/configuration.md#skills-library)导入所需技能。
2. 在「项目 → 角色管理」配置本组带队人，并为每名成员新建或复制独立角色。普通成员填写 `id`、`description` 和 `engine`，直接选择模型、权限模式和参数。按需增加[记忆管理员](../ops/configuration.md#memory-target)。
3. 为普通成员选择 `mcp`、`add_dirs`、`tools`、技能和记忆范围。自定义 `system_prompt` 后，核对完整系统提示词、首次任务消息、实际工具和目录权限。
4. 在线点「保存角色」，独立编辑器保存后对运行中的服务执行 `banzi config check && banzi reload`。检查本组配置是否生效。新会话采用最新配置。
5. 日后在 Git 仓库提交了技能修改，到技能库点击「更新来源」。角色配置和技能包的变更共用[待重载提示](../ops/configuration.md#role-reload)。在任务成员菜单选择「重载角色」只替换这个任务中的实例，其他任务继续使用各自的版本。

**确认前先核对现场。** 重载将立即中断执行，开启空上下文的新会话。保留任务、看板、工作文件及旧会话档案。旧消息和审批不转入新会话，旧分派不会自动继续。没有配置变更时也可主动重载。

具体能力见[适配器索引](../adapter/README.md)，包括 [Pi 模型目录](../adapter/pi.md#23-自动获取模型与-openai-兼容服务配置)及 [agy 权限模式](../adapter/agy.md#会话权限模式)。

---

## 2. 命令工具 `[[tools]]` 执行路径与工作树交接

1. **执行位置。** `[[tools]].workdir` 默认为实际执行成员的 `homes/<成员>/`，也可以选 `shared` 或获准写入的 `root:<名>`。切换命令工作目录不会改变会话工作目录。[项目工具与钩子](../architecture/tools-and-hooks.md)使用 `program` 和 `args`，优先查找 `main/tools/`，检查后的日志在 `.banzi/tools/<请求 ID>.log`。
2. **调用资格。** 只有绑定当前运行中分派的普通成员才能请求命令。无卡对话、直接对话、带队人和记忆管理员均不可调用。启动前重新核对身份、工具和目录。
3. **交接文件。** 从普通成员目录把文件写到 `../../shared/report.md`。上报 `artifacts` 和委派 `refs` 都填写 `shared/report.md`。对方读取同一份文件。历史报告也打开当前内容。

---

## 3. 创建、执行和结束任务

本地可用 `python3 script/orchestration-acceptance.py` 在 `tmp/board-*/` 下生成隔离验收项目。脚本先运行清单应用的测试，再检查 fake 配置。`seed/` 是独立数据仓库，`source/` 是外部源码。开发与测试成员可在 `root:source` 运行 `check`，审查成员只读源码。生成配置本身不启动任务。

```sh
# 1. 修改并校验配置后热加载
banzi config check && banzi reload

# 2. 新建任务（或基于模板新建）并派发
banzi tasks create --team demo --driver collab "实现并验证功能"
banzi tasks assign t_1 developer --brief "实现需求并交接补丁"

# 3. 巡检待处理项与看板状态
banzi status --watch
banzi attention list

# 4. 结束任务后检查一个成果文件，确认后使用预览返回的 preview 值
banzi tasks finish t_1 --expected-cycle 1 --summary "功能已完成并通过验证"
banzi tasks worktree-changes t_1 --path shared/report.md --json
banzi tasks commit-worktree t_1 --expected-cycle 1 --path shared/report.md --message "Save verification report" --preview "$PREVIEW"

# 5. 如需发布，单独预览并确认公共资料中的目标文件
banzi tasks publish t_1 shared/report.md reports/report.md --expected-cycle 1 --json
banzi tasks publish t_1 shared/report.md reports/report.md --expected-cycle 1 --preview "$PUBLISH_PREVIEW"

# 6. 如需继续，在原工作区开始下一次工作
banzi tasks reopen t_1 --expected-cycle 1
banzi tasks add-requirement t_1 "补测移动端" --expected-cycle 2
banzi tasks assign t_1 developer --brief "补充移动端结果" --expected-cycle 2
```

## 4. 独立任务工作区的协作示例

`PREVIEW` 和 `PUBLISH_PREVIEW` 分别取用户核对过的提交预览和发布预览。以下按[独立任务工作区](../architecture/workspace-and-records.md)说明交接与复核。

1. **登记源码。** 将代码项目作为[外部目录](../ops/configuration.md#外部目录-roots目录名)登记。给开发成员读写权限，给审查成员只读权限。若两个任务使用同一源码路径，需要协调写入，两个任务的分支无法隔离外部文件。
2. **核对任务与资料。** 开发成员 `dev` 与审查成员 `reviewer` 共用 `tasks/t_1/` 工作树，分别在 `homes/dev/`、`homes/reviewer/` 启动。banzi 读取任务根的 `AGENTS.md` 并注入规则和入口信息，成员无需向上查找。banzi 自动提供可写的任务共享目录和只读的公共资料目录 `main/public/`，不附加整个 Git 主工作树或其父目录。
3. **交接文件。** 从 `dev` 的会话 `cwd` 看，`./` 存放个人草稿，`../../../../main/public/docs/product.md` 是公共规格书，`../../shared/report.md` 是写给审查成员的报告。上报和后续分派统一用任务根相对路径 `shared/report.md`。审查成员从自己的目录访问 `../../shared/report.md`，将复核结果写入 `../../shared/review.md`。带队人通过专用只读工具核对材料。若需冻结版本，由用户单独提交或备份。
4. **用户决定提交。** 任务成员上报和用户结束任务都不会自动提交任务分支。用户可以在检查 `shared/`、`homes/`、`AGENTS.md` 与 `.banzi/` 后决定是否提交。若要发布正式成果，目标在 `main/public/` 下，例如 `main/public/reports/report.md`。外部代码库中的改动需要在该库中另行处理。

### 构建与校验的交接

按[命令工具示例](../ops/configuration.md#命令工具示例)，开发成员按需显式调用准备和检查工具。`workdir = "root:source"` 只让命令子进程在外部代码目录执行，`dev` 的会话 `cwd` 仍为 `tasks/t_1/homes/dev/`。若工具使用默认的 `workdir = "home"`，命令从该成员的私有目录启动。

只读审查成员可查阅源码和说明。如需重新构建，通过看板交由获准写入源码且已启用工具的成员执行。不同任务共用同一份外部源码时，先协调准备和构建步骤。需要校验时显式调用 `check`。

例如任务重开后，与 `dev` 讨论上次的结果并不会获得 `check_source` 的调用资格。需给 `dev` 派卡，在当前工作序号和会话中，由绑定该 `running` 分派的轮次调用。这个限制针对项目命令工具，引擎原生工具另受对应策略约束。

重开不会清零计数。若卡片数已满，用户可通过 `tasks/settings` 调高 `max_cards`。若是 `check_source` 的调用次数已满，则要调整项目组对应 `[[tools]]` 的 `max_calls_per_task` 并[显式重载](../ops/configuration.md#检查与重载)。
