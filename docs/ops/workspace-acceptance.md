# 独立任务工作区验收

适用于 banzi 协议 v37、SQLite v24 和任务档案格式 v1。验收目标见[工作区核对清单](../architecture/workspace-and-records.md#6-实施核对清单)、[任务重开](../architecture/task-reopen.md#6-实施和验收)和[档案脱敏](../api/event-model.md#archive-redaction)。

<a id="memory-target"></a>

新版记忆功能的[验收场景 M01–M19](../memory/design.md#tests)另列。下方命令与历史结果只覆盖 v37，不能据此判定新版设计已经通过验收。

## 在临时项目组复现

从仓库根目录运行。需要 Rust、Node.js、Python 3 和支持 `git worktree add --orphan` 的 Git。新检出先按[源码构建说明](../../README.md#编译并安装)安装依赖。

```sh
mkdir -p tmp
export TMPDIR="$PWD/tmp" TEMP="$PWD/tmp" TMP="$PWD/tmp"
cargo build --locked
python3 -B script/workspace-acceptance.py -v
```

[CLI 验收脚本](../../script/workspace-acceptance.py)读取 README 中的三份示例，使用独立的配置、数据目录、Git 仓库、本机 socket 和回环端口。脚本只在临时仓库内设置提交身份。结束后关闭测试进程并清理本次创建的临时目录。

脚本覆盖首个孤立提交、按文件发布、归档、重启、重开和首次消息幂等。还会对照两次完成记录与导出包，核对工作序号、中文文件名及文件内容，并检查包内没有 Git 管理数据。

## 回归检查

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
python3 -B script/check-layers.py
npm --prefix web test
npm --prefix web run build
npm --prefix web run test:config
npm --prefix web run test:e2e
npm --prefix adapters/banzi-pi test
npm --prefix adapters/banzi-pi run test:daemon
```

浏览器测试需要 [Playwright Chromium](../ui/web-guide.md)。已有本机 Chromium 时可通过 `BANZI_WEB_CHROMIUM` 指定可执行文件。Pi 测试使用真实 SDK 和本地模拟模型，验证新会话能读到上一轮文件且不接收旧对话。上述命令无需发送真实模型请求。

按故障范围选择专项检查。

| 现象 | 用例 |
|---|---|
| 目录授权、共享交接或会话归属异常 | [工作区](../../tests/task_flow/workspace.rs)、[文件接口](../../tests/walking_skeleton.rs)、[配置](../../tests/config_safety.rs)、[会话](../../tests/session_flow.rs) |
| 重开、额度、历史投递或中断恢复异常 | `cargo test --test task_flow workspace::` |
| 提交、预览失效或发布冲突 | `cargo test --test task_flow board_review::` 和工作区集成测试 |
| 对话归档缺行、迟到增量或遮盖异常 | `cargo test --lib records::redact` 和工作区集成测试 |

默认测试会跳过真实模型和独立故障卷等需要特殊环境的用例。真实磁盘满测试会**填满指定卷**，只能在专门新建、不含其他文件且不超过 64 MiB 的一次性挂载卷上显式执行。日常回归通过 SQLite 页数上限与事务故障注入覆盖回滚路径。

这些检查不迁移已有实例。升级旧数据前请单独核对[备份及迁移范围](configuration.md#升级到-v37)。

## 2026-12-24 本地验收记录

按 `1fb317d`、`39f77a0`、`e26ea44` 三次文档修订验收。环境为 macOS、Git 2.55.0、Rust 1.95.0、Node.js 26.15.1 和 Python 3.14.5。

- Rust 默认测试 315 项通过，0 项失败，11 项默认跳过。格式、Clippy 零警告和分层检查均通过。
- 另行执行 2 项默认跳过的测试。独立 32 MiB 卷写满后，任务事务回滚，释放空间后可继续记录日志。Codex 本地启动和设置切换通过，目录授权的实际限制见 [Codex 适配器](../adapter/codex.md)。
- CLI 在 daemon 重启后完成重开、首次对话、再次结束和导出。Web 38 项单测、生产构建、独立配置页和工作台浏览器验收均通过，覆盖桌面和 390 像素宽视口。
- Pi 14 项测试通过。真实 daemon、Pi SDK 与本地模拟模型联调通过，复核了两次工作的文件保留和上下文分离。

未运行依赖在线模型的 8 项 Luna 测试和 1 项 agy 测试。以上为本机结果。远端 [check 工作流](../../.github/workflows/check.yml) 使用 Rust stable，按提交分别检查 Linux 和 macOS。提交前另用 Rust 1.100.0 复核了 Clippy 零警告。

### 基于 `fd048c3` 的工作区修复复验

本次新增 6 项 Rust 测试，并扩充带队人目录浏览和浏览器发布用例。Rust 1.95.0 与 1.100.0 各通过 321 项，失败 0 项，默认跳过 11 项。两套工具链均通过格式和严格 Clippy 检查。分层检查、CLI 验收、Web 构建、38 项 Web 单测、两套浏览器回归、14 项 Pi 测试及本地 daemon 联调均通过。

另用临时项目组在发布复核期间修改源文件，确认系统拒绝写入，原公共目录保留，新建的空子目录已撤回。浏览器连续触发同一操作两次时，每轮预览或确认只发出一个请求。
