# banzi 实战手册（Playbook）

本目录提供面向日常配置与任务编排的可操作指南，帮助使用者与 AI 助手按推荐实践快速搭建项目组并运行任务。

| Playbook | 适用场景 |
|---|---|
| **[任务模板与项目组模板](templates.md)** | 复用重复任务流程、参数化提示词、限定可执行成员范围、从跑通的任务沉淀模板、复制项目组蓝图 |
| **[定义与挂载 Memory Block](memory-blocks.md)** | 选型（本地只读目录 / Git 分支源）、命名规则、`MEMORY.md` 编写、多层挂载裁剪与 Dreaming 来源复核 |

---

## 1. Agent 定义与成员岗位的分工套路

### 1.1 能力模板放 `[agents.<名>]`，岗位职责只写 `[[members]]`

- **全局 `[agents.<名>]`** 只负责描述“用什么引擎、默认模型、权限模式、思考深度与引擎参数”。`description` 在全局是可选项，**推荐省略**。
- **项目组 `[[members]]`** 不能直接配置 `model`、`thinking` 或 `mode`（受 `deny_unknown_fields` 约束），而是通过 `agent = "<名>"` 引用全局定义；同时在成员条目中填写具体 `description`、外部目录 `add_dirs`、命令工具 `tools` 和技能清单。
- **原因**：`member.description` 会覆盖 `agent.description`；如果只写在全局而成员留空，`superagent` 的系统提示词列表会显示 `"见 list_members"`，无法一目了然地选人。拆开后，同一个模型能力定义可被多个不同岗位复用。
- **运行时临时换模型**：若引擎支持 `set_model`（如 Codex、agy、Pi），可在单个会话空闲时通过 Web 下拉框或 `banzi sessions set-model <会话> <模型>` 临时切换，不影响配置文件和其他任务会话。

### 1.2 引擎选型速查

- **Pi（`adapter = "pi"`）自动获取模型**：无需手写模型列表。
  - 使用本地凭据：读取 `options.auth_home`（默认 `~/.pi/agent`）下的 `auth.json` 与 `models.json`。
  - 对接 OpenAI 兼容服务（如 oMLX / vLLM）：配置 `options = { openai_compatible_base_url = "http://127.0.0.1:8001/v1" }`（需鉴权时配环境变量名 `openai_compatible_api_key_env`），省略 `model` 即自动选用服务返回的首个模型。详情见 [Pi 适配器](../adapter/pi.md#23-自动获取模型与-openai-兼容服务配置)。
- **Antigravity CLI（`adapter = "agy-headless"`）权限模式**：
  - `mode` 仅支持 4 个值：`full-access`（默认，无限制规则时传 `--dangerously-skip-permissions`）、`accept-edits`、`auto`、`plan`。
  - `agy` 声明 `set_mode = false`，只能在启动配置时确定模式，不能在会话中切换。详情见 [agy 适配器](../adapter/agy.md)。

---

## 2. 命令工具 `[[tools]]` 执行路径与工作树交接

1. **执行位置。** `[[tools]].workdir` 默认为实际执行成员的 `homes/<成员>/`，也可以选 `shared` 或获准写入的 `root:<名>`。切换命令工作目录不会改变会话工作目录。登记命令从 `[repo.commands]` 查找，检查后的日志在 `.banzi/tools/<请求 ID>.log`。
2. **调用资格。** 只有绑定当前运行中分派的普通成员才能请求命令。无卡对话、直接对话、带队人和记忆管理员均不可调用。启动前重新核对身份、工具和目录。
3. **交接文件。** 从普通成员目录把文件写到 `../../shared/report.md`。上报 `artifacts` 和委派 `refs` 都填写 `shared/report.md`。对方读取同一份文件。历史报告也打开当前内容。

---

## 3. 任务执行与收尾标准节奏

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

按[命令工具迁移示例](../ops/configuration.md#命令工具迁移示例)，开发成员按需显式调用准备和检查工具。`workdir = "root:source"` 只让命令子进程在外部代码目录执行，`dev` 的会话 `cwd` 仍为 `tasks/t_1/homes/dev/`。若工具使用默认的 `workdir = "home"`，命令从该成员的私有目录启动。

只读审查成员可查阅源码和说明。如需重新构建，通过看板交由获准写入源码且已启用工具的成员执行。不同任务共用同一份外部源码时，不在每次任务启动时通过 `repo.setup_hook` 重复初始化，也不依赖任务结束或成果发布自动执行 `check`。

例如任务重开后，与 `dev` 讨论上次的结果并不会获得 `check_source` 的调用资格。需给 `dev` 派卡，在当前工作序号和会话中，由绑定该 `running` 分派的轮次调用。这个限制针对项目命令工具，引擎原生工具另受对应策略约束。

重开不会清零计数。若卡片数已满，用户可通过 `tasks/settings` 调高 `max_cards`。若是 `check_source` 的调用次数已满，则要调整项目组对应 `[[tools]]` 的 `max_calls_per_task` 并[显式重载](../ops/configuration.md#检查与重载)。
