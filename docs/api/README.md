# banzi 协议接口文档

协议版本 **44**（`src/api/mod.rs::PROTOCOL_VERSION`）。客户端与服务端使用相同版本。相关设计：[会话事件模型](event-model.md) · [任务看板与编排](../architecture/orchestration.md) · [适配器文档](../adapter/README.md) · [fake 测试环境](06-fake.md)。

> v44 增加[项目工具文件管理](#project-programs)、分派钩子、角色环境和命令结果。项目命令使用 `program` 和参数数组，`repo` 不再返回命令表。客户端与 daemon 同步升级，外置适配器仍用 v4。

> v43 在 `TeamSummary.members[]` 增加[分派会话策略](../architecture/sessions-and-prompts.md#session-policy)字段 `session_policy`。客户端与 daemon 同步升级，外置适配器仍用 v4。
>
> v42 支持按[统一参考价](event-model.md#33-计划设置与用量)统计本轮、会话与任务的 Token 用量。`reference_cost_usd` 用于跨模型比较用量，`cost_usd` 单独记录引擎上报的金额。客户端与 daemon 需同时升级，外置适配器仍用 v4。
>
> v40 加入[项目角色、只读技能库和主动重载](#role-api)及[项目工作树总览](#project-worktrees)。[记忆工作台](#memory-target)继续使用专用管理员订阅和[逐轮记忆参考](event-model.md#memory-reference)。

## 连接、身份和错误

本机 Unix socket 每行一个 JSON-RPC 2.0 帧;WebSocket 每个文本帧一个 JSON。请求带 `id`,响应复用它;通知没有 `id`。全部字段统一采用 banzi 自研 schema(snake_case),完整事件定义见[会话事件模型](event-model.md)。

输入单帧上限 **16MiB** UTF-8 字节(socket 不含 LF,CRLF 的 CR 计入;WebSocket 按重组后的完整消息)。超限或无效 UTF-8 关闭该连接,不继续解析尾部。客户端读取 daemon 应答、ACP/MCP stdin、引擎输出采用同一上限;大记录应分页读取。

连接后先调用 `hello`。以下两行分别是请求和响应。

```jsonl
{"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol":44,"client":{"name":"banzi-android","version":"0.1.0"},"token":"设备令牌"}}
{"jsonrpc":"2.0","id":1,"result":{"server_id":"服务端持久ID","version":"0.1.0","protocol":44,"device":"phone","capabilities":["teams","sessions","attention","tasks","board","memory","memory_blocks","memory_curator","memory_reference","files","breakers","roles","skills","prompts"]}}
```

本机不需要 `token`,身份为 `local`;WebSocket 必填设备令牌。设备令牌只在创建时返回一次,服务端保存哈希。`server_id` 变更时客户端不能沿用旧游标。服务能力表示接口已接线,运行中会话的引擎能力见 `SessionInfo.capabilities`。转接程序在本机通过 `mcp:{session,token}` 握手,随后只能调用 `mcp/message`。

[角色接口](#role-api)在 `hello.capabilities` 中声明 `roles`，技能和提示词分别使用 `skills`、`prompts`。[工作树总览](#project-worktrees)归入 `teams`。客户端须使用 v44 的方法与字段。

错误统一为 `{"jsonrpc":"2.0","id":1,"error":{"code":-32004,"message":"当前状态不允许:…"}}`。下表适用于所有方法;引擎不支持的控制也明确返回错误。

| code | 含义 |
|---|---|
| -32601 / -32602 / -32603 | 未知方法 / 参数或 JSON 无效 / 内部错误 |
| -32001 | 协议不匹配,另带 `data:{client,server}` |
| -32002 / -32003 | 未认证 / 对象不存在 |
| -32004 / -32005 | 当前状态不允许 / 调用方无权执行 |
| -32006 / -32007 / -32008 | 超过限额 / 熔断 / 配置错误 |
| -32099 | 功能尚未实现 |

## 订阅与断线续传

`subscribe {resource,cursor?}` → `{cursor}`;`unsubscribe {resource}` → `null`。

| resource | 游标 | 通知与语义 |
|---|---|---|
| `session:s_1` | 会话内 `seq` | `sessions/event` 发送普通会话的顺序增量 |
| `memory_curator:demo:s_2` | 当前管理员会话内 `seq` | 仅活动实例允许订阅 `sessions/event`，结束后失效 |
| `attention` | 独立持久通知流 `cursor` | `attention/added`、`attention/resolved`:当时完整对象快照附 `cursor` |
| `task:t_1` | 全局业务事件 `seq` | `tasks/updated {task,cursor}`:变化提示,重新 `tasks/get` |
| `board` | 全局业务事件 `seq` | `board/updated {cursor}`:变化提示,重新 `board/get`,每连接最多每秒一条 |

省略游标仅接收订阅之后的变化。指定游标补发其后的记录，未来游标报参数错误。任务与看板通知允许合并。各资源游标独立，`attention` 不使用业务事件序号。

首次加载可先订阅并缓冲通知,再获取快照。会话以 `sessions/get.last_seq` 为快照边界,丢弃已覆盖的增量;attention 先订阅再 `attention/list`,按 id 合并并重放缓冲通知。断线重新握手,用每个资源最后处理的游标续订,重新获取会话轮次状态。`sessions/changed` 自动推送给普通用户连接;`sessions/turn_state` 仅推给会话订阅者,这两类通知不是持久增量流。

```json
{"jsonrpc":"2.0","id":2,"method":"subscribe","params":{"resource":"session:s_1","cursor":7}}
{"jsonrpc":"2.0","id":2,"result":{"cursor":8}}
{"jsonrpc":"2.0","method":"sessions/event","params":{"session":"s_1","seq":8,"ts":"2026-11-30T00:00:00Z","turn_id":"t_1","source":"agent","event":{"type":"assistant_delta","text":"你好"}}}
```

`source` 为 `me/superagent/system/agent`。历史接口返回合并快照,不能当成增量再次追加。文本按消息边界合并,工具更新按同轮次的 `call_id` 合并，合并后的 `tool_call_updated.origin` 保留启动时的工具名、类型和输入。`sessions/turn_state` 参数为 `{session,state,stop_reason,error}`,state 为 `idle/running/waiting_for_input`;error 非空表示该轮失败,会话进程未必退出。

## 会话

以下参数中 `?` 表示可省略;没有列出返回值的方法返回 `null`。ID 是不透明字符串。

| 方法 | params | result |
|---|---|---|
| `sessions/list` | `{team?,task?,limit?,before?}` | SessionInfo 数组 |
| `sessions/create` | `{team,member,title?}` | SessionInfo;仅直接对话,任务成员由 assign 创建 |
| `sessions/get` | `{session}` | SessionInfo |
| `sessions/history` | `{session,before?,limit?}` | `{entries:[SessionEvent],before}`;默认50,上限500,before=null为没有更早页 |
| `sessions/models` | `{session}` | `{supported,set_model,set_thinking,models:[{id,label?,thinking_levels?,default_thinking?,context_window?,max_output_tokens?}]}`，按[运行实例的受信启动配置](#role-models)查询，无运行实例返回 `-32004`。`thinking_levels` 省略或为 `null` 表示未知，`[]` 表示明确不支持推理级别，非空数组列出可选值。无枚举能力时返回 `supported=false` 和空列表 |
| `sessions/prompt` | `{session,content:[PromptBlock],allow_fresh?,expected_assignment?}`(文本/附件块见[会话事件模型](event-model.md)) | `null`;接收/排队成功,不是模型完成 |
| `sessions/cancel` | `{session}` | `null`;取消当前轮次 |
| `sessions/close` | `{session}` | `SessionInfo`。仅直接对话可手动关闭。关闭后归档只读历史、推进 `generation` 并围栏旧投递。 |
| `sessions/reopen` | `{session}` | `SessionInfo`。仅直接对话支持空闲时新开。任务成员默认按任务复用会话，`per_assignment` 每个新分派单独建会话。[重载角色](#role-api)是独立操作。 |
| `sessions/set_model` | `{session,model}` | `null` |
| `sessions/set_mode` | `{session,mode}` | `null`;系统强制的角色限制仍有效 |
| `sessions/set_thinking` | `{session,thinking}` | `null` |
| `sessions/rename` | `{session,title}` | `null` |
| `sessions/take_over` / `sessions/hand_back` | `{session}` | `null`;会话级控制权 |

SessionInfo 字段 `id,team,member,task,cycle,assignment,role,status,input_blocked,reopen_blocked,mode_reason,driver,taken_over,title,cwd,created_at,updated_at,activity,turn,last_seq,settings,capabilities?`（按任务隔离，`status` 为 `active/dormant/closed`）。`reopen_blocked` 表示此会话的轮次、角色或活动状态阻止重开。其他任务的同名成员不影响直接对话。`settings.mode` 为引擎实际启用的模式，`mode_reason` 提供已知的收紧原因。无关联对象的字段可为 null。`role` 为 `superagent/member/direct`;`driver` 为 `me/superagent/collab` 或 null。

`input_blocked` 非空时说明只读或需要恢复的原因。`dormant` 表示任务成员进程已回收。用户仍可向原会话发送消息。`expected_assignment` 可传当前分派 ID 或空串（无活动分派），若归属变化则拒绝。没有活动分派时，`assignment` 为空，用量仍计入总任务。需要用户决定是否丢弃原生上下文时，返回 `-32004` 和 `data.fresh_required=true`，此时尚未投递消息。仅在用户确认后重新提交原文并设置 `allow_fresh=true`。工作树和 banzi 会话 ID 不变。送达结果未知时仍须人工核查。

`settings` 包含已知的 `model`、`mode`、`thinking`。引擎启动时初始化，设置变化按字段合并，历史会话也可读取。`sessions/set_model` 和 `sessions/set_thinking` 仅在实例运行且会话空闲时接受非空值，成功后对该会话的下一轮生效。请求成功时，快照与会话覆盖一同记录引擎确认的实际值。切换模型引起的思考强度变化会反映在快照中。恢复同一会话时，用户已单独设置的字段采用确认值，其余字段取启动默认配置。运行中的实例返回 `capabilities`（例如 `set_model`、`set_mode`、`set_thinking`、`cancel`），没有运行实例时省略。创建成功的响应和启动通知都包含启动后的快照。

会话快照可包含 `permission_modes: string[]`，表示当前运行实例在岗位限制下可选的权限模式。客户端只在 `capabilities.set_mode=true` 且列表非空时开放下拉。字段缺失表示未提供候选，空数组表示当前会话不可切换。两者均只读显示 `settings.mode` 和已有的 `mode_reason`。离线历史省略列表。候选与当前值来自会话实例，配置重载不会替换已运行实例的候选。

打开或重连会话时，用 `sessions/get` 初始化设置。随后按 `seq` 顺序处理新于快照 `last_seq` 的 `settings_changed` 会话事件，只覆盖事件中出现的字段。设置变更通过 `session:<id>` 订阅送达，不单独广播全局 `sessions/changed`。

<a id="list-pages"></a>

`sessions/list` 与 `tasks/list` 均返回数组，按 ID 数字部分降序排列。`limit` 默认 100，有效范围 1–500。`before` 取上一页末项的完整 ID（如 `s_123` 或 `t_123`），该项不再返回。续页沿用相同筛选条件，返回不足 `limit` 项即结束；满页可继续请求，末页可能为空。错误的 ID 类型或超范围条数返回 `-32602`。CLI 的 `tasks list` 和 `sessions list` 默认读完所有页；指定 `--limit` 或 `--before` 时仅取一页。

```json
{"jsonrpc":"2.0","id":3,"method":"sessions/prompt","params":{"session":"s_1","content":[{"type":"text","text":"请检查当前目录"}]}}
{"jsonrpc":"2.0","id":3,"result":null}
```

## 项目组、任务与看板

任务使用[独立任务工作区](../architecture/workspace-and-records.md)，所有普通成员共用一个任务分支和索引。`workspace_mode = "legacy"` 仅用于识别原记录。部署前参阅[部署前检查](../ops/configuration.md#部署前检查)。

接口复用 `src/orchestrator/ops.rs` 的参数类型,工具和 API 共用同一编排实现。API 带 task,agent 工具由所属会话填入 task。所有任务操作都可能因状态/归属/限额被拒绝。

| 方法 | params | result |
|---|---|---|
| `teams/list` / `teams/check` | `{}` | TeamSummary 数组 / `{teams,engines}`。`teams/check` 返回全部项目组摘要和当前服务已加载引擎的自检结果。磁盘文件校验用 `config/check` |
| `teams/get` | `{team}` | TeamSummary |
| `tasks/create` | `{team,prompt?,driver?,template?,args?,title?,max_turns?,max_cards?,hint_dispatch?,memory?,idempotency_key?}` | TaskInfo。未指定的设置逐项取模板值或全局值 |
| `tasks/settings` | `{task,max_turns?,max_cards?,hint_dispatch?,memory?}` | 更新未结束任务，返回 TaskInfo。仅用户可操作 |
| `tasks/list` | `{team?,all?,limit?,before?}` | TaskInfo 数组;all 默认false |
| `tasks/get` / `tasks/status` | `{task}` | TaskTree |
| `tasks/cancel` | `{task,expected_cycle}` | TaskInfo |
| `tasks/take_over` | `{task}` | TaskInfo |
| `tasks/hand_over` | `{task,driver}` | TaskInfo;driver=collab 或 superagent |
| `tasks/save_template` | `{task,id}` | 生成的模板路径字符串 |
| `tasks/trace` | `{task}` | TaskTrace |
| `tasks/export` / `tasks/archive` | `{task}` | `{path}`;仅终态任务,export 额外扫描疑似凭据 |
| `tasks/recover` | `{task,allow_fresh?:bool}` | TaskInfo。默认只恢复原会话，明确允许时才可回退到新会话 |
| `tasks/worktree_status` | `{task}` | `{cycle,changed,ignored}`，仅统计变更和被忽略条目 |
| `tasks/worktree_changes` | `{task,paths?}` | 按任务预览选中文件，返回下文的变更清单与确认值 |
| `tasks/reopen` | `{task,expected_cycle,reason?}` | TaskInfo。仅用户能重开本机 `done` 任务 |
| `tasks/add_requirement` | `{task,expected_cycle,text,done_criteria?}` | TaskInfo。只追加要求，写入 `requirement_added` |
| `tasks/prompt_member` | `{task,expected_cycle,member,content,idempotency_key}` | `{session,delivery_id}`。本次工作中没有会话时新建 |
| `tasks/check_archive` | `{task}` | TaskInfo。显式核对工作树与 SQLite，补写可验证的缺失内容 |
| `tasks/publish_preview` | `{task,expected_cycle,source,target}` | `{task,cycle,source,target,sha256,previous_sha256,size,overwrite,preview,content?,truncated?}` |
| `tasks/publish` | `{task,expected_cycle,source,target,preview}` | 返回源和目标摘要、覆盖情况及 `archive`。写入 `outcome_published` |
| `teams/meta_changes` | `{team,paths?}` | 资料分支的预览，另带 `branch` 和建议提交说明 `message`，始终排除 `memory/` |
| `teams/commit_meta` | `{team,paths,message,preview}` | `{commit}`，记录 `meta_committed` |
| `tasks/commit_worktree` | `{task,expected_cycle,paths,message,preview}` | `{commit}`。只提交用户预览并确认的非空路径集合 |
| `tasks/control_card` | `{task,revision,card?,action,member?,brief?,done_criteria?}` | 用户执行全板或单卡操作，返回 `null`。成功后重新读取 `tasks/get` |
| `tasks/update_card_brief` | `{assignment,revision,brief,done_criteria?}` | 修改排队中且尚未开始投递的任务卡，返回 null |
| `tasks/assign` | `{task,expected_cycle,member,brief,done_criteria?,continue_of?,review_of?,max_turns?,memory_refs?,request_id?,idempotency_key?}` | `{assignment,state}`;启动可排队 |
| `tasks/send_message` | `{assignment,content,idempotency_key?}` | 投递 ID（`dl_…`） |
| `tasks/review_delivery` | `{task,delivery_id,decision,reason}` | 投递 ID。核查 `uncertain` 时填 `delivered` 或 `undelivered` 及依据。确认未送达且目标仍有效时，可对普通消息显式提交 `retry`，成功返回新 ID。引擎提问的应答只能通过原提问通道提交。 |
| `tasks/cancel_tool` | `{request}` | ToolRequestInfo 或 DelegationInfo。已终态请求返回状态错误 |
| `tasks/cancel_assignment` | `{assignment}` | AssignmentInfo |
| `tasks/get_result` | `{assignment}` 或 `{request}` | AssignmentInfo 或 DelegationInfo，含最后一次上报 |
| `tasks/read_transcript` | `{assignment,tail?,after?,limit?}` | HistoryPage;默认20,上限100 |
| `tasks/finish` | `{task,expected_cycle,summary}` | TaskInfo |
| `tasks/fail` | `{task,expected_cycle,reason}` | TaskInfo |
| `board/get` | `{}` | `{agents_running,running,queued,recent,teams,direct_sessions,cursor}` |

`TeamSummary.roots` 的每项包含 `name,path,max_access`。`repo` 返回 `url,branch,meta_branch` 与公共资料的规范路径 `path`，只指向 `main/public/`。配置损坏时 `repo=null`，`roots=[]`。带队人和普通成员的身份、显示名、模型及授权目录见[角色摘要](#role-summary)。

`BoardPlan` 含 `revision,published,history,hold,reason,edit_blocked,paused,controls,preparing,phases`。`published` 是已派发的普通卡片。待分派委派从 `TaskTree.delegations` 的 `pending` 项读取。修改排队卡时须提供读取时的版本。

`tasks/control_card` 校验当前 `board.revision`，并在同一事务内记录 `board_changed` 与最新版本。`card` 使用 `published[].card.key`，尚未绑定的请求使用委派 ID。绑定后沿用原键。

- `pause` 与 `resume` 不传 `card` 时暂停或恢复全板。传入时仅作用于指定卡。全板暂停期间单卡继续只对本次暂停有效。没有执行者时先编辑选人。
- `edit` 和 `edit_paused` 需指定卡片和非空 `brief`，可选 `member` 与 `done_criteria`。省略完成标准表示清空。前者保留暂停范围，后者设置独立暂停点。`preparing` 中的卡已经获得启动资格，和正在执行的卡一样，不能再暂停、编辑或改派。
- `paused` 为全板标志。`controls[]` 包含 `card,paused,released,brief,done_criteria,changed_at`，分别记录单卡暂停、单次放行与用户修改。可启动的前提为 `!control.paused && (!board.paused || control.released)`。驱动方式、成员占用、恢复和熔断仍单独检查。
- `phases[]` 按写入顺序给出 `{card,state,at}`。同卡下一条记录是上一段的终点。`approvals[]` 保留该任务权限请求与回执，按 `assignment`、`created_at` 和 `resolution.at` 从执行段中分离审批时间。`eligible_members` 列出任务模板范围内的普通成员，选择执行者时还应排除委派来源。

管理员与草稿独立于看板。用户手动发起调查时可使用 `tasks/create.idempotency_key`。同组、同键、同参数返回原任务，修改参数后重用该键会返回 `request_conflict`。

- `review_of` 引用本任务已完成的分派 ID 列表，在分派消息中提供报告与共享成果路径。`continue_of` 指向同成员的已结束分派。跨工作序号时只记录关系，保留当前工作文件。
- `TaskInfo.recovery_available` 表示存在可处理的恢复事项，`recovery_pending` 表示重启待确认。`tasks/recover` 仍须遵守人工暂停与待办要求。
- `board.edit_blocked` 给出看板暂不可派发的原因。批量操作逐卡调用 `tasks/assign`，每张卡独立返回结果。
- 成员上报保留工作树改动和索引。手动提交前用同一文件列表重新预览，带 `preview` 提交。提交记录保留在 Git 与本机 `task_commits` 中。
- 用户使用 `tasks/assign`，superagent 使用 `assign_card(member,request_id?,brief?,done_criteria?)`。直接派发须提供非空说明，约定 `brief` 首行为独立的一句动宾短摘要（建议 12–28 个汉字），次行起为完整执行说明；成员委派复用 `envelope.summary`，未启动卡编辑后客户端先合并最新 `controls[].brief` 再提取短描述。superagent 关联请求时可省略说明，使用原请求内容。手动模式下仅允许带队人在用户直接发起的轮次中派发。
- 卡片 ID 由系统生成。看板中按 `card.request_id` 关联请求，使用 `requester` 查来源分派的成员。直接派发取 `AssignmentInfo.created_by`（`me` 或 `superagent`）。`board.published` 中的 `assignment` 指向执行记录。未绑定执行的请求独立显示，避免重复计数。
- `tasks/update_card_brief` 仅对当前 `queued` 且 `session` 与 `started_at` 均为空的卡生效。传当前 `board.revision` 和完整的新说明、完成标准。省略或清空标准时删除原标准。修改更新卡片与分派记录，增加版本并写 `board_changed`（`action=edit`）。过期版本或已启动时拒绝覆盖。

daemon 重启后所有未结束任务进入 `waiting_for_me` 并置 `recovery_pending=true`。待确认期间允许用户回答问题或添加排队卡，暂缓启动和回送。未启动的任务也需要确认。业务成员意外退出时仅暂停该任务。恢复处理仍为 `interrupted` 的执行。`done/failed/cancelled` 三种任务终态均保留工作树。

`TaskTree` 返回 `task,board,eligible_members,approvals,assignments,sessions,deliveries,delegations,attention,cursor,requirements,completion_history,reopen_preview`。分派、委派、已发布卡、任务会话和 `tasks/trace` 里的任务事件都标注 `cycle`。任务外会话的 `cycle` 为空。`AssignmentInfo` 保留实际 `cwd` 和任务 `branch`，移除原有成员工作树的 `mode,workdir,merged,commit_sha`。

`TaskInfo.usage` 和 `TaskTrace.usage` 均为 [`TokenUsage`](event-model.md#33-计划设置与用量) 或 `null`。任务跨工作次序累计已结束轮次的用量，`usage.reference_cost_usd` 是折算费用。没有按轮 Token 时返回 `null`，升级前的旧任务不根据金额或引擎累计值补算。看板、列表和状态推送使用相同口径。

`TaskInfo.cost_usd` 和 `TaskTrace.cost_usd` 分别保留同一任务已上报的美元金额小计。未知时返回 `null`，明确上报零费用时返回 `0`。`task_usage_recorded` 事件记录 `member`、`turn_usage` 和 `turn_cost_usd`，后两项可分别为空。事件只更新统计，不改变任务状态。

`TaskInfo` 返回 `id,team,task_dir,title,driver,state,wait_reason,recovery_pending,recovery_available,superagent_session,max_turns,max_cards,hint_dispatch,memory,card_count,usage,cost_usd,wakeups,created_at,updated_at,ended_at,summary,workspace_mode,cycle,cycle_started_at,archive`。`archive` 含 `pending,error,warning`。待写入、正在等待流终态或写入出错时 `pending=true`。`error` 非空需人工核对。`warning` 用于提示不完整或已遮盖的输出。查看详情不会修复文件。

`AssignmentInfo.tool_requests[]` 按请求顺序返回命令与钩子。原有 `id,tool,args,state,exit_code,log_path,started_at,ended_at` 保留。新增可空字段 `trigger,program,program_sha256,error,result`。`trigger` 为 `null` 表示 Agent 调用，否则为[触发名称](../architecture/tools-and-hooks.md#4-分派生命周期)。`program` 是实际入口的绝对路径，`program_sha256` 为其文件内容摘要。执行前失败可能没有这两项。`result` 为核对后的 `{message?,artifacts?,data?}`。失败显示 `error`，不用退出码为零推断 JSON 有效。`tasks/cancel_tool` 仅操作成员显式调用的命令。取消分派同时结束其在途前置检查。任务工具用量不含自动钩子。`report_task(done)` 的回执和最终报告均包含完成钩子提供的有效交付文件。`members[].hooks` 是有序名称列表。配置读写以外的角色预览与实例差异不得暴露环境值。

`AssignmentInfo.unreported` 标识空闲且没有上报终态或登记等待事项的分派。`AssignmentInfo.cwd` 是该分派会话的实际工作目录，未创建会话时为 null。成员通过 `report_task` 上报 `done` 后分派完成。每次分派（含续接）产生独立 ID，例如 `a_1`。

首次创建任务进入运行阶段时启动 superagent。重开只更新本机状态。旧会话 ID 可以查历史，不能用来发起本次工作。手动驱动下，带队人只在用户直接发起的轮次中派卡。

### 设置与提交

`max_turns` 和 `max_cards` 均为正整数，默认 50 和 20。单次分派可单独收紧轮次。配置重载保留现有任务的设置。更新任务写入 `task_settings_changed`。每次直接派发和每次投卡各计入 `card_count` 一次。取消不退还，已有请求绑定执行人不增加计数。达到上限时提示用户，禁止新卡，已受理的卡仍可继续。

`tasks/worktree_changes` 返回 `{task,cycle,branch,head,unborn,archive,files,ignored,paths,tree,preview,diff,truncated,blocked?,history,public_changes?,public_error?,publications}`。`files[]` 为 `{path,index,worktree}`，状态按 Git porcelain 表示。`ignored[]` 单列被忽略条目。`history[]` 为最近 30 条 `{commit,time,message}`，`publications` 为最近 30 次发布。首次提交前 `head=""`、`unborn=true`，以空树比较。未传 `paths` 或空数组时选中全部未忽略的变更，包括二进制普通文件。`AGENTS.md` 和 `.banzi/` 也列入预览。`diff` 最多 1 MiB，预览值覆盖完整选中版本。

用户改选路径后重新预览。确认时携带返回的 `paths` 和 `preview`。服务端在临时索引与临时对象库中核对内容、权限位、分支头和敏感信息。选中文件同时含暂存和未暂存改动时须先处理或取消选择。确认时先取得对应工作树的 `index.lock`。若有其他 Git 操作占用索引，拒绝提交并保留原锁。只把所选条目写入索引，保留未选中的暂存项与工作文件，不触发推送。原提交已记账时，同一请求返回已有提交。提交本身不会向本次提交的档案再写一条事件。

`source` 是任务根相对路径，例如 `shared/report.md`。`target` 相对于 `main/public/`，例如 `reports/report.md`。目标必须包含文件名，不接受绝对路径、开头的 `./`、父目录分量或以 `/`、`/.` 结尾的路径。预览、确认与发布记录统一折叠重复的 `/` 和内部的 `.` 分量。`reports//./report.md` 与 `reports/report.md` 视为同一目标，核对旧发布记录时也适用。

预览中的 `previous_sha256` 在新建时为空，可读文本最多返回 64 KiB。发布时再次核对源、目标、公共仓库与确认值，再写入该文件。公共区的 Git 提交由用户另行处理。覆盖时若实际原件与预览不符则报告冲突。若同目录留下 `.banzi-publish-` 保留文件，请核对两份内容，备份并移出保留文件后再检查档案。终态后发布成果或审阅任务来源草稿仍会更新任务档案。发布中断后使用 `tasks/check_archive` 核对公共文件。与确认过的摘要一致时只补记发布事件，仍为原版本时解除未生效操作，其他内容保留并报告冲突。核对不会写入公共区。

`tasks/archive` 与 `tasks/export` 在任务目录旁生成 `<任务>-c<工作序号>-<archive 或 export>-<UTC 时间>.tar.gz`。每次操作独立留存，保留工作区和既有副本，打包时再次比对系统记录清单。导出前另做敏感信息检查。两者都跳过 Git 管理数据并拒绝链接和特殊文件，不包含共享 Git 对象库、调度数据库或外部代码。

### 运行时委派

`DelegationInfo` 含 `id,task,cycle,requester,assignment,envelope,state,report,reason,delivered,created_at`。`delivered` 表示已登记结果回送，不保证接收方已读。`requester` 为来源分派 ID，尚未派发时 `assignment` 为空。状态为 `pending/assigned/done/failed/cancelled/interrupted`。执行状态和委派通知事件使用各自的枚举。

普通成员拥有 `allow_delegate` 权限时可调用 `request_delegate(summary,brief,mode?,done_criteria?,refs?,target_hint?)`，返回 `{request_id}`。概要与说明不能为空。`refs` 引用任务根下 `shared/` 的现有文件。`target_hint` 为可选成员 ID。`hint_dispatch` 默认关闭。开启时，对新请求按成员 ID 精确匹配，校验模板范围、岗位、熔断、来源和等待关系。在同一事务中绑定成功时，`AssignmentInfo.dispatch_method` 与 `assignment_created.data.dispatch_method` 为 `target_hint`，发起者 `created_by` 为 `member`。手工和带队派发为 `explicit`。建议无效时保留 `pending` 和 `reason`。未填建议时按当前驱动方式处理。默认 `mode=assist`，来源等待报告并在原会话继续。`mode=handoff` 允许来源先结束，回报只更新卡片。会话事件 `delegate_envelope_updated.kind` 表示上述模式。

`report_task(status,summary,result?,request_id?,artifacts?)` 校验活动分派和调用会话代次。承接委派须传回绑定的请求 ID。进展和受阻保持开放，完成和失败结束该次执行。上报 `artifacts` 与交接 `refs` 均使用 `shared/文件名`，返回 `{artifacts}`。按任务根解析一次，展示文件当前内容。需要保留当时版本时请单独提交或备份。

成员工具 `team_info` 返回 `{overview,team,rules,task,task_dir,cycle,cwd,shared,public,assignment,brief,done_criteria,allow_delegate,handoff}`。`handoff` 是 `null` 或 `{request_id,requester,mode,refs}`。任务内对话尚无活动分派时仍可查阅背景，`assignment` 和 `brief` 为空。命令工具要求发起轮次绑定当前运行中的分派，排队后启动前重新核对授权及工作目录。

`assign` 和 `send_message` 的可选 `idempotency_key` 按任务和操作名隔离。同键同参返回已有分派或投递 ID，异参返回状态冲突。`tasks/assign` 按原始参数匹配幂等请求。最新绑定查看 `tasks/get.board.published`。重启后通过 `tasks/get.deliveries` 查阅各次投递的状态、代次、轮次和原因，关联会话通过 `delivery_state_changed` 事件同步。分派详情中的 `request` 指向绑定的信封；`created_by` 记录派发方。


任务事件按 `seq` 排序。`delegation_requested` 记录来源分派及 `{request,envelope}`。`assignment_created` 记录执行分派及 `{params,card,version,basis}`，其中 `params.request_id` 可为空。`assignment_reported` 保存 `{generation,report,state}`。取消可查 `delegation_state_changed`。

### 重开已完成任务

`tasks/recover` 处理同一次工作的中断，`sessions/reopen` 用于任务外直接对话。用户显式调用 `tasks/reopen` 可在本机开始[新一次工作](../architecture/task-reopen.md)。

- `TaskTree.requirements[]` 含 `cycle,text,done_criteria,created_at`。`completion_history[]` 按工作序号包含 `cycle,started_at,ended_at,summary,event_seq,deliverables`。已有任务缺失的字段可能为 null。
- `task` 指向本地已有任务。`expected_cycle` 取用户确认时已完成的 `TaskInfo.cycle`（初始为 1），区别于会话轮次和看板版本。`reason` 仅供记录，不投递给 Agent。
- **确认前预览。** `tasks/get` 为 `done` 任务返回 `reopen_preview:{uncertain,blocked,cards,tools}`，`blocked` 为阻塞原因或 null，`cards` 和 `tools[工具名]` 为 `{used,limit,remaining}`，包括历史待核查投递数量、卡片和按工具名列出的已用数、当前上限与剩余数。计数由服务端按任务全量统计，客户端不从当前页卡片或会话估算。余量为零或已关闭会话有 `uncertain` 记录均不阻止重开。预览不预留额度。
- 服务端以 SQLite 为准，排除归档或工作区变更等在途操作，按 `state = done` 且 `cycle = expected_cycle` 条件更新。成功后同一任务进入 `running`，`cycle` 加一，保留原驱动和暂停状态，不自动唤醒。拒绝重复或过期请求。客户端遇到冲突或响应丢失时重新查询任务，不能自动改用新轮次重试。
- 原工作区就地保留，包括未提交改动和未跟踪文件。工作区缺失时报告原因。重开保留旧卡和历史，不启动模型、不重派或重发、不提交 Git。
- **历史投递。** `tasks/review_delivery` 可在重开前后对原 `delivery_id` 核查。原会话已关闭或所属 `cycle` 已结束时，`delivered` 记为 `acknowledged`，`undelivered` 记为 `fenced`，两者均保持 `retry_allowed = false`。服务端对旧投递的 `retry` 返回状态错误，禁止改投。详见[历史投递核查](../architecture/task-reopen.md#历史投递只核查不重发)。
- **限额调整。** 重开后允许用户通过 `tasks/settings` 更新 `max_cards`。工具次数上限来自项目组 `[[tools]].max_calls_per_task`，调整后显式重载配置。两者都不重置已用数，不自动重试被拒操作。详见[限额与调整入口](../architecture/task-reopen.md#达到限额时如何继续)。
- 旧会话只读。重开时不探测或续接原会话。新轮次首次需要某个成员或带队人执行动作时，直接为其新建 banzi 会话和引擎原生上下文，无需另行确认或传 `allow_fresh`。这项约定仅适用于跨任务轮次重开，轮次内休眠唤醒与故障恢复仍遵循原规则。
- `tasks/finish`、`tasks/fail`、`tasks/cancel` 及新一轮的补充需求、首次对话或派发请求均校验 `expected_cycle`。仅保存补充需求不产生投递或自动唤醒。过期操作不得落入下一轮。

`tasks/prompt_member` 的 `member` 为普通成员 ID 或 `superagent`，`content` 使用会话消息块数组。`idempotency_key` 必填，按任务和操作名隔离。一个逻辑请求保留同一键及参数，新一轮请使用新键。首次对话与派卡串行核对本轮会话，成功响应可按原请求重取。若启动失败，输入保留在本机，不由调度器自动重发。收到结果不明时先查 `tasks/get.deliveries`。

## 待处理项

`attention/list {}` → 当前未处理项数组。每项为 `{id,kind,team,task,assignment,session,title,payload,options,created_at,resolution?}`。options 是 `{id,label,desc?}` 数组;回答必须使用实际返回的 option id。`resolution` 为 `{by,at,answer,reason}`。`reason` 区分 `resolved`（已处理）、`task_ended`（任务终止）、`superseded`（被替换）和 `session_ended`（会话结束）。失效项保留历史，不能继续放行。项目组熔断独立于任务终态。


`attention/answer` 的参数把 Answer **平铺**,不是嵌套 `answer`:

```json
{"jsonrpc":"2.0","id":4,"method":"attention/answer","params":{"id":"n_1","option":"deny","text":"拒绝本次操作"}}
```

需要执行外部操作时，`payload.processing=true` 表示已占用该待办。处理失败时保留原 ID，`payload.last_error` 记录原因。`attention/added` 同时用于更新现有待办，客户端按 `id` 合并任务快照与实时通知，且以已解决状态（`resolution != null`）优先。无法恢复原会话时原待办增加 `recover_fresh`，仅用户选择才允许新会话。恢复或合并成功、取消任务、明确拒绝合并、完成审核或丢弃草稿后关闭相应待办。权限决定和问题答案成功记录后立即关闭。

目录访问登记请求（`request_access` 写入 `access_requested` 事件）与普通分派结束、启动失败等纯通知仅写入业务事件流（`tasks/trace`）与分派/卡片结果，**不再产生仅用于 `ack`（「已知晓 / 已阅」）确认的强制待办**。客户端的全局、项目组与任务级「权限审批」视图和计数严格只取未决的引擎权限请求（`kind == "permission"` 且 `resolution == null`，含直接对话权限）；其余需人决定的事项按业务上下文分流展示（如下表）。已解决记录与历史遗留的 `access_request`、`assignment_ended` 一律从待审批计数和默认审批弹窗中排除，严禁客户端打开页面时自动批量发送隐式 `ack` 或 `allow`。

返回处理后的 AttentionItem。先回答者生效,后到者收到状态错误。Answer 字段为 `option?,text?,updated_input?`。引擎不支持修改工具输入时不能依赖 `updated_input` 生效。

| kind | payload 重点 | 应答用途与呈现归属 |
|---|---|---|
| permission | action、tool_name、input、tool_call_id、可选 proposed_diff | allow / deny；计入全局、项目组与任务「权限审批」并在关联会话内联展示 |
| question | question 或成员问题上下文，结构化备选项见 options | 使用 option 提交一个 id，或用 text 自由回答；在发问会话或任务内展示（不混入权限审批计数） |
| merge_confirm | members、assignments（追溯） | merge / reject；在任务「改动」页处理 |
| task_waiting | 失败原因、unknown_effects 等 | 按 options 恢复或取消；在任务异常提示与「任务操作」处理 |
| delegation | request、assignment、envelope | 通过 `tasks/assign` 传 `request_id` 派发，或通过 `tasks/cancel_tool` 传 `request` 取消；在「任务看板」处理 |
| breaker_opened | target、reason | reset；在项目组或任务熔断异常提示处手动重置 |

`proposed_diff` 为 `[{path,old_path?,patch?}]`，只有适配器提供时才返回。会话提问的应答同时带 `option` 和 `text` 时，以 `option` 的选项 ID 为准。发送自由文本时，请省略 `option` 或传 `null`。

不同来源的 payload 可以有补充字段,客户端展示完整载荷,不从标题猜动作。

## 文件、记忆、管理

项目组草稿、正式条目、Git 同步和管理员对话均使用下文的 [Memory 方法](#memory-target)。

| 方法 | params | result |
|---|---|---|
| `workspace/browse` | `{path}` | `{path,entries:[{name,path,directory,symlink,size?}],truncated}`;最多2000项 |
| `files/read` | `{path,offset?,limit?}` | `{path,content,offset,next_offset,size,truncated}`;UTF-8 文本，字节数默认 64 KiB，限制在 4 B 至 1 MiB |
| `breakers/list` | `{}` | `[{target,reason,opened_at}]` |
| `breakers/reset` | `{target}` | `null`;target=`member:team/member` 或 `tool:team/tool` |
| `devices/add` | `{name,url?}` | `{name,token,link}`;仅本机;url 覆盖 gateway.public_url,两者至少提供一个 |
| `devices/list` | `{}` | `[{name,created_at,last_seen,revoked}]`;仅本机 |
| `devices/revoke` | `{name}` | `null`;仅本机 |
| `config/index` | `{}` | 配置目录索引 `{version,directory,files,team_files}` |
| `config/schema` | `{}` | 全局配置、项目组配置和任务模板的 JSON Schema |
| `config/read` | `{file}` | `{text,data?,exists?,error?}`；路径只能位于允许的配置文件范围 |
| `config/render` | `{text,changes}` | `{text,data?,error?}`；只生成预览，不写磁盘 |
| `config/save` | `{file,previous,text,changes}` | 渲染后的文档和磁盘检查结果；只允许 `Identity::Me`，使用 `previous` 做乐观并发检查 |
| `config/check` | `{}` | `{ok,errors}`；只检查磁盘文件 |
| `config/models` | `{engine_name,team?,member?}` | `{supported,models}`，模型项与 `sessions/models` 相同。服务端在配置目录锁内读取已保存的引擎和可选角色，按[模型查询规则](#role-models)校验，探测和枚举合计限时 30 秒 |
| `daemon/reload` | `{}` | 用户通过本机或已认证 WebSocket 手动重载，返回 `{generation, ok, error, broken_teams:[{team,errors}], restart_required:[field]}`。全局失败沿用原配置代数 |
| `daemon/restart` | `{drain?}` | `null`;仅本机,drain 默认false |
| `mcp/message` | `{message:MCP帧}` | `{message:应答帧或null}`;仅已认证的转接会话 |

<a id="role-api"></a>

## 项目角色、技能库和实例重载

客户端使用 v44 的[握手](#连接身份和错误)。角色配置与技能副本由宿主解析，适配器仍接收 [v4 `session/start`](../adapter/protocol.md) 的字段。

[项目角色](../architecture/config-and-skills.md#roles) · [提示词预览](../architecture/sessions-and-prompts.md#prompt-preview) · [技能版本](../architecture/config-and-skills.md#skills) · [界面入口](../ui/gui-spec.md#role-reload)

<a id="role-summary"></a>

### 角色标识与项目摘要

仅用户可管理配置、技能库和运行实例。`team` 是项目组 ID。`member` 取本组普通成员的 `id` 或[保留标识](../../src/ids.rs) `superagent`、`memory_curator`。普通成员不得占用这两个值。管理员标识只用于支持该位置的操作，不能用于派卡或普通对话。

`teams/list`、`teams/get` 和 `teams/check` 共用新版 `TeamSummary`。`members[].session_policy` 返回当前生效的 `persistent`（默认）或 `per_assignment`。它是项目成员级的分派策略。已启动的分派保持原策略。客户端可通过 `config/read`、`config/save` 和 `daemon/reload` 修改并生效。`members[]` 保留普通成员的 `id,description,engine,allow_delegate,add_dirs,tools,hooks`，移除 `agent`，增加 `display_name` 和 `model`，两者都是可空字符串。`superagent` 改为 `{id:"superagent",engine,model}`，`model` 同样可空。项目配置损坏时 `superagent=null`、`members=[]`。其余字段沿用[项目组摘要](#项目组任务与看板)。摘要的 `add_dirs` 只列已授权的外部目录。所有位置的 `SessionSpec.add_dirs` 均不含技能目录，原生目录通过[独立的 `skill_dirs`](../architecture/sessions-and-prompts.md#skill-access) 提供。完整角色配置由 `config/read` 读取，管理员状态仍走 `memory/curator_get`。

下文 `?` 表示可省略，`null` 表示字段在响应中存在但无值。ID 和版本摘要均为字符串，时间为带时区的 RFC 3339 字符串。请求级错误使用[通用 JSON-RPC 数字错误码](#连接身份和错误)。结果内的逐项 `error` 为 `{code:string,message:string}`，`code` 是稳定标识，`message` 为脱敏说明。

<a id="编辑与预览"></a>
<a id="role-models"></a>

### 模型查询与保存

| 方法 | params | result 与校验 |
|---|---|---|
| `config/models` | `{engine_name,team?,member?}` | `{supported,models}`，模型字段同 [`sessions/models`](#会话)。仅传 `engine_name` 时用已保存引擎的默认选项。`team`、`member` 同时给出时，使用磁盘上已保存且通过校验的角色选项 |
| `sessions/models` | `{session}` | 沿用 v39 返回结构。根据该运行实例的受信启动配置查询，角色编辑、保存或服务重读均不改变其查询来源。无运行实例返回 `-32004` |
| `prompts/get` | `{scope:"team",target}` | 返回 `meta/rules.md` 的 UTF-8 正文字符串，文件缺失返回 `""`。`target` 为项目组 ID |
| `prompts/save` | `{scope:"team",target,previous,content}` | `previous` 为上次读取的完整字符串，`content` 为新正文。全文不符返回 `-32004`，保留磁盘文件。成功仅写盘，返回 `null` |

`config/models` 只传 `team`、`member` 之一，或已保存角色的 `engine` 与 `engine_name` 不匹配时返回 `-32602`。项目、角色或引擎不存在返回 `-32003`，已保存配置无效返回 `-32008`。新建角色或在草稿中改选引擎时只传 `engine_name`。客户端不能传入 `auth_home`、命令或草稿参数探测模型。

角色 `system_prompt` 随项目文件保存。在线「保存角色」按 `previous` 调用 `config/save`，项目规则单独调用 `prompts/save`。在线 `config/save` 涉及角色移除时，先校验[角色移除条件](../architecture/config-and-skills.md#role-lifecycle)，存在阻塞项时返回 `-32004` 并在 `data.blockers` 列出原因字符串，不写盘。「保存角色」「保存并生效」和在线保存项目规则均由客户端在写盘成功后调用 `daemon/reload`。分别报告写盘、服务重读和 `broken_teams` 中的本组错误。「仅保存」和独立编辑器只写盘。上述操作均不重启实例。

<a id="role-preview"></a>

### 预览组合提示词

`prompts/preview {team,member,scenario,draft?,task?,assignment?}` 的 `draft` 为 `{text:string}`，`text` 是当前项目组完整的 TOML 草稿。省略时使用本组已生效配置。草稿中的项目名必须等于 `team`，可以预览草稿中新建的角色。项目规则及已登记资源取自受信配置。预览不写盘、不投递、不启动引擎，禁止执行草稿命令、读取草稿指定的任意文件或获取凭据。

| `scenario` | `member` | `task` | `assignment` | `first_message` |
|---|---|---|---|---|
| `member` | 普通成员 | 可选，本组任务 | 可选，须同时传 `task`，分派属于该任务当前 `cycle` 与此成员 | 分派首条消息 |
| `superagent` | `superagent` | 可选，本组任务 | 禁止 | 带队人任务首条消息 |
| `direct` | 普通成员 | 禁止 | 禁止 | `null`，预加载正文计入系统提示词 |
| `memory_curator` | `memory_curator` | 禁止 | 禁止 | `null` |

场景、归属或参数组合不合法返回 `-32602`，显式指定的对象不存在返回 `-32003`。草稿无法解析或无法确定角色配置时返回 `-32008`。未代入的可选上下文使用占位符。响应字段如下。

| 字段 | 类型与约定 |
|---|---|
| `system_prompt` | 字符串，同输入下与 `SessionSpec.system_prompt` 一致 |
| `sections` | `[{source:string,text:string}]`。`source` 标识该段的平台规则、角色字段或材料来源。`text` 按顺序直接拼接得到全文，包含分隔符 |
| `first_message` | `{text:string}` 或 `null`，单列首次任务消息，不拼入系统提示词 |
| `capabilities` | `{engine,model,mode,thinking,options,env_keys,tools,hooks,deny_actions,mcp,skills,add_dirs,memory_blocks}`。引擎名为字符串，模型、模式和思考强度为可空字符串，`options` 是脱敏参数对象。`env_keys` 仅列出角色环境变量名，`hooks` 仅在任务成员场景返回有序的钩子名，其他场景为空数组。技能为 `[{skill,digest,channels}]`，`digest` 缺失时为 `null`，`channels` 是实际可用的 `skill_dirs`、`skill_read`、`preload` 字符串数组。目录为 `[{path,access}]`，`access` 取 `read` 或 `write`，其余各清单为名称数组 |
| `placeholders` | `[{name:string,token:string}]`，给出每个未确定的动态字段与对应的占位文本 |
| `issues` | `[{code:string,message:string,field?:string}]`，`field` 为相关配置路径。能力冲突、缺失技能或未确认能力分别用 `capability_conflict`、`skill_missing`、`capability_unknown`。角色引用的宿主环境变量不可用时，`precheck_failed` 标注对应的 `env.<键>`，不返回引用名或值。未知能力不列作已启用。没有按需读取通道的技能用 `skill_on_demand_unavailable` 标明限制，预加载仅可提供入口正文 |

<a id="skill-api"></a>

### 只读技能库

| 方法 | params | result |
|---|---|---|
| `skills/refresh` | `{source}` | `{source,branch,commit,updated_at,added,updated,removed,affected,error?}`。显式导入或更新一个已登记的 Git 来源。三个变更清单为完整技能 ID 数组，`affected` 为引用变更包的 `[{team,member}]` |
| `skills/catalog` | `{source?,query?}` | `{sources:[{source,branch,commit,updated_at,error?,skills:[{skill,description,digest}]}]}`。可限定来源，`query` 匹配包名和简介。各源的错误独立展示 |
| `skills/read` | `{skill,path?,offset?,limit?}` | `{skill,commit,digest,updated_at,files:[{path,size}],used_by:[{team,member}],path,content,offset,next_offset,size,truncated}`。`files` 以包内相对路径列出文件与字节数，`used_by` 为选用该包的角色 |

- `skill` 为 `source/name`。`commit` 是来源提交，`digest` 是整包内容摘要。`updated_at` 为最近成功导入时间。仅提交号变化不计入 `updated`。浏览、读取均不触发 Git 操作。未知来源或技能返回 `-32003`。
- 导入失败时，`skills/refresh` 和 `skills/catalog` 在对应来源的 `error.code` 区分 `fetch_failed`、`invalid_bundle` 或 `import_failed`，附脱敏 `message`。变更和影响清单为空，继续报告同一绑定上次成功的版本与内容。未导入或绑定已变更时 `commit`、`updated_at` 为 `null`，目录中的 `skills=[]`。失败不影响其他来源。
- `skills/read` 的 `path` 默认 `SKILL.md`，只读包内普通文件。绝对路径、父目录分量、符号链接或越界目标均拒绝。`offset`、`limit` 为非负字节整数。`offset` 默认 0，`limit` 默认 64 KiB，按 [`files/read`](#文件读取与目录边界) 收窄至 4 B 至 1 MiB。偏移超出文件或切入 UTF-8 字符内部返回 `-32602`。`content` 为 UTF-8 字符串，`size` 是完整文件的字节数，`next_offset` 为本段结束后的字节偏移，`truncated=true` 时传回该值续读。翻页时 `digest` 变化须重新读取，不能拼接两个版本。

**Agent 工具 `skill_read`。** 参数为 `{skill,path?,offset?,limit?}`，返回 `{skill,commit,digest,path,content,offset,next_offset,size,truncated}`。路径与分页同上。工具从调用会话确定实例及权限，不接受项目、角色或版本覆盖。支持 banzi 工具的普通任务成员、直接对话与带队人可用，管理员禁用。每次仅允许读取启动快照中选定、当前角色仍授权且来源绑定未变的包。更新同一来源不替换旧实例副本，撤权后工具立即拒绝。已下发的原生 `skill_dirs` 和已注入的 `preload` 无法即时撤回，按[技能版本与撤权规则](../architecture/config-and-skills.md#skills)处理。

`skills` 和 `preload` 随角色配置保存。移除按成员同步、技能提议、决策和推送接口。记忆草稿接口不变。

<a id="role-instances"></a>

### 主动重载运行实例

| 方法 | params | result |
|---|---|---|
| `roles/instances` | `{team,member}` | `[{session,scenario,task,cycle,turn,assignment,needs_reload,changes,issues,expected}]`。只列该位置运行中的实例 |
| `roles/reload` | `{team,member,targets:[{session,expected}]}` | `[{session,status,new_session?,error?}]`。按请求顺序每个目标一项，`session` 始终为原会话 ID |

`scenario` 与[预览场景](#role-preview)相同。休眠会话没有运行实例，不列入重载目标。`task`、`cycle` 分别是任务 ID 和正整数工作序号，直接对话和管理员均为 `null`。`turn` 是当前轮次 ID，空闲时为 `null`。`assignment` 为活动分派 ID，非任务会话或无活动分派时为 `null`。

`needs_reload` 为可空布尔值。启动快照与当前生效配置、所选技能内容有差异时为 `true`，一致时为 `false`。`changes` 为 `[{field:string,before:string|null,after:string|null}]`，只列实际变化的字段和脱敏展示值，缺少一侧时填 `null`。`issues` 沿用[预览问题结构](#role-preview)。[项目进入 `broken_teams`](../architecture/config-and-skills.md#broken-teams) 时，仍可按实例登记信息查看诊断，返回 `needs_reload=null`、`changes=[]`、`expected=null` 和 `broken_team` 问题。修复并重读成功后重新比较。

`expected` 为服务端签发的非空不透明字符串，绑定项目、位置、会话、实例代次、任务及 `cycle`、活动分派、运行轮次及待应用的角色与技能版本。无法重载时返回 `null` 并附原因。无差异也可请求重载。客户端只提交用户确认过的会话和原样的 `expected`。「全部重载」仍要逐项列出目标。

- **请求级校验。** 格式错误、空列表、重复会话、缺失或空的 `expected` 均返回顶层 `-32602`，不停止任何实例。非用户调用返回 `-32005`。
- **逐项校验。** 在停止前核对该实例的归属、运行状态和待应用版本。同一实例的检查和替换串行执行。持有旧确认值时，项目已损坏优先报告 `broken_team`，其余过期确认逐项报告 `stale_target`，均不得中断当前会话。管理员存在未核对的旧档案错误时在停止前拒绝。单项失败不回滚已完成的其他项。结果内的 `error` 沿用[逐项错误结构](#role-summary)。

| `status` | 结果字段和语义 |
|---|---|
| `reloaded` | 返回 `new_session`，省略 `error`。原实例已停止，新会话已启动 |
| `rejected` | 返回 `error`，省略 `new_session`。本次操作未停止该目标。`error.code` 为 `stale_target`（旧确认、目标已替换或版本变化）、`broken_team`（本组配置无效）或 `precheck_failed`（其余归属、能力、技能或目录校验失败） |
| `start_failed` | 返回 `error`，省略 `new_session`。原实例已停止，新实例未启动。`error.code` 为 `launch_failed` 或 `archive_error`。直接对话或管理员核对旧档案失败时返回 `archive_error`，保留原始记录及工作目录。管理员档案已封存但临时目录清理中断时也返回 `archive_error`，此时保留已封存的档案和待清理状态。以上管理员错误通过 `memory/curator_get` 返回 `session=null` 和 `archive_error`，须经 `memory/reconcile` 核对成功后才能手动启动管理员 |

通过校验后立即按[中断规则](../architecture/orchestration.md#role-interruption)停止目标，保留记录和工作文件。成功后按[事件归属](event-model.md#role-reload-events)订阅新会话。新会话不继承原生线程、历史、临时设置、审批或排队消息，不重开任务、不自动继续。管理员仍走[专用会话入口](#管理员会话与普通任务)。断线后重新查询状态，不自动重试。`sessions/reopen`、`tasks/reopen` 和 `daemon/reload` 均不承担实例重载。旧记录按[各类会话的档案规则](../architecture/workspace-and-records.md#conversation-archives)保留，ACP 等客户端不能用旧 ID 续接或代发。

<a id="project-worktrees"></a>

## 项目工作树总览

[项目工作区](../ui/gui-spec.md#project-workspace)使用只读接口 `teams/worktrees`，能力位为 `teams`。单个任务仍用 `tasks/worktree_status`。项目总览无需打开任务、加载差异或逐个请求任务状态。

| 方法 | params | result |
|---|---|---|
| `teams/worktrees` | `{team,limit?,before?}` | `{team,items,next_before?}`。仅用户可查。首页依次含主工作树、资料工作树，其后为任务行。后续页只返回任务。续页将 `next_before` 原样传给 `before`，无下一页时省略 `next_before` |

分页沿用 [`tasks/list`](#list-pages) 的任务 ID 规则。`limit` 只计任务，默认 100，范围 1–500。任务按 ID 数字部分降序排列，`before` 为上一页最后一个完整任务 ID，续页不含该项。无效游标或条数返回 `-32602`。项目不存在返回 `-32003`，进入 `broken_teams` 返回 `-32008`，不按旧路径扫描。

每项为 `{kind,path?,branch?,head?,committed_at?,unborn?,changed?,task?,title?,status?,error?}`。`kind` 取 `main`、`meta` 或 `task`。只有任务行携带 `task,title,status`，三者均为必填字符串。`status` 复用 `TaskInfo.state` 的 `new`、`running`、`waiting_for_me`、`done`、`failed`、`cancelled`。已结束的任务仍保留，重开后只占一行。查询按[项目归属](../architecture/workspace-and-records.md#project-worktrees)核对登记路径、Git 公共目录和分支，不接受客户端指定目录，不扫描外部 `roots` 或直接对话。

- `path` 是核验后的实际工作树路径，仅供展示和复制。`branch` 为实际分支名，按 `repo.branch`、`repo.meta_branch` 或 `task/<任务>` 核对，不能从目录名推导。`path,branch,head` 均为字符串。已有提交时 `unborn=false`，`head` 为完整提交 ID，`committed_at` 为该提交带时区的 RFC 3339 时间字符串。三类工作树均按实际状态判断，只有确认分支尚无首次提交时才返回 `unborn=true`、`head=""`，省略时间并继续统计文件。正常初始化后主分支和资料分支已有提交，尚无首次提交通常只见于任务分支。读取失败不能推断为 `unborn=true`。
- `changed` 是非负整数，统计含未跟踪文件的未提交路径数，排除忽略项，同一路径只计一次。主工作树 `changed` 统计 `public/`，与 `public_changes` 一致。另用 `tools_changed` 单列 `tools/` 的路径数，`tools_path` 为实际工具目录。运行期间工具目录不可用时改为 `tools_error` 文本，公共区独立展示。资料工作树按 `teams/meta_changes` 的范围排除 `memory/`。任务工作树与 `tasks/worktree_status.changed` 一致，包括任务档案。列表不返回文件内容、提交说明或差异。
- 单行失败保留该行和已核实字段，`error` 为 `{code:string,message:string}`。工作树缺失、归属不符、状态读取失败时，`error.code` 分别用 `worktree_missing`、`worktree_mismatch`、`status_failed`。运行期间 `main/public/` 缺失时主行返回 `public_missing`，不影响其他行。变更数未知时省略 `changed`，只有确认无变更才填 0。
- 「已结束仍有改动」统计 `done`、`failed`、`cancelled` 中 `changed>0` 的任务数。未读完全部页或有终态任务状态读取失败时，总数标为未知，可另报已确认数和已加载范围。筛选不改变统计。
- 查询不改变仓库或任务状态。文件跳转沿用[文件读取边界](#workspace-file-boundary)。规则编辑使用[项目规则接口](#role-api)，资料提交仍经 `teams/meta_changes` 与 `teams/commit_meta`。任务差异、提交及发布走原[任务接口](#设置与提交)，总览不提供额外写操作。

<a id="project-programs"></a>

## 项目工具文件

仅用户可用。均要求有效项目并复核 `main/` 归属。通用文件接口与 Agent 工具不因此获得任何读取权限。

| 方法 | params | result |
|---|---|---|
| `teams/tools` | `{team}` | `{path,files:[{path,size,executable,shadows}],truncated}`。根路径为目录绝对路径，文件路径相对于 `main/tools/`。最多列 2000 个文件。`shadows` 标记与系统可执行程序重名 |
| `teams/tool_read` | `{team,path}` | `{path,size,executable,revision,text?}`。`revision` 绑定内容与执行位。二进制或超过 1 MiB 的文件不返回正文 |
| `teams/tool_write` | `{team,path,previous,text?,base64?,executable?,remove?}` | `{path,removed}`。创建用空 `previous`，修改和删除需原 `revision`。`text` 与 `base64` 二选一，解码后最多 1 MiB。可只改执行位。`remove=true` 不传正文或执行位 |
| `teams/tool_changes` | `{team,paths?}` | 与资料预览同形，仅 `tools/`，提交预览和确认的路径均相对 `main/`，带 `tools/` 前缀 |
| `teams/commit_tools` | `{team,paths,preview,message}` | `{commit}`，只提交核对过的本机工具文件，写 `tools_committed`，不推送 |

目录仅接受普通文件和目录，拒绝点号目录分量、绝对路径、越界、链接和特殊文件。修改前复核版本冲突。提交确认包含分支、父提交、所选路径、内容与可执行位，保留其他暂存内容。命令行入口为 `banzi teams tools <team>`、`banzi teams tool-changes <team> [--path tools/...]` 和 `banzi teams commit-tools <team> --path tools/... --preview <值> --message <说明>`。配置登记和文件落盘独立，文件存在不会赋予调用资格。

## 文件读取与目录边界

`workspace/browse` 只给普通文件返回字节数 `size`。目录至多返回文件系统枚举到的前 2000 项，按名称排序；只有发现第 2001 项才返回 `truncated: true`。读取元数据时已经消失的条目会被跳过，仍计入扫描上限。其他 I/O 错误照常返回。

`files/read` 从字节 `offset` 开始，遇跨段 UTF-8 字符时保留给下一页。按响应的 `next_offset` 续读，直到 `truncated: false`。从字符中间起读、非法 UTF-8、文件末尾残缺字符或包含 NUL 的分段返回 `-32602`。

restart 令 daemon 退出,由服务管理器重启;drain 会拒绝新轮次,等待活动会话空闲,期间仍可回答待处理项。设备链接为 `banzi://add?url=…&token=…`,url 使用标准查询参数编码。接受 ws/wss/http/https,后两者规范化为 ws/wss;拒绝缺少主机、含用户名密码或 fragment 的地址。校验失败不创建设备。

<a id="workspace-file-boundary"></a>

### 独立工作区的文件读取边界

[新工作区布局](../architecture/workspace-and-records.md) 区分任务根和实际工作目录。`TaskInfo.task_dir` 指向 `tasks/<任务>/`。普通成员的 `SessionInfo.cwd` 和已启动分派的 `AssignmentInfo.cwd` 指向 `tasks/<任务>/homes/<成员>/`，带队人会话的 `cwd` 仍为任务根。工作目录只决定相对路径的起点，不扩大访问权限。

例如，普通成员在自己的目录中使用 `../../shared/report.md` 访问交付文件。上报、交接、看板和客户端文件定位统一使用相对于任务根的 `shared/report.md`，只按 `task_dir` 解析一次。客户端不得将成员的 `cwd` 当作任务根，也不能将含 `..` 的本地访问路径当作交付引用。

用户客户端的 `workspace/browse` 与 `files/read` 共用以下服务端规则。

- **允许根**　仅开放项目公共资料 `main/public/`、对应的 `tasks/<任务>/`、直接对话的 `direct-workspaces/session-<随机>/` 及已登记外部 `roots`。直接对话从独立空目录开始，不创建 Git 仓库或工作树。只开放对应工作目录，不将 `main/`、`tasks/` 或 `direct-workspaces/` 父目录整体授权。
- **排除优先**　所有根一律排除 `.git` 文件、目录、Git 管理区和对象库，以及 banzi 的 `meta/`、`runtime/`、`cache/` 等私有区域。[记忆工作台](#memory-target)同样排除整个 `teams/<team>/memory/` 和管理员临时目录。对请求路径、列表项和解析后的实际目标都执行检查。任意路径分量为 `.git` 时拒绝，包含任务工作树的指针文件和 `main/.git/` 中的资料分支对象。别名、符号链接或重叠的外部父根不得扩大范围。即使外部根包含 `main/`，主工作树中也只允许访问 `public/` 下的公开资料。列举父目录时先过滤受限项，再计算可见列表和截断标志。直接请求受限文件或目录时拒绝读取或列举。
- **任务档案**　用户可查阅对应任务的 `.banzi/`。管理员讨论和 Dreaming 不回填任务。用户审阅原任务草稿或发布成果时按[原工作轮次写档](../architecture/workspace-and-records.md#5-从创建到归档)，不自动重开任务或提交 Git。
- **带队人**　专用只读工具 `workspace_list` 和 `workspace_read` 接收 `{scope,path?,offset?,limit?}`。`scope` 为 `task` 或 `public`，`path` 相对于对应目录。`workspace_list` 省略 `path` 或传入 `""`、`"."` 都表示列举该范围的根目录。目录项的 `symlink` 标记链接本身，越界链接不出现在列表中。工具按会话所属项目组和任务单独校验，只允许公共资料、当前任务的 `AGENTS.md`、`homes/` 和 `shared/`。同样排除 Git 管理数据和私有区域，并禁止读取 `.banzi/` 或其他任务。工具不能直接沿用用户客户端白名单。

## ACP 投影

[用量投影](event-model.md#33-计划设置与用量)保留引擎报告的 Token 统计。有完整窗口数据时发送 `usage_update`，否则用文本显示。`session/prompt` 成功应答的 `_meta` 可包含本轮原始统计 `turn`、本轮 `usage` 与会话 `session_usage`。读取 `reference_cost_usd` 可获得折算费用。引擎上报的 `cost_usd` 和 `session_cost_usd` 单独保留。

`banzi acp --team <team> [--member <member>] [--task <task>]` 提供 ACP v1 stdio。使用 `--task` 时必须指定 `--member`，创建分派先读取当前 `cycle`，编辑器的历史会话不会跨次复用。支持 initialize、session/new/load/list/prompt/cancel/set_mode。编辑器 cwd 不覆盖登记目录。权限投影为 request_permission;问题以文本展示并接受下一条 prompt 回答。断线最多重连60秒,恢复日志但不重发未知送达的 prompt。尚不声明 elicitation、subagents 或客户端 fs/terminal 能力。关闭的直接会话可加载记录;再次 prompt 时核对目录和名额后恢复原线程,无法 resume 时带历史摘要启动。任务会话需先 tasks/recover。普通成员直接对话沿用[角色配置的 `mode`](../ops/configuration.md)，未指定时为 `full-access`。具体执行与审批能力由适配器和生效策略决定。

## 工具和 CLI 补充

CLI 的 `assign`、`finish`、`fail`、`cancel` 在未指定 `--expected-cycle` 时只作用于第 1 次工作。重开后须明确给出当前值。先从 `tasks status` 核对当前序号、档案提示和历次结论。已完成任务还显示重开阻塞原因、历史待核查投递与本任务的累计限额。

```sh
banzi tasks status t_1 --json
banzi tasks reopen t_1 --expected-cycle 1 --reason "补测移动端"
banzi tasks add-requirement t_1 "补测移动端" --expected-cycle 2 --done-criteria "附复核结果"
banzi tasks prompt-member t_1 dev "请先检查原文件" --expected-cycle 2 --idempotency-key t1-2-dev-1
banzi tasks worktree-changes t_1 --path shared/report.md --json
banzi tasks commit-worktree t_1 --expected-cycle 2 --path shared/report.md --message "Save report" --preview "$PREVIEW"
banzi tasks publish t_1 shared/report.md reports/report.md --expected-cycle 2 --json
banzi tasks publish t_1 shared/report.md reports/report.md --expected-cycle 2 --preview "$PUBLISH_PREVIEW"
banzi tasks check-archive t_1
```

`PREVIEW` 与 `PUBLISH_PREVIEW` 分别取自用户核对过的变更预览和发布预览。`check-archive` 只在需要核对档案时执行。

`tasks/create`、`tasks/settings`、模板和 `TaskInfo` 使用 `memory:{blocks?,refs?:[{block,key}]}`。省略 `blocks` 继承允许范围，空数组禁用。建任务时保存模板上限。手动分派和带队人派发可传 `memory_refs:[{block,key}]`。引用按实际接收方核对，不扩大挂载、位置、模板或任务限制。

查阅与写稿使用[记忆工具](#查阅引用与提议)。工具按会话位置提供。用户通过 `banzi memory --help` 查看专用命令，复杂操作可用 `banzi memory request <操作> <JSON对象>`。操作名用短横线，如 `curator-preview`、`refresh-baseline`、`merge-preview`。

业务事件 `config_changed.data` 为 `{generation,ok,error,broken_teams:[{team,errors}],restart_required:[field]}`;全局配置失败不替换快照,因此 generation 不变。成功重读影响后续分派和工具请求，监听地址仍需重启。[目标设计](#role-api)由用户主动替换运行实例。配置快照发布后广播 `daemon/config_changed`，通知载荷与 `ReloadOutcome` 相同。

用户通过 `tasks/cancel_tool` 或 `banzi tasks cancel-tool r_1` 取消命令请求。成员收到取消结果，其他排队请求继续执行。传 `c_1` 可取消委派请求。重复取消或已完成时返回状态错误。

常用 CLI 查看命令默认输出可读文本,脚本使用全局 `--json` 获取完整结果(例如 `banzi --json status`、`banzi tasks status t_1 --json`)。`status --watch` 每次显示一个完整快照;ACP、MCP 和 `sessions log --raw` 保持各自格式。设备示例:`banzi devices add phone --url wss://banzi.example.com/`;配置了 gateway.public_url 后可省略 --url。首版提供完整链接,没有内置二维码渲染。

<a id="memory-target"></a>

## Memory 工作台

工作台使用下列用户方法，Agent 工具名以 `memory_` 开头。[设计与验收](../memory/design.md#implementation) · [Web 操作](../ui/web-guide.md#memory-workbench) · [示例](../playbook/memory-blocks.md)

### 调用与冲突

- `memory/…` 是工作台用户 RPC。`memory_…` 是 Agent 工具，身份取自真实会话。访问正式内容时核对项目组、位置、有效挂载和来源绑定。本组用户仍可查阅失去目标授权的本组草稿，不能凭草稿读取最新正式内容或继续向原目标归档。不可见对象与不存在的对象统一返回不可用（`-32003`），不泄漏标题、命中数或路径。
- `preview_token` 是服务端签发的预览凭据，限定项目组、操作、输入与已展示版本。确认时重验权限和内容，过期凭据不可执行。已完成的归档确认可重取回执，不能重复写入。编辑或切换目标须重新预览。冲突返回 `-32004`，`data.reason` 区分 `revision_changed`、`entry_changed`、`binding_changed`、`preview_stale`、`session_changed`、`turn_changed`、`busy` 或 `request_conflict`。仅向有权用户返回可见的新版本和差异。
- 缺少必填项或操作组合无效用 `-32602`，无操作权限用 `-32005`，超限用 `-32006`。批量确认的独立结果逐项给出，不能因部分成功重放整批。

### 查阅、引用与提议

服务端统一解析用户输入、系统提示词、项目规则、模板、任务、分派和委派中的 [`@memory:` 引用](../memory/design.md#reference)，与 `memory.refs`、`memory_refs` 和工作台选择合并。实际投递时按接收位置重新校验，参考区与确认发送的原文分开。历史、工具输出和记忆正文不触发再次注入。

| 方法 | 参数与返回 |
|---|---|
| `memory/blocks` | `{team,member?,task?}` 返回 `blocks,mounted,available,registry,matrix,drafts,curator,unresolved,revision,global_revision`。有效块按挂载顺序给出。指定 `member` 或 `task` 时只返回有效范围内的 `blocks,mounted`，不含管理信息。未指定位置与任务时，`matrix` 列出各组的挂载和管理员可读、可提议范围。`curator` 为本组管理员的 `{id,engine,model,memory_blocks}` 摘要，未配置时为 `null`。两个修订号分别用于组配置和全局配置 |
| `memory/describe` | `{team,block,member?,task?}` 返回单块状态及 `rules,missing_rules,match_version,match_enabled,match_error`。未指定位置和任务时，Git 来源还返回 `binding,sync,pending,can_initialize`。本地副本尚不存在时 `writable=false`，`can_initialize=true` 表示可申请新分支初始化预览。缺少 `MEMORY.md` 时使用登记简介，不代写只读来源 |
| `memory/branches` | `{team,url}` 查询远端分支名，返回字符串数组。不会切换分支 |
| `memory/register` | `{team,revision,block,source,description,inject?,path?,url?,branch?,access?}` 使用全局修订号登记。`directory` 用 `path`，只读。`git` 用 `url,branch`，`access` 可取 `read_only`、`propose`。保存成功返回 `null`，另行挂载 |
| `memory/mounts` | `{team,revision,blocks}` 用项目组修订号保存完整顺序，`[]` 禁用。保存成功返回 `null` |
| `memory/configure` | `{team,block,revision,match_version?,authority?}` 以全局配置修订号确认[对象映射](../memory/design.md#recall)，返回 `{revision,match_version,match_enabled}`。`match_version=null` 停用。确认绑定该块来源与声明版本，任一变化即失效，无效映射不影响普通查阅。独立设置 `authority`，省略字段保留，传 `null` 清除 |
| `memory/browse`、`memory/search` | `{team,member?,task?,block?,query?,tags?,prefix?,cursor?,limit?,banzi_archived?}` 返回 `{items,total,counts,incomplete,next_cursor}`。`incomplete` 列出本次未能完整读取的可见块，其他块照常返回。`counts` 为可见块已读到的有效条目数，`total` 为筛选后总数。每页至多 50 项。`#标签`、`tag:标签` 与 `tags` 合并后须全部命中。默认排除废弃条目，传 `banzi_archived:true` 仅查废弃条目 |
| `memory/read`、`memory/history` | 用户按 `{team,block,key,commit?}` 读取当前或指定提交中的版本，保留位置筛选。返回 `entry_version,commit,content,banzi_archived` 等。显式引用标明已废弃，不自动注入旧正文。单篇超过 256 KiB 时按键读取返回 `-32006` 和 `data.reason=too_large`，目录可提示超限，需在来源拆分，不签发读取凭据 |
| `memory_list`、`memory_describe`、`memory_search`、`memory_read` | 分别列块、查说明、分页搜索和读全文。单读传 `{block,key}`，批读传 `{items:[{block,key}]}`，每次 1–5 项，合计至多 256 KiB。沿正文引用可附 `via:{block,key}`，服务端核对本轮已读来源版本和实际关联。每次访问按[参考事件](event-model.md#memory-reference)记录 |
| `memory_propose` | 按下文候选格式提交，返回 `{proposal_id,revision,status}`。普通 Agent 仅在用户明确要求的当前对话或获授权分派中提交，只获本次回执。管理员仅按用户发起的整理操作提交。带队人无此工具。服务端绑定真实用户消息或确认过的交付要求，核验完整读取基线。消息 ID 只证明来源，语义由当前 Agent 理解 |
| `memory_draft_list`、`memory_draft_read`、`memory_draft_diff` | 仅本组管理员可查本次授权范围内的待审稿。列表可按 `task,cycle` 筛选，按 `proposal_id` 取正文、依据、基线或差异。可提议合并、拆分，保留源稿和派生关系。不能查已采纳原稿、批准、丢弃、推送或改配置 |

### 项目组草稿与发布

**候选与基线。** `candidate` 含 `block,operation,content,evidence,public_evidence?,scope?,tags?,uncertainties?`，正文上限 64 KiB。更新时省略 `tags` 保留原值，`[]` 清空，显式列表替换。`create`、`revise`、`deprecate`、`restore` 使用 `key`，`rename` 使用同块的 `from_key,to_key`。新建和改名的目标键必须空闲。操作已有条目时携带源条目的 `entry_version`。废弃写入 `banzi_archived: true`，保留原键。只有显式 `restore` 能恢复并附带修订。单纯切换状态时可省略正文，沿用原文。手选依据可附 `session,messages`，限本组同一会话的 1–20 条可见消息。

**编辑与删除字段。** 编辑待审稿时，省略 `content`、`scope`、`public_evidence`、`tags` 会沿用当前草稿修订的值。`scope` 和 `public_evidence` 用空字符串显式清除，归档时也从 YAML 移除该字段。`null` 与省略相同。来源中重复的同一稿、同一修订只保留一次，遇到同稿不同修订时仍报告冲突。

**敏感提示。** v39 为草稿摘要、草稿详情、用户保存和刷新基线回执增加 `sensitive:boolean`，表示本修订的候选或依据可能包含凭据。归档与合并预览的 `publication.files[].sensitive` 单独检查将写入的路径和最终文件内容。提示不回显命中片段，不改变普通 Agent 的投稿回执，也不代替用户核对。

| 用户方法 | params | result 与约束 |
|---|---|---|
| `memory/inbox_list` | `{team,status?,task?,cycle?,member?,block?,key?,entry_version?,query?,after?,before?,inspect?,cursor?,limit?}` | `{items,total,next_cursor}`，默认 `pending`。`inspect:true` 附当前页的冲突提示。列表只返回摘要与来源定位。`after,before` 是带时区的 RFC 3339 时间，含端点。`discarded` 按丢弃时间倒序，`query` 搜索草稿 ID 和保留的来源编号或成员，`block,key,entry_version` 不适用，指定时返回 `-32602`。按 `block,key,entry_version` 反查正式版本时，只列本组已采纳来源的 `proposal_id,revision`，含部分采纳，不限当前草稿状态 |
| `memory/inbox_read` | `{team,proposal_id,accepted_revision?}` | `pending` 返回候选、依据、`revision`、`previous`、`entry_version` 和来源。`closed` 或指定采纳修订时，仅向本组用户返回已采纳原稿、依据、基线、审阅记录与正式版本。`discarded` 仅返回操作记录 |
| `memory/inbox_save` | `{team,candidate,proposal_id?,expected_revision?,sources?}` | `{proposal_id,revision,status,entry_version,sensitive}`。首次保存创建待审稿。编辑须同时给出 ID 和预期修订号，生成新修订，保持目标和基线。派生候选的 `sources` 逐稿核对 `proposal_id,expected_revision` |
| `memory/inbox_diff` | `{team,proposal_id,expected_revision}` | 返回 `{previous,latest,draft,entry_version,changed,merged,conflicts}`。`entry_version` 属于最新正式条目。系统用原基线、最新正文和草稿生成文本三方合并候选。缺少共同基线时不合并。查看或编辑不推进基线 |
| `memory/refresh_baseline` | `{team,proposal_id,expected_revision,entry_version,content,target?,operation?}` | 用户确认已解决的合并或手改结果，重验目标、最新版本和草稿修订号，返回 `{proposal_id,revision,status,entry_version,sensitive}`。以最新正文为新基线，生成新修订，仍待审。归档须另行预览 |
| `memory/inbox_preview` | `{team,items}` | 每项为 `{proposal_id,expected_revision}` 或用户直接维护的 `{candidate}`。返回 `{items,preview_token?}`，含选中目标、基线、变更组、完整 Diff、共享范围、待发布文件和提交说明。每组首项提供完整的 `publication,diff`，同组按 `group` 关联。每项的 `retained` 给出本次核准版本留在本组的来源、依据和待核实事项，不能写入共享内容。冲突项列明原因，不签发可覆盖冲突的凭据 |
| `memory/inbox_archive` | `{team,preview_token}` | 按已选集合确认[本地归档](../memory/design.md#archive)。返回 `{items:[{proposal_id?,revision?,result,archived,commit,push_state,reason?}]}`。`result` 区分 `applied`、`conflict`、`failed`、`skipped`。同组依赖变更一起处理，失败保留待审稿 |
| `memory/inbox_discard` | `{team,proposal_id,expected_revision,remaining_only?}` | 未采纳的待审稿明确丢弃后返回 `{proposal_id,status:"discarded"}`，清除正文、依据、基线与副本，仅留操作记录。部分采纳的源稿只能显式传 `remaining_only:true` 放弃余项，状态转 `closed`，保留已采纳快照 |

**改投与部分采纳。** 用户在 `memory/refresh_baseline` 显式指定 `target:{block,key}` 与 `operation` 改投可写目标。新键按 `create` 传 `entry_version=null`，重验键空闲。新建遇同键时先完整读取，再明确将 `create` 转为 `revise` 并提交读回的版本，废弃键只允许恢复。保留本组来源，重算授权、基线及共享范围，旧预览失效。合并拆分逐项回执，丢弃子稿不关闭父稿。源稿未覆盖部分留待用户处理，见[草稿状态与留存](../memory/design.md#draft-lifecycle)。

**发布与留存。** 预览固定来源绑定、共享组、各稿修订号、条目版本、内容与所需分支状态。已采纳原稿、依据与基线只进本组 `archived/`，审阅记录只进 `decisions/`。通用文件接口、普通 Agent、其他挂载组及共享 Git 均不能读取本组私有材料。对记忆草稿、人工编辑或归档命中敏感信息特征时至多提示，照常受理，不改写正文，无白名单或附加确认。私有引用校验与[档案脱敏](event-model.md#memory-reference)仍独立执行。

收件箱独立于引擎权限待办。审阅只接受版本明确的草稿与预览，不提供直接覆盖、全局草稿审批或 `attention/answer` 审批路径。

### Git 同步与推送

仅对有权操作的 Git 来源开放。`archived` 表示本地归档已完成，`commit` 是本地提交 ID 或 `null`。`push_state` 取 `not_applicable`、`pending`、`pushed`、`failed`。本地归档不触发推送，远端分叉由 `sync_state` 单独表示。

| 用户方法 | params | result 与约束 |
|---|---|---|
| `memory/initialize_preview` | `{team,block}` | 核对可写 Git 新分支和初始 `MEMORY.md`，给出绑定、挂载组、文件内容、提交身份、`sensitive` 和 `preview_token` |
| `memory/initialize` | `{team,block,preview_token}` | 确认后创建本地初始提交，另行推送 |
| `memory/fetch` | `{team,block}` | 返回 `{binding,local,remote,sync_state,error?}`，状态为 `up_to_date`、`ahead`、`behind`、`diverged` 或 `unavailable`。只在可安全快进时更新检出。分叉保留双方历史，失败保留缓存 |
| `memory/merge_preview` | `{team,block,local,remote,resolutions?}` | 返回 `{base,local,remote,diff,conflicts,publication,preview_token?}`。普通文本冲突按 `resolutions:[{path,content}]` 提交解决内容并重新预览。复杂冲突提示外部处理。未解决时无确认凭据 |
| `memory/merge` | `{team,block,preview_token}` | 确认合并结果与 Merge Commit 说明，重验绑定、两端提交和完整文件集合，返回 `{commit,push_state}`。不自动 rebase 或推送 |
| `memory/push_preview` | `{team,block}` | 返回 `{binding,commit,remote,commits,diff,shared,sensitive,preview_token}`，展示该分支全部待推提交和差异。`sensitive` 检查待推提交的历史变更，命中为 `true`，未命中为 `false`，无法完整检查时为 `null`（例如二进制变更或单行超过 1 MiB）。首次推送时 `remote=null` |
| `memory/push` | `{team,block,preview_token}` | 单独确认后重验本地提交及预期远端引用，返回 `{commit,push_state,remote,error?}`。拒绝强推。推送失败保留本地提交和归档结果，远端变化后重新核对[同步状态](../memory/blocks-and-git.md#2-独立-git-记忆源与分支隔离) |

### 管理员会话与普通任务

工作台按组使用专用入口。每组至多一个活动 `memory_curator` 会话和一个运行实例。`expected_session` 必填，首次尚无活动会话时传 `null`。服务端按项目组串行核对当前会话，旧窗口不得向新会话投递。未配置管理员仍可检索、投稿和人工审阅。

| 用户方法 | params | result 与约束 |
|---|---|---|
| `memory/curator_get` | `{team}` | 返回 `configured,session,turn,turn_id?,request_id?,last_seq,stopping?,progress?,drafts?,suggestion?,suggestion_id?,archive_error?`。无活动会话时 `session=null`。查询不启动实例，不返回过往列表。同一轮同一任务建议的 `suggestion_id` 固定，供确认建任务时生成幂等键 |
| `memory/curator_preview` | `{team,expected_session,action,refs?,materials?,content?,read_blocks?,propose_blocks?,authority?}` | `action` 为 `send` 或 `dreaming`。返回 `{included,refs,materials,content,read_blocks,propose_blocks,excluded,authority,preview_token?}`，固定接收位置、可发送文字、引用、材料及读取和提议范围。Dreaming 按选择枚举整块或目录并固定条目版本，用户选 `authority:true` 才允许在本批读取已配置的[本地快照](../memory/design.md#authority)，不接收任意路径 |
| `memory/curator_send` | `{team,expected_session,content,preview_token?}` | `content` 为用户确认的消息块。含引用或所选材料时附预览凭据。校验通过才按需启动，返回 `{session,delivery_id}`。按投递账本确认送达 |
| `subscribe`、`unsubscribe` | `{resource:"memory_curator:<team>:<session>",cursor?}` | 仅对本组当前运行实例订阅 `sessions/event`，用会话 `seq` 续订，首次可从 0 读取本次会话。游标超过末尾时返回 `-32602`，客户端丢弃旧序号和展示内容，核对当前实例后从 0 重新读取。取消订阅省略游标。关闭后不可重订 |
| `memory/dreaming` | `{team,expected_session,preview_token,request_id,content?}` | 用户确认后在当前管理员会话发起[手动 Dreaming](../memory/design.md#dreaming)，无会话时按需启动。`content` 为用户确认的补充消息块，按发送规则核对。返回 `{session,request_id,accepted:true}`，受理不代表完成 |
| `memory/curator_stop` | `{team,expected_session,expected_turn_id?,request_id?}` | 普通轮次须传 `expected_turn_id`，Dreaming 须传该批 `request_id`。不匹配即拒绝。返回 `{session,turn}`，实际停止前仍按忙碌处理，停止后拒绝迟到投稿并保留已入箱草稿 |
| `memory/curator_new`、`memory/curator_close` | `{team,expected_session}` | 忙时拒绝，先等待或显式停止。结束旧会话并确认[脱敏档案](event-model.md#memory-reference)完整才切换。分别返回 `{session}` 和 `{session:null}`，新会话从空上下文开始 |
| `memory/reviews` | `{team,block,key?}` | 列出本组当前绑定下的核实记录，含 `key,entry_version,checked,verified,reason?`。仅用户主动选用[权威快照](../memory/design.md#authority)执行核实 |
| `memory/reconcile` | `{team}` | 核对写档失败的管理员会话和未确认的本地发布，返回 `{items,unresolved}`。分支已推进但工作树或暂存区不一致时，报告预期提交和未核实的相对路径。保留现场，不重发消息、重放写入或推送 |

`materials` 为定位数组。`summary` 使用 `task,cycle`，`report` 另带 `assignment`，`messages` 使用 `session,messages`，`draft` 和 `conflict` 使用 `proposal_id,expected_revision`。有任务来源的材料同时带 `task,cycle`。`git_conflict` 使用 `block,local,remote,path,index`，`index` 从零开始，仅提取已获取版本中的指定冲突段。服务端核对原位置、任务和接收方范围，最终投递前重验指纹。

管理员额外使用 `memory_dreaming_list` 按 `cursor,limit` 分页，`memory_dreaming_check` 按 `block,key,entry_version` 记录本轮已经完整读取的检查项，可附 `insufficient,investigate`。`memory_suggest_task` 只接受 `title,prompt,refs,deliverables`，不创建任务。

- **范围预览。** 手写和选择的引用均按接收位置核验。预检只送引用与定位，未发送原稿留在编辑区。单项无权时阻止发送。批量排除时只将可发送文字与剩余清单交用户核对，按最终内容取得预览凭据。服务端重新解析最终消息，若有未核对引用或发送前范围变化，退回核对。`materials` 只含用户选取的摘要、报告、草稿、消息或冲突片段的定位，有任务来源时带 `task,cycle`。
- **同组一次一批。** 幂等只在当前活动会话内有效。过期会话与令牌一律拒绝。有效令牌重发时先核对原 `request_id`，包括首次提交携带 `expected_session=null` 的情况。同参返回原受理结果，参数变化拒绝。新请求再核对当前会话，遇忙拒绝，不排队。
- **逐项处理。** 读取、入箱与汇总时复核授权、绑定和清单版本，变化项跳过。分别报告已查、未查、已变化跳过的数量，另标证据不足或需调查项。进度只在活动会话显示。停止、关闭或中断后仅保留脱敏 NDJSON、已存草稿及独立业务记录。不单独持久化受理回执或进度，不续跑或恢复。
- **会话边界。** 管理员不复用普通 `direct`、任务成员或带队人。通用 `sessions/*`、普通会话订阅、ACP、投递重发和恢复入口均不开放管理员历史。断线只能重订仍在运行的实例。用户结束、回收、异常退出或 daemon 重启后旧会话失效，未发送内容和上下文不转移。普通直接对话沿用原恢复规则。
- **任务边界。** 任务看板仅有普通卡片。管理员、待审稿与 Dreaming 不阻塞任务结束、重开、发布或归档。审阅任务来源草稿时只按原任务和 `cycle` 回填[必要业务事件](event-model.md#memory-reference)。用户确认管理员拟定的调查说明后，调用 `tasks/create` 并传同一次确认的 `idempotency_key`，重复确认只返回原普通任务。沿用普通派卡和报告流程，管理员不能建任务、派卡或委派，也不自动接收报告。
