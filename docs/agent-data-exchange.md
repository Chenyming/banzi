# banzi 成员间的数据交接

> 本文记录当前 v25 的交接操作。下一轮[目标架构](design/banzi-06-任务看板.md)取消项目组业务能力目录、源码快照和业务验证判定。

成员通过[任务看板](design/banzi-06-任务看板.md)提出协助。用户或 superagent 选择执行成员，banzi 保留请求与来源分派的关联。执行成员上报后，系统将结果和产物引用作为消息送回来源会话。成员之间没有直接消息通道。

## 1. 交接未提交的源码

以下示例使用客户端协议 v25。假设开发分派为 `a_1`，任务为 `t_1`。真实调用必须使用工具返回的 ID。成员可先用 `team_info` 读取当前的 `assignment` 和 `task_dir`。

修改 .bb 后，系统提示词要求开发成员将编译验证交给其他成员。先调用成员工具 `create_source_snapshot`，保存本次校验的文件范围。

```json
{"assignment":"a_1","paths":["recipes-demo/demo/demo.bb"]}
```

假设结果的 `id` 为 `snap_1`。调用 `request_delegate` 投递一张普通协助卡。

```json
{
  "summary": "编译验证 demo 配方",
  "brief": "用交接的源码快照构建 demo，保留构建日志。",
  "done_criteria": "上报构建结论、退出码和日志路径。",
  "source_snapshot": "snap_1"
}
```

快照必须由当前分派创建。快照委派省略 `kind` 和 `args`。受理后工具返回 `{"request_id":"c_1"}`，来源成员可以结束本轮。快照保留基准提交和源码树。验证成员使用独立检出，成功上报时再次核对源码树，验证记录关联实际执行分派。用户手动提交时可指定对应验证记录。提交范围与验证版本不符时须重新核对。

## 2. 绑定执行成员

三种入口选择一种即可。同一请求只能绑定一次。无论谁派发，卡片来源始终是原请求方。

- 在 Web 看板打开待分派卡，选择「分派成员」，确认执行说明及完成标准。
- superagent 调用 `assign_card`，参数为 `{"request_id":"c_1","member":"builder"}`。省略的说明和标准取自委派。
- 用户可通过 CLI 指定说明并保留请求 ID。

```sh
banzi tasks assign t_1 builder --request-id c_1 --brief "编译 demo 配方，保留日志"
banzi tasks status t_1
banzi tasks result c_1
```

若省略请求 ID 直接分派，系统创建一张独立卡，不会与待派请求关联。执行成员用 `team_info` 可以重读当前说明、完成标准和 `handoff`。其中 `handoff.request_id` 用于上报，`handoff.requester` 指向来源分派。改过的说明只投递最新版本。

## 3. 文件与报告

| 字段 | 相对目录 | 示例 |
|---|---|---|
| `report_task.artifacts` | 任务的 `artifacts/` | `["build/demo-c_1.log"]` |
| `request_delegate.refs` | 任务根目录 | `["artifacts/build/demo-c_1.log"]` |
| `create_source_snapshot.paths` | 来源成员的工作树 | `["recipes-demo/demo/demo.bb"]` |

执行方把日志写入任务的 `artifacts/build/demo-c_1.log`，再调用 `report_task`。例如构建成功时可以发送以下报告。

```json
{
  "request_id": "c_1",
  "status": "done",
  "summary": "demo 构建通过",
  "result": {"exit_code": 0},
  "artifacts": ["build/demo-c_1.log"]
}
```

- `progress` 和 `blocked` 表示进展或受阻。只有 `done` 和 `failed` 上报会结束本次执行。承接委派的所有上报都要携带其绑定的请求 ID。
- 上报允许文件和子目录，校验存在性并递归拒绝越界链接。`refs` 限于任务 `artifacts/` 或 `records/` 中存在的文件。两类路径均禁止绝对路径和 `..`。
- 交付目录由任务内的成员共享。用请求 ID 或明确的文件名区分多次构建。路径指向文件当前内容，不能证明代码版本。成员自己的临时草稿放在 `scratch/<成员>/`。
- 验证失败时上报 `failed`，给出原因和日志。每个终态结果单独送回，来源成员可据此修正、重新投递或上报失败。发生超时、取消时可查询请求的状态和原因。

## 4. 登记能力与普通协助

普通协助可附带 `refs`、`target_hint` 和 `result_format`。成员建议的人选只供派发时参考。结果格式以 `{` 开头时按 JSON Schema 对象校验，其他文字作为提示。

若希望校验请求方、执行资格、参数和输出格式，可用项目组配置的 `[[capabilities]]`。调用同一个 `request_delegate` 并指定 `kind`、`args`。执行方也可以投递新的协助。指定提交的构建可通过 `args.checkout_request` 引用同一来源分派已成功完成的检出，启动前检查目录、租约和实际提交。详见[配置手册](configuration.md)。

## 5. 审计与记忆

在 `banzi tasks trace t_1` 中按请求 ID 和分派 ID 核对投递方、派发人、执行方和上报。使用 `banzi --json tasks status t_1` 查看原始委派、有效说明、执行报告和会话投递记录。任务结束后由用户发起[记忆整理](memory-system.md)，长期经验经过用户审核后归档。交付文件、原始日志与任务分派记录各自保留。

实现入口包括 [委派与回送](../src/orchestrator/capabilities.rs)、[派发与上报](../src/orchestrator/assign_flow.rs)、[快照与提交](../src/orchestrator/commit.rs)及[产物路径校验](../src/workspace/shared.rs)。
