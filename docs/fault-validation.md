# 故障验收记录与重现

2026-11-15。部署方式由用户选择,本文件不要求安装 systemd/launchd。

## 已通过的边界

- ACP 在 fake 与真实 Codex 0.156.0（`gpt-5.6-luna`）上覆盖空闲重启，以及活动输出、审批等待和工具等待期间强杀 daemon。重连保留会话和游标，旧 prompt 与内带工具调用不会重放，迟到审批失效。持续离线时立即报告送达未知。订阅和会话恢复共用重连期限。
- SQLite:页数上限模拟 FULL,以及 macOS 独立 HFS+ 测试卷真正 ENOSPC,均无部分任务、事件或意图残留。释放空间后能继续创建任务,`integrity_check=ok`。
- 原始日志:ENOSPC 能发生在缓冲 flush。失败后不静默续写,close 等待写入线程退出并保留原文;重新打开前截去不完整末行,成功追加、压缩后前后完整记录都在。
- 2026-11-23 在独立 63 MiB APFS 镜像上复跑真实 ENOSPC，SQLite 回滚、原始日志失败和释放空间后的恢复通过（333.92 秒）。镜像已卸载。
- 2026-11-23 在独立 daemon 中用 Git `post-merge` 钩子停在 Git 已成功、SQLite 仍有 merge 意图的窗口，然后强杀。重启后，无检查命令的合并补记成功。有检查命令的合并保留意图，等待核对检查结果。两次都核验 Git 中的目标文件。
- 2026-11-24 在 Linux arm64 虚拟机中构建并运行 banzi，6 项 fake ACP 测试和独立 16 MiB tmpfs 卷的真实 ENOSPC 测试通过。
- Linux 实际进程探针用外置 fake 适配器启动同进程组的后台测试进程。强杀 daemon 后，直接适配器进程退出。daemon 重启 5 秒后，后台后代仍存活。探针已回收该后代。独立系统调用探针也复现了 `PR_SET_PDEATHSIG` 仅结束直接子进程的行为。

## 常规回归

从工作区根目录执行:

```sh
mkdir -p tmp docs/tmp
TMPDIR="$PWD/docs/tmp" TEMP="$PWD/docs/tmp" TMP="$PWD/docs/tmp" cargo test --manifest-path banzi/Cargo.toml
```

常规测试不调用真实模型、不填充磁盘卷。专门的卷测试默认 ignored,同时要求指定目录确实是独立挂载卷根目录、总容量不超过64MiB,填充量另有64MiB硬上限。

## macOS 真实 ENOSPC

本次用16MiB HFS+ 镜像,镜像与挂载目录都在工作区 tmp 下。以下是实际使用的命令;创建时使用尚不存在的镜像文件名。`hdiutil` 在本机有弃用提示,本次仍能正常执行。不要把工作区所在卷或普通数据目录传给测试。

```sh
mkdir -p tmp/banzi-enospc-volume docs/tmp
hdiutil create -size 16m -fs HFS+ -volname BANZI_ENOSPC tmp/banzi-enospc.dmg
hdiutil attach -nobrowse -mountpoint "$PWD/tmp/banzi-enospc-volume" tmp/banzi-enospc.dmg
BANZI_FAULT_VOLUME="$PWD/tmp/banzi-enospc-volume" TMPDIR="$PWD/docs/tmp" TEMP="$PWD/docs/tmp" TMP="$PWD/docs/tmp" cargo test --manifest-path banzi/Cargo.toml --test task_flow real_enospc -- --ignored --nocapture
hdiutil detach "$PWD/tmp/banzi-enospc-volume"
```

测试失败也应执行最后的卸载命令。本次已卸载,没有修改真实工作卷的容量或挂载设置。

故障前后两份日志已脱敏归档到 `tests/fixtures/faults/`,附 SHA256 校验值。原始证据保留于工作区:

- `tmp/banzi-p1-enospc-flush-before.log`:旧实现允许失败写入器静默恢复,回归失败。
- `tmp/banzi-p1-enospc-flush-after.log`:修复后通过,35.18秒。
- `tmp/banzi-p0-p1-tests.log`、`tmp/banzi-p0-p1-clippy.log`:常规全量与静态检查。

## 未覆盖

Linux 的同组后台后代回收出现可复现失败。Linux 上真实 Codex 的断线矩阵、持久文件系统 ENOSPC，以及 Git 合并后窗口以外的文件与 SQLite 跨介质崩溃点仍需验收。
