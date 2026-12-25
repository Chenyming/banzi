---
name: banzi-debug
description: 排查 banzi 启动连接失败、任务卡住、成员无输出、命令或技能异常，以及记忆挂载、引用注入、草稿冲突、管理员会话、归档和 Git 同步问题。用 CLI、结构化日志和只读记录定位故障阶段。
---

# 排查 banzi 故障

先确认故障发生的时间、运行 daemon 的用户，以及手头已有的项目组名或 ID。已知会话 ID 时可以直接看会话，只有任务 ID 时先查任务树。先记录当前时间和现有日志。重载、重启、清缓存、重发、审批和重置熔断都会改变现场。以下命令中的 `t_7`、`a_12`、`s_19` 均为示例。

遇到记忆不可见、引用未展开、投稿或归档失败、管理员会话锁定、Dreaming 中断、Git 分叉时，先按[记忆工作台排障](references/memory.md)检查对应项目组。通过 banzi 岗位使用本指南时，可用 `skill_read` 传入已配置的完整 `source/name` 和 `path = "references/memory.md"`。管理员会话使用专用入口，通用 `sessions list` 和 `sessions log` 不显示其历史。

## 找到对应的 daemon

Linux 和 macOS 的默认配置目录都是 `~/.config/banzi`，数据目录都是 `~/.local/share/banzi`。`--config-dir`、`--data-dir` 优先于 `BANZI_CONFIG_DIR`、`BANZI_DATA_DIR`，其次才是默认值。以 daemon 的启动参数和运行用户为准。为当前排查终端设置相同目录后，后续 CLI 命令会使用这套配置。

```sh
export BANZI_CONFIG_DIR="${BANZI_CONFIG_DIR:-$HOME/.config/banzi}"
export BANZI_DATA_DIR="${BANZI_DATA_DIR:-$HOME/.local/share/banzi}"
banzi --json status
banzi --json config check
```

- **CLI 连不上。** 先看下方文件日志。自检与恢复期间尚未监听，内置 Pi 首次安装可能耗时较长，终端有等锁与解包进度。不要反复重启。读取 `$BANZI_DATA_DIR/daemon.lock` 查看登记的 Unix socket 路径。CLI 优先使用其中仍存在的 socket，再回退到 `config.toml` 的 `[gateway].socket`，默认是 `~/.local/state/banzi/control.sock`。锁文件记录路径，旧文件可以留在磁盘上。用 `banzi status` 验证服务是否实际响应。`teams check` 会先检查磁盘配置，输出 `engines: null` 表示这次没有取得运行中 daemon 的引擎自检结果。
- **Web 连不上。** 按 `[gateway].listen` 探测 HTTP，默认命令为 `curl -fsS http://127.0.0.1:8765/health`，正常返回 `ok`。若 CLI 正常而健康检查失败，检查 HTTP 监听地址。若健康检查正常而 Web 报错，在浏览器网络面板查看 `/ws` 的升级请求和 `hello` 应答，区分代理转发、设备认证与客户端协议版本问题。
- **daemon 启动即退出。** 取得单实例锁后查 `logs/banzi.log`，按 `boot_id` 找 `daemon.startup` 的最后阶段和 `daemon.failed` 的错误码。拿锁前的失败、错误详情及 Pi 安装子进程日志查终端或托管器 stderr。需要提高日志级别时，在独立复现环境使用 `BANZI_LOG=debug banzi serve`。勿让 stderr 和结构化日志写到同一文件。
- **离线排障。** daemon 已退出时，直接按下面的文件和只读 SQLite 查询排查。`sessions log --raw` 仍需 daemon 确定会话路径。`banzi config check` 只校验磁盘配置。`banzi teams check` 在连通时会重新探测引擎，若要保留冷启动现场，应先记录原始日志。

## 从文件串起一次请求

默认 `info`。每行一个 JSON 对象，`ts` 为 UTC。下面的 shell 函数按旧到新读取当前数据目录的五份日志，仅依赖本地文件。没有 `jq` 时可直接用 `tail` 或按带引号的字段搜索。只读取可信的数据目录。

```sh
banzi_debug_rows() {
  for suffix in .4 .3 .2 .1 ''; do
    file="$BANZI_DATA_DIR/logs/banzi.log$suffix"
    if [ -f "$file" ]; then cat "$file"; fi
  done
}

banzi_debug_rows | jq -Rc 'fromjson? | select(.event=="daemon.start" or .event=="daemon.failed" or .event=="daemon.stop" or .event=="gateway.listening" or .event=="log.dropped")' | tail -n 20
banzi_debug_rows | jq -Rc 'fromjson? | select(.task_id=="t_7" or .assignment_id=="a_12")' | tail -n 60
banzi_debug_rows | jq -Rc 'fromjson? | select(.session_id=="s_19")' | tail -n 80
```

1. 用故障时段的 `boot_id` 区分重启。通过 `delivery.state` 找到 `session_id`、`generation`、`delivery_id` 和 `turn_id`。独立会话可直接从 `session_id` 入手。任务和轮次都可能形如 `t_7`，按字段匹配。
2. 对请求号同时限定启动标识。下例按实际值替换。该请求号由服务生成，不能拿客户端 JSON-RPC 的 id 直接查。异步工作可能没有请求号，改用投递和会话关联。

```sh
banzi_debug_rows | jq -Rc --arg boot '替换为实际启动标识' --argjson req 6 'fromjson? | select(.boot_id==$boot and .request_id==$req)'
banzi_debug_rows | jq -Rc 'fromjson? | select(.delivery_id=="dl_12" or (.session_id=="s_19" and .turn_id=="t_12"))'
```

3. 先看 `rpc.received`、`rpc.failed` 或 `rpc.completed`。成功表示服务端处理已返回。对没有收到更新的客户端，再看 `gateway.lagged`、订阅游标、重连及历史补发。常规快速查询只在 DEBUG 记完成行。
4. 文件日志写失败时查 stderr。发现 `log.dropped` 时记录 `skipped`，轮转、进程强杀和更高日志级别也会造成记录缺口。缺少一行不能证明某条消息未送达。不要凭缺行自动重发。

## 从任务找到相关记录

```sh
banzi --json tasks status t_7
banzi --json tasks trace t_7
banzi --json sessions list --task t_7
banzi --json tasks transcript a_12 --tail 30
banzi --json sessions log s_19
```

任务树中的 `assignments[].id` 是分派 ID，`session` 指向会话，`instance` 是实例名，普通成员例如 `reader`，带队人例如 `superagent-1`。排队中的分派可能还没有会话或实例。直接对话可用 `banzi --json sessions list --team <项目组>` 查找。`tasks trace` 提供按序号排列的业务事件，`sessions log` 提供最近最多 200 条合并后的会话记录。需要看适配器实际收发了什么时，使用 `banzi sessions log s_19 --raw`。此命令会连接 daemon 确定路径，并自动读取明文或解压后的内容。

下表的路径均相对于 **数据目录**。`<实例>` 表示完整实例名，普通成员例如 `reader`，带队人例如 `superagent-1`。

| 想查什么 | 文件位置 | 怎样使用 |
| --- | --- | --- |
| 启动、调度和轮次 | `logs/banzi.log` | 20 MiB 一份，旧日志按新到旧为 `.1` 到 `.4`。 |
| 带队人进程报错 | `teams/<项目组>/logs/agents/superagent-<会话>.log` | 带队人 stderr 按会话记录。普通成员、直接对话与管理员不写独立 stderr 文件。 |
| 任务内会话的诊断帧 | `teams/<项目组>/logs/sessions/<任务>/<会话>.ndjson` | `out`、`in` 分别表示发送和接收。带队人可有原始协议帧，普通成员只保留能安全识别的协议定位。 |
| 普通直接对话 | `sessions/<会话>/raw.ndjson` 和 `conversation.ndjson` | 前者仅协议定位，后者为脱敏的逐条会话档案。任务内与直接对话的诊断帧在记录器正常关闭后压缩为 `.ndjson.zst`。 |
| 记忆管理员 | `teams/<项目组>/memory/conversations/<会话>.ndjson` | 只留脱敏会话档案。写档失败用 `banzi --json memory curator <组>` 核对 `archive_error`。修正后按[归档核对步骤](references/memory.md#归档中断与-git-同步)复核。不能恢复管理员历史或重发操作。 |
| 登记的命令工具失败 | `teams/<项目组>/tasks/<任务>/.banzi/tools/<请求>.log` | 从任务时间线或工具事件取得请求 ID，如 `r_3`。这里保存经检查的输出，敏感内容会被遮盖，超限或无法检查的输出仅留提示。引擎自己调用 shell 则查对应会话。 |
| 任务状态与历次完成摘要 | `teams/<项目组>/tasks/<任务>/.banzi/task.json` | 对照同目录的 `events.ndjson` 和 `conversations/<成员>.ndjson`。先用 `tasks status` 检查档案保存情况，保留差异，按需执行 `tasks check-archive`。 |
| daemon 离线时查状态 | `state.sqlite` | 用只读连接查询。任务业务事件在 `events`，会话增量在 `session_events`，实例、工作目录和最后更新时间可从 `sessions` 取得。 |

例如，查看项目组 `demo` 的带队人会话 `s_19` 日志，并离线读已压缩的末尾 5 帧。第二条命令适用于装有 `zstd` 的主机。

```sh
tail -n 80 "$BANZI_DATA_DIR/teams/demo/logs/agents/superagent-s_19.log"
zstd -dc "$BANZI_DATA_DIR/teams/demo/logs/sessions/t_7/s_19.ndjson.zst" | tail -n 5
```

daemon 离线时，下面的查询能把 `s_19` 对应到项目组、成员及实例序号。CLI 标识中的数字对应数据库整数主键。

```sh
sqlite3 -readonly "$BANZI_DATA_DIR/state.sqlite" \
  'SELECT team, member, instance, task_id, engine, cwd, turn, last_seq, updated_at FROM sessions WHERE id = 19;'
```

## 判断最后一个有证据的阶段

| 现象 | 先查什么 |
| --- | --- |
| 卡片待分派 | 用 `banzi tasks status t_7 --json` 查看 `delegations`。请求为 `pending` 时核对驱动方式、来源与待办，手动模式需用户指定或直接要求带队人派发。 |
| 结果尚未回送 | 用请求 ID 找到 `requester` 和执行分派。核对来源会话是否结束本轮并进入等待、任务是否待恢复、任务容量与投递记录。其他协助未完成不会拦住这张卡的回送。 |
| 分派没有开始 | `member_busy`、`turn_active` 查占用，检查当前轮次、任务工作树和成员的目录授权。`scheduler.cleared` 仅表示扫描时旧等待已消失，结合 `assignment.state` 验证是否启动。 |
| 投递停在队列 | 由 `delivery.state` 对照任务树的 `deliveries`，检查当前轮次、代次与暂停点。`uncertain` 先核实外部效果，再由用户决定如何处理。 |
| 引擎尚无输出 | 看 `engine.launch_result.ok`、`prompt.submitted.ok`、`turn.first_update` 和 `turn.first_text`。提交成功只说明适配器已接受调用。首个更新可以是思考、工具或用量。 |
| 工具或审批等待 | `tool.completed.start_seq` 对应同轮 `tool.started.seq`。查 `attention.pending` 是否已有相同 `attention_id` 的 `attention.resolved`，并对照待办。 |
| 轮次结束或进程消失 | 看 `turn.completed.status`、`elapsed_ms`、`engine.exited` 及同一代实例 stderr。轮次耗时包含工具和人工等待。 |

## 按现象决定下一步

- **任务一直等待。** 在 `tasks trace` 中找最后一个有进展的分派，再看 `banzi attention list` 和 `banzi breakers list`。前者可识别待审批或待回答的问题，后者可定位已熔断的成员或工具。若分派仍在队列，检查本任务中同一成员的活动分派、初始化和待回送记录。
- **成员无回复或突然退出。** 从 `prompt.submitted`、`turn.completed` 和 `engine.exited` 对照同一次会话。已有入站结果而 UI 空白时，对比 CLI 会话记录和 Web 订阅游标。草稿工具的正文、私有依据、参数和结果不会存入诊断帧。核对本组收件箱及业务事件中的提议 ID 和修订。进程内 fake 引擎没有子进程 stderr。
- **配置、模型或技能看起来没生效。** 区分磁盘配置、运行时加载的配置和当前会话的设置。`teams check` 可校验磁盘内容，Web 会话设置或 `sessions list` 的 `settings` 可核对实际已知的模型和思考强度。项目组重载配置和向岗位同步技能是两个步骤。检查该位置的 `skill_sources`、`skills`、`preload` 和最近同步结果。活跃会话所在岗位可能被跳过。核对 `teams/<项目组>/runtime/<成员>/synced-skills/current/.manifest.json` 中的 `source`、`name`、`commit` 和 `digest`，区分来源仓库最新提交和成员已发布的副本。
- **历史 raw 找不到。** 检查任务归属、明文及压缩后缀。原始收发位于任务工作树外，不进入任务档案和导出包。压缩 raw 按 `[records].raw_retention_days` 清理，默认 90 天。仍可从 SQLite 和任务时间线追溯已记录的业务事件。

报告中写明故障时间和时区、项目组、`boot_id`、关联 ID、最后成功阶段和首个异常阶段。附最小证据及尚无法确认的部分。截取 raw 时只保留相关帧，遮盖设备令牌、认证头和私有 prompt。不要导出完整草稿、原始依据、管理员对话、配置文件或 SQLite 数据库。重载配置、重启服务、重置熔断或重新分派会改变现场，先记录原始状态。
