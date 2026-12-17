# banzi:会话事件模型

> 版本:v0.5.1(2026-12-16)。关联文档:[需求设计](banzi-02-需求设计.md)、[方案设计与实现](banzi-03-方案设计与实现.md)、[开发计划](banzi-04-开发计划.md)
> 本文定义 banzi 完全自研的会话事件模型，供 banzi 协议、引擎适配器（内置与外置）、SQLite 会话快照共用，不依赖任何外部协议（含 ACP）schema。

## 1. 定位与边界

- **单一真相源**：banzi 协议的会话流（`sessions/event`、`sessions/history`）、引擎适配器输出（`engine` 与 `docs/adapter-protocol.md`）、SQLite 会话快照（`snapshot_entries`）全部使用本模型，零 `agent-client-protocol-schema` 依赖。
- **单向边缘投影**：编辑器侧的 ACP v1（以及未来可能增加的 ACP v2）仅在 `acp_bridge`（`banzi acp`）中作为纯函数单向投影，不反向约束内核、存储或 App。
- **与原始消息流分离**：引擎与适配器之间的原生消息（如 Codex app-server JSON-RPC、`agy` headless stream-json）继续原样写入 `records/sessions/<会话>.ndjson.zst`，用于排错和按需统计，不与本模型混用。

## 2. 事件信封（Envelope）

每条会话流事件均包装在统一的信封结构中：

```json
{
  "session": "s_42",
  "seq": 1187,
  "ts": "2026-11-29T10:02:03.123Z",
  "turn_id": "t_19",
  "source": "superagent",
  "assignment": "a_7",
  "event": {
    "type": "tool_call_started",
    "call_id": "tc_88",
    "name": "assign",
    "title": "分派 server-dev",
    "kind": "banzi_tool",
    "input": { "member": "server-dev" }
  }
}
```

| 字段 | 类型 | 必填 | 说明 |
|---|---|---|---|
| `session` | string | 是 | 会话 ID |
| `seq` | uint64 | 是 | 会话内单调递增序号，从 1 开始，用于游标订阅续传和历史分页 |
| `ts` | string | 是 | 事件生成时间（RFC 3339 UTC，含毫秒） |
| `turn_id` | string | 否 | 所属轮次 ID；跨轮次或会话级事件可省略 |
| `source` | enum | 是 | 事件来源：`me` \| `superagent` \| `system` \| `agent` |
| `assignment` | string | 否 | 关联的分派 ID；非任务直接对话省略 |
| `event` | object | 是 | 带 `type` 判别标签的事件载荷（见第 3 节） |

**任务内用户对话（R-TASK-25，客户端 v28）。** 有活动分派时，用户插话沿用该分派的 `assignment`。没有活动分派时，消息、工具、审批和用量事件保留任务与会话归属，省略 `assignment`。以接收消息时确定的归属贯穿整个轮次，包括迟到事件和历史回放。不得根据会话最近的卡片补全，也不生成分派说明或成员报告。恢复原生上下文或经用户确认切换上下文后，原 banzi 会话的 `session` 不变，`seq` 继续递增。

## 3. 事件类型全集

按语义分为 5 组，使用 `type` 字段作为判别标签（tagged union）。

### 3.1 对话与轮次

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `user_message` | daemon | `text`: string、`attachments?`: Attachment[] | 用户、superagent 或系统投递的输入消息；由信封 `source` 区分来源 |
| `assistant_delta` | 适配器 | `text`: string | agent 流式输出文本增量 |
| `thought_delta` | 适配器 | `text`: string | agent 流式思考/推理摘要增量；引擎不提供时不发 |
| `turn_started` | 适配器 / daemon | `model?`: string、`mode?`: string、`thinking?`: string | 轮次开始时的生效配置快照 |
| `turn_completed` | 适配器 / daemon | `reason`: `completed` \| `interrupted` \| `max_turns` \| `timeout` \| `error`、`error?`: string | 轮次终态；正常结束或被取消/超限/异常中止 |

`Attachment` 结构：`{ "kind": "file" | "image" | "text", "name": string, "path"?: string, "mime_type"?: string }`。

### 3.2 工具调用与产出

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `tool_call_started` | 适配器 / daemon | `call_id`: string、`name`: string、`title`: string、`kind`: ToolKind、`input?`: any | 工具调用开始；`title` 供总览和会话列表展示“当前活动” |
| `tool_call_updated` | 适配器 / daemon | `call_id`: string、`status`: ToolStatus、`title?`: string、`output_delta?`: string、`diff?`: FileDiff[]、`result_summary?`: string、`log_path?`: string、`exit_code?`: int | 工具执行过程中的增量输出、文件改动或终态结果 |

- `ToolKind`：`read` \| `search` \| `edit` \| `command` \| `network_read` \| `banzi_tool` \| `mcp` \| `other`（与 R-ENG-6 的权限动作归一词汇一致）。
- `ToolStatus`：`running` \| `completed` \| `failed` \| `declined` \| `cancelled`。
- `FileDiff`：`{ "path": string, "old_path"?: string, "patch"?: string }`（支持重命名/移动，兼容源路径与目的路径校验）。

### 3.3 计划、设置与用量

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `plan_updated` | 适配器 / daemon | `entries`: PlanEntry[] | 全量覆盖当前计划列表；`PlanEntry` 含 `id`、`title`、`status`（`pending` \| `in_progress` \| `completed` \| `blocked`） |
| `settings_changed` | 适配器 / daemon | `model?`: string、`mode?`: string、`thinking?`: string | 会话中途切换模型、权限模式或思考深度后的实际生效值 |
| `usage_updated` | 适配器 | `turn?`: UsageStats、`total?`: UsageStats | Token 与费用上报；未报告美元费用时省略 `cost_usd`，不根据余额推算 |

`UsageStats`：`{ "input_tokens": uint64, "output_tokens": uint64, "cache_read_tokens"?: uint64, "reasoning_tokens"?: uint64, "cost_usd"?: number }`。

### 3.4 待处理项引用（一等事件）

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `attention_ref` | daemon | `attention_id`: string、`kind`: AttentionKind、`summary`: string、`status`: `pending` \| `resolved`、`resolution?`: `{ "by": string, "at": string, "choice": string }` | 在会话流中定位待处理项及其处理结果；详细载荷由 `attention/list` 提供 |

- `AttentionKind`：`permission` \| `question` \| `merge_proposal` \| `delegation_dispatch` \| `access_request` \| `memory_proposal`（已移除 `plan_approval` 与 `plan_modified`）。

### 3.5 任务看板与投递事件

下表对应客户端协议 v28。按请求 ID 更新委派状态，按分派 ID 关联执行说明和报告。会话中的状态通知与送回来源会话的结果消息分别记录。当前接口见[API 文档](../api/README.md)。

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `assignment_brief` | daemon | `assignment_id`: string、`brief`: string、`criteria?`: string、`workdir`: string、`continue_of?`: string | 成员会话开头注入的分派说明卡片（已移除 `plan_path`） |
| `member_report` | daemon | `assignment_id`: string、`request_id?`: string、`generation`: uint64、`status`: `progress` \| `blocked` \| `done` \| `failed`、`summary`: string、`result?`: any、`artifacts?`: string[] | 成员调用统一 `report_task` 工具并通过强校验（`request_id` 归属、`generation` 围栏与本次分派的交付路径）后生成的结构化结果卡片 |
| `delegate_envelope_updated` | daemon | `request_id`: string、`from_member`: string、`from_assignment`: string、`kind`: `assist` 或 `handoff`、`summary?`: string、`status`: `open` \| `awaiting_dispatch` \| `dispatched` \| `completed` \| `failed` \| `cancelled` \| `interrupted`、`executor_member?`: string、`executor_assignment?`: string、`refs?`: string[]、`artifacts?`: string[]、`log_path?`: string | 成员调用统一 `request_delegate` 生成委派信封。事件的 `kind` 取请求中的 `mode`。状态变化显示来源、执行成员与结果摘要 |
| `delivery_state_changed` | daemon | `delivery_id`: string、`session_id`: string、`assignment_id?`: string、`generation`: uint64、`turn_id?`: string、`state`: `pending` \| `queued` \| `in_flight` \| `acknowledged` \| `uncertain` \| `fenced`、`reason?`: string | 与账本同事务提交。进入 `in_flight` 起必须携带目标 `turn_id`；人工核查结论写入 `reason`。客户端按投递 ID 关联事件。Web 展示接收者和送达状态，隐藏内部编号和代次，保留人工核查入口 |

## 4. 适配器产出边界

引擎适配器（Codex、agy、Claude Code、fake 及实现 `docs/adapter-protocol.md` 的外置适配器）只负责产出与引擎直接相关的事件，不感知编排卡片：

| 类别 | 适配器产出 | daemon（`orchestrator` / `router`）补充 |
|---|---|---|
| 流式输出与轮次 | `assistant_delta`、`thought_delta`、`turn_started`、`turn_completed` | `user_message`、分配 `seq` 与 `ts`、填充 `source` / `assignment` |
| 工具与设置 | `tool_call_started`、`tool_call_updated`、`plan_updated`、`settings_changed`、`usage_updated` | 编排工具进度更新（`tool_call_updated`） |
| 交互控制 | 通过独立控制通道提交原始权限请求 / 提问（带一次性回答通道） | 判定策略，必要时生成待处理项并写入 `attention_ref` |
| 编排语义 | 不产出 | `assignment_brief`、`member_report`、`delegate_envelope_updated`、`delivery_state_changed` |

- **缺失能力不伪造**：引擎不提供思考块、计划或费用时，适配器直接不发对应事件，不构造空字段占位。
- **纯函数翻译与契约测试**：各适配器的“原生引擎帧 → banzi 事件”翻译逻辑须写成纯函数，以脱敏后的真实录制作为契约测试 fixtures。

## 5. `acp_bridge` 单向投影规则

`acp_bridge`（`banzi acp`）是整个仓库中唯一依赖 ACP schema 的模块，负责将本模型单向投影为标准 ACP v1（未来扩展 ACP v2 时在此并行新增投影函数，不改动内核）：

| banzi 事件 | ACP v1 投影 | 说明 |
|---|---|---|
| `user_message` | `user_message_chunk` | 信封 `source` 写入 `_meta.banzi_source` |
| `assistant_delta` | `agent_message_chunk` | 直接映射文本 |
| `thought_delta` | `agent_thought_chunk` | 直接映射思考摘要 |
| `tool_call_started` | `tool_call` | 映射 `call_id`、`title`、`kind`、`input` |
| `tool_call_updated` | `tool_call_update` | 映射状态、输出增量、diff 和结果摘要 |
| `plan_updated` | `plan` | 映射计划条目与状态 |
| `usage_updated` | `usage` | 映射 token 与可选费用 |
| `settings_changed` | `current_mode_update`（仅 `mode` 变化时） | 其余字段按编辑器能力忽略 |
| `attention_ref`（`permission`） | `session/request_permission` | 仅当 `status = pending` 时触发请求 |
| `attention_ref`（`question`） | elicitation（不支持时降级为文本消息） | — |
| `assignment_brief` / `member_report` / `delegate_envelope_updated` / `delivery_state_changed` | 降级为带结构化摘要的文本消息块或 `tool_call_update` | 编辑器声明 `unstable_subagents` 时额外发 `subagent_update` |

实现中，`UsageStats` 可携带引擎报告的 `context_used` 和 `context_window`。缺少窗口时，ACP 编辑器接收可读的 token 统计及结构化元数据。合并后的工具更新可含 `origin: { name, kind, input? }`，供历史回放重建工具卡。已有的 `task_waiting`、`assignment_ended`、`breaker_opened` 待处理项也可在会话流中引用。

## 6. 存储与版本演进

- **快照持久化**：SQLite `snapshot_entries` 按 `(session, seq)` 直接存储完整信封 JSON，历史分页和断线续传直接按 `seq` 切片返回，零二次拼装。
- **版本策略**：随 banzi 协议主版本号同步升级，不维护跨大版本兼容层；同一主版本内仅允许追加可选字段，客户端与桥接层须忽略未知字段及未知事件类型。
