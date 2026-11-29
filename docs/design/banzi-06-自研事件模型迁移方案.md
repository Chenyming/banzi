# banzi:自研事件模型代码迁移方案

> 版本:v0.5.0(2026-11-30)。依据规范:[会话事件模型](banzi-05-会话事件模型.md)、[banzi 协议接口文档](../api/README.md)、[banzi 适配器协议](../adapter-protocol.md)
> 本文基于对当前仓库源码（`src/` 与 `tests/`）的逐文件排查编写，用于指导将代码从 `agent-client-protocol-schema = 1.12.0` 过渡态彻底迁移至完全自研协议与事件模型。

## 1. 源码排查总览

全仓扫描确认，当前耦合 ACP schema（`agent_client_protocol_schema`、`SessionUpdate`、`ContentBlock`、`StopReason`、`sessionUpdate` 字符串）的代码精确分布在 **16 个源码文件**和 **6 个测试文件**中：

| 层级 | 受影响源码文件 | 当前耦合点 |
|---|---|---|
| 核心事件 | `src/event.rs` | `pub use agent_client_protocol_schema::v1 as acp`；`SessionEvent.update`、`Prompt.content`、`EngineEvent::Update`、`StopReason` |
| 客户端协议 | `src/api/mod.rs`、`src/api/types.rs` | `PROTOCOL_VERSION = 6`；`PromptParams.content: Vec<acp::ContentBlock>` |
| 引擎适配器 | `src/engine/codex/translate.rs`、`src/engine/agy/translate.rs`、`src/engine/claude.rs`、`src/engine/external.rs`、`src/engine/fake.rs`、`src/engine/fake/script.rs` | 全部构造或反序列化 `SessionUpdate`、`StopReason`、`acp::ContentBlock` |
| 编排与 superagent | `src/orchestrator/flow.rs`、`src/orchestrator/mod.rs` | 仅两处构造/接收 `acp::ContentBlock`；编排原生事件（`assignment_brief`、`member_report`、`capability_request_updated`、`attention_ref`）尚未接入会话流 |
| 路由与快照 | `src/router/mod.rs`、`src/router/snapshot.rs` | 依赖 `SessionUpdate` 字段名（`sessionUpdate`、`toolCallId`）做活动摘要、文本合并与 SQLite `json_extract` 查询 |
| 编辑器桥接 | `src/acp_bridge.rs` | `session_event()` 直接透传 `event["update"]` 并塞入 `_meta` |
| CLI 工具 | `src/cli/fake_agent.rs`、`src/cli/adapter_check.rs` | 外置适配器参考程序与一致性检查使用 `sessionUpdate` / `SessionUpdate` |
| 集成测试 | `tests/codex_live.rs`、`tests/external_adapter.rs`、`tests/fake_script.rs`、`tests/fixtures/fake/session.json`、`tests/session_flow.rs`、`tests/task_flow.rs` | 断言旧 `update.sessionUpdate` 格式或旧 `fake` 脚本格式 |

**注：`src/records/` 与 `src/daemon.rs` 排查结论**——`records/` 仅按适配器原生格式落盘 NDJSON，`daemon.rs` 仅按枚举透传 `EngineEvent::Update`，均不解析 ACP 字段，几乎零改动。

**迁移目标**：`agent-client-protocol-schema` 彻底退出 `src/event.rs`、`src/api/`、`src/engine/`、`src/orchestrator/`、`src/router/`，仅在 `src/acp_bridge.rs` 中用于单向投影。

---

## 2. 核心类型与协议版本变更

### 2.1 `src/event.rs`
- 移除 `pub use agent_client_protocol_schema::v1 as acp;` 及 `SessionUpdate` / `StopReason` 重导出。
- 新增完全自研的强类型定义（严格对齐 `banzi-05-会话事件模型.md`）：
  - `PromptBlock`：`Text { text: String }`、`Attachment(Attachment)`（取代 `acp::ContentBlock`）。
  - `StopReason`：`EndTurn`、`Cancelled`、`MaxTurns`、`Timeout`、`Error`（`#[serde(rename_all = "snake_case")]`）。
  - `EventPayload`（`#[serde(tag = "type", rename_all = "snake_case")]`）：
    - 对话与轮次：`UserMessage`、`AssistantDelta`、`ThoughtDelta`、`TurnStarted`、`TurnCompleted`
    - 工具与产出：`ToolCallStarted`、`ToolCallUpdated`（含 `ToolKind`、`ToolStatus`、`FileDiff`）
    - 计划与状态：`PlanUpdated`、`SettingsChanged`、`UsageUpdated`（含 `UsageStats`）
    - 待处理项引用：`AttentionRef`
    - 编排原生卡片：`AssignmentBrief`、`MemberReport`、`CapabilityRequestUpdated`
- 更新信封 `SessionEvent`：
  - 新增 `#[serde(default, skip_serializing_if = "Option::is_none")] pub turn_id: Option<String>`；
  - 将 `pub update: SessionUpdate` 改为 `pub event: EventPayload`。
- 更新 `EngineEvent::Update(SessionUpdate)` → `EngineEvent::Event(EventPayload)`。

### 2.2 `src/api/mod.rs` 与 `src/api/types.rs`
- `src/api/mod.rs`：`PROTOCOL_VERSION` 从 `6` 升级至 **`7`**（线上 `sessions/event` 从 `update` 变为 `event`，按不兼容旧版原则递增主版本号）。
- `src/api/types.rs:183`：`PromptParams.content` 改为 `Vec<crate::event::PromptBlock>`。

---

## 3. 各引擎适配器修改方案

### 3.1 Codex 适配器（`src/engine/codex/translate.rs`、`src/engine/codex.rs`）
- **`src/engine/codex/translate.rs`**：
  - 删除 `serde_json::from_value::<SessionUpdate>` 包装，直接构造强类型 `EventPayload`：
    - `item/agentMessage/delta` → `EventPayload::AssistantDelta { text }`
    - `item/reasoning/summaryTextDelta` / `item/reasoning/textDelta` → `EventPayload::ThoughtDelta { text }`
    - `item/started`（工具类）→ `EventPayload::ToolCallStarted { call_id, name, title, kind, input }`
    - `item/completed`（`agentMessage` 且未流式发过）→ `EventPayload::AssistantDelta { text }`
    - `item/completed`（工具类）→ `EventPayload::ToolCallUpdated { call_id, status, title, output_delta, diff, result_summary, .. }`（其中 `fileChange` 的 `changes` 映射为 `Vec<FileDiff>`，完整保留 `path` 与 `move_path`）
    - `turn/plan/updated` → `EventPayload::PlanUpdated { entries }`
    - `thread/tokenUsage/updated` → `EventPayload::UsageUpdated { turn, total }`（直接填充 `input_tokens` / `output_tokens` / `cache_read_tokens` / `reasoning_tokens`，`cost_usd: None`，不再丢弃无 `modelContextWindow` 的用量）
    - `turn/completed` → `EngineEvent::TurnEnded { stop_reason, cost_usd: None, error }`（使用自研 `StopReason`）
  - 保留 `action()` 权限归一函数不变（`ToolAction` 本身已是 banzi 自研类型）。
  - 更新 `translate.rs` 内的 fixtures 契约测试断言（`tests/fixtures/codex/0.156.0/controls.ndjson` 原录制文件无需修改）。
- **`src/engine/codex.rs:351`（`Session::prompt`）**：
  - 将 `serde_json::to_value(block)` 模式匹配改为直接 `match` 强类型 `PromptBlock::Text` / `PromptBlock::Attachment`。

### 3.2 agy 适配器（`src/engine/agy/translate.rs`、`src/engine/agy.rs`）
- **`src/engine/agy/translate.rs`**：
  - 直接构造强类型 `EventPayload`：
    - `agent_response` 的 `text_delta` → `EventPayload::AssistantDelta { text }`
    - `tool` 且 `tool_name == "update_steps"` → `EventPayload::PlanUpdated { entries }`
    - 其他 `tool`：首次出现发 `EventPayload::ToolCallStarted`，终态发 `EventPayload::ToolCallUpdated`（`state == "ERROR"` 或含 `tool_info.error` 映射为 `ToolStatus::Failed`；`call_mcp_tool` 映射为 `ToolKind::Mcp` 且 `title` 为 `<ServerName>/<ToolName>`）
    - `result`：若 `usage` 非零则补发 `EventPayload::UsageUpdated { total, .. }`；随后发 `EngineEvent::TurnEnded`（`finished_reason == "print_timeout"` 映射为 `StopReason::Timeout` + 错误说明，`interrupted` / `canceled` 映射为 `StopReason::Cancelled`）。
  - 更新 `translate.rs` 的 4 组 `tests/fixtures/agy/1.5.20/*.ndjson` 契约测试断言（原录制文件无需修改）。
- **`src/engine/agy.rs:365`（`Session::prompt`）**：
  - 直接 `match` `PromptBlock::Text`，非文本块返回 `Error::InvalidParams`。

### 3.3 Claude Code 适配器（`src/engine/claude.rs`）
- 目前为骨架占位，同步更新第 45 行注释及后续 `translate()` 目标签名为 `EventPayload`，无需改动现有命令行参数与权限应答逻辑。

### 3.4 外置适配器与参考程序（`src/engine/external.rs`、`src/cli/fake_agent.rs`、`src/cli/adapter_check.rs`）
- **`src/engine/external.rs`**：
  - `ADAPTER_PROTOCOL_VERSION` 从 `1` 提升至 **`2`**。
  - 第 720 行 `session/update` 处理：从解析 `params["update"]` 为 `SessionUpdate` 改为解析 `params["event"]` 为 `EventPayload`。
  - 第 897 行 `session/prompt` 响应：改为反序列化自研 `StopReason`。
- **`src/cli/fake_agent.rs:174`**：`session/update` 通知改为发送 `{"event": {"type": "assistant_delta", "text": ...}}`，握手版本号同步为 `2`。
- **`src/cli/adapter_check.rs:65,103`**：匹配 `EngineEvent::Event(EventPayload::AssistantDelta { .. })` 与自研 `StopReason::Cancelled`。

### 3.5 Fake 适配器与测试脚本（`src/engine/fake.rs`、`src/engine/fake/script.rs`）
- **`src/engine/fake/script.rs`**：`Step::Update { event: EventPayload }`（同时可在反序列化层用 `#[serde(alias = "update")]` 减少过渡期摩擦，或一步到位直接更新 `tests/fixtures/fake/session.json`）。
- **`src/engine/fake.rs`**：
  - 第 164 行 `prompt` 提取改为直接匹配 `PromptBlock::Text`；
  - 第 253、276 行直接构造 `EventPayload::AssistantDelta`、`EventPayload::ThoughtDelta`。

---

## 4. Superagent 与编排层修改方案

**架构确认**：banzi 中 **没有单独的“superagent 适配器”**——superagent 是项目组的一个位置（R-TEAM-9），底层复用任意支持 `banzi_tools` 的普通引擎适配器（Codex / agy / Claude / external / fake），由 `host` 和 `orchestrator` 按位置注入编排工具和 `deny_actions`。

排查 `src/orchestrator/` 与 `src/host/` 后，需要做两类修改：

### 4.1 必改：解除 ACP 类型依赖
- `src/orchestrator/flow.rs:28`：`prompt()` 辅助函数改为构造 `PromptBlock::Text { text }`。
- `src/orchestrator/mod.rs:499`：会话插话/发送消息入口参数从 `Vec<acp::ContentBlock>` 改为 `Vec<PromptBlock>`。

### 4.2 增强：接入 banzi 自研原生事件（一等公民）
脱离 ACP `SessionUpdate` 后，在 `orchestrator` 中直接通过 `router.publish(...)` 发出 `banzi-05` 定义的 4 类原生事件，彻底消除客户端对文本或 `_meta` 的猜测：
1. **分派启动（`flow.rs` 分派首轮前）**：向成员会话写入 `EventPayload::AssignmentBrief { assignment_id, brief, criteria, result_format, workdir, plan_path, continue_of }`。
2. **成员上报（`flow.rs` 处理 `report` 工具时）**：向成员会话写入 `EventPayload::MemberReport { assignment_id, status, summary, result, artifacts }`。
3. **能力请求流转（`orchestrator/capabilities.rs` / `flow.rs`）**：在受理、分派、终态时，向请求方会话（及协作/superagent 会话）写入 `EventPayload::CapabilityRequestUpdated { request_id, capability, status, executor_member, executor_assignment, summary, log_path }`。
4. **待处理项引用（`orchestrator/sessions.rs` 生成或解决待处理项时）**：向来源会话写入 `EventPayload::AttentionRef { attention_id, kind, summary, status, resolution }`。

---

## 5. 路由与 SQLite 快照存储修改方案

### 5.1 `src/router/mod.rs`
- `publish()`（第 224 行）：签名改为 `event: EventPayload`，新增可选 `turn_id: Option<&str>`。
- `activity` 摘要提取（第 251–257 行）：**移除 `serde_json::to_value` 反射**，直接强类型匹配：
  - `EventPayload::AssistantDelta { .. }` → `Some("输出中")`
  - `EventPayload::ThoughtDelta { .. }` → `Some("思考中")`
  - `EventPayload::ToolCallStarted { title, .. }` → `Some(title.clone())`
  - `EventPayload::CapabilityRequestUpdated { capability, .. }` → `Some(format!("等待能力 {capability}"))`
- `deliver_next()`（第 360–369 行）：将整条 `prompt.content` 合并为单条 `EventPayload::UserMessage { text, attachments }` 发布，不再按块循环发多条 `UserMessageChunk`。

### 5.2 `src/router/snapshot.rs`（重点改动）
- **`merge()`（第 14–43 行）**：去掉 JSON 序列化/反序列化，直接按强类型合并相邻的同 `source` / 同 `assignment` / 同 `turn_id` 的 `AssistantDelta` 或 `ThoughtDelta` 文本。
- **`persist()`（第 60–125 行）**：
  - 将 SQLite 索引提取路径从旧格式切换到自研格式：
    - `json_extract(event,'$.update.toolCallId')` → `json_extract(event,'$.event.call_id')`
    - `json_extract(event,'$.update.sessionUpdate')` → `json_extract(event,'$.event.type')`
  - 工具合并：`ToolCallUpdated` 按 `call_id` 找到对应的 `ToolCallStarted`（或前一次合并快照），合并 `status`、`output_delta`（追加）、`diff`、`result_summary`、`log_path`、`exit_code`。
  - 覆盖型状态事件：`PlanUpdated`、`UsageUpdated`、`SettingsChanged` 按 `type` 覆盖同会话上一条快照。
  - 卡片更新事件：`AttentionRef` 按 `attention_id` 覆盖更新；`CapabilityRequestUpdated` 按 `request_id` 覆盖更新。
- **本地 SQLite 历史数据策略**：由于 banzi 协议不承诺跨大版本兼容，升至 `PROTOCOL_VERSION = 7` 时，在 `src/store/migrations.rs` 中新增一次迁移清空旧格式的 `snapshot_entries` 与 `session_events`（原始引擎 `.ndjson.zst` 和业务 `events` 表不受影响）。

---

## 6. `acp_bridge` 单向投影层改造（`src/acp_bridge.rs`）

- 将 `src/acp_bridge.rs:277–294` 的直接透传逻辑替换为独立纯函数 `project_event_to_acp_v1(event: &SessionEvent) -> Vec<Value>`，完整实现 `banzi-05-会话事件模型.md` 第 5 节映射表：
  - `UserMessage` → `user_message_chunk`（`_meta.source`、`_meta.assignment`）
  - `AssistantDelta` → `agent_message_chunk`
  - `ThoughtDelta` → `agent_thought_chunk`
  - `ToolCallStarted` → `tool_call`；`ToolCallUpdated` → `tool_call_update`
  - `PlanUpdated` → `plan`；`UsageUpdated` → `usage`；`SettingsChanged(mode)` → `current_mode_update`
  - `AssignmentBrief` / `MemberReport` / `CapabilityRequestUpdated` → 格式化为简明 Markdown 文本块（`agent_message_chunk`）
  - `AttentionRef`：已由 `N_ATTENTION_ADDED` 通道映射为 `session/request_permission` / 提问文本，投影层不重复发射。
- 在 `session/prompt` 接收端（`acp_bridge.rs`）增加 `acp_content_to_prompt_blocks()`，把编辑器传来的 ACP `ContentBlock` 转为 banzi `PromptBlock`。
- 为 `project_event_to_acp_v1` 补齐单元测试，隔离 ACP v1 细节；未来支持 ACP v2 时只在本文件新增 `project_event_to_acp_v2`。

---

## 7. 推荐实施顺序与验收门禁

为避免一次性改动面过大导致编译长期中断，建议按以下 **5 个独立步骤**顺序落地（每步完成后均需通过门禁）：

1. **Step 1：定义核心类型与版本升级**
   - 改 `src/event.rs`、`src/api/mod.rs`、`src/api/types.rs`、`src/store/migrations.rs`。
2. **Step 2：迁移全部引擎适配器与契约测试**
   - 同步改 `src/engine/{codex,agy,claude,external,fake}`、`src/cli/{fake_agent,adapter_check}.rs` 和 `tests/fixtures/fake/session.json`。
   - 验证：`cargo test --lib engine::` 全部通过（Codex 与 agy 录制 fixtures 契约测试全绿）。
3. **Step 3：迁移路由、快照与编排层**
   - 改 `src/router/{mod,snapshot}.rs`、`src/orchestrator/{flow,mod,sessions}.rs`。
   - 补齐 4 类原生事件（`assignment_brief`、`member_report`、`capability_request_updated`、`attention_ref`）的发布与快照合并单测。
4. **Step 4：落地 `acp_bridge` 单向投影层**
   - 改 `src/acp_bridge.rs`，把 `agent-client-protocol-schema` 依赖严格收敛到该模块（在 `script/check-layers.py` 中新增规则：禁止除 `acp_bridge` 外的任何模块导入 `agent_client_protocol_schema`）。
5. **Step 5：更新集成测试与全量验收**
   - 同步更新 `tests/{codex_live,external_adapter,fake_script,session_flow,task_flow}.rs`。
   - 最终门禁：
     ```sh
     cargo test && cargo clippy --all-targets -- -D warnings && python3 script/check-layers.py
     ```
