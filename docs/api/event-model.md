# banzi 会话事件模型

本文定义 banzi 自研的统一会话事件模型，供 `banzi` 客户端协议、引擎适配器（内置与外置）、SQLite 会话快照共用。

> 客户端使用 v44，适配器使用 v4。第 7 节说明 [Memory 参考事件和草稿工具的写档规则](#memory-reference)。

---

## 1. 定位与边界

- **单一真相源**：客户端协议的会话流（`sessions/event`、`sessions/history`）、引擎适配器输出（`src/event.rs` 与 `docs/adapter/protocol.md`）、SQLite 会话快照（`snapshot_entries`）全部共用本模型。
- **单向边缘投影**：编辑器侧的 ACP v1 仅在 `src/acp_bridge.rs`（`banzi acp`）中作为纯函数单向投影，不反向约束内核、存储或客户端。
- **诊断流独立保存**　任务内诊断路径为 `teams/<项目组>/logs/sessions/<任务>/<会话>.ndjson`，普通直接对话为 `sessions/<会话>/raw.ndjson`。正常关闭后压缩为 `.ndjson.zst`。管理员禁写原始帧。普通成员和直接对话仅保留可识别帧的协议定位字段（`method`、`type`、`jsonrpc` 和数值 `id`），避免无工具标识的参数片段绕过脱敏。带队人保留原始协议日志，按私有数据管理。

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

**任务内无活动分派轮次归属**：有活动分派时，用户插话沿用该分派的 `assignment`；无活动分派时，消息、工具、审批和用量事件保留任务与会话归属，省略 `assignment`，且以接收消息时确定的归属贯穿整轮（含迟到事件与历史回放），不从最近卡片补齐。同一会话休眠唤醒或确认 `allow_fresh` 后，原 `session` 不变，`seq` 继续递增。

<a id="role-reload-events"></a>

**主动重载的事件归属**　[重载角色](README.md#role-instances)成功后改用新的 `session` 和独立的事件序号。普通会话订阅 `session:<session>`，管理员仅订阅 `memory_curator:<team>:<session>`。按[资源订阅规则](README.md#订阅与断线续传)从新会话的游标 0 开始读取，不沿用原游标、对话快照、临时设置或待回答项。`rejected` 不因本次操作切换订阅，`start_failed` 时旧实例已停止且没有可订阅的新会话。旧轮次的迟到事件仍归原会话，不能凭同一 `member` 拼到新会话中。预览、保存角色和更新来源不会产生模型输入，也不能登记为记忆已送达。

### 任务对话档案与线上信封的对应关系

在[独立任务工作区](../architecture/workspace-and-records.md)中，banzi 将任务会话的统一事件经检查和脱敏后，按写入顺序追加到 `.banzi/conversations/<member>.ndjson`。普通成员各一份，带队人使用 `superagent.ndjson`。普通直接对话和管理员对话单独写档。

每行保存一个事件。档案顶层的 `session_id` 取自线上信封的 `session`，其余字段沿用上表，保留 `event.type` 和脱敏后的载荷。线上协议 v44、适配器输出与 SQLite 快照的字段名不变。下例展示同一成员的两个 banzi 会话如何共用一份文件。

```jsonl
{"session_id":"s_2","seq":38,"ts":"2026-12-24T02:30:00.000Z","source":"agent","assignment":"a_7","turn_id":"t_19","event":{"type":"turn_completed","reason":"completed"}}
{"session_id":"s_4","seq":1,"ts":"2026-12-24T03:00:00.000Z","source":"me","event":{"type":"user_message","text":"继续检查报告中的引用。"}}
```

- 读取时按 `(session_id, seq)` 识别事件。切换模型不改变会话 ID。同一任务内的成员默认复用当前会话。启用[按分派新建](../architecture/sessions-and-prompts.md#session-policy)后，每次新分派都有独立的会话 ID。出现新 ID 时仍向同一个文件追加，不能按 `seq` 对整份文件重新排序。
- 逐条事件以 SQLite `session_events` 为准。`snapshot_entries` 和 `sessions/history` 已经合并文本与工具更新，不能据此反推增量。引擎原生帧用于诊断，任务业务事件另写入 `.banzi/events.ndjson`。
- 文件由系统维护，写入档案不触发 Git 提交。客户端在线读取会话仍遵循 [v44 订阅与断线续传](README.md#订阅与断线续传)，不能将档案行号当成订阅游标。

<a id="archive-redaction"></a>

### 流式事件的档案脱敏

**实时订阅与写入任务分支的时机分开。** 在线事件仍实时送达。任务档案使用 SQLite 中逐条持久化的事件，按轮次缓冲、检查，再逐行追加。单个文本流或命令日志的检查上限为 1 MiB。SQLite 的 `archive_order` 记下会话事件的顺序和关闭位置，恢复进程后仍按当时的边界重放。不得把未检查的片段先写进工作树、临时文件或 Git 对象库再覆盖。三类对话共用写盘前的检查逻辑。在线会话和 SQLite 运行数据仍须按私有内容管理。

#### 按输出流确定检查范围

| 内容 | 分组依据 | 放行原文的条件 |
|---|---|---|
| `assistant_delta.text`、`thought_delta.text` | `(session_id, turn_id, event.type)`，回复和思考摘要分别处理 | 收到该轮 `turn_completed`，按 `seq` 拼接同一流后检查通过 |
| `tool_call_updated.output_delta` | `(session_id, call_id)`，从调用开始持续跟踪 | 本轮结束前已收到对应工具可信终态，包含末次更新中的增量，完整输出检查通过 |
| 消息、附件信息、工具标题与输入、差异、结果摘要、报错等 | 每条事件中的结构化字段 | 递归检查，命中敏感字段直接遮盖。即使同一条事件的增量已遮盖，也要检查其余字段 |

结构化字段按名称遮盖认证头、令牌、密码和密钥。文本检查覆盖冒号或等号分隔的凭据、Basic 和 Bearer 认证、PEM 私钥头、常见令牌前缀及高熵字符串。命中只报告类别。这些启发式规则可能误报或漏报，导出前仍需人工核对。

交错的事件不截断同一输出流。不同会话、不同调用、不同类型的增量不得拼接。无轮次的完整独立事件可单独检查。回复或思考摘要增量无法确定所属轮次时暂停追加并提示核对。工具更新即使没有 `turn_id`，只要能对应到已知调用，仍按该调用处理。若能识别调用但无法核实其开始边界或所属轮次，从首个可见片段起立即持续遮盖，不能把片段当作独立完整文本或等待一个未知的轮次结束。

#### 异步工具与轮次结束

1. 收到 `turn_completed`（含中断、超时、失败）时，立即检查该轮涉及的工具。尚未终结的调用从已缓冲的首个增量起全部遮盖，完成其余字段的检查后按序落盘。**不等待异步工具结束才推进档案游标。** 即使当时尚无输出，也要记住该调用须持续遮盖。
2. 按 `(session_id, call_id)` 保留遮盖状态。后续更新即使位于下一轮、分派改变或缺少 `turn_id`，仍持续遮盖。只有与该调用可靠匹配的 `completed`、`failed`、`declined` 或 `cancelled` 才能结束跟踪，终态事件本身的增量也须遮盖。换轮、仅收到取消请求、其他工具结束均不能解除遮盖。
3. 缺少结束事件、缓冲超限或检查失败时，同样对能确定范围的流整段遮盖并告警。已终结的流又收到迟到片段时，遮盖后追加并告警，不覆盖已有行。不能确认归属或区分重复使用的调用标识时，不猜测关联，暂停该文件的追加并标记待核对。

#### 保留事件与游标

- 每条事件保留原类型、顺序、时间、状态和关联标识。对敏感或保守遮盖的流，**只在该流首个非空增量中写一次 `[已脱敏]`**，其余增量的文本置为 `""`。原本缺失的字段不补，空串不消耗占位符。迟到片段沿用该流已写入的占位符状态。不得删行、合并事件或给每个片段重复加标记。
- 按原顺序只追加已检查或已安全遮盖的连续事件。完整行持久化后再推进对应会话的档案游标，不能跳过中间的待核对行，也不能使用任务业务事件游标代替。若工具迟迟不结束，保留调用标识与遮盖状态即可，无需持续缓存其输出原文。
- 进程中断后，用户核对文件末尾、`(session_id, seq)` 和 SQLite 逐条记录。补写前从已核对的历史重建未终结调用、跨轮遮盖状态及每流占位符是否已写，再按原有边界检查缺行。重启后才看到工具终态，也不能追溯放行跨轮原文。遇到残行、状态无法重建或内容不一致时等待用户核查，禁止静默覆盖、跳过或重复追加。

#### 验收

| 场景 | 预期 |
|---|---|
| 同一测试串拆成多段，分别出现在回复、思考摘要和工具 A 中，交错插入工具 B 的普通输出 | 三个敏感流各出现一次占位符，B 保留原文。空增量、事件数、顺序和标识均保留 |
| 工具 A 仍为 `running` 时结束本轮，随后收到无轮次更新、次轮更新和携带输出的终态 | 本轮完整行落盘后游标即可推进。A 从首个非空增量到终态只出现一次占位符，敏感标题与结果摘要另行遮盖，其他会话的同名调用不受影响 |
| 工具无初始输出，轮末后重启，首个非空增量在重启后到达，终态后又有迟到片段 | 重建状态后首个非空增量写占位符，迟到片段置空并告警。已有占位符时恢复后不重复写 |
| 取消、超限、扫描失败、进程中断或用户预览提交 | 工作树、临时文件和 Git 对象库中从未写入未检查的原文。无法核对的残行不推进游标 |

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
| `turn_completed` | daemon | `reason`: `completed` \| `interrupted` \| `max_turns` \| `timeout` \| `error`、`error?`: string、`usage?` 和 `session_usage?`: TokenUsage、`cost_usd?` 和 `session_cost_usd?`: number | 轮次终态，分别保留本轮和会话的 Token 用量、折算费用与引擎上报金额 |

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
| `usage_updated` | 适配器 | `turn?`: UsageStats、`total?`: UsageStats | 原始计数和 daemon 折算的费用。未上报的引擎费用或窗口上限省略 |

`UsageStats` 保留适配器原始口径，字段为 `{ input_tokens: uint64, output_tokens: uint64, cache_read_tokens?: uint64, input_includes_cache_read?: bool, cache_write_tokens?: uint64, reasoning_tokens?: uint64, reference_cost_usd?: number, cost_usd?: number, context_used?: uint64, context_window?: uint64 }`。

`turn` 是当前一次 `session/prompt` 内全部模型请求的用量快照，包含工具调用后的继续生成。`total` 是引擎提供的累计快照，可能包含恢复前的记录。更新时按范围覆盖，不累加各次通知。同一轮只更新 `total` 时保留已有 `turn`，新轮开始清除上一轮的 `turn`。缺失的统计项不补零。

`context_used` 和 `context_window` 在同一份统计中成对使用，窗口占用取最新值。

**统一参考价。** 所有模型每百万 Token 按非缓存输入 $1、输出 $5、缓存读取 $0.10 折算。daemon 根据计数重算 `reference_cost_usd`，只用于比较用量。`TokenUsage` 含三个互斥的 `uint64` 计数和一个美元折算值。

| 字段 | 计算口径 |
| --- | --- |
| `uncached_input_tokens` | `input_includes_cache_read=true` 时从输入扣除缓存读取，最低为零。未指定该标志时按 `false` 处理。再加上输入之外单列的 `cache_write_tokens` |
| `output_tokens` | 引擎输出，推理计数属于明细，不重复加入 |
| `cache_read_tokens` | 引擎报告的缓存读取。缺少缓存明细时，所有输入按普通输入折算 |
| `reference_cost_usd` | `(uncached_input_tokens + 5 × output_tokens + 0.10 × cache_read_tokens) / 1_000_000` |

`turn_completed.usage` 取相同 `turn_id` 最后一份 `turn` 的计数。`session_usage` 在当前 banzi 会话内先累计整数计数再折算。缺少本轮明细时省略 `usage` 并保留已有会话小计。仅报告 `total` 时仍可查看引擎累计折算值，禁止把它当作单轮用量加到会话或任务中。

`turn_completed.cost_usd` 优先取 `session/prompt` 应答的非负有限金额，其次取相同 `turn_id` 的 `turn.cost_usd`。`session_cost_usd` 在 banzi 会话内按已结束轮次累计各笔已知金额。两者均以美元计，未知时省略，明确为零时保留。任务费用只记一次本轮金额，`total.cost_usd` 不参与累加。历史快照、原始事件和在线推送使用相同字段。

### 3.4 待处理项引用

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `attention_ref` | daemon | `attention_id`: string、`kind`: CardKind、`summary`: string、`status`: `pending` \| `resolved`、`resolution?`: `{ "by": string, "at": string, "choice": string }` | 在会话流中定位待处理项及其处理结果，详细载荷由 `attention/list` 提供 |

- `CardKind` 包括 `permission`、`question`、`merge_proposal`、`delegation_dispatch`、`access_request`、`task_waiting`、`assignment_ended`、`breaker_opened` 和历史 `plan_approval`、`plan_modified`。仅有关联会话的待办生成 `attention_ref`，映射见[待办处理](../../src/router/attention.rs)。草稿收件箱独立于待办。
- **重载停止原实例后**，只使原会话尚未解决的审批与提问失效。对应 `attention_ref` 记为 `resolved`，`resolution.by="system"`，`resolution.choice` 仅展示系统失效说明，不能用来判定用户答复。关闭原因取自 [`attention/resolved`](README.md#待处理项) 中的 `resolution.reason="session_ended"`，`attention_ref` 本身不增加 `reason`。其他实例与独立的任务待办保留原状态。

### 3.5 任务看板与投递事件

| `type` | 产生方 | 字段 | 说明 |
|---|---|---|---|
| `assignment_brief` | daemon | `assignment_id`: string、`brief`: string、`criteria?`: string、`workdir`: string、`continue_of?`: string | 成员会话开头注入的分派说明卡片 |
| `member_report` | daemon | `assignment_id`: string、`request_id?`: string、`generation`: uint64、`status`: `progress` \| `blocked` \| `done` \| `failed`、`summary`: string、`result?`: any、`artifacts?`: string[] | 成员调用 `report_task` 并通过归属/代次/交付路径校验后生成的结构化结果卡片 |
| `delegate_envelope_updated` | daemon | `request_id`: string、`from_member`: string、`from_assignment`: string、`kind`: `assist` \| `handoff`、`summary?`: string、`status`: `open` \| `awaiting_dispatch` \| `dispatched` \| `completed` \| `failed` \| `cancelled` \| `interrupted`、`executor_member?`: string、`executor_assignment?`: string、`refs?`: string[]、`artifacts?`: string[]、`log_path?`: string | 成员调用 `request_delegate` 生成与更新的委派信封 |
| `delivery_state_changed` | daemon | `delivery_id`: string、`session_id`: string、`assignment_id?`: string、`generation`: uint64、`turn_id?`: string、`state`: `pending` \| `queued` \| `in_flight` \| `acknowledged` \| `uncertain` \| `fenced`、`reason?`: string | 投递账本状态机变化；进入 `in_flight` 起携带目标 `turn_id` |

**命令与钩子。** `tool_requested`、`tool_state_changed` 为任务业务事件。`trigger` 区分命令与钩子，只有模型显式调用的命令产生原会话的工具结果唤醒。钩子不伪造 Agent 的原生调用卡片。接受 `done` 时才写 `member_report`，其中包含通过检查的钩子交付清单。检查失败的上报记为 `report_rejected`。核对状态、日志和结果见 [TaskTree](README.md#项目组任务与看板)。

**按分派新建会话时**，最后一轮结算后封存会话。任务业务事件 `session_closed` 的 `actor` 为 `system`，`data.reason` 为 `assignment_finished`。若新分派首次启用该策略时还有旧的可复用会话，封存旧会话的原因为 `session_policy`。已结束的会话只读。

**重载停止原实例后**，因本次停止而改变状态的投递携带 `reason="role_reloaded"`。尚未送出的 `pending`、`queued` 转为 `fenced`，已在途且无法确认结果的 `in_flight` 转为 `uncertain`。已经确认的结果和既有待核查项保持原记录。所有投递仍归原会话及原代次，不能重发给新会话。任务投递按[历史核查规则](../architecture/task-reopen.md#历史投递只核查不重发)处理。

---

## 4. 适配器产出边界

引擎适配器只产出与引擎直接相关的事件，不感知编排卡片：

| 类别 | 适配器产出 | daemon（`orchestrator` / `router`）补充 |
|---|---|---|
| 流式输出与轮次 | `assistant_delta`、`thought_delta` | `turn_started`、`turn_completed`、`user_message`、分配 `seq` 与 `ts`、填充 `source` / `assignment` |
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
| `usage_updated` | `usage_update` 或 `agent_message_chunk` | 窗口占用和上限齐全时携带 `used`、`size`，`cost` 仅放引擎上报的累计金额。缺窗口时发送含折算费用的用量文本。两者的 `_meta` 均保留 `turn` 和 `total` |
| `turn_completed` | `session/prompt` 结果的 `_meta` | 可选 `turn`、`usage`、`session_usage`、`cost_usd`、`session_cost_usd`。本轮和会话折算值分别取 `usage` 与 `session_usage` 中的 `reference_cost_usd` |
| `settings_changed` | `current_mode_update`（仅 `mode` 变化时） | 其余字段按编辑器能力忽略 |
| `attention_ref`（`permission`） | `session/request_permission` | 仅当 `status = pending` 时触发请求 |
| `attention_ref`（`question`） | 降级为文本消息（接受下一条 prompt 回答） | — |
| `assignment_brief` / `member_report` / `delegate_envelope_updated` / `delivery_state_changed` | 降级为带结构化摘要的文本消息块或 `tool_call_update` | — |

---

## 6. 存储与演进原则

SQLite `snapshot_entries` 按 `(session, seq)` 存储合并后的完整信封 JSON，历史分页与断线续传按 `seq` 切片返回。客户端与桥接层须忽略未知字段与未知事件类型。线上格式变化时同步更新客户端协议并提升 `api::PROTOCOL_VERSION`，双方握手仍须版本一致。

<a id="memory-reference"></a>

## 7. Memory 参考事件与档案

### 7.1 记忆参考

按 [Memory 正式设计](../memory/design.md#events)，由 daemon 根据实际匹配、投递与工具返回生成 `memory_reference`。信封 `source=system`，引用来源另记在 `event.origins`。该事件经 `sessions/event` 发送，按同一语义写入脱敏对话档案。适配器不发送此事件。用户输入保留确认发送的原文，未发送的管理员受限引用只留在用户编辑区。动态参考区与原文分开，工具展示事件不能代替实际访问记录。

以下为 NDJSON 示例。线上信封使用 `session`，档案使用 `session_id`。版本值仅作示意。

```jsonl
{"session_id":"s_89","seq":42,"ts":"2026-12-24T02:30:00.000Z","source":"system","turn_id":"t_19","event":{"type":"memory_reference","delivery_id":"dl_19","kind":"entry","block":"research","key":"bluetooth/reconnect.md","entry_version":"b2a9f1b8d7a6cdef0123456789abcdef0123456789abcdef0123456789abcdef","origins":["user_message","auto_match"],"action":"injected","coverage":"excerpt","start_char":0,"chars":1600,"deduplicated":1}}
```

| 字段 | 记录规则 |
|---|---|
| 信封与调用归属 | 保留实际存在的 `turn_id`、`assignment`。与投递相关时在载荷中附 `delivery_id`，轮次尚未产生时用它关联投递账本。工具访问附 `call_id`。管理员对话无任务分派 |
| `kind`、`block`、`key` | 整块 `block` 省略键，目录 `directory` 保留尾斜杠，条目 `entry` 使用规范键。无权时省略受限标识、版本及路径 |
| `entry_version`、`commit` | 已知时记录[完整条目版本](../memory/design.md#recall)和可选来源提交。摘录保留所属全文版本。仓库提交号不能代替条目版本 |
| `origins`、`deduplicated` | `origins` 按首次出现顺序列出非空、无重复的来源枚举。`deduplicated` 为同轮实际省去的重复份数，未合并时为 0。同一来源可重复命中，不能按数组长度反推份数 |
| `action`、`reason?` | `matched` 仅列为候选。`injected` 表示参考区已随本次投递交给适配器，排队不计。`read` 表示工具确实返回内容，搜索清单仍按候选记录。`unavailable` 表示不可用，附可安全展示的原因。不可见与不存在统一处理。授权范围内显式命中已废弃条目可说明已废弃，不注入旧正文 |
| `coverage`、`start_char`、`chars` | 按实际覆盖记录 `none`、`summary`、`excerpt` 或 `full`。摘录记录 Unicode 字符偏移与长度，不把分散片段、目录导航或标题计为全文 |

`origins` 使用以下固定值。

| 来源 | 枚举 |
|---|---|
| 用户输入与工作台选择 | `user_message`、`user_selection` |
| 系统提示词、项目规则、模板、任务、分派、委派 | `system_prompt`、`project_rule`、`template`、`task`、`assignment`、`delegation` |
| 置顶、索引、自动匹配 | `pinned`、`index`、`auto_match` |
| 主动工具、沿关联查阅、手动 Dreaming | `tool`、`link`、`dreaming`。可核实的来源可并列，例如管理员在 Dreaming 中读取条目记 `["dreaming","tool"]` |

同一轮实际投递按 `(block, canonical_key, entry_version)` 合并重复引用，合并次数附在保留的事件上。只合并真实覆盖的片段。不同版本、跨轮再次指定和工具逐次读取分别记录。界面可折叠展示，重连按 `(session, seq)` 去重。投递失败、取消和结果未知沿用投递账本，不能据此补记 `injected`。适配器在投递返回前发起的记忆工具调用先等待本轮投递结束，再核对实例、轮次和已写入的引用，避免读取凭据晚于工具校验。事件不推断模型是否采纳，不设置 `used`，不附加引用正文、私有草稿、绝对路径或凭据。

### 7.2 对话档案与草稿工具

任务会话、普通直接对话和本组管理员的存储路径、关闭与失败处理由[工作区会话档案](../architecture/workspace-and-records.md#conversation-archives)统一定义。`memory_reference` 属于接收会话，经 Router 顺序写入。无任务的会话独立按 `(session_id, seq)` 核对，不借任务外键或任务档案补写。管理员可重订当前实例，结束后仅保留脱敏 NDJSON，不提供历史、恢复或重放。

三类档案均执行[写盘前脱敏](#archive-redaction)。检查用户消息、展开参考区、工具参数与结果，逐条核对轮次边界及跨片段遮盖。记忆编辑或归档时允许保留用户确认的正文，不影响对话档案的脱敏要求。不得修改原稿、依据或正式内容来替代档案脱敏。

**草稿工具优先于通用工具归档规则。** 任务、普通直接对话、管理员三类档案与诊断日志中的 `memory_propose`、`memory_draft_*` 调用只保留事件定位、工具名、`call_id`、可识别的状态。草稿 ID 与修订号另由业务事件记录。按 `(session_id, call_id)` 覆盖整次调用，省略参数、结果、错误和增量中的正文、依据、原文、基线与差异。保留事件顺序，不能只按密钥特征过滤，也不能用原始帧或独立日志补回省略内容。无法可靠识别或分离的片段不落入诊断文件。

**业务事件由 Orchestrator 写入。** 任务运行时，成员投稿记录在本次任务与 `cycle`。终态后，只有用户审阅原任务草稿时才补写相关记忆业务事件，即使任务已重开也归原 `cycle`。任务仅记录必要的来源定位、草稿 ID、修订号、操作与结果。管理员讨论、查阅、Dreaming 或另拟候选均不回填任务。`memory_reference` 不进入 `task.json.memory_events`。

已采纳原稿、私有依据、基线及审阅记录按[本组留存规则](../memory/design.md#draft-lifecycle)保存，不复制到任务、共享 Git 或诊断文件。新流程不创建、恢复或应答 `memory_proposal` 待办，不把收件箱记录转成 `attention_ref`。
