# banzi 协议接口文档

协议版本 **13**,与 `src/api/mod.rs::PROTOCOL_VERSION` 一致。客户端和服务端必须同时升级,不兼容旧版本。真实引擎及整体验收范围见 [HANDOFF](../HANDOFF.md)。[fake 环境](06-fake.md) 可用于客户端开发。

## 连接、身份和错误

本机 Unix socket 每行一个 JSON-RPC 2.0 帧;WebSocket 每个文本帧一个 JSON。请求带 `id`,响应复用它;通知没有 `id`。全部字段统一采用 banzi 自研 schema(snake_case),不再嵌入 ACP `SessionUpdate` 或 `ContentBlock`(完整事件定义见[会话事件模型](../design/banzi-05-会话事件模型.md))。

输入单帧上限 **16MiB** UTF-8 字节(socket 不含 LF,CRLF 的 CR 计入;WebSocket 按重组后的完整消息)。超限或无效 UTF-8 关闭该连接,不继续解析尾部。客户端读取 daemon 应答、ACP/MCP stdin、引擎输出采用同一上限;大记录应分页读取。

连接后先调用 `hello`:

```json
{"jsonrpc":"2.0","id":1,"method":"hello","params":{"protocol":13,"client":{"name":"banzi-android","version":"0.1.0"},"token":"设备令牌"}}
{"jsonrpc":"2.0","id":1,"result":{"server_id":"服务端持久ID","version":"0.1.0","protocol":13,"device":"phone","capabilities":["teams","sessions","attention","tasks","board","memory","files","breakers","skills","prompts"]}}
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

首次打开旧库时，SQLite 迁移 v8 清空 v6 格式的会话快照和增量记录。会话序号接着旧游标递增。任务、分派、业务事件及原始引擎日志保留。

## 会话

以下参数中 `?` 表示可省略;没有列出返回值的方法返回 `null`。ID 是不透明字符串。

| 方法 | params | result |
|---|---|---|
| `sessions/list` | `{team?,task?,limit?,before?}` | SessionInfo 数组 |
| `sessions/create` | `{team,member,workdir?,title?}` | SessionInfo;仅直接对话,任务成员由 assign 创建 |
| `sessions/get` | `{session}` | SessionInfo |
| `sessions/history` | `{session,before?,limit?}` | `{entries:[SessionEvent],before}`;默认50,上限500,before=null为没有更早页 |
| `sessions/prompt` | `{session,content:[PromptBlock]}`(banzi 自研文本/附件块,见[会话事件模型](../design/banzi-05-会话事件模型.md)) | `null`;接收/排队成功,不是模型完成 |
| `sessions/cancel` | `{session}` | `null`;取消当前轮次 |
| `sessions/set_model` | `{session,model}` | `null` |
| `sessions/set_mode` | `{session,mode}` | `null`;系统强制的角色限制仍有效 |
| `sessions/set_thinking` | `{session,thinking}` | `null` |
| `sessions/rename` | `{session,title}` | `null` |
| `sessions/take_over` / `sessions/hand_back` | `{session}` | `null`;会话级控制权 |

SessionInfo 字段: `id,team,member,instance,task,assignment,role,driver,taken_over,title,cwd,created_at,updated_at,activity,turn,last_seq,settings,capabilities?`。无关联对象的字段可为 null。`role` 为 `superagent/member/direct`;`driver` 为 `me/superagent/collab` 或 null。

`settings` 包含已知的 `model`、`mode`、`thinking`。引擎启动时初始化，设置变化按字段合并，历史会话也可读取。`sessions/set_model` 和 `sessions/set_thinking` 仅在实例运行且会话空闲时接受非空值，成功后对该会话的下一轮生效。请求成功时，快照与会话覆盖一同记录引擎确认的实际值。切换模型引起的思考强度变化会反映在快照中。恢复同一会话时，用户已单独设置的字段采用确认值，其余字段继承 agent 默认配置。运行中的实例返回 `capabilities`（例如 `set_model`、`set_mode`、`set_thinking`、`cancel`），没有运行实例时省略。创建成功的响应和启动通知都包含启动后的快照。

打开或重连会话时，用 `sessions/get` 初始化设置。随后按 `seq` 顺序处理新于快照 `last_seq` 的 `settings_changed` 会话事件，只覆盖事件中出现的字段。设置变更通过 `session:<id>` 订阅送达，不单独广播全局 `sessions/changed`。

`sessions/list` 与 `tasks/list` 均返回数组，按 ID 数字部分降序排列。`limit` 默认 100，有效范围 1–500。`before` 取上一页末项的完整 ID（如 `s_123` 或 `t_123`），该项不再返回。续页沿用相同筛选条件，返回不足 `limit` 项即结束；满页可继续请求，末页可能为空。错误的 ID 类型或超范围条数返回 `-32602`。CLI 的 `tasks list` 和 `sessions list` 默认读完所有页；指定 `--limit` 或 `--before` 时仅取一页。

```json
{"jsonrpc":"2.0","id":3,"method":"sessions/prompt","params":{"session":"s_1","content":[{"type":"text","text":"请检查当前目录"}]}}
{"jsonrpc":"2.0","id":3,"result":null}
```

## 项目组、任务与编排

接口复用 `src/orchestrator/ops.rs` 的参数类型,工具和 API 共用同一编排实现。API 带 task,agent 工具由所属会话填入 task。所有任务操作都可能因状态/归属/限额被拒绝。

| 方法 | params | result |
|---|---|---|
| `teams/list` / `teams/check` | `{}` | TeamSummary 数组 / `{teams,engines}` |
| `teams/get` | `{team}` | TeamSummary |
| `tasks/create` | `{team,prompt?,driver?,template?,args?,plan_approval?,title?}` | TaskInfo;默认 driver=me,args={} |
| `tasks/list` | `{team?,all?,limit?,before?}` | TaskInfo 数组;all 默认false |
| `tasks/get` / `tasks/status` | `{task}` | TaskTree |
| `tasks/cancel` / `tasks/take_over` / `tasks/recover` | `{task}` | TaskInfo |
| `tasks/hand_over` | `{task,driver}` | TaskInfo;driver=collab 或 superagent |
| `tasks/approve_plan` | `{task,approve?,comment?}` | TaskInfo;approve 默认true |
| `tasks/set_assignment_replay` | `{task,enabled}` | TaskInfo，立即切换任务开关 |
| `tasks/save_template` | `{task,id}` | 生成的模板路径字符串 |
| `tasks/trace` | `{task}` | TaskTrace |
| `tasks/export` / `tasks/archive` | `{task}` | `{path}`;仅终态任务,export 额外扫描疑似凭据 |
| `tasks/assign` | `{task,member,brief,done_criteria?,result_format?,workdir?,tools?,skills?,continue_of?,review_of?,max_turns?,max_minutes?,request_id?,idempotency_key?,inputs?,after?}` | `{assignment,state}`;启动可排队 |
| `tasks/send_message` | `{assignment,content,idempotency_key?}` | 投递 ID（`dl_…`） |
| `tasks/review_delivery` | `{task,delivery_id,decision,reason}` | 投递 ID。核查 `uncertain` 时填 `delivered` 或 `undelivered` 及依据。确认未送达且目标仍有效时，可对普通消息显式提交 `retry`，成功返回新 ID。引擎提问的应答只能通过原提问通道提交。 |
| `tasks/cancel_tool` | `{request}` | ToolRequestInfo 或 CapabilityRequestInfo。已终态请求返回状态错误 |
| `tasks/cancel_assignment` | `{assignment}` | AssignmentInfo |
| `tasks/get_result` | `{assignment}` 或 `{request}` | AssignmentInfo 或 CapabilityRequestInfo，含最后一次上报 |
| `tasks/read_transcript` | `{assignment,tail?,after?,limit?}` | HistoryPage;默认20,上限100 |
| `tasks/diff` | `{assignment}` | diff 字符串 |
| `tasks/shared_write` | `{task,content}` | `null`;完整覆盖 PLAN.md,必要时提交审批 |
| `tasks/merge` | `{task,assignments:[id]}` | `null`;按顺序合并,失败停住不回滚 |
| `tasks/finish` | `{task,summary}` | TaskInfo |
| `tasks/fail` | `{task,reason}` | TaskInfo |
| `board/get` | `{}` | `{agents_running,agents_max,running,queued,recent,teams,direct_sessions,cursor}` |

TeamSummary 的 `roots` 是登记根目录数组，每项包含 `name` 和展开 `~` 后的 `path`，配置损坏的项目组返回空数组。`repo` 返回受管仓库的 `url`、`branch`、`meta_branch`、`commands` 和可选 `setup_hook`，配置损坏时为 null。worktree 分派可省略 `workdir`，系统在分派记录中用 `@repo` 标识受管仓库。任务创建后即可使用 `task_dir` 浏览工作区，或使用 `plan_path` 读取 `PLAN.md`。

TaskTree 为 `{task:TaskInfo,assignments:[AssignmentInfo],deliveries:[Delivery],capability_requests:[CapabilityRequestInfo],attention:[AttentionItem],cursor}`。TaskInfo 含 `id,team,task_dir,plan_path,title,driver,state,wait_reason,plan_approval,plan_approved,assignment_replay,superagent_session,cost_usd,wakeups,created_at,updated_at,ended_at,summary`。TaskState: `new/planning/awaiting_plan/running/waiting_for_me/done/failed/cancelled`。AssignmentState: `queued/running/waiting/blocked/done/failed/cancelled/interrupted`。成员通过 `report_task` 上报 `done` 后分派完成。

任务进入运行阶段时启动 superagent，会话占用一个实例名额。`me` 模式下可直接向其会话发 `sessions/prompt`。只读工具允许查询本任务，修改性编排调用仅在用户直接发起的轮次内放行。切回 `me` 时清理待投递的自动唤醒，切回自动编排时向常驻会话发送自上次切到 `me` 以来的分派与合并摘要。

`tasks/trace` 的 `worktree_setup_finished` 事件包含分派 ID、`success`、`log_path` 和 `outcome`。初始化失败会阻止启动成员。

### 能力请求与代分派

成员调用 `request_delegate(summary,brief,done_criteria,result_format?,refs?,target_hint?,kind?,args?)`，返回 `{request_id}`。`kind` 选择项目组登记且授权的能力，`args` 遵循能力的输入 schema。普通协助省略这两个字段。信封保存在任务板的 `capability_requests` 中，`envelope` 保留完整请求。CLI 用 `tasks result c_1` 查结果，驱动方通过 `assign.request_id` 将信封绑定到唯一执行分派。

`report_task(status,summary,result?,request_id?,artifacts?)` 校验活动分派和调用会话代次。信封执行分派必须传回绑定的 ID。进展和受阻保持开放，完成和失败关闭信封。产物一律使用相对 `tasks/<任务>/artifacts/<分派>/` 的路径。下游通过 `inputs: [{from_assignment,artifact}]` 引用，`after` 为本任务的前置分派 ID 数组。

`assign` 和 `send_message` 的可选 `idempotency_key` 按任务和操作名隔离。同键同参返回已有分派或投递 ID，异参返回状态冲突。重启后通过 `tasks/get.deliveries` 查阅各次投递的状态、代次、轮次和原因，关联会话通过 `delivery_state_changed` 事件同步。分派详情中的 `request` 指向绑定的信封；`created_by` 和 `replay_basis` 记录分派来源。

任务级 `assignment_replay` 默认关闭，由用户在进行中切换，与驱动方无关。开启后，可根据本任务明确完成的分派，或创建时所选的已审阅模板，为符合条件的请求代分派。冲突和无匹配交给当前驱动方。

`tasks/trace` 返回业务事件的 `seq` 和 `assignment`。分派事件包括 `params` 和 `replay_basis`，依据形如 `{event}` 或 `{template,version,step}`。开关变化记录在 `assignment_replay_changed`，能力请求的事件为 `capability_requested` 和 `capability_state_changed`。

## 待处理项

`attention/list {}` → 当前未处理项数组。每项为 `{id,kind,team,task,assignment,session,title,payload,options,created_at,resolution?}`。options 是 `{id,label,desc?}` 数组;回答必须使用实际返回的 option id。resolution 为 `{by,at,answer}`。失效由 system 处理,不能继续放行。

`attention/answer` 的参数把 Answer **平铺**,不是嵌套 `answer`:

```json
{"jsonrpc":"2.0","id":4,"method":"attention/answer","params":{"id":"n_1","option":"deny","text":"拒绝本次操作"}}
```

返回处理后的 AttentionItem;先回答者生效,后到者收到状态错误。Answer 字段为 `option?,text?,updated_input?`。引擎不支持修改工具输入时不能依赖 `updated_input` 生效。

| kind | payload 重点 | 应答用途 |
|---|---|---|
| permission | action、tool_name、input、tool_call_id、可选 proposed_diff | allow / deny |
| question | question 或成员问题上下文，结构化备选项见 options | 使用 option 提交一个 id，或用 text 自由回答 |
| plan_approval | 计划内容/路径 | approve / reject,可附意见 |
| merge_confirm | assignments | merge / reject |
| access_request | member、path、reason | 确认已读;仍需修改配置 |
| memory_proposal | 提议 id 和内容 | accept / reject |
| plan_tampered | path | keep / restore |
| task_waiting | 失败原因、unknown_effects 等 | 按 options 恢复或取消 |
| capability_request | request、assignment、capability、args | 通过 tasks/assign 分派或 tasks/cancel_tool 取消 |
| assignment_ended | 分派结果 | 确认已读 |
| breaker_opened | target、reason | reset |

`proposed_diff` 为 `[{path,old_path?,patch?}]`，只有适配器提供时才返回。会话提问的应答同时带 `option` 和 `text` 时，以 `option` 的选项 ID 为准。发送自由文本时，请省略 `option` 或传 `null`。

不同来源的 payload 可以有补充字段,客户端展示完整载荷,不从标题猜动作。

## 文件、记忆、管理

| 方法 | params | result |
|---|---|---|
| `workspace/browse` | `{path}` | `{path,entries:[{name,path,directory,symlink,size?}],truncated}`;最多2000项 |
| `files/read` | `{path,offset?,limit?}` | `{path,content,offset,next_offset,size,truncated}`;UTF-8 文本，字节数默认 64 KiB，限制在 4 B 至 1 MiB |
| `memory/proposals` | `{}` | 待审提议数组 |
| `memory/decide` | `{proposal,accept}` | `null`;批准后写入Git并关闭对应待处理项 |
| `breakers/list` | `{}` | `[{target,reason,opened_at}]` |
| `breakers/reset` | `{target}` | `null`;target=`member:team/member` 或 `tool:team/tool` |
| `devices/add` | `{name,url?}` | `{name,token,link}`;仅本机;url 覆盖 gateway.public_url,两者至少提供一个 |
| `devices/list` | `{}` | `[{name,created_at,last_seen,revoked}]`;仅本机 |
| `devices/revoke` | `{name}` | `null`;仅本机 |
| `prompts/preview` | `{team,member}` | 返回当前配置拼装的分派系统提示词，superagent 的任务字段显示占位符 |
| `prompts/get` | `{scope,target}` | 读取已登记的规则文件正文字符串。scope 为 agent（定义名）或 team（项目组名） |
| `prompts/save` | `{scope,target,previous,content}` | 原子保存。previous 与当前磁盘内容不同则报冲突。手动重载后生效 |
| `skills/catalog` | `{team,member}` | 返回技能目录、成员选择和角色自带项 |
| `skills/save` | `{team,member,previous,selected}` | 保存成员技能选择，随后手动重载配置、同步技能 |
| `skills/sync` | `{team, member?}` | 按成员返回 `synced`、技能版本清单及新增、更新和移除的名称（`changes`）、`skipped` 和活跃会话及任务、或 `failed` 和原因 |
| `memory/inbox_list`、`memory/inbox_read` | `{team}` 或 `{proposal}` | 分别列出项目组草稿、读取正文和标签 |
| `memory/inbox_archive`、`memory/inbox_discard` | `{proposal,content,tags,layer?}` 或 `{proposal}` | 人工审核归档或丢弃草稿，返回 null |
| `memory/extract` | `{task}` | 为已结束任务排队提炼记忆，返回 null。重复在途请求返回状态错误，人工审核草稿后才可检索 |
| `daemon/reload` | `{}` | 用户通过本机或已认证 WebSocket 手动重载，返回 `{generation, ok, error, broken_teams:[{team,errors}]}`。全局失败沿用原配置代数 |
| `daemon/restart` | `{drain?}` | `null`;仅本机,drain 默认false |
| `mcp/message` | `{message:MCP帧}` | `{message:应答帧或null}`;仅已认证的转接会话 |

文件接口允许读取登记目录和任务目录（含 `worktrees/`），符号链接按解析后的路径检查。`workspace/browse` 只给普通文件返回字节数 `size`。目录至多返回文件系统枚举到的前 2000 项，按名称排序；只有发现第 2001 项才返回 `truncated: true`。读取元数据时已经消失的条目会被跳过，仍计入扫描上限。其他 I/O 错误照常返回。

`files/read` 从字节 `offset` 开始，遇跨段 UTF-8 字符时保留给下一页。按响应的 `next_offset` 续读，直到 `truncated: false`。从字符中间起读、非法 UTF-8、文件末尾残缺字符或包含 NUL 的分段返回 `-32602`。

restart 令 daemon 退出,由服务管理器重启;drain 会拒绝新轮次,等待活动会话空闲,期间仍可回答待处理项。设备链接为 `banzi://add?url=…&token=…`,url 使用标准查询参数编码。接受 ws/wss/http/https,后两者规范化为 ws/wss;拒绝缺少主机、含用户名密码或 fragment 的地址。校验失败不创建设备。

## ACP 投影

`banzi acp --team <team> [--member <member>] [--task <task>]` 提供 ACP v1 stdio。支持 initialize、session/new/load/list/prompt/cancel/set_mode。编辑器 cwd 不覆盖登记目录。权限投影为 request_permission;问题以文本展示并接受下一条 prompt 回答。断线最多重连60秒,恢复日志但不重发未知送达的 prompt。尚不声明 elicitation、subagents 或客户端 fs/terminal 能力。关闭的直接会话可加载记录;再次 prompt 时核对目录和名额后恢复原线程,无法 resume 时带历史摘要启动。任务会话需先 tasks/recover。直接会话默认只读沙箱,写入仍需审批。

## 变更记录

| 版本 | 日期 | 变化 |
|---|---|---|
| 1 | 2026-11-13 | 骨架初版,未发布 |
| 2 | 2026-11-14 | 会话/任务主链路与历史、权限、控制方法落地 |
| 3 | 2026-11-14 | attention 独立持久游标;turn_state 终止原因与错误;SessionInfo.cwd、TaskInfo.plan_approved、sessions/set_model;完成接口目录 |
| 4 | 2026-11-14 | memory_propose 增加可选 path,支持审阅已有记忆修改;config_changed 记录加载结果 |
| 8 | 2026-12-01 | 项目组与任务路径、会话设置与引擎能力快照、任务与会话 ID 分页、目录截断和 UTF-8 续读 |
| 9 | 2026-12-02 | 常驻 superagent、worktree 初始化、拟改动和结构化提问选项 |
| 10 | 2026-12-05 | 手动重载向已认证设备返回代数和错误，增加规则文件编辑、技能同步和按任务提炼草稿。记忆工具按当前项目组挂载清单检索，可用 `block` 指定记忆块。 |
| 11 | 2026-12-07 | `get_team` 和 `list_members` 返回的成员 `skills` 字段返回显式技能名数组。模型和思考强度支持会话级覆盖。 |

协议 4 新增记忆工具参数 `memory_propose {layer,path?,content,evidence}`。省略 path 创建条目;填写已有根目录 Markdown 文件名(可含 `_index.md`)提出修改,不能是路径或符号链接。content 是新的完整正文;系统附加本次来源。提议保存旧内容并展示删除/新增 diff,批准时原文发生变化则拒绝覆盖,需要重新提议。所有改动仍走人工审阅。

业务事件 `config_changed.data` 为 `{generation,ok,error,broken_teams:[{team,errors}]}`;全局配置失败不替换快照,因此 generation 不变。成功重载影响后续分派/工具请求,进程级设置在空闲后重建实例;监听地址仍需重启。

`tasks/cancel_tool` 与 superagent 的 `cancel_tool` 共用 `{request:"r_1"}`,CLI 为 `banzi tasks cancel-tool r_1`。成功返回取消后的 ToolRequestInfo,状态和 tool_state_changed 事件在同一事务写入;重复取消或已完成请求返回 -32004。成员收到取消结果,其他排队请求继续执行。工具失败次数达到配置的熔断窗口阈值时通知 superagent 一次,并保留给我的熔断待处理项;重置前不重复通知。

常用 CLI 查看命令默认输出可读文本,脚本使用全局 `--json` 获取完整结果(例如 `banzi --json status`、`banzi tasks status t_1 --json`)。`status --watch` 每次显示一个完整快照;ACP、MCP 和 `sessions log --raw` 保持各自格式。设备示例:`banzi devices add phone --url wss://banzi.example.com/`;配置了 gateway.public_url 后可省略 --url。首版提供完整链接,没有内置二维码渲染。

协议 6 增加能力请求、执行分派关联、分派轨迹和任务级代分派开关。
