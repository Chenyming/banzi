# 成员之间怎样交接工作

客户端协议 v27。用户或 superagent 指定执行成员，也可为任务开启按建议派发。banzi 记录来源、派发和报告。执行人向 banzi 上报，来源成员根据结果决定下一步。成员之间没有直连通道。

## 投递一张卡

假设项目规则要求 developer 修改配方后交给 builder 编译。规则写在项目说明或成员提示词中。可以在 builder 的 `[[members]]` 条目写 `allow_delegate = false`。这样 builder 可使用授权工具、接单并上报，不能再调用 `request_delegate`。该选项默认开启。

developer 先准备好对方可以读取的材料。例如把补丁写入 `team_info.outbox`，通过 `report_task` 上报 `progress` 并附上 `artifacts: ["change.patch"]`。从报告中读取实际归档路径。下面的目录名仅为示例。

```json
{
  "summary": "编译修改后的配方",
  "brief": "在项目约定的版本上应用附件中的补丁，运行项目构建，返回结果与日志。",
  "done_criteria": "列出实际使用的版本、构建结论和日志位置",
  "target_hint": "builder",
  "mode": "assist",
  "refs": ["artifacts/a_1/report-ABC123/change.patch"]
}
```

调用 `request_delegate` 后获得 `request_id`，例如 `c_1`。只有 `summary` 与 `brief` 必填。`target_hint` 是成员 ID，默认供派发人参考。开启 `hint_dispatch` 时有效建议直接派发，无效时显示原因并等待选人。`refs` 相对于 `team_info.task_dir`，只能引用本任务 `artifacts/` 或 `records/` 下的现有文件。各成员工作树独立，单写源码相对路径无法保证接收方看到相同的改动。项目也可以约定共享目录或提交号，banzi 不自动保存或检出源码。

## 选人和等待

- `assist` 是默认方式。来源成员投卡后可以继续当前轮次，结束本轮即可等待，无需另报 `blocked`。等待期间同任务同成员的后续卡排队，其他任务独立运行。报告逐份送回原会话，未收齐前不能上报 `done`。
- `handoff` 适用于独立移交。来源成员可以先完成。报告更新卡片和来源会话的记录，不向正在执行其他卡片的成员插入新指令。

用户在看板选人，也可用 `banzi tasks assign t_1 builder --request-id c_1 --brief "按附件说明构建并交付日志"`。superagent 使用 `assign_card`。已排队但尚未投递的卡可以修改执行说明。执行方通过 `team_info` 读取生效的 `brief`、`done_criteria` 和 `handoff`，不必从历史记录猜测使用哪版说明。

## 报告与附件

builder 把日志写到本次分派的 `outbox`，例如任务目录下的 `scratch/builder/a_2/build.log`。调用 `report_task` 时携带收到的委派 ID。

```json
{
  "request_id": "c_1",
  "status": "done",
  "summary": "已执行构建，编译失败，日志显示缺少头文件。",
  "artifacts": ["build.log"]
}
```

`done` 表示完成了受托工作。无法执行时用 `failed` 说明原因。两种报告都会按投卡方式返回。banzi 不解读日志或退出码，也不自动开下一张卡。用户可通过 `banzi tasks result c_1` 查看结果。

归档仅复制明确列出的文件或目录，拒绝路径越界和符号链接。报告中的附件路径相对于 `artifacts/`，例如 `a_2/report-XYZ456/build.log`。再次上报同名文件会生成新的目录。转交该文件时在 `refs` 中补上 `artifacts/` 前缀。
