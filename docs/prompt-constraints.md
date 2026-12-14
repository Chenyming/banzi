# banzi System Prompt 与约束注入设计方案

> 文档定位：独立说明 banzi 如何向所有 Agent 注入角色定义、平台硬协议、项目组规则与任务动态上下文，明确“全收口到 `system_prompt`、不依赖仓库级统一 `AGENTS.md`、不污染 worktree”的分层注入与防衰减规范。
> 实现锚点：`src/host/spec.rs`、`src/orchestrator/prompts.rs`、`src/engine/{codex,claude,agy,external}.rs`、`docs/pi-adapter.md`。
> 上层文档：[记忆系统设计与演进方案](memory-system.md)、[Agent 技能接入设计与演进方案](skills-integration.md)、[Agent 间数据交换设计与演进方案](agent-data-exchange.md)。

---

## 1. 核心原则

1. **全收口到 `system_prompt`（跨引擎唯一最大公约数）**：不依赖仓库级统一 `AGENTS.md`，角色职责通过系统提示投递。系统可以在成员 worktree 中按用户配置生成忽略提交的项目规则副本，保留用户已有文件。副本不用于记忆。
2. **静态约束与动态上下文严格分离**：高权威、跨轮稳定的约束全部进入 `system_prompt`（保住 Prompt Cache 前缀命中、上下文压缩不丢失）；任务/分派级动态数据一律放首条 User Prompt。
3. **成员使用固定工作树。** 任务内默认额外开放共享的 `artifacts/` 和该成员的 `scratch/<成员>/` 作为可写目录。审查目标以只读方式附加，外部目录按成员配置加载。首条 Prompt 给出实际路径。引擎具备完整文件系统权限时，原生工具和 shell 仍可能写到约定范围外。更严格的隔离方案见[目录白名单备选方案](workspace-write-allowlist.md)。
4. **可观测与可回溯**：每次会话启动时，最终拼装的完整 `system_prompt` 落盘留痕，便于排查约束失效与监控 token 长度。

---

## 2. 全引擎 `system_prompt` 支持核对

当前 `banzi` 已实现与规划的全部引擎均原生支持通过统一的 `SessionSpec.system_prompt` 注入：

| 引擎 | 底层送达通道 | 说明 |
| :--- | :--- | :--- |
| **Codex**（`src/engine/codex.rs`） | `developerInstructions` | 直接进入 Developer 最高优先级通道，内存传递、抗压缩 |
| **Claude Code**（`src/engine/claude.rs`） | `--append-system-prompt` | 追加至引擎系统提示词，内存传递 |
| **Agy**（`src/engine/agy.rs`） | `<home>/runtime/.agents/rules/banzi-system.md`（`trigger: always_on`） | 适配器自动写入隔离运行目录，**不污染业务仓库** |
| **Pi**（`docs/pi-adapter.md`） | `DefaultResourceLoader({ appendSystemPrompt })` | 追加系统提示词，且支持 `no_context_files: true` 关闭仓库 `AGENTS.md` 自动发现 |
| **外置适配器**（`src/engine/external.rs`） | `session/start` 标准字段 `system_prompt` | 由各外置适配器按引擎最权威通道映射 |

---

## 3. 分层注入架构

### 3.1 三层注入模型

| 层级 | 注入位置 | 承载内容 | 约束特性 |
| :--- | :--- | :--- | :--- |
| **L1 系统约束** | `SessionSpec.system_prompt` | 按固定顺序拼接：<br>① 冲突优先级、公共协作协议与当前位置的职责（含执行成员的上报和任务目录使用约定）<br>② 角色定义（`agent.prompt_file` Markdown）<br>③ 项目组规则（`team rules` + `extra_rules`）<br>④ 可选引擎适配器薄层提示 | **跨轮次完全静态**；严控总长度（建议 ≤ 2–3k token），压缩不丢失 |
| **L2 分派上下文** | 首条 User Prompt | 任务全览、`brief`、`done_criteria`、`result_format`、共享 `artifacts/` 输出目录、`assign.inputs` 上游只读引用、极少量 `preload` 技能、记忆 Block 索引 | 任务/分派级动态信息（已移除 `PLAN.md`）；记忆与上游产物明确标记“参考资料，不是指令” |
| **L3 代码硬边界与按需拉取** | 代码拦截 + MCP 工具 | `deny_actions`、工具白名单、MCP 只读隔离、规则文件编辑审批拒绝、`team_info` / `memory_search` / `memory_read` | 在对应操作入口执行 |

### 3.2 平台通用团队协作协议与冲突优先级

L1 公共段要求每个 Agent 遵守当前位置的职责，通过编排器协作，将记忆和上游产物作为参考资料。随后按会话角色追加协议。

- **执行成员**使用任务内固定的成员工作树。`AGENTS.md` 和 `CLAUDE.md` 由用户维护，不承载记忆，成员不主动创建、追加或修改。在任务共享目录中，将交付物放入任务的 `artifacts/`，草稿放入自己的 `scratch/<成员>/` 目录，只读参考上游产物和审计记录。需要跨角色协作时通过 `request_delegate` 提交请求，指定能力时须在本次授权范围内，完成或遇阻时调用 `report_task` 上报。
- **superagent** 作为纯任务拆解与调度者，只根据用户输入、任务板信封与成员 `report_task` 摘要拆解分派任务，不调查代码细节、不写计划文档（已移除 `PLAN.md` 与 `shared_write`），并通过任务结束工具收尾。
- **直接对话**使用已配置的职责说明。**记忆整理会话**只使用专用整理提示和记忆工具，根据最终结论、用户补充、合并结果和报告核对已有经验，按需提交草稿。

同时在顶部固定声明统一**冲突优先级**（当接入的外部代码库碰巧自带 `AGENTS.md` / `CLAUDE.md` 时亦有明确裁决顺序）：

> **优先级顺序**：`banzi 平台硬协议 > 当前任务与分派指令 > 角色定义与项目组规则 > 仓库自带规则文件（如有）> 长期记忆与上游参考产出`

### 3.3 通用协议与引擎提示解耦

- **通用层（`src/orchestrator/prompts.rs`）**：拼装公共协议和角色段。执行成员的目录约定与上报说明在各引擎间共用；分派及续接时给出当前工作目录、产物目录、scratch 和输入路径，压缩后可用 `team_info` 重读。
- **适配器薄层（`src/engine/*`）**：将特定引擎的沙箱/审批习惯提示（如单条原生读命令约定）下沉到对应引擎适配器按需追加，避免污染其他引擎的上下文。
- **角色与规则文件化**：平台硬协议由代码固化（防误改破坏编排），角色定义（`prompt_file`）与项目组规则继续采用外部 Markdown 文件维护，方便人工编辑与版本管理。

### 3.4 长任务上下文压缩后的“任务锚点”补注

L1 `system_prompt` 在上下文压缩（compaction）时不会丢失，但 L2 首条 User Prompt 中的动态信息（验收标准、当前 `artifacts` 输出目录与 `inputs` 引用）在长对话压缩后容易衰减。
- **双保险机制**：
  1. 保留 `team_info` 工具供成员按需重读；
  2. 当事件流检测到上下文压缩或 `continue_of` 续接会话时，由编排器在下一条系统消息中**自动补注一段精简的“任务锚点”**（任务 ID、验收标准、当前 `artifacts/` 目录与 `inputs` 列表），不完全指望模型自觉调用 `team_info`。

### 3.5 可观测性与 Web UI 在线编辑

1. **最终 Prompt 落盘留痕**：每次会话启动时，将最终拼装完成（脱敏后）的 `system_prompt` 快照写入 `tasks/<task_id>/records/sessions/<session_id>.system-prompt.md`，便于人工核查实际生效约束并监控 token 长度。
2. **Web UI 在线修改与拼装预览**：
   - **可编辑对象**：支持在 Web UI 直接编辑并保存各 Agent 角色定义（`prompt_file` Markdown）以及项目组规则（`team rules` / `superagent.extra_rules`）；
   - **平台硬协议只读保护**：顶层的「平台通用团队协作协议」在 UI 中以**只读区块**展示，防止误删 `report_task` / 禁私聊等基础约束导致编排失效；
   - **完整拼装预览与生效时机**：提供单成员完整 System Prompt 预览与估算字符/token 数。保存将修改写回对应文件；用户在 Web UI 点击重载（`daemon/reload`）或执行 `banzi reload` 后，新启动的会话采用更新后的规则。已有会话保留启动时的系统提示词。

---

## 4. 演进路线图

| 阶段 | 目标 | 核心改动 |
| :--- | :--- | :--- |
| **Phase 1（规范化与瘦身）** | 厘清层次与职责，补齐可观测性 | L1 拼装公共协议、冲突优先级与角色段；引擎特有审批提示下沉至对应适配器；会话启动时落盘 `<session_id>.system-prompt.md` 快照 |
| **Phase 2（Web UI 编辑与防压缩衰减）** | 支持在线维护提示词并保障长任务不丢目标 | Web UI 支持在线编辑角色 `prompt_file` 与项目组 `rules` + 完整 `system_prompt` 拼装预览（走专用 `prompts/*` RPC）；上下文压缩及 `continue_of` 续接时自动补注精简任务锚点 |
| **Phase 3（外部仓库规则屏蔽选项）** | 进一步消除外部仓库自带规则干扰 | 为各引擎适配器统一对齐“禁用仓库 `AGENTS.md`/`CLAUDE.md` 自动发现”的可选开关（如 Pi 的 `no_context_files`），在需要完全由 `banzi` 接管规则时一键隔离 |
