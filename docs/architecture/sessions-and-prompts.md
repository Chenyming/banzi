# 进程托管、会话生命周期与提示词注入

本文说明 banzi 如何管理 Agent 进程生命周期、处理任务成员的休眠与唤醒、通过三层结构注入约束，以及执行跨引擎的授权策略。

---

## 1. 进程模型与实例隔离

- **按任务分配实例**：项目组定义岗位，每个任务按需启动独立的成员实例，各任务的运行目录、缓存、端口段、命令队列与工作树相互物理隔离。不同任务的同名成员可并发运行；同一任务内同一成员共享一个长期会话，串行处理卡片。
- **每实例独占进程与环境**：
  - 私有运行目录：`teams/<组>/homes/<成员>/<任务 ID 或 direct>/`，映射为引擎配置根（如 `CODEX_HOME`、`CLAUDE_CONFIG_DIR`、Pi `agentDir`），彻底隔离原生历史、配置与原生记忆。
  - 私有构建缓存：`teams/<组>/cache/<成员>/<任务 ID 或 direct>/`，通过 `cache_env` 中的 `{cache}` 占位符注入构建环境变量。
  - 隔离端口段：实例启动时分配 100 个连续端口（`20000 + slot * 100`），通过 `BANZI_PORT_BASE` 环境变量传入，同时注入 `BANZI_TEAM`、`BANZI_MEMBER`、`BANZI_INSTANCE`。
- **进程回收与孤儿清理**：实例进程组托管于 `host`，Linux 上使用 `PR_SET_PDEATHSIG` 辅助清理直接子进程，跨平台均记录 PID 与启动时间戳并在重启时核对清理残留进程。

---

## 2. 会话角色与生命周期

banzi 区分四种会话位置（`SessionRole` + 成员角色）：

| 会话类型 | `cwd` | 上下文寿命 | 核心限制（系统强制） |
|---|---|---|---|
| **任务带队人（`Superagent`）** | `tasks/<任务>/` | 随任务常驻 | `deny_actions`: 禁读/禁改/禁执行/禁委派；仅授予编排与只读查询工具；禁外挂 MCP；禁提议技能 |
| **任务成员（`Member`）** | `tasks/<任务>/worktrees/<成员>/` | 同一任务内复用同一会话 | 受限于成员 `allow_delegate`、`add_dirs`、`tools` 与技能同步清单 |
| **任务外直接对话（`Direct`）** | `direct-worktrees/session-<随机>/repo/` | 可手动关闭（`sessions/close`）与空闲重开（`sessions/reopen`） | `deny_actions`: 禁委派；无任务编排与上报工具 |
| **记忆管理员（`MemoryCurator`）** | `tasks/<任务>/records/curation/` | 终态整理或来源复核按次创建 | `deny_actions`: 禁读/禁改/禁执行/禁委派；仅授予 5 个记忆只读/提议工具，隔离源码与外部目录 |

### 2.1 任务成员的休眠与唤醒（`R-TASK-25`）

任务成员的会话寿命与进程寿命解耦。只要总任务尚未进入终态，用户随时可向已启动过的普通成员发送消息：

1. **进程休眠回收**：当实例没有活动分派、无运行中轮次、无未决待处理项及待投递消息，且空闲超过 `[limits].idle_timeout_minutes`（默认 30 分钟）时，宿主释放其子进程以节约资源。会话状态变为 `dormant`，但保留 banzi 会话 ID、引擎原生线程标识、历史快照、模型/思考强度覆盖、工作树与未提交改动。
2. **发送唤醒与上下文恢复**：用户发送新消息时，编排器在调度锁内复核身份、权限、工作树互斥与签名兼容性。若引擎支持 `resume` 且签名一致，自动重启进程并恢复原原生上下文后投递。
3. **恢复失败确认**：若引擎不支持 `resume`、签名不兼容或恢复报错，消息**不会投递**，服务端返回 `-32004`（`data.fresh_required = true`）。用户可选择取消（保留草稿），或显式确认以 `allow_fresh = true` 在原 banzi 会话和原工作树中开启新引擎上下文继续（在事件流中保留完整历史）。
4. **无活动分派的用户对话**：若唤醒或发消息时该成员没有活动分派，该轮次归属总任务与会话本身（事件信封省略 `assignment`）。成员可按现有权限在原工作树修改代码，费用计入总任务，**不自动创建任务卡、不生成报告、不触发「未上报」提醒，且服务端拒绝 `report_task` 与 `request_delegate` 调用**。

### 2.2 动态设置（模型、权限模式与思考强度）

- 全局 `[agents.<名>]` 提供新会话默认值。
- 当适配器声明 `set_model` / `set_mode` / `set_thinking` 能力且会话处于空闲态时，用户可通过 Web 或 CLI 修改当前会话设置（`sessions/set_*`）。
- 切换模型时，适配器须同步校验并更新思考强度（失效则回退新模型默认强度或 `null`），通过 `settings_changed` 事件保持界面、快照与运行时状态完全一致。已确认的会话覆盖会在进程休眠重启后自动沿用。

---

## 3. System Prompt 分层注入与约束边界

banzi 不依赖仓库自带的 `AGENTS.md` / `CLAUDE.md` 传递协作规范，而是将静态约束全量收口至各引擎的最高优先级系统通道（`SessionSpec.system_prompt`），保证跨引擎行为一致且不被长对话上下文压缩丢失：

| 层级 | 注入通道 | 内容组成 | 生命周期与特点 |
|---|---|---|---|
| **L1 系统约束** | `SessionSpec.system_prompt` | ① 冲突裁决优先级与平台协作硬协议（含成员上报、`outbox` 交付、禁 `git commit`、原生读取单条约定）<br>② 角色定义（`agent.prompt_file` Markdown）<br>③ 项目组规则（`meta/rules.md` + `superagent.extra_rules`）<br>④ 附加目录访问说明（`add_dirs`）与适配器薄层提示 | 会话期内静态；启动时脱敏落盘至 `records/sessions/<会话>.system-prompt.md` 以便核查 |
| **L2 动态上下文** | 首条 User Prompt（`prompts.rs`） | 任务全览、当前分派 `brief`、`done_criteria`、任务目录、`previous_result`（续接无法恢复时的摘要）、预加载技能正文、限长记忆参考资料与引用 | 按次分派生成；上下文压缩后成员可调用 `team_info` 重读生效分派信息 |
| **L3 代码级硬边界** | 运行时拦截与服务端校验 | `deny_actions` 禁用原语、按位置生成的 `tools` 白名单、记忆隔离、规则文件编辑强制拒绝 | 与 Prompt 解耦，代码级兜底不可绕过 |

顶部固定声明**冲突裁决优先级**：
> `banzi 平台硬协议 > 当前任务与分派指令 > 角色定义与项目组规则 > 仓库自带规则文件（如有）> 长期记忆与交接材料`

---

## 4. 授权策略与问题路由

### 4.1 全权限执行与策略拦截

- Codex、agy 与 Pi 的普通执行成员默认采用 `full-access` 模式以保证执行效率，外部目录的只读约束由项目组约定与引擎沙箱能力配合实现；`superagent` 与 `memory_curator` 则始终保持严格岗位限制。
- 当引擎通道上报权限请求时，适配器将各引擎原生工具名和完整输入（命令原文、源/目标路径）归一为统一 `ToolAction`（`read` / `search` / `edit` / `execute` / `network_read` / `other`）。
- `Orchestrator::authorize`（`policy.rs`）判定顺序：
  1. **系统级强拦截**：`superagent` 或 `memory_curator` 的读/写/执行请求直接拒绝；识别到编辑任何 `AGENTS.md` / `CLAUDE.md`（含路径穿越或重命名目标）直接拒绝。
  2. **直接对话（`Direct`）**：直接生成 `AttentionItem` 交由用户审批。
  3. **成员策略（`[policies.worktree|read|direct]` + 成员覆盖）**：
     - 默认 `worktree` 策略自动放行：`read`、`search`、工作目录内 `edit`、`registered_commands`（`repo.commands` 登记命令及保守只读 shell 子集）以及成员 `auto_approve` / `auto_approve_commands` 显式放行的项。
     - 未被自动放行或命中 `ask`（如 `git push`、`network_write`、`delete_outside_workdir`、越界编辑）的请求推送给用户审批。`superagent` 永远不能批准任何权限请求。

### 4.2 提问与待处理项先到者生效

- 引擎发出的提问（`EngineEvent::Question`）与 `superagent` 的 `ask_me` 均作为 `AttentionItem` 推给所有客户端。
- 多端并发处理同一 `attention_id` 时，`router::attention` 保证先到者生效，后到者收到状态冲突提示；会话结束、任务终止或被替换时自动清理挂起项并记录失效原因（`resolution.reason`）。
