# fake 脚本与测试环境

确定性测试引擎 `fake` 的本地脚本格式（版本 **2**），实现位于 `src/engine/fake.rs` 与 `src/engine/fake/script.rs`。不调用真实模型、不启动 shell、不访问权限步骤声明的文件路径；通过真实的 `EngineEvent` 与 `oneshot` 通道验证权限应答、工具调用与取消行为。

本地脚本与客户端协议分别编号。`banzi fake-agent` 是外置适配器协议参考程序，不读取本格式。

## 配置与复测

以下为[项目角色设计](../architecture/config-and-skills.md#roles)的配置片段。两个文件分别编辑，脚本格式仍为 v2。

```toml
# config.toml
[engines.fake]
adapter = "fake"
script = "scripts/session.json"
```

```toml
# teams/demo.toml 中的普通成员
[[members]]
id = "fake-dev"
engine = "fake"
description = "测试成员"
```

脚本相对 `--config-dir` 解析,不相对 daemon 或成员的 cwd;支持绝对路径和 `~/`。通过 `Config::load` 加载时转换成绝对路径。直接构造 `FakeAdapter` 的测试应传绝对路径。每次创建会话时重新读取文件并固定该会话的内容;修改文件只影响之后创建的会话。自检会读取并解析脚本,错误含文件路径和 JSON 位置。脚本缺失/非法会导致自检失败和会话启动失败。

不写 `script` 时保留回声模式:每条 prompt 的文本块拼接后回复 `fake: <原文>`,然后结束本轮。

仓库中可执行的完整样例为 [session.json](../../tests/fixtures/fake/session.json),按顺序发送“演示”“权限”“提问”“挂起”“崩溃”;“挂起”需先取消才能进入下一轮。运行适配器及 Host 集成测试:

```sh
# 在工作区根目录运行,临时文件留在工作区内。
mkdir -p tmp
TMPDIR="$PWD/tmp" TEMP="$PWD/tmp" TMP="$PWD/tmp" \
  cargo test --test fake_script
```

## 顶层与轮次

```json
{
  "version": 2,
  "turns": [
    {"contains": "你好", "steps": [{"type": "message", "text": "你好。"}]},
    {"steps": [{"type": "wait"}]}
  ]
}
```

`version`、`turns` 和每轮 `steps` 必填。每个会话有独立游标,每次成功接收 prompt 消费下一轮。`contains` 可省,存在时检查所有文本块拼接后是否包含该子串。不是按关键字搜索其他轮次。不匹配、脚本耗尽、会话忙或已退出时 prompt 返回错误,不消费轮次、不另发 TurnEnded。取消已经接受的轮次会消费它;之后继续下一轮。非文本 prompt 仅参与正常传递,匹配时忽略非文本块。

顶层、轮次和步骤拒绝未知字段,`update` 步骤的 `event` 字段采用 banzi 的引擎输出类型。脚本版本不兼容时报错,没有自动兼容或回声回退。

## 步骤

| type | 字段 | 行为 |
|---|---|---|
| `message` | `text` | 发 AgentMessageChunk;多个步骤表示多个文本块 |
| `thought` | `text` | 发 AgentThoughtChunk |
| `update` | `event` | 发送会话流事件(格式见[会话事件模型](event-model.md)) |
| `delay` | `ms`(非负整数) | 可取消的延时,单位毫秒 |
| `wait` | 无 | 一直挂起,直到取消或关闭,模拟超时/不结束本轮 |
| `permission` | `action`、`tool_name`、`input`;可选 `tool_call_id`、`on_allow`、`on_deny` | 发 Permission 并等 responder,按允许/拒绝插入分支 |
| `question` | `question`;可选 `options`、`answers`、`otherwise` | 发 Question;answers 按完整答案精确匹配分支,未命中走 otherwise |
| `tool` | `name`、`arguments`;可选 `echo_result`、`on_success`、`on_error` | 发 ToolCall 并等结果;先核对当前会话工具表 |
| `end` | 可选 `stop_reason`、`cost_usd`、`error` | 结束本轮并丢弃剩余步骤;默认 end_turn,费用/错误默认为 None |
| `exit` | 可选 `code` | 发 Exited,模拟进程退出;null/省略表示信号退出,整个会话不再接受操作 |

分支均为步骤数组,默认空数组,执行后回到主序列。分支内 end/exit/wait 同样作用于整轮。普通步骤耗尽时自动发一次成功 TurnEnded。`cost_usd` 必须是非负有限数;`error` 用于模拟接口故障但保留会话。`stop_reason` 使用 banzi 的值，例如 `end_turn`、`cancelled`、`max_turns`。

`update` 使用现有类型,例如:

```json
{"type":"update","event":{"type":"tool_call_started","call_id":"call-1","name":"read","title":"读取文件","kind":"read"}}
{"type":"update","event":{"type":"tool_call_updated","call_id":"call-1","status":"completed"}}
{"type":"update","event":{"type":"plan_updated","entries":[{"id":"1","title":"检查文件","status":"completed"}]}}
{"type":"update","event":{"type":"usage_updated","turn":{"input_tokens":100,"output_tokens":28,"cost_usd":0.01}}}
```

最后一行的 100 输入与 28 输出折算为 $0.00024。模拟上报金额 $0.01 单独保存在 `cost_usd`。缓存口径与多轮汇总见[用量事件](event-model.md#33-计划设置与用量)。

以上每行是一个独立步骤示例,放入 `steps` 数组时需用逗号分隔。工具会话流的 update 与实际工具请求分开:想同时展示工具卡片和发起调用,显式安排 update + tool + update;fake 不自动生成展示事件。

## 权限、提问与工具

```json
{
  "type": "permission",
  "action": {"kind": "execute", "command": "echo demo"},
  "tool_name": "fake_command",
  "input": {"command": "echo demo"},
  "on_allow": [{"type": "message", "text": "已允许"}],
  "on_deny": [{"type": "message", "text": "已拒绝"}]
}
```

`action` 是统一 ToolAction,`input` 原样出现在 PermissionRequest。允许分支也不会执行命令。`updated_input` 和拒绝原因只作为回答被接收,不会改写后续脚本。

```json
{
  "type": "question", "question": "选哪个颜色？", "options": ["红", "蓝"],
  "answers": {"蓝": [{"type": "message", "text": "选择蓝色"}]},
  "otherwise": [{"type": "message", "text": "其他回答"}]
}
```

```json
{
  "type": "tool", "name": "report_task", "arguments": {"status": "done", "summary": "已核对结果"},
  "echo_result": true,
  "on_success": [{"type": "message", "text": "工具成功"}],
  "on_error": [{"type": "message", "text": "工具失败"}]
}
```
验证委派时，让来源成员的一轮调用 `request_delegate`，提供 `summary`、`brief` 和 `done_criteria`。用返回的请求 ID 派发给另一成员，执行方在 `report_task.arguments` 中填写 `request_id`。来源成员下一轮可用 `contains` 匹配回传的报告摘要。完整测试见[看板用例](../../tests/task_flow/kanban.rs)。

工具必须在 `SessionSpec.banzi_tools.tools` 或之后 `set_tools` 提供的表里。检查在执行步骤时发生,所以等待权限/提问期间也可更新工具表。已有请求不撤回;之后的调用使用最新表。未登记的工具不向上游派发,本轮以错误结束。参数的业务验证仍由 ToolService 负责,fake 不执行 JSON Schema 校验。`echo_result` 默认 false;开启后先把结果文字作为消息发出,再按 `is_error` 选择分支。

**Memory 联调。** [记忆参考事件](event-model.md#memory-reference)由 daemon 在真实匹配、投递或访问时生成。测试通过带 `@memory:` 的用户消息触发注入，通过 `tool` 步骤实际调用 `memory_search`、`memory_read`，核对同轮重复引用只附一次正文、重复主动读取逐次记录。不要用 `update` 模拟服务端的 `memory_reference`。管理员测试应覆盖空上下文启动、工具范围、退出后的脱敏归档与禁止恢复。fake 本身不支持续接，具备续接能力的适配器仍须单独核对。

## 生命周期与能力边界

prompt 只启动任务,不会等延时、权限、提问或工具结果,因此 Host 持有的会话锁可以及时释放。取消会丢弃当前任务并等待释放所有 responder,然后仅发一次 Cancelled;迟到回答失败,不会进入旧分支。空闲 cancel 无事件。shutdown 丢弃当前轮次并发一次 Exited,重复 shutdown 无事件。自然结束与取消竞争时只产生一个终态。丢弃会话对象也会停止执行任务。

回答通道被上游丢弃时,当前轮次以带 error 的 TurnEnded 结束,仍可继续下一轮。exit 与 shutdown 后不再接受 prompt、控制或工具表更新。每次启动得到进程内唯一的引擎会话 ID。

fake 的 set_model/set_mode/set_thinking 仅模拟成功应答,不改变脚本和游标,也不生成配置更新;要测试配置通知可写 update。不支持恢复/分叉、原生技能或外部 MCP,相应能力为 false。支持费用只表示可从脚本 end 提供模拟值,不意味着有真实计费。
