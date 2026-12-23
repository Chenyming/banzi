# 服务部署与进程托管参考

运行前先执行 `banzi teams check` 确认配置与所需引擎可用。配置目录须放在所有 Agent 不可写路径下；部署方式由用户自行决定，以下 `systemd` 与 `launchd` 模板仅作参考。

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

---

## 4. CI 检查

`.github/workflows/check.yml` 在 Linux 与 macOS 环境运行格式检查、常规单元测试、Clippy、分层检查（`python3 script/check-layers.py`）、Pi 适配器测试与配置编辑器回归。真实模型测试默认标为 `#[ignore]`。
