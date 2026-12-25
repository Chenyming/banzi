# 独立任务工作区验收

适用于 banzi 协议 v39、SQLite v25 和任务档案格式 v1。验收目标见[工作区核对清单](../architecture/workspace-and-records.md#6-实施核对清单)、[任务重开](../architecture/task-reopen.md#6-实施和验收)和[档案脱敏](../api/event-model.md#archive-redaction)。

<a id="memory-target"></a>

记忆工作台另有[验收场景](../memory/design.md#tests)。后端分别运行 `cargo test --test task_flow memory::`、`cargo test --test storage_features` 和 `cargo test --test memory_blocks`。执行 `cargo build` 后再用 `npm --prefix web run test:memory` 验证 Web。下文历史结果仍对应各自测试日期的版本。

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

这些检查不迁移已有实例。升级旧数据前请单独核对[备份及迁移范围](configuration.md#升级到-v39)。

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

## 2026-12-25 Memory 本地验收记录

按 `8e07e75` 和 `583afee` 实现，在 macOS 使用隔离的项目组、临时数据目录和本地 Git 仓库验收。客户端协议 v38，SQLite v25，外置适配器协议 v4。

| 范围 | 验证结果 |
|---|---|
| 后端与工作区 | Rust 1.95.0 和 1.100.0 各有 344 项通过，0 项失败，11 项默认跳过。两套工具链均通过格式和严格 Clippy 检查。分层检查通过。`script/workspace-acceptance.py` 通过，`script/orchestration-acceptance.py --engine fake` 生成的项目组配置检查通过。 |
| 范围与留存 | fake 引擎验证挂载收窄、按接收位置投递、完整读取凭据、跨组隔离、任务结束与重开。Dreaming 选中 100 条，检查 40 条后其中 1 条发生变化。停止时显示 39 条已查、1 条因变化跳过、60 条未查。已提交的 5 份草稿保留，迟到投稿被拒。 |
| Git 与恢复 | 本地仓库验证草稿修订冲突、改投、同键恢复、手动核对未完成写入、分叉合并、推送失败与回执。初始化不覆盖已暂存或已从版本历史删除的说明和索引。 |
| Web | 45 项单测、生产构建、`test:memory`、`test:e2e` 和 `test:config` 通过。使用 Chromium 连接真实 daemon，覆盖 340–1440 像素视口、双窗口、切组、跨页选择、两处 Git 冲突分别处理和单独推送。 |
| Pi | 14 项测试通过。内置 Pi 0.76.0 连接本机模拟模型端点，核对同一条目的注入版本、工具读取及本组投稿，再验证权限、分派和重开。 |

会话测试中，独立测试环境同时冷启动的数量上限为 4。首次连接后立即释放名额，保留原有的 10 秒启动检查和用例内的并发、重连、重复启动验证。

另行运行默认跳过的 [Codex 本机启动与权限测试](../adapter/codex.md#原生记忆隔离)，未发送模型请求。本轮未运行需要在线模型的 Luna、agy 用例及需要独立测试卷的磁盘写满用例。Linux 浏览器回归已加入 `npm run test:memory`，以上结果来自本机。

### 基于 `4a5a2fe` 的 Memory v39 复验

在 macOS 使用隔离的全新数据目录、临时 Git 仓库和 fake 引擎。客户端协议 v39，SQLite v25，适配器协议 v4。未测试旧数据迁移。

- Rust 1.95.0 和 1.100.0 各通过 357 项，默认跳过 11 项。两套工具链均通过格式、严格 Clippy 和分层检查。工作区验收和 fake 项目组配置检查通过。
- 通过真实 Git 提交模拟分支已推进、工作树未写完、暂存区未更新和外部改动。核对报告能区分这些情况，现场内容保持不变。公共成果覆盖在本机不支持原子交换的卷上验证了独占创建和冲突还原。
- Web 生产构建和 47 项单测通过。Chromium 连接真实 daemon，验证配置页、任务主流程、首次发送后的刷新失败、管理员游标回退、同键修订、清空公开字段和丢弃记录筛选。与任务集成测试并行时出现一次 daemon 启动超时，沿用原超时单独复跑通过。
- Pi 14 项单测通过。首次联调有一次模型切换后思考深度未清空，随后两次完整联调通过，未复现该断言失败。
