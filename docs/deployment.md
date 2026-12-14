# 服务部署与验证范围

先运行 `banzi teams check`,确认配置和所需引擎可用。配置目录不要放进成员可写的源码目录。主程序和脚本由我安装,daemon 本身不安装服务。部署方式由用户选择,不限定 systemd、launchd 或其他进程托管方式。以下模板仅作可选参考,无需 systemd/launchd 专项验收,也不作为交付条件。banzi 自身的退出、恢复和进程回收仍需验证。

## Linux systemd 用户服务

构建 release 后,将可执行文件放到 `~/.local/bin/banzi`,将 `script/supervise.py` 放到 `~/.local/lib/banzi/supervise.py`,将两个 `.service` 文件放到 `~/.config/systemd/user/`。Python 需要3.11或更新版本。按实际部署需要配置 PATH,引擎命令也可以在 config.toml 写绝对路径。

```sh
systemctl --user daemon-reload
systemctl --user enable --now banzi.service
journalctl --user -u banzi.service -f
```

`Restart=always` 使正常的 `banzi restart` 也重新拉起。5分钟内最多启动3次,达到上限后需要检查原因再 `systemctl --user reset-failed banzi.service` 并启动。显式 `systemctl --user stop banzi` 不会自动拉起。KillMode=control-group 用于清理 daemon 的后代进程。故障通知读取已有 `[notify] ntfy_url`,没有配置则仅写本机日志。

## macOS launchd 用户服务

`script/dev.banzi.plist` 是模板,先把 `@HOME@` 替换成用户目录,把 `@PYTHON@` 替换成 Python 3.11+ 的绝对路径。安装前创建 `~/.local/share/banzi/logs/`,并按上节放置主程序和 supervise.py。将渲染结果放到 `~/Library/LaunchAgents/dev.banzi.plist`。可以用 Python plistlib 读写模板,避免路径中的 XML 特殊字符破坏文件。

```sh
plutil -lint ~/Library/LaunchAgents/dev.banzi.plist
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/dev.banzi.plist
```

监督脚本处理正常 restart,并对5分钟内3次异常或过快退出停止重启。停止后检查 `launchd.log`,人工恢复用 `launchctl kickstart gui/$(id -u)/dev.banzi`。卸载用 `launchctl bootout gui/$(id -u) ~/Library/LaunchAgents/dev.banzi.plist`。没有自动安装或执行任何外部通知。

## 关闭与恢复

`banzi restart --drain` 停止接收新轮次,等待活动会话空闲,关闭引擎并落盘事件/原始日志,最后 checkpoint SQLite WAL。权限请求仍能回答;再次发送终止信号可结束等待。默认恢复不会重发未知是否送达的 prompt,也不重跑外部命令。任务进入待处理项,我核对后 `banzi recover <任务>`。

daemon 重启后所有未结束任务等待用户确认，包括排队中的新任务。旧配置 `auto_resume` 不会启动任务。用 `banzi recover <任务>` 恢复当前方案。

## CI

`.github/workflows/check.yml` 面向 banzi 独立仓库,运行 Linux/macOS 的格式、常规测试、clippy 和分层检查。当前目录尚未初始化 Git,没有推送或触发远端 CI。真实模型测试标为 ignored,不会在常规 CI 中消耗模型调用。
