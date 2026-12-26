# 服务部署与进程托管参考

运行前按[部署前检查](configuration.md#部署前检查)核对配置，启动后执行 `banzi teams check` 确认所需引擎可用。配置目录须放在所有 Agent 不可写路径下。以下 `systemd` 与 `launchd` 模板仅作参考。

---

## 1. Linux systemd 用户服务

构建 release 后，将可执行文件放入 `~/.local/bin/banzi`，将 `script/supervise.py` 放入 `~/.local/lib/banzi/supervise.py`，将 `script/banzi.service` 与 `script/banzi-failed.service` 放入 `~/.config/systemd/user/`（需 Python 3.11+）：

```sh
systemctl --user daemon-reload
systemctl --user enable --now banzi.service
journalctl --user -u banzi.service -f
```

- `Restart=always` 使 `banzi restart` 正常退出后也能自动拉起；5 分钟内连续异常超过 3 次将停止重启，排查后执行 `systemctl --user reset-failed banzi.service` 恢复。
- `KillMode=control-group` 用于确保停止服务时一并清理 daemon 的全部后代进程。
- 故障通知读取全局配置 `[notify].ntfy_url`，未配置则只写本机日志。

---

## 2. macOS launchd 用户服务

使用 `script/dev.banzi.plist` 模板，将 `@HOME@` 替换为用户主目录，将 `@PYTHON@` 替换为 Python 3.11+ 绝对路径，预先创建 `~/.local/share/banzi/logs/`，渲染保存至 `~/Library/LaunchAgents/dev.banzi.plist`：

```sh
plutil -lint ~/Library/LaunchAgents/dev.banzi.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.banzi.plist
```

恢复与卸载命令：

```sh
launchctl kickstart gui/$(id -u)/dev.banzi
launchctl bootout gui/$(id -u) ~/Library/LaunchAgents/dev.banzi.plist
```

---

## 3. 优雅重启与故障恢复

- **优雅退出**：`banzi restart --drain` 停止接收新轮次，等待所有活动会话进入空闲状态（期间仍可回答挂起待办），关闭引擎并落盘事件与原始日志，最后执行 SQLite WAL checkpoint。再次发送终止信号可中止等待。
- **重启后恢复**：daemon 重启后，所有未结束任务统一进入 `waiting_for_me` 状态等待用户确认（不会自动重发未知送达状态的 Prompt 或重跑外部命令）。核对现场后运行 `banzi recover <任务>`（原会话不可用且确认使用新上下文时加 `--allow-fresh`）。

按[角色设计](configuration.md#role-reload)，切换个别角色的引擎、提示词或技能时可直接重载选中的运行实例，无需重启 daemon。此操作会立即中断执行并开启全新会话，当前版本尚待实现。

### 停机备份

停止实例后备份全局与项目配置、整个数据目录、外部源码和由用户维护的本地 Git 技能源。保留受管仓库的 Git 对象库、分支、索引以及未提交和被忽略的文件。仅复制 linked worktree 会丢失共享 Git 对象。只读技能库的导入副本无法代替用户在来源仓库中维护的完整版本历史。

<a id="memory-backup"></a>

### 记忆备份与恢复边界

在[停机备份](#停机备份)时，核对下列资料是否完整。另行备份数据目录外的只读知识源和 `authority` 快照。先在独立位置验证副本，避免远端检出覆盖本地未推送提交。

| 范围 | 核对内容 |
|---|---|
| 正式知识及运行状态 | `state.sqlite`、全局 `memory/`、各组受管仓库的 Git 数据及 `meta/memory/`、独立 Git 记忆源 `memory-sources/`。保留分支绑定、对象、工作树、未推送提交和未完成的本地写入记录 |
| [项目组私有记忆](../memory/design.md#storage) | 单独备份每组 `teams/<组>/memory/` 下的 `inbox/`、`archived/`、`decisions/` 和 `conversations/`。核对已采纳原稿、依据、基线与正式版本的映射，确认丢弃只留操作记录。普通直接对话另存于 `sessions/<会话>/conversation.ndjson`。以上内容不随正式知识推送 |

**管理员对话不会恢复。** 重启前将要保留的结果存为草稿。Dreaming 不保存独立批次或进度，已入箱草稿继续保留，需要继续时由用户重新选择范围发起。写档中断时保留现场，按[记忆诊断](diagnostics.md#memory)核对数据。

部署前的检查命令及 CI 入口见[工作区验收](workspace-acceptance.md)。
