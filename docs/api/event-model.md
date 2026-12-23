# banzi 会话事件模型

本文定义 banzi 自研的统一会话事件模型，供 `banzi` 客户端协议、引擎适配器（内置与外置）、SQLite 会话快照共用。

---

## 1. 定位与边界

- **单一真相源**：客户端协议的会话流（`sessions/event`、`sessions/history`）、引擎适配器输出（`src/event.rs` 与 `docs/adapter/protocol.md`）、SQLite 会话快照（`snapshot_entries`）全部共用本模型。
- **单向边缘投影**：编辑器侧的 ACP v1 仅在 `src/acp_bridge.rs`（`banzi acp`）中作为纯函数单向投影，不反向约束内核、存储或客户端。
- **与原始消息流分离**：引擎与适配器之间的原生消息（如 Codex app-server JSON-RPC、`agy` headless stream-json）原样压缩写入 `records/sessions/<会话>.ndjson.zst`，用于排错与按需统计，不与本模型混用。

---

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
| `assignment` | string | 否 | 关联的分派 ID；任务外直接对话与无活动分派的用户对话轮次省略 |
| `event` | object | 是 | 带 `type` 判别标签的事件载荷（见第 3 节） |

**任务内无活动分派轮次归属**：有活动分派时，用户插话沿用该分派的 `assignment`；无活动分派时，消息、工具、审批和用量事件保留任务与会话归属，省略 `assignment`，且以接收消息时确定的归属贯穿整轮（含迟到事件与历史回放），不从最近卡片补齐。上下文恢复或确认切换新上下文后，原 `session` 不变，`seq` 继续递增。

### 任务对话档案与线上信封的对应关系（目标设计）

[独立任务工作区](../architecture/workspace-and-records.md) 中，banzi 将任务会话的统一事件经检查和脱敏后，按写入顺序追加到 `.banzi/conversations/<member>.ndjson`。普通成员各一份，带队人使用 `superagent.ndjson`。关联任务的记忆整理会话使用整理成员自己的文件。任务外的直接对话不归入任务档案。

每行保存一个事件。档案顶层的 `session_id` 取自线上信封的 `session`，其余字段沿用上表，保留 `event.type` 和脱敏后的载荷。线上协议 v36、适配器输出与 SQLite 快照的字段名不变。下例展示同一成员的两个 banzi 会话如何共用一份文件。

```jsonl
{"session_id":"s_2","seq":38,"ts":"2026-12-24T02:30:00.000Z","source":"agent","assignment":"a_7","turn_id":"t_19","event":{"type":"turn_completed","reason":"completed"}}
{"session_id":"s_4","seq":1,"ts":"2026-12-24T03:00:00.000Z","source":"me","event":{"type":"user_message","text":"继续检查报告中的引用。"}}
```

- 读取时按 `(session_id, seq)` 识别事件。切换模型、分派或原生上下文不自行分配新的 banzi 会话 ID。出现新 ID 时仍向同一个文件追加，不能按 `seq` 对整份文件重新排序。
- 逐条事件以 SQLite `session_events` 为准。`snapshot_entries` 和 `sessions/history` 已经合并文本与工具更新，不能据此反推增量。引擎原生帧用于诊断，任务业务事件另写入 `.banzi/events.ndjson`。
- 文件由系统维护，写入档案不触发 Git 提交。客户端在线读取会话仍遵循 [v36 订阅与断线续传](README.md#订阅与断线续传)，不能将档案行号当成订阅游标。

<a id="archive-redaction"></a>

### 流式事件的档案脱敏（目标设计）

**实时订阅与写入任务分支的时机分开。** 在线事件仍实时送达。任务档案使用 SQLite 中逐条持久化的事件，按轮次缓冲、检查，再逐行追加。不得把未检查的片段先写进工作树、临时文件或 Git 对象库再覆盖。这套规则仅约束任务档案，不能据此推断在线会话、SQLite 或诊断记录已脱敏。

1. **划定边界。** 收到 `turn_completed`（包括中断、超时和失败）后，按 `session_id`、`turn_id` 取出该轮事件。无轮次的完整独立事件可单独检查。流式片段缺失轮次归属时，不能当作独立完整文本放行。
2. **按逻辑内容检查。** 按 `seq` 分别拼接本轮 `assistant_delta.text`、`thought_delta.text`，工具的 `tool_call_updated.output_delta` 再按 `call_id` 分组拼接。交错到达的其他事件不能截断同一输出流。工具输出须确认已结束。对完整文本扫描，并递归检查消息、附件信息、工具输入、差异、结果摘要、报错等结构化载荷。敏感字段直接遮盖，不依赖匹配值的格式。
3. **回填并按序追加。** 对命中敏感内容的输出流，将该流各片段的文本字段全部替换为 `[已脱敏]`，保留每条事件的类型、序号及关联标识。其他受影响字段按相同原则处理。只写已检查的连续事件，不能让后续事件越过待检查的记录。完整行持久化后再推进对应会话的档案游标，不能使用任务业务事件游标代替。
4. **不完整时停止放行原文。** 缺结束事件、内容超出缓冲上限或检查失败时，能确定范围的整段遮盖并提示内容省略。同一流的后续片段持续遮盖到可靠的结束边界。对于已结束的流，迟到片段只追加遮盖后的记录并告警，不将其作为独立文本放行，不改写已有档案。无法确定范围时暂停该文件的追加，标记档案待核对。
5. **中断后核对。** 进程中断后，用户核对文件末尾、`(session_id, seq)` 与 SQLite 的对应关系，确认后才从完整的逻辑内容重新脱敏、补齐缺行。遇到残行或不一致不得静默覆盖、跳过或重复追加。

验收时可将一个可识别的测试串拆到两个回复增量中，再把同样的串拆到同一工具的两个输出增量中，中间插入其他工具输出。两次都应在**首次写入前**遮盖相关片段，无关工具输出与各事件序号不变。取消轮次、进程中断和提交预览期间也要核对工作树内从未出现待检查的明文片段。

---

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
| `tool_call_updated` | 适配器 / daemon | `call_id`: string、`status`: ToolStatus、`title?`: string、`output_delta?`: string、`diff?`: FileDiff[]、`result_summary?`: string、`log_path?`: string、`exit_code?`: int、`origin?`: `{ name, kind, input? }` | 工具执行过程中的增量输出、文件改动或终态结果；合并历史快照中的 `origin` 供重建启动信息 |

- `ToolKind`：`read` \| `search` \| `edit` \| `command` \| `network_read` \| `banzi_tool` \| `mcp` \| `other`
- `ToolStatus`：`running` \| `completed` \| `failed` \| `declined` \| `cancelled`
- `FileDiff`：`{ "path": string, "old_path"?: string, "patch"?: string }`

### 3.3 计划、设置与用量

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `plan_updated` | 适配器 / daemon | `entries`: PlanEntry[] | 全量覆盖当前计划列表；`PlanEntry` 含 `id`、`title`、`status`（`pending` \| `in_progress` \| `completed` \| `blocked`） |
| `settings_changed` | 适配器 / daemon | `model?`: string、`mode?`: string、`thinking?`: string | 会话中途切换模型、权限模式或思考深度后的实际生效值 |
| `usage_updated` | 适配器 | `turn?`: UsageStats、`total?`: UsageStats | Token 与费用上报；未报告美元费用或窗口上限时省略对应字段，不作推算 |

`UsageStats`：`{ "input_tokens": uint64, "output_tokens": uint64, "cache_read_tokens"?: uint64, "reasoning_tokens"?: uint64, "cost_usd"?: number, "context_used"?: uint64, "context_window"?: uint64 }`。

### 3.4 待处理项引用

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `attention_ref` | daemon | `attention_id`: string、`kind`: AttentionKind、`summary`: string、`status`: `pending` \| `resolved`、`resolution?`: `{ "by": string, "at": string, "choice": string }` | 在会话流中定位待处理项及其处理结果；详细载荷由 `attention/list` 提供 |

- `AttentionKind`：`permission` \| `question` \| `merge_proposal` \| `delegation_dispatch` \| `access_request` \| `memory_proposal` \| `task_waiting` \| `assignment_ended` \| `breaker_opened`

### 3.5 任务看板与投递事件

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `assignment_brief` | daemon | `assignment_id`: string、`brief`: string、`criteria?`: string、`workdir`: string、`continue_of?`: string | 成员会话开头注入的分派说明卡片 |
| `member_report` | daemon | `assignment_id`: string、`request_id?`: string、`generation`: uint64、`status`: `progress` \| `blocked` \| `done` \| `failed`、`summary`: string、`result?`: any、`artifacts?`: string[] | 成员调用 `report_task` 并通过归属/代次/交付路径校验后生成的结构化结果卡片 |
| `delegate_envelope_updated` | daemon | `request_id`: string、`from_member`: string、`from_assignment`: string、`kind`: `assist` \| `handoff`、`summary?`: string、`status`: `open` \| `awaiting_dispatch` \| `dispatched` \| `completed` \| `failed` \| `cancelled` \| `interrupted`、`executor_member?`: string、`executor_assignment?`: string、`refs?`: string[]、`artifacts?`: string[]、`log_path?`: string | 成员调用 `request_delegate` 生成与更新的委派信封 |
| `delivery_state_changed` | daemon | `delivery_id`: string、`session_id`: string、`assignment_id?`: string、`generation`: uint64、`turn_id?`: string、`state`: `pending` \| `queued` \| `in_flight` \| `acknowledged` \| `uncertain` \| `fenced`、`reason?`: string | 投递账本状态机变化；进入 `in_flight` 起携带目标 `turn_id` |

---

## 4. 适配器产出边界

引擎适配器只产出与引擎直接相关的事件，不感知编排卡片：

| 类别 | 适配器产出 | daemon（`orchestrator` / `router`）补充 |
|---|---|---|
| 流式输出与轮次 | `assistant_delta`、`thought_delta`、`turn_started`、`turn_completed` | `user_message`、分配 `seq` 与 `ts`、填充 `source` / `assignment` |
| 工具与设置 | `tool_call_started`、`tool_call_updated`、`plan_updated`、`settings_changed`、`usage_updated` | 编排工具进度更新（`tool_call_updated`） |
| 交互控制 | 通过独立控制通道提交原始权限请求 / 提问（带一次性回答通道） | 判定策略，必要时生成待处理项并写入 `attention_ref` |
| 编排语义 | 不产出 | `assignment_brief`、`member_report`、`delegate_envelope_updated`、`delivery_state_changed` |

缺失能力不伪造（引擎不提供思考块、计划或费用时，适配器直接不发对应事件）；各适配器的“原生帧 → banzi 事件”翻译须写成纯函数并辅以契约测试。

---

## 5. `acp_bridge` 单向投影规则

`src/acp_bridge.rs`（`banzi acp`）将本模型单向投影为标准 ACP v1：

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
| `attention_ref`（`question`） | 降级为文本消息（接受下一条 prompt 回答） | — |
| `assignment_brief` / `member_report` / `delegate_envelope_updated` / `delivery_state_changed` | 降级为带结构化摘要的文本消息块或 `tool_call_update` | — |

---

## 6. 存储与演进原则

SQLite `snapshot_entries` 按 `(session, seq)` 存储合并后的完整信封 JSON，历史分页与断线续传直接按 `seq` 切片返回。版本随客户端协议同步演进，同一主版本内仅允许追加可选字段，客户端与桥接层须忽略未知字段与未知事件类型。
