# banzi 协议接口文档

协议版本 **37**（`src/api/mod.rs::PROTOCOL_VERSION`）。客户端与服务端使用相同版本。相关设计：[会话事件模型](event-model.md) · [任务看板与编排](../architecture/orchestration.md) · [适配器文档](../adapter/README.md) · [fake 测试环境](06-fake.md)。

> **版本范围**　从连接握手到「工具和 CLI 补充」均描述线上 v37。[Memory 正式设计的目标契约](#memory-target)单列在文末，尚未上线。

## 连接、身份和错误

本机 Unix socket 每行一个 JSON-RPC 2.0 帧;WebSocket 每个文本帧一个 JSON。请求带 `id`,响应复用它;通知没有 `id`。全部字段统一采用 banzi 自研 schema(snake_case),完整事件定义见[会话事件模型](event-model.md)。

输入单帧上限 **16MiB** UTF-8 字节(socket 不含 LF,CRLF 的 CR 计入;WebSocket 按重组后的完整消息)。超限或无效 UTF-8 关闭该连接,不继续解析尾部。客户端读取 daemon 应答、ACP/MCP stdin、引擎输出采用同一上限;大记录应分页读取。

连接后先调用 `hello`:

```json
{"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol":37,"client":{"name":"banzi-android","version":"0.1.0"},"token":"设备令牌"}}
{"jsonrpc":"2.0","id":1,"result":{"server_id":"服务端持久ID","version":"0.1.0","protocol":37,"device":"phone","capabilities":["teams","sessions","attention","tasks","board","memory","memory_blocks","files","breakers","skills","prompts"]}}
```

本机不需要 `token`,身份为 `local`;WebSocket 必填设备令牌。设备令牌只在创建时返回一次,服务端保存哈希。`server_id` 变更时客户端不能沿用旧游标。服务能力表示接口已接线,运行中会话的引擎能力见 `SessionInfo.capabilities`。转接程序在本机通过 `mcp:{session,token}` 握手,随后只能调用 `mcp/message`。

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
| `session:s_1` | 会话内 `seq` | `sessions/event`:未合并的顺序增量事件 |
| `attention` | 独立持久通知流 `cursor` | `attention/added`、`attention/resolved`:当时完整对象快照附 `cursor` |
| `task:t_1` | 全局业务事件 `seq` | `tasks/updated {task,cursor}`:变化提示,重新 `tasks/get` |
| `board` | 全局业务事件 `seq` | `board/updated {cursor}`:变化提示,重新 `board/get`,每连接最多每秒一条 |

省略游标仅接收订阅之后的变化。指定游标补发其后的记录,未来游标报参数错误。task/board 通知允许合并,不代表每条业务事件。四种资源的游标不能互换;尤其 attention 不使用业务事件序号。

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
| `sessions/models` | `{session}` | `{supported,set_model,set_thinking,models:[{id,label?,thinking_levels?,default_thinking?,context_window?,max_output_tokens?}]}`，按会话所属成员和当前引擎配置查询。`thinking_levels` 省略或为 `null` 表示未知，`[]` 表示明确不支持推理级别，非空数组列出可选值。无枚举能力时返回 `supported=false` 和空列表 |
| `sessions/prompt` | `{session,content:[PromptBlock],allow_fresh?,expected_assignment?}`(文本/附件块见[会话事件模型](event-model.md)) | `null`;接收/排队成功,不是模型完成 |
| `sessions/cancel` | `{session}` | `null`;取消当前轮次 |
| `sessions/close` | `{session}` | `SessionInfo`。仅直接对话可手动关闭。关闭后归档只读历史、推进 `generation` 并围栏旧投递。 |
| `sessions/reopen` | `{session}` | `SessionInfo`。仅直接对话支持空闲时新开。任务成员按任务复用会话。 |
| `sessions/set_model` | `{session,model}` | `null` |
| `sessions/set_mode` | `{session,mode}` | `null`;系统强制的角色限制仍有效 |
| `sessions/set_thinking` | `{session,thinking}` | `null` |
| `sessions/rename` | `{session,title}` | `null` |
| `sessions/take_over` / `sessions/hand_back` | `{session}` | `null`;会话级控制权 |

SessionInfo 字段 `id,team,member,task,cycle,assignment,role,status,input_blocked,reopen_blocked,mode_reason,driver,taken_over,title,cwd,created_at,updated_at,activity,turn,last_seq,settings,capabilities?`（按任务隔离，`status` 为 `active/dormant/closed`）。`reopen_blocked` 表示此会话的轮次、角色或活动状态阻止重开。其他任务的同名成员不影响直接对话。`settings.mode` 为引擎实际启用的模式，`mode_reason` 提供已知的收紧原因。无关联对象的字段可为 null。`role` 为 `superagent/member/direct`;`driver` 为 `me/superagent/collab` 或 null。

`input_blocked` 非空时说明只读或需要恢复的原因。`dormant` 表示任务成员进程已回收。用户仍可向原会话发送消息。`expected_assignment` 可传当前分派 ID 或空串（无活动分派），若归属变化则拒绝。没有活动分派时，`assignment` 为空，费用记入总任务。需要用户决定是否丢弃原生上下文时，返回 `-32004` 和 `data.fresh_required=true`，此时尚未投递消息。仅在用户确认后重新提交原文并设置 `allow_fresh=true`。工作树和 banzi 会话 ID 不变。送达结果未知时仍须人工核查。

`settings` 包含已知的 `model`、`mode`、`thinking`。引擎启动时初始化，设置变化按字段合并，历史会话也可读取。`sessions/set_model` 和 `sessions/set_thinking` 仅在实例运行且会话空闲时接受非空值，成功后对该会话的下一轮生效。请求成功时，快照与会话覆盖一同记录引擎确认的实际值。切换模型引起的思考强度变化会反映在快照中。恢复同一会话时，用户已单独设置的字段采用确认值，其余字段继承 agent 默认配置。运行中的实例返回 `capabilities`（例如 `set_model`、`set_mode`、`set_thinking`、`cancel`），没有运行实例时省略。创建成功的响应和启动通知都包含启动后的快照。

会话快照可包含 `permission_modes: string[]`，表示当前运行实例在岗位限制下可选的权限模式。客户端只在 `capabilities.set_mode=true` 且列表非空时开放下拉。字段缺失表示未提供候选，空数组表示当前会话不可切换。两者均只读显示 `settings.mode` 和已有的 `mode_reason`。离线历史省略列表。候选与当前值来自会话实例，配置重载不会替换已运行实例的候选。

打开或重连会话时，用 `sessions/get` 初始化设置。随后按 `seq` 顺序处理新于快照 `last_seq` 的 `settings_changed` 会话事件，只覆盖事件中出现的字段。设置变更通过 `session:<id>` 订阅送达，不单独广播全局 `sessions/changed`。

`sessions/list` 与 `tasks/list` 均返回数组，按 ID 数字部分降序排列。`limit` 默认 100，有效范围 1–500。`before` 取上一页末项的完整 ID（如 `s_123` 或 `t_123`），该项不再返回。续页沿用相同筛选条件，返回不足 `limit` 项即结束；满页可继续请求，末页可能为空。错误的 ID 类型或超范围条数返回 `-32602`。CLI 的 `tasks list` 和 `sessions list` 默认读完所有页；指定 `--limit` 或 `--before` 时仅取一页。

```json
{"jsonrpc":"2.0","id":3,"method":"sessions/prompt","params":{"session":"s_1","content":[{"type":"text","text":"请检查当前目录"}]}}
{"jsonrpc":"2.0","id":3,"result":null}
```

## 项目组、任务与看板

任务使用[独立任务工作区](../architecture/workspace-and-records.md)，所有普通成员共用一个任务分支和索引。`workspace_mode = "legacy"` 仅用于识别原记录。部署前参阅[升级检查](../ops/configuration.md#升级到-v37)。

接口复用 `src/orchestrator/ops.rs` 的参数类型,工具和 API 共用同一编排实现。API 带 task,agent 工具由所属会话填入 task。所有任务操作都可能因状态/归属/限额被拒绝。

| 方法 | params | result |
|---|---|---|
| `teams/list` / `teams/check` | `{}` | TeamSummary 数组 / `{teams,engines}` |
| `teams/get` | `{team}` | TeamSummary |
| `tasks/create` | `{team,prompt?,driver?,template?,args?,title?,max_turns?,max_cards?,hint_dispatch?}` | TaskInfo。未指定的设置逐项取模板值或全局值 |
| `tasks/settings` | `{task,max_turns?,max_cards?,hint_dispatch?}` | 更新未结束任务，返回 TaskInfo。仅用户可操作 |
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

`TeamSummary.roots` 的每项包含 `name,path,max_access`。`repo` 返回 `url,branch,meta_branch,commands` 与公共资料的规范路径 `path`，只指向 `main/public/`。配置损坏时 `repo` 为 null，`roots` 为空。`members[]` 返回 `allow_delegate`、`add_dirs` 和 `role`。`add_dirs` 按登记名列外部范围，实际会话另按位置取得共享目录、公共资料和必要的只读技能。

`BoardPlan` 含 `revision,published,history,hold,reason,edit_blocked,paused,controls,preparing,phases`。`published` 是已派发卡片和记忆整理卡。待分派委派从 `TaskTree.delegations` 的 `pending` 项读取。修改排队卡时须提供读取时的版本。

`tasks/control_card` 校验当前 `board.revision`，并在同一事务内记录 `board_changed` 与最新版本。`card` 使用 `published[].card.key`，尚未绑定的请求使用委派 ID。绑定后沿用原键。

- `pause` 与 `resume` 不传 `card` 时暂停或恢复全板。传入时仅作用于指定卡。全板暂停期间单卡继续只对本次暂停有效。没有执行者时先编辑选人。
- `edit` 和 `edit_paused` 需指定卡片和非空 `brief`，可选 `member` 与 `done_criteria`。省略完成标准表示清空。前者保留暂停范围，后者设置独立暂停点。`preparing` 中的卡已经获得启动资格，和正在执行的卡一样，不能再暂停、编辑或改派。
- `paused` 为全板标志。`controls[]` 包含 `card,paused,released,brief,done_criteria,changed_at`，分别记录单卡暂停、单次放行与用户修改。可启动的前提为 `!control.paused && (!board.paused || control.released)`。驱动方式、成员占用、恢复和熔断仍单独检查。
- `phases[]` 按写入顺序给出 `{card,state,at}`。同卡下一条记录是上一段的终点。`approvals[]` 保留该任务权限请求与回执，按 `assignment`、`created_at` 和 `resolution.at` 从执行段中分离审批时间。`eligible_members` 列出任务模板范围内的普通成员，选择执行者时还应排除委派来源。

**v37 任务整理卡**的 `assignment` 为空，`curation_state` 为 `queued/starting/running/done/failed` 之一，`curation_session` 为会话 ID 或 null，`issue` 保留失败原因。普通卡两个整理字段均为 null。整理卡由用户通过 `memory/extract` 发布，或由已配置的来源复核根据 `review_task` 排入原任务，订阅原任务的 `board_changed` 事件可见 `action=extract`、`card`、`version`、`member`、`state`。

- `review_of` 引用本任务已完成的分派 ID 列表，在分派消息中提供报告与共享成果路径。`continue_of` 指向同成员的已结束分派。跨工作序号时只记录关系，保留当前工作文件。
- `TaskInfo.recovery_available` 表示存在可处理的恢复事项，`recovery_pending` 表示重启待确认。`tasks/recover` 仍须遵守人工暂停与待办要求。
- `board.edit_blocked` 给出看板暂不可派发的原因。批量操作逐卡调用 `tasks/assign`，每张卡独立返回结果。
- 成员上报保留工作树改动和索引。手动提交前用同一文件列表重新预览，带 `preview` 提交。提交记录保留在 Git 与本机 `task_commits` 中。
- 用户使用 `tasks/assign`，superagent 使用 `assign_card(member,request_id?,brief?,done_criteria?)`。直接派发须提供非空说明，约定 `brief` 首行为独立的一句动宾短摘要（建议 12–28 个汉字），次行起为完整执行说明；成员委派复用 `envelope.summary`，未启动卡编辑后客户端先合并最新 `controls[].brief` 再提取短描述。superagent 关联请求时可省略说明，使用原请求内容。手动模式下仅允许带队人在用户直接发起的轮次中派发。
- 卡片 ID 由系统生成。看板中按 `card.request_id` 关联请求，使用 `requester` 查来源分派的成员。直接派发取 `AssignmentInfo.created_by`（`me` 或 `superagent`）。`board.published` 中的 `assignment` 指向执行记录。未绑定执行的请求独立显示，避免重复计数。
- `tasks/update_card_brief` 仅对当前 `queued` 且 `session` 与 `started_at` 均为空的卡生效。传当前 `board.revision` 和完整的新说明、完成标准。省略或清空标准时删除原标准。修改更新卡片与分派记录，增加版本并写 `board_changed`（`action=edit`）。过期版本或已启动时拒绝覆盖。

daemon 重启后所有未结束任务进入 `waiting_for_me` 并置 `recovery_pending=true`。待确认期间允许用户回答问题或添加排队卡，暂缓启动和回送。未启动的任务也需要确认。业务成员意外退出时仅暂停该任务。恢复处理仍为 `interrupted` 的执行。`done/failed/cancelled` 三种任务终态均保留工作树。

`TaskTree` 返回 `task,board,eligible_members,approvals,assignments,sessions,deliveries,delegations,attention,cursor,requirements,completion_history,reopen_preview`。分派、委派、已发布卡、任务会话和 `tasks/trace` 里的任务事件都标注 `cycle`。任务外会话的 `cycle` 为空。`AssignmentInfo` 保留实际 `cwd` 和任务 `branch`，移除原有成员工作树的 `mode,workdir,merged,commit_sha`。

`TaskInfo` 返回 `id,team,task_dir,title,driver,state,wait_reason,recovery_pending,recovery_available,superagent_session,max_turns,max_cards,hint_dispatch,memory,card_count,cost_usd,wakeups,created_at,updated_at,ended_at,summary,workspace_mode,cycle,cycle_started_at,archive`。`archive` 含 `pending,error,warning`。待写入、正在等待流终态或写入出错时 `pending=true`。`error` 非空需人工核对。`warning` 用于提示不完整或已遮盖的输出。查看详情不会修复文件。

`AssignmentInfo.unreported` 标识空闲且没有上报终态或登记等待事项的分派。`AssignmentInfo.cwd` 是该分派会话的实际工作目录，未创建会话时为 null。成员通过 `report_task` 上报 `done` 后分派完成。每次分派（含续接）产生独立 ID，例如 `a_1`。

首次创建任务进入运行阶段时启动 superagent。重开只更新本机状态。旧会话 ID 可以查历史，不能用来发起本次工作。手动驱动下，带队人只在用户直接发起的轮次中派卡。

### 设置与提交

`max_turns` 和 `max_cards` 均为正整数，默认 50 和 20。单次分派可单独收紧轮次。配置重载保留现有任务的设置。更新任务写入 `task_settings_changed`。每次直接派发和每次投卡各计入 `card_count` 一次。取消不退还，已有请求绑定执行人不增加计数。达到上限时提示用户，禁止新卡，已受理的卡仍可继续。

`tasks/worktree_changes` 返回 `{task,cycle,branch,head,unborn,archive,files,ignored,paths,tree,preview,diff,truncated,blocked?,history,public_changes?,public_error?,publications}`。`files[]` 为 `{path,index,worktree}`，状态按 Git porcelain 表示。`ignored[]` 单列被忽略条目。`history[]` 为最近 30 条 `{commit,time,message}`，`publications` 为最近 30 次发布。首次提交前 `head=""`、`unborn=true`，以空树比较。未传 `paths` 或空数组时选中全部未忽略的变更，包括二进制普通文件。`AGENTS.md` 和 `.banzi/` 也列入预览。`diff` 最多 1 MiB，预览值覆盖完整选中版本。

用户改选路径后重新预览。确认时携带返回的 `paths` 和 `preview`。服务端在临时索引与临时对象库中核对内容、权限位、分支头和敏感信息。选中文件同时含暂存和未暂存改动时须先处理或取消选择。确认时先取得对应工作树的 `index.lock`。若有其他 Git 操作占用索引，拒绝提交并保留原锁。只把所选条目写入索引，保留未选中的暂存项与工作文件，不触发推送。原提交已记账时，同一请求返回已有提交。提交本身不会向本次提交的档案再写一条事件。

`source` 是任务根相对路径，例如 `shared/report.md`。`target` 相对于 `main/public/`，例如 `reports/report.md`。目标必须包含文件名，不接受绝对路径、开头的 `./`、父目录分量或以 `/`、`/.` 结尾的路径。预览、确认与发布记录统一折叠重复的 `/` 和内部的 `.` 分量。`reports//./report.md` 与 `reports/report.md` 视为同一目标，核对旧发布记录时也适用。

预览中的 `previous_sha256` 在新建时为空，可读文本最多返回 64 KiB。发布时再次核对源、目标、公共仓库与确认值，再写入该文件。公共区的 Git 提交由用户另行处理。v37 终态发布、任务整理与复核仍会更新任务档案。发布中断后使用 `tasks/check_archive` 核对公共文件。与确认过的摘要一致时只补记发布事件，仍为原版本时解除未生效操作，其他内容保留并报告冲突。核对不会写入公共区。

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
- v37 服务端以 SQLite 为准，排除任务整理卡、归档或工作区变更等在途操作，按 `state = done` 且 `cycle = expected_cycle` 条件更新。成功后同一任务进入 `running`，`cycle` 加一，保留原驱动和暂停状态，不自动唤醒。拒绝重复或过期请求。客户端遇到冲突或响应丢失时重新查询任务，不能自动改用新轮次重试。
- 原工作区就地保留，包括未提交改动和未跟踪文件。工作区缺失时报告原因。重开保留旧卡和历史，不启动模型、不重派或重发、不提交 Git。
- **历史投递。** `tasks/review_delivery` 可在重开前后对原 `delivery_id` 核查。原会话已关闭或所属 `cycle` 已结束时，`delivered` 记为 `acknowledged`，`undelivered` 记为 `fenced`，两者均保持 `retry_allowed = false`。服务端对旧投递的 `retry` 返回状态错误，禁止改投。详见[历史投递核查](../architecture/task-reopen.md#历史投递只核查不重发)。
- **限额调整。** 重开后允许用户通过 `tasks/settings` 更新 `max_cards`。工具次数上限来自项目组 `[[tools]].max_calls_per_task`，调整后显式重载配置。两者都不重置已用数，不自动重试被拒操作。详见[限额与调整入口](../architecture/task-reopen.md#达到限额时如何继续)。
- 旧会话只读。重开时不探测或续接原会话。新轮次首次需要某个成员或带队人执行动作时，直接为其新建 banzi 会话和引擎原生上下文，无需另行确认或传 `allow_fresh`。这项约定仅适用于跨任务轮次重开，轮次内休眠唤醒与故障恢复仍遵循原规则。
- `tasks/finish`、`tasks/fail`、`tasks/cancel` 及新一轮的补充需求、首次对话或派发请求均校验 `expected_cycle`。仅保存补充需求不产生投递或自动唤醒。过期操作不得落入下一轮。

`tasks/prompt_member` 的 `member` 为普通成员 ID 或 `superagent`，`content` 使用会话消息块数组。`idempotency_key` 必填，按任务和操作名隔离。一个逻辑请求保留同一键及参数，新一轮请使用新键。首次对话与派卡串行核对本轮会话，成功响应可按原请求重取。若启动失败，输入保留在本机，不由调度器自动重发。收到结果不明时先查 `tasks/get.deliveries`。

## 待处理项

`attention/list {}` → 当前未处理项数组。每项为 `{id,kind,team,task,assignment,session,title,payload,options,created_at,resolution?}`。options 是 `{id,label,desc?}` 数组;回答必须使用实际返回的 option id。`resolution` 为 `{by,at,answer,reason}`。`reason` 区分 `resolved`（已处理）、`task_ended`（任务终止）、`superseded`（被替换）和 `session_ended`（会话结束）。失效项保留历史，不能继续放行。终态仍保留记忆审核和项目组熔断。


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
| memory_proposal | 提议 id 和内容 | v37 审核中断后可能出现，`attention/answer` 接受 `accept` 或 `reject`。目标设计[停用这条审批路径](#项目组草稿与发布) |
| task_waiting | 失败原因、unknown_effects 等 | 按 options 恢复或取消；在任务异常提示与「任务操作」处理 |
| delegation | request、assignment、envelope | 通过 `tasks/assign` 传 `request_id` 派发，或通过 `tasks/cancel_tool` 传 `request` 取消；在「任务看板」处理 |
| breaker_opened | target、reason | reset；在项目组或任务熔断异常提示处手动重置 |

`proposed_diff` 为 `[{path,old_path?,patch?}]`，只有适配器提供时才返回。会话提问的应答同时带 `option` 和 `text` 时，以 `option` 的选项 ID 为准。发送自由文本时，请省略 `option` 或传 `null`。

不同来源的 payload 可以有补充字段,客户端展示完整载荷,不从标题猜动作。

## 文件、记忆、管理

本节列出 v37 可调用的方法。项目组草稿的新校验、用户确认的推送、管理员对话和手动 Dreaming 见[目标契约](#memory-target)。

| 方法 | params | result |
|---|---|---|
| `workspace/browse` | `{path}` | `{path,entries:[{name,path,directory,symlink,size?}],truncated}`;最多2000项 |
| `files/read` | `{path,offset?,limit?}` | `{path,content,offset,next_offset,size,truncated}`;UTF-8 文本，字节数默认 64 KiB，限制在 4 B 至 1 MiB |
| `memory/blocks` | `{team,member?,task?}` | `{blocks,mounted,available,drafts,revision,global_revision}`。有效块按挂载顺序返回，含后端、共享组、可写状态和分支同步信息。两个修订号分别用于项目组和全局配置 |
| `memory/describe` | `{team,block,member?,task?}` | 单个块及 `rules`，优先读取 `MEMORY.md` |
| `memory/browse`、`memory/search` | `{team,member?,task?,block?,query?,tags?}` | 至多 50 条，含 `block,key,path,branch,commit,updated_at,title,snippet,scope,tags,layer`。`query` 支持内联 `#<tag>` 或 `tag:<tag>` 语法提取并与 `tags` 数组合并（要求全部命中），按空白或中英文逗号分词，其余词项均须在正文、元数据、标题或键名中命中（忽略大小写）；空查询（无关键词且无标签条件）按更新时间倒序返回当前挂载范围内的全部有效记忆（自动跳过未写入实质内容的系统初始空白 `_index.md`） |
| `memory/read`、`memory/history` | `{team,member?,task?,block,key,commit?}` | 前者返回当前正文、元数据、版本摘要 `version`、共享范围和最近 30 条提交。后者须指定该分支历史内的完整 `commit`，返回对应版本全文 |
| `memory/write`、`memory/delete` | `{team,block,key,scope,evidence,content?,version?,create?,draft?,session?,messages?,binding?,shared?}` | 新建传 `create:true`，修订和废弃传 `version`。写入须含正文。`draft:true` 留待人工审核。选取本组会话的 1 至 20 个消息序号强制生成草稿。`binding` 与 `shared` 传预览时的分支与共享组，变化时拒绝保存。废弃保留历史。返回提议，直接维护同时完成本地归档 |
| `memory/branches` | `{team,url}` | 用户主动查询 Git 远端分支名，不创建或检出分支 |
| `memory/register` | `{team,revision,block,description,url,branch,access}` | 使用全局修订号登记 Git 块，随后需挂载 |
| `memory/mounts` | `{team,revision,blocks}` | 使用项目组修订号保存完整挂载顺序，空数组禁用 |
| `memory/configure` | `{team,revision,block,curator?,authority?,review_hours?,sync_fields}` | 使用全局修订号替换块策略，省略项清除。字段授权为空数组时关闭自动同步 |
| `memory/sync` | `{team,block}` | 返回 `{remote,synced,error}`，只允许快进，失败时保留缓存 |
| `memory/push` | `{team,block,binding:{url,branch},commit,remote}` | 用户确认该分支全部待推送提交，`remote` 为上次同步的远端版本，首次为 null |
| `memory/review`、`memory/reviews` | `{team,block,key?}` | 前者复核指定条目或整块，后者列出该组当前绑定下各条目的最新结果。含 `key,status,reason,checked,verified` 和可选的 `proposal,before,after` |
| `memory/proposals` | `{}` | 待审提议数组 |
| `memory/decide` | `{proposal,accept}` | `{decided,archived,pushed,push_error?}`。用户批准外部 Git 草稿后会尝试推送。推送失败保留 `archived:true,pushed:false,push_error` 并等待后续补推 |
| `breakers/list` | `{}` | `[{target,reason,opened_at}]` |
| `breakers/reset` | `{target}` | `null`;target=`member:team/member` 或 `tool:team/tool` |
| `devices/add` | `{name,url?}` | `{name,token,link}`;仅本机;url 覆盖 gateway.public_url,两者至少提供一个 |
| `devices/list` | `{}` | `[{name,created_at,last_seen,revoked}]`;仅本机 |
| `devices/revoke` | `{name}` | `null`;仅本机 |
| `prompts/preview` | `{team,member}` | 返回当前配置拼装的分派系统提示词，superagent 的任务字段显示占位符 |
| `prompts/get` | `{scope,target}` | 按 `scope` 读取正文。定义名使用 `agent` 对应的 `prompt_file`，项目组名使用 `team` 对应的 `meta/rules.md` |
| `prompts/save` | `{scope,target,previous,content}` | 原子保存。previous 与当前磁盘内容不同则报冲突。手动重载后生效 |
| `skills/catalog` | `{team,member}` | 返回已授权 Git 来源中的 `source/name` 技能目录、位置的 `skill_sources` 和 `selected`。首次浏览时准备缺失的来源检出目录，后续读取本地副本。响应为 `{items,selected,skill_sources,source_errors:[{source,message}]}`，成功时错误数组为空。单一来源失败时仍保留其他来源条目与完整已选清单，全部失败时 `items=[]` 并逐项报告错误。错误信息不包含 Git 原始输出。同一位置的名称部分不能重复 |
| `skills/save` | `{team,member,previous,selected}` | 原子保存位置级 `source/name` 技能选择，配置被外部修改时拒绝。随后手动重载配置并同步 |
| `skills/sync` | `{team, member?}` | 从 `<data>/skill-sources/<source>/` 的 Git checkout 读取技能包，原子更新成员私有目录。返回包含 `source`、`name`、commit、摘要的 manifest，以及新增、更新和移除的完整身份。活跃成员返回 `skipped` |
| `skills/proposals` | `{team?,member?,id?}` | 不传 `id` 时列出待审核和已处理的 Skill 提议，省略筛选时返回全部项目组。传入 `team,member,id` 时仅返回该待审提议的包差异 `{diff,truncated}`（按 UTF-8 完整字符截断，至多 256 KiB）。非新建提议核对本地 HEAD 和来源包摘要，非删除提议核对提议包摘要；新建和重命名检查目标冲突。预览不刷新来源，批准时刷新并再次校验 |
| `skills/decide` | `{team,member,id,accept,reason?,push?}` | 批准或驳回提议。批准会校验 baseline、写入来源 checkout 并创建本地 Git commit，重命名会原子迁移配置引用。`push:true` 同时尝试推送 |
| `skills/push` | `{team,member,id}` | 推送已批准但尚未推送的本地 Skill commit |
| `memory/inbox_list`、`memory/inbox_read` | `{team}` 或 `{proposal}` | 分别列出项目组草稿、读取正文和标签。`inbox_read` 离线读取本地草稿，远端上次同步错误通过 `sync_error` 返回 |
| `memory/inbox_archive`、`memory/inbox_discard` | `{proposal,content,tags?,layer?,path?}` 或 `{proposal}` | 返回 `{decided,archived,pushed,push_error?}`。仅新建可选层和相对路径。省略 tags 保留，[] 清空 |
| `memory/extract` | `{task,block?}` | 在原终态任务板手动发布整理卡，返回 null。在途重复请求报错，重新发布保留历史。草稿须人工审核 |
| `config/index` | `{}` | 配置目录索引 `{version,directory,files,team_files}` |
| `config/schema` | `{}` | 全局配置、项目组配置和任务模板的 JSON Schema |
| `config/read` | `{file}` | `{text,data?,exists?,error?}`；路径只能位于允许的配置文件范围 |
| `config/render` | `{text,changes}` | `{text,data?,error?}`；只生成预览，不写磁盘 |
| `config/save` | `{file,previous,text,changes}` | 渲染后的文档和磁盘检查结果；只允许 `Identity::Me`，使用 `previous` 做乐观并发检查 |
| `config/check` | `{}` | `{ok,errors}`；只检查磁盘文件 |
| `config/models` | `{engine_name,auth_home?}` | `{supported,models}`，模型项与 `sessions/models` 相同，保留 `thinking_levels: []`。服务端在配置目录锁内从磁盘读取并校验 `config.toml`，`engine_name` 必须是已保存且通过校验的引擎名称。`auth_home` 只能使用已保存配置中的认证目录，模型查询有超时限制 |
| `daemon/reload` | `{}` | 用户通过本机或已认证 WebSocket 手动重载，返回 `{generation, ok, error, broken_teams:[{team,errors}], restart_required:[field]}`。全局失败沿用原配置代数 |
| `daemon/restart` | `{drain?}` | `null`;仅本机,drain 默认false |
| `mcp/message` | `{message:MCP帧}` | `{message:应答帧或null}`;仅已认证的转接会话 |

`workspace/browse` 只给普通文件返回字节数 `size`。目录至多返回文件系统枚举到的前 2000 项，按名称排序；只有发现第 2001 项才返回 `truncated: true`。读取元数据时已经消失的条目会被跳过，仍计入扫描上限。其他 I/O 错误照常返回。

`files/read` 从字节 `offset` 开始，遇跨段 UTF-8 字符时保留给下一页。按响应的 `next_offset` 续读，直到 `truncated: false`。从字符中间起读、非法 UTF-8、文件末尾残缺字符或包含 NUL 的分段返回 `-32602`。

restart 令 daemon 退出,由服务管理器重启;drain 会拒绝新轮次,等待活动会话空闲,期间仍可回答待处理项。设备链接为 `banzi://add?url=…&token=…`,url 使用标准查询参数编码。接受 ws/wss/http/https,后两者规范化为 ws/wss;拒绝缺少主机、含用户名密码或 fragment 的地址。校验失败不创建设备。

<a id="workspace-file-boundary"></a>

### 独立工作区的文件读取边界

[新工作区布局](../architecture/workspace-and-records.md) 区分任务根和实际工作目录。`TaskInfo.task_dir` 指向 `tasks/<任务>/`。普通成员的 `SessionInfo.cwd` 和已启动分派的 `AssignmentInfo.cwd` 指向 `tasks/<任务>/homes/<成员>/`，带队人会话的 `cwd` 仍为任务根。工作目录只决定相对路径的起点，不扩大访问权限。

例如，普通成员在自己的目录中使用 `../../shared/report.md` 访问交付文件。上报、交接、看板和客户端文件定位统一使用相对于任务根的 `shared/report.md`，只按 `task_dir` 解析一次。客户端不得将成员的 `cwd` 当作任务根，也不能将含 `..` 的本地访问路径当作交付引用。

用户客户端的 `workspace/browse` 与 `files/read` 共用以下服务端规则。

- **允许根**　仅开放项目公共资料 `main/public/`、对应的 `tasks/<任务>/`、直接对话的 `direct-workspaces/session-<随机>/` 及已登记外部 `roots`。直接对话从独立空目录开始，不创建 Git 仓库或工作树。只开放对应工作目录，不将 `main/`、`tasks/` 或 `direct-workspaces/` 父目录整体授权。
- **排除优先**　所有根一律排除 `.git` 文件、目录、Git 管理区和对象库，以及 banzi 的 `meta/`、`runtime/`、`cache/` 等私有区域。[Memory 目标设计](#memory-target)同样排除整个 `teams/<team>/memory/` 和管理员临时目录。对请求路径、列表项和解析后的实际目标都执行检查。任意路径分量为 `.git` 时拒绝，包含任务工作树的指针文件和 `main/.git/` 中的资料分支对象。别名、符号链接或重叠的外部父根不得扩大范围。即使外部根包含 `main/`，主工作树中也只允许访问 `public/` 下的公开资料。列举父目录时先过滤受限项，再计算可见列表和截断标志。直接请求受限文件或目录时拒绝读取或列举。
- **任务档案**　用户可查阅对应任务的 `.banzi/`。v37 终态后任务整理卡和成果发布仍可能留下未提交的档案改动，不自动重开任务或提交 Git。目标设计中，管理员讨论和 Dreaming 不回填任务，用户审阅原任务草稿或发布成果时按[原工作轮次写档](../architecture/workspace-and-records.md#5-从创建到归档)。
- **带队人**　专用只读工具 `workspace_list` 和 `workspace_read` 接收 `{scope,path?,offset?,limit?}`。`scope` 为 `task` 或 `public`，`path` 相对于对应目录。`workspace_list` 省略 `path` 或传入 `""`、`"."` 都表示列举该范围的根目录。目录项的 `symlink` 标记链接本身，越界链接不出现在列表中。工具按会话所属项目组和任务单独校验，只允许公共资料、当前任务的 `AGENTS.md`、`homes/` 和 `shared/`。同样排除 Git 管理数据和私有区域，并禁止读取 `.banzi/` 或其他任务。工具不能直接沿用用户客户端白名单。

## ACP 投影

`banzi acp --team <team> [--member <member>] [--task <task>]` 提供 ACP v1 stdio。使用 `--task` 时必须指定 `--member`，创建分派先读取当前 `cycle`，编辑器的历史会话不会跨次复用。支持 initialize、session/new/load/list/prompt/cancel/set_mode。编辑器 cwd 不覆盖登记目录。权限投影为 request_permission;问题以文本展示并接受下一条 prompt 回答。断线最多重连60秒,恢复日志但不重发未知送达的 prompt。尚不声明 elicitation、subagents 或客户端 fs/terminal 能力。关闭的直接会话可加载记录;再次 prompt 时核对目录和名额后恢复原线程,无法 resume 时带历史摘要启动。任务会话需先 tasks/recover。直接会话默认只读沙箱,写入仍需审批。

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

`tasks/create`、`tasks/settings`、模板和 `TaskInfo` 使用 `memory:{blocks?,refs?:[{block,key}]}`。省略 `blocks` 沿用挂载，空数组禁用。手动分派和带队人派发可传 `memory_refs:[{block,key}]`。每组引用最多 5 条，始终受实际挂载和成员范围约束。

成员用 `memory_list {}` 和 `memory_describe {block}` 发现可用块，`memory_search {query,block?,tags?}` 检索。`memory_read {block,key}` 返回 `{block,key,version,commit,content}`，`path` 可作为 `key` 的别名。`items:[{block,key}]` 批量读取 1 至 5 项，按输入顺序返回，正文总量不超过 256 KiB。`memory_propose {block,key,content,evidence,scope?,version?,create?}` 修订传读取时的 `version`，新建传 `create:true`。内置层仍可用 `{layer,path}` 读取文本或用 `{layer,path?,content,evidence}` 提议。已绑定块的草稿不能改投其他层、分支或路径。

业务事件 `config_changed.data` 为 `{generation,ok,error,broken_teams:[{team,errors}],restart_required:[field]}`;全局配置失败不替换快照,因此 generation 不变。成功重载影响后续分派/工具请求,进程级设置在空闲后重建实例;监听地址仍需重启。配置快照发布后广播 `daemon/config_changed`，通知载荷与 `ReloadOutcome` 相同。

用户通过 `tasks/cancel_tool` 或 `banzi tasks cancel-tool r_1` 取消命令请求。成员收到取消结果，其他排队请求继续执行。传 `c_1` 可取消委派请求。重复取消或已完成时返回状态错误。

常用 CLI 查看命令默认输出可读文本,脚本使用全局 `--json` 获取完整结果(例如 `banzi --json status`、`banzi tasks status t_1 --json`)。`status --watch` 每次显示一个完整快照;ACP、MCP 和 `sessions log --raw` 保持各自格式。设备示例:`banzi devices add phone --url wss://banzi.example.com/`;配置了 gateway.public_url 后可省略 --url。首版提供完整链接,没有内置二维码渲染。

<a id="memory-target"></a>

## Memory 目标契约（尚未上线）

本节是[正式设计](../memory/design.md#implementation)的开发与验收契约。同名接口以本节的变更为准。v37 客户端仍使用[现行方法表](#文件记忆管理)。上线时同步更新服务端、客户端、测试并提升 `api::PROTOCOL_VERSION`。

### 调用与冲突

- `memory/…` 是工作台用户 RPC。`memory_…` 是 Agent 工具，身份取自真实会话。访问正式内容时核对项目组、位置、有效挂载和来源绑定。本组用户仍可查阅失去目标授权的本组草稿，不能凭草稿读取最新正式内容或继续向原目标归档。不可见对象与不存在的对象统一返回不可用（`-32003`），不泄漏标题、命中数或路径。
- `preview_token` 是服务端签发的预览凭据，限定项目组、操作、输入与已展示版本。确认时重验权限和内容，过期凭据不可执行。已完成的归档确认可重取回执，不能重复写入。编辑或切换目标须重新预览。冲突返回 `-32004`，`data.reason` 区分 `revision_changed`、`entry_changed`、`binding_changed`、`preview_stale`、`session_changed`、`turn_changed`、`busy` 或 `request_conflict`。仅向有权用户返回可见的新版本和差异。
- 缺少必填项或操作组合无效用 `-32602`，无操作权限用 `-32005`，超限用 `-32006`。批量确认的独立结果逐项给出，不能因部分成功重放整批。

### 查阅、引用与提议

服务端统一解析用户输入、系统提示词、项目规则、模板、任务、分派和委派中的 [`@memory:` 引用](../memory/design.md#reference)，与 `memory.refs`、`memory_refs` 和工作台选择合并。实际投递时按接收位置重新校验，参考区与确认发送的原文分开。历史、工具输出和记忆正文不触发再次注入。

| 方法 | 目标参数与返回 |
|---|---|
| `memory/blocks`、`memory/describe` | 沿用项目组与位置筛选。返回有效范围、来源、可读和可提议能力。`describe` 另给 `rules`、`match_version`、`match_enabled` 及声明错误。缺少 `MEMORY.md` 时标记待补充，不代写只读来源 |
| `memory/configure` | `{team,block,revision,match_version}` 以全局配置修订号确认[对象映射](../memory/design.md#recall)，返回 `{revision,match_version,match_enabled}`。`match_version=null` 停用。确认绑定该块来源与声明版本，任一变化即失效，无效映射不影响普通查阅。保留独立的 `authority` 设置，停用块级 `curator`、`review_hours` 和 `sync_fields` |
| `memory/browse`、`memory/search` | 沿用用户筛选，增加 `prefix?,cursor?,limit?,banzi_archived?`，返回 `{items,next_cursor}`。单页至多 50 项，整块与目录按范围列举。过滤后再分页计数，标明实际条目版本与双方可见的关联。默认排除废弃项，用户可显式筛选 |
| `memory/read`、`memory/history` | 用户按 `{team,block,key,commit?}` 读取当前或指定提交中的版本，保留位置筛选。返回 `entry_version,commit,content,banzi_archived` 等。显式引用标明已废弃，不自动注入旧正文。单篇超过 256 KiB 时按键读取返回 `-32006` 和 `data.reason=too_large`，目录可提示超限，需在来源拆分，不签发读取凭据 |
| `memory_list`、`memory_describe`、`memory_search`、`memory_read` | 带队人、普通成员、普通直接对话及管理员按各自范围查阅。显式引用可超过 5 条，按预算展开并报告剩余数量。主动批量读每次 1–5 项，合计至多 256 KiB。单篇超限标 `too_large`，合计超限提示分批。实际访问按[参考事件](event-model.md#memory-reference)记录 |
| `memory_propose` | 按下文候选格式提交，返回 `{proposal_id,revision,status}`。普通 Agent 仅在用户明确要求的当前对话或获授权分派中提交，只获本次回执。管理员仅按用户发起的整理操作提交。带队人无此工具。服务端绑定真实用户消息或确认过的交付要求，核验完整读取基线。消息 ID 只证明来源，语义由当前 Agent 理解 |
| `memory_draft_list`、`memory_draft_read`、`memory_draft_diff` | 仅本组管理员可查本次授权范围内的待审稿。列表可按 `task,cycle` 筛选，按 `proposal_id` 取正文、依据、基线或差异。可提议合并、拆分，保留源稿和派生关系。不能查已采纳原稿、批准、丢弃、推送或改配置 |

### 项目组草稿与发布

**候选与基线。** `candidate` 含 `block,operation,content,evidence,scope?,tags?,uncertainties?`，正文上限 64 KiB。更新时省略 `tags` 保留原值，`[]` 清空，显式列表替换。`create`、`revise`、`deprecate`、`restore` 使用 `key`，`rename` 使用同块的 `from_key,to_key`。新建和改名的目标键必须空闲。操作已有条目时携带源条目的 `entry_version`。废弃写入 `banzi_archived: true`，保留原键。只有显式 `restore` 能恢复并附带修订。单纯切换状态时可省略正文，沿用原文。手选依据可附 `session,messages`，限本组同一会话的 1–20 条可见消息。

| 用户方法 | params | result 与约束 |
|---|---|---|
| `memory/inbox_list` | `{team,status?,task?,cycle?,member?,block?,key?,entry_version?,cursor?,limit?}` | `{items,next_cursor}`，默认 `pending`。列表只返回摘要与来源定位。按 `block,key,entry_version` 反查正式版本时，只列本组已采纳来源的 `proposal_id,revision`，含部分采纳，不限当前草稿状态 |
| `memory/inbox_read` | `{team,proposal_id,accepted_revision?}` | `pending` 返回候选、依据、`revision`、`previous`、`entry_version` 和来源。`closed` 或指定采纳修订时，仅向本组用户返回已采纳原稿、依据、基线、审阅记录与正式版本。`discarded` 仅返回操作记录 |
| `memory/inbox_save` | `{team,candidate,proposal_id?,expected_revision?,sources?}` | `{proposal_id,revision,status}`。首次保存创建待审稿。编辑须同时给出 ID 和预期修订号，生成新修订，保持目标和基线。派生候选的 `sources` 逐稿核对 `proposal_id,expected_revision` |
| `memory/inbox_diff` | `{team,proposal_id,expected_revision}` | 返回 `{previous,latest,draft,entry_version,merged,conflicts}`。`entry_version` 属于最新正式条目。系统用原基线、最新正文和草稿生成文本三方合并候选。缺少共同基线时不合并。查看或编辑不推进基线 |
| `memory/refresh_baseline` | `{team,proposal_id,expected_revision,entry_version,content,target?,operation?}` | 用户确认已解决的合并或手改结果，重验目标、最新版本和草稿修订号，返回 `{proposal_id,revision,entry_version}`。以最新正文为新基线，生成新修订，仍待审。归档须另行预览 |
| `memory/inbox_preview` | `{team,items}` | 每项为 `{proposal_id,expected_revision}` 或用户直接维护的 `{candidate}`。返回 `{items,preview_token?}`，含选中目标、基线、变更组、完整 Diff、共享范围、待发布文件和提交说明。冲突项列明原因，不签发可覆盖冲突的凭据 |
| `memory/inbox_archive` | `{team,preview_token}` | 按已选集合确认[本地归档](../memory/design.md#archive)。返回 `{items:[{proposal_id?,revision?,result,archived,commit,push_state,reason?}]}`。`result` 区分 `applied`、`conflict`、`failed`、`skipped`。同组依赖变更一起处理，失败保留待审稿 |
| `memory/inbox_discard` | `{team,proposal_id,expected_revision,remaining_only?}` | 未采纳的待审稿明确丢弃后返回 `{proposal_id,status:"discarded"}`，清除正文、依据、基线与副本，仅留操作记录。部分采纳的源稿只能显式传 `remaining_only:true` 放弃余项，状态转 `closed`，保留已采纳快照 |

**改投与部分采纳。** 用户在 `memory/refresh_baseline` 显式指定 `target:{block,key}` 与 `operation` 改投可写目标。新键按 `create` 传 `entry_version=null`，重验键空闲。新建遇同键时先完整读取，再明确将 `create` 转为 `revise` 并提交读回的版本，废弃键只允许恢复。保留本组来源，重算授权、基线及共享范围，旧预览失效。合并拆分逐项回执，丢弃子稿不关闭父稿。源稿未覆盖部分留待用户处理，见[草稿状态与留存](../memory/design.md#draft-lifecycle)。

**发布与留存。** 预览固定来源绑定、共享组、各稿修订号、条目版本、内容与所需分支状态。已采纳原稿、依据与基线只进本组 `archived/`，审阅记录只进 `decisions/`。通用文件接口、普通 Agent、其他挂载组及共享 Git 均不能读取本组私有材料。对记忆草稿、人工编辑或归档命中敏感信息特征时至多提示，照常受理，不改写正文，无白名单或附加确认。私有引用校验与[档案脱敏](event-model.md#memory-reference)仍独立执行。

目标设计停用 v37 的 `memory/write`、`memory/delete` 直写路径、全局 `memory/proposals` 和仅凭 ID 的 `memory/decide`。`memory_proposal` 退出新待办流，审核中断只在本组收件箱提示核对，禁止通过 `attention/answer` 审批或丢弃。收件箱不计入引擎权限待办。

### Git 同步与推送

仅对有权操作的 Git 来源开放。`archived` 表示本地归档已完成，`commit` 是本地提交 ID 或 `null`。`push_state` 取 `not_applicable`、`pending`、`pushed`、`failed`。本地归档不触发推送，远端分叉由 `sync_state` 单独表示。

| 用户方法 | params | result 与约束 |
|---|---|---|
| `memory/fetch` | `{team,block}` | 替代 v37 的 `memory/sync`。返回 `{binding,local,remote,sync_state,error?}`，状态为 `up_to_date`、`ahead`、`behind`、`diverged` 或 `unavailable`。只在可安全快进时更新检出。分叉保留双方历史，失败保留缓存 |
| `memory/merge_preview` | `{team,block,local,remote,resolutions?}` | 返回 `{base,local,remote,diff,conflicts,preview_token?}`。普通文本冲突按 `resolutions:[{path,content}]` 提交解决内容并重新预览。复杂冲突提示外部处理。未解决时无确认凭据 |
| `memory/merge` | `{team,block,preview_token}` | 确认合并结果与 Merge Commit 说明，重验绑定、两端提交和完整文件集合，返回 `{commit,push_state}`。不自动 rebase 或推送 |
| `memory/push_preview` | `{team,block}` | 返回 `{binding,commit,remote,commits,diff,preview_token}`，展示该分支全部待推提交和差异。首次推送时 `remote=null` |
| `memory/push` | `{team,block,preview_token}` | 单独确认后重验本地提交及预期远端引用，返回 `{commit,push_state,remote,error?}`。拒绝强推。推送失败保留本地提交和归档结果，远端变化后重新核对[同步状态](../memory/blocks-and-git.md#2-独立-git-记忆源与分支隔离) |

### 管理员会话与普通任务

工作台按组使用专用入口。每组至多一个活动 `memory_curator` 会话和一个运行实例。`expected_session` 必填，首次尚无活动会话时传 `null`。服务端按项目组串行核对当前会话，旧窗口不得向新会话投递。未配置管理员仍可检索、投稿和人工审阅。

| 用户方法 | params | result 与约束 |
|---|---|---|
| `memory/curator_get` | `{team}` | `{configured,session,turn,turn_id?,request_id?,last_seq}`，无活动会话时 `session=null`。查询不启动实例，不返回过往列表 |
| `memory/curator_preview` | `{team,expected_session,action,refs?,materials?,content?,read_blocks?,propose_blocks?,authority?}` | `action` 为 `send` 或 `dreaming`。返回 `{included,excluded,preview_token?}`，固定接收位置、可发送文字、引用、材料及读取和提议范围。Dreaming 按选择枚举整块或目录并固定条目版本，用户选 `authority:true` 才允许在本批读取已配置的[本地快照](../memory/design.md#authority)，不接收任意路径 |
| `memory/curator_send` | `{team,expected_session,content,preview_token?}` | `content` 为用户确认的消息块。含引用或所选材料时附预览凭据。校验通过才按需启动，返回 `{session,delivery_id}`。按投递账本确认送达 |
| `subscribe`、`unsubscribe` | `{resource:"memory_curator:<team>:<session>",cursor?}` | 仅对本组当前运行实例订阅 `sessions/event`，用会话 `seq` 续订，首次可从 0 读取本次会话。取消订阅省略游标。关闭后不可重订 |
| `memory/dreaming` | `{team,expected_session,preview_token,request_id,content?}` | 用户确认后在当前管理员会话发起[手动 Dreaming](../memory/design.md#dreaming)，无会话时按需启动。`content` 为用户确认的补充消息块，按发送规则核对。返回 `{session,request_id,accepted:true}`，受理不代表完成 |
| `memory/curator_stop` | `{team,expected_session,expected_turn_id?,request_id?}` | 普通轮次须传 `expected_turn_id`，Dreaming 须传该批 `request_id`。不匹配即拒绝。返回 `{session,turn}`，实际停止前仍按忙碌处理，停止后拒绝迟到投稿并保留已入箱草稿 |
| `memory/curator_new`、`memory/curator_close` | `{team,expected_session}` | 忙时拒绝，先等待或显式停止。结束旧会话并确认[脱敏档案](event-model.md#memory-reference)完整才切换。分别返回 `{session}` 和 `{session:null}`，新会话从空上下文开始 |
| `memory/reviews` | `{team,block,key?}` | 只读本组获准的核实记录，返回 `[{key,entry_version,checked,verified,reason?}]`。停用 v37 `memory/review` 的独立复核与自动写入路径，快照规则见[权威依据](../memory/design.md#authority) |

- **范围预览。** 手写和选择的引用均按接收位置核验。预检只送引用与定位，未发送原稿留在编辑区。单项无权时阻止发送。批量排除时只将可发送文字与剩余清单交用户核对，按最终内容取得预览凭据。服务端重新解析最终消息，若有未核对引用或发送前范围变化，退回核对。`materials` 只含用户选取的摘要、报告、草稿、消息或冲突片段的定位，有任务来源时带 `task,cycle`。
- **同组一次一批。** 幂等只在当前活动会话内有效。过期会话与令牌一律拒绝。有效令牌重发时先核对原 `request_id`，包括首次提交携带 `expected_session=null` 的情况。同参返回原受理结果，参数变化拒绝。新请求再核对当前会话，遇忙拒绝，不排队。
- **逐项处理。** 读取、入箱与汇总时复核授权、绑定和清单版本，变化项跳过。分别报告已查、未查、已变化跳过的数量，另标证据不足或需调查项。进度只在活动会话显示。停止、关闭或中断后仅保留脱敏 NDJSON、已存草稿及独立业务记录。不单独持久化受理回执或进度，不续跑或恢复。
- **会话边界。** 管理员不复用普通 `direct`、任务成员或带队人。通用 `sessions/*`、普通会话订阅、ACP、投递重发和恢复入口均不开放管理员历史。断线只能重订仍在运行的实例。用户结束、回收、异常退出或 daemon 重启后旧会话失效，未发送内容和上下文不转移。普通直接对话沿用原恢复规则。
- **任务边界。** 新契约移除 `memory/extract`、`action=extract`、`curation_state`、`curation_session` 和 `review_task` 触发。管理员、待审稿与 Dreaming 不阻塞任务结束、重开、发布或归档。审阅任务来源草稿时只按原任务和 `cycle` 回填[必要业务事件](event-model.md#memory-reference)。用户确认管理员拟定的调查说明后，调用 `tasks/create` 并传同一次确认的 `idempotency_key`，重复确认只返回原普通任务。沿用普通派卡和报告流程，管理员不能建任务、派卡或委派，也不自动接收报告。
