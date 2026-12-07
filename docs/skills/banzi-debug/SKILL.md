---
name: banzi-debug
description: 排查 banzi 服务启动或连接失败、任务卡住、成员无输出、命令失败以及模型或技能配置未生效。根据任务、分派、会话或实例 ID 定位 daemon 日志、引擎 stderr、原始协议记录和 SQLite 事件。
---

# 排查 banzi 故障

先确认故障发生的时间、运行 daemon 的用户，以及手头已有的项目组名或 ID。已知会话 ID 时可以直接看会话，只有任务 ID 时先查任务树。以下命令中的 `t_7`、`a_12`、`s_19` 均为示例。

## 找到对应的 daemon

Linux 和 macOS 的默认配置目录都是 `~/.config/banzi`，数据目录都是 `~/.local/share/banzi`。`--config-dir`、`--data-dir` 优先于 `BANZI_CONFIG_DIR`、`BANZI_DATA_DIR`，其次才是默认值。以 daemon 的启动参数和运行用户为准。为当前排查终端设置相同目录后，后续 CLI 命令会使用这套配置。

```sh
export BANZI_CONFIG_DIR="${BANZI_CONFIG_DIR:-$HOME/.config/banzi}"
export BANZI_DATA_DIR="${BANZI_DATA_DIR:-$HOME/.local/share/banzi}"
banzi --json teams check
banzi --json status
```

- **CLI 连不上。** 读取 `$BANZI_DATA_DIR/daemon.lock` 查看登记的 Unix socket 路径。CLI 优先使用其中仍存在的 socket，再回退到 `config.toml` 的 `[gateway].socket`，默认是 `~/.local/state/banzi/control.sock`。锁文件记录路径，旧文件可以留在磁盘上。用 `banzi status` 验证服务是否实际响应。`teams check` 会先检查磁盘配置，输出 `engines: null` 表示这次没有取得运行中 daemon 的引擎自检结果。
- **Web 连不上。** 按 `[gateway].listen` 探测 HTTP，默认命令为 `curl -fsS http://127.0.0.1:8765/health`，正常返回 `ok`。若 CLI 正常而健康检查失败，检查 HTTP 监听地址。若健康检查正常而 Web 报错，在浏览器网络面板查看 `/ws` 的升级请求和 `hello` 应答，区分代理转发、设备认证与客户端协议版本问题。
- **daemon 启动即退出。** 首先看启动终端或进程托管器收集的 **stderr**。`banzi serve` 默认在此输出主日志。只有启动方把 stderr 重定向到 `logs/banzi.log` 时，才到该文件查找。需要复现启动错误时，在已停止的实例或独立测试实例上运行 `BANZI_LOG=debug banzi serve`。日志级别在进程启动时读取。

## 从任务找到相关记录

```sh
banzi --json tasks status t_7
banzi --json tasks trace t_7
banzi --json sessions list --task t_7
banzi --json tasks transcript a_12 --tail 30
banzi --json sessions log s_19
```

任务树中的 `assignments[].id` 是分派 ID，`session` 指向会话，`instance` 是实例名，例如 `reader-1`。排队中的分派可能还没有会话或实例。直接对话可用 `banzi --json sessions list --team <项目组>` 查找。`tasks trace` 提供按序号排列的业务事件，`sessions log` 提供最近最多 200 条合并后的会话记录。需要看适配器实际收发了什么时，使用 `banzi sessions log s_19 --raw`。此命令会连接 daemon 确定路径，并自动读取明文或解压后的内容。

下表的路径均相对于 **数据目录**。`<实例>` 表示完整实例名，例如 `reader-1`。

| 想查什么 | 文件位置 | 怎样使用 |
| --- | --- | --- |
| 成员或适配器进程报错 | `logs/agents/<实例>.log` | 子进程 stderr 按实例追加。每个文件上限 10 MiB，较早内容依次在 `.log.1` 至 `.log.3`。文件名不含项目组和会话 ID，结合同时段的会话记录判断归属。 |
| 任务内某次会话的原始收发 | `teams/<项目组>/tasks/<任务>/records/sessions/<会话>.ndjson` | 每行包含 `ts`、`dir`、`msg`。`out` 表示 banzi 发给引擎，`in` 表示引擎回给 banzi。 |
| 独立于任务的直接对话 | `sessions/<会话>/raw.ndjson` | 与任务内 raw 格式相同。两类 raw 在记录器正常关闭后压缩为 `.ndjson.zst`。 |
| 登记的命令工具失败 | `teams/<项目组>/tasks/<任务>/records/tools/<请求>.log` | 从任务时间线或工具事件取得请求 ID，如 `r_3`。这个文件保留命令的完整输出，引擎自己调用 shell 则查对应会话。 |
| worktree 初始化失败 | `teams/<项目组>/tasks/<任务>/records/tools/setup-<分派>.log` | 文件用分派 ID 命名，如 `setup-a_12.log`。hook 可能在成员会话创建前就失败。 |
| 任务结束后的摘要 | `teams/<项目组>/tasks/<任务>/records/transcript.md` | 包含任务计划、分派说明和上报结果。进行中的任务优先看 `tasks status` 和 `tasks trace`。 |
| daemon 离线时查状态 | `state.sqlite` | 用只读连接查询。任务业务事件在 `events`，会话增量在 `session_events`，实例、工作目录和最后更新时间可从 `sessions` 取得。 |

例如，检查 `reader-1` 最近日志，并离线读某个已压缩会话的末尾 5 帧。第二条命令适用于装有 `zstd` 的主机。

```sh
tail -n 80 "$BANZI_DATA_DIR/logs/agents/reader-1.log"
zstd -dc "$BANZI_DATA_DIR/teams/demo/tasks/t_7/records/sessions/s_19.ndjson.zst" | tail -n 5
```

daemon 离线时，下面的查询能把 `s_19` 对应到项目组、成员及实例序号。CLI 标识中的数字对应数据库整数主键。

```sh
sqlite3 -readonly "$BANZI_DATA_DIR/state.sqlite" \
  'SELECT team, member, instance, task_id, engine, cwd, turn, last_seq, updated_at FROM sessions WHERE id = 19;'
```

## 按现象决定下一步

- **任务一直等待。** 在 `tasks trace` 中找最后一个有进展的分派，再看 `banzi attention list` 和 `banzi breakers list`。前者可识别待审批或待回答的问题，后者可定位已熔断的成员或工具。若分派仍在队列，检查成员实例占用和任务并发上限。
- **成员无回复或突然退出。** 先从会话和实例 stderr 找到同一轮最后一条记录。raw 中有出站 prompt 但迟迟没有入站结果时，查引擎进程、凭据或上游错误。已有入站结果而 UI 空白时，对比 CLI 会话记录。CLI 也缺失则查适配器翻译与 daemon 记录错误，CLI 已有则查 Web 订阅或重连。进程内 fake 引擎没有子进程 stderr，raw 也只在适配器实际产生协议帧时创建。
- **配置、模型或技能看起来没生效。** 区分磁盘配置、运行时加载的配置和当前会话的设置。`teams check` 可校验磁盘内容，Web 会话设置或 `sessions list` 的 `settings` 可核对实际已知的模型和思考强度。项目组手动重载配置和发布成员技能是两个步骤。已发布的清单位于 `teams/<项目组>/homes/<成员>/synced-skills/current/.manifest.json`。直接读清单即可判断成员拿到哪一版。
- **历史 raw 找不到。** 检查任务归属、明文及压缩后缀。已归档任务还可查看同级的 `<任务>.tar.gz`。压缩 raw 按 `[records].raw_retention_days` 清理，默认 90 天。仍可从 SQLite 和任务时间线追溯已记录的业务事件。

报告中写明项目组、关联 ID、时间点和能区分故障层级的一条日志或事件。截取 raw 时只保留相关帧，遮盖设备令牌、认证头和私有 prompt。重载配置、重启服务、重置熔断或重新分派会改变现场，先记录原始状态。
