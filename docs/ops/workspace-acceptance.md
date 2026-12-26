# 独立任务工作区验收

适用于 banzi 协议 v42、SQLite v27 和任务档案格式 v1。验收目标见[工作区核对清单](../architecture/workspace-and-records.md#6-实施核对清单)、[任务重开](../architecture/task-reopen.md#6-实施和验收)和[档案脱敏](../api/event-model.md#archive-redaction)。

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

脚本包含三组检查。

- 在两个项目使用同一来源、不同分支，核对项目隔离、忽略项和主工作树的公开范围。移走公共目录并重读配置，检查异常项目不可访问，恢复并重读后能继续查询。
- 使用 `prompts preview --draft` 对照同一任务和分派的预览。依次写盘、重读配置、按 `roles instances` 返回值执行 `roles reload`，验证旧确认值和重复请求都不能再次中断实例。给不支持外部 MCP 的角色选中一个服务，确认预览与实例都报告能力冲突，保留原角色配置和运行实例。撤销选择后重新比较。
- 从任务首个孤立提交走到发布、归档、重启和重开，核对工作树行、档案变更数及首次消息幂等。对照两次完成记录与导出包，核对工作序号、中文文件名和文件内容，检查包内没有 Git 管理数据。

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
npm --prefix web run test:memory
npm --prefix adapters/banzi-pi test
npm --prefix adapters/banzi-pi run test:daemon
```

浏览器测试需要 [Playwright Chromium](../ui/web-guide.md)。已有本机 Chromium 时可通过 `BANZI_WEB_CHROMIUM` 指定可执行文件。Pi 测试使用真实 SDK 和本地模拟模型，验证新会话能读到上一轮文件且不接收旧对话。上述命令无需发送真实模型请求。

按故障范围选择专项检查。

| 现象 | 用例 |
|---|---|
| 目录授权、共享交接或会话归属异常 | [工作区](../../tests/task_flow/workspace.rs)、[文件接口](../../tests/walking_skeleton.rs)、[配置](../../tests/config_safety.rs)、[会话](../../tests/session_flow.rs) |
| 角色配置、提示词、技能版本与主动重载 | [角色与技能](../../tests/task_flow/roles.rs)、`python3 -B script/workspace-acceptance.py -v WorkspaceAcceptance.test_role_reload` |
| 重开、额度、历史投递或中断恢复异常 | `cargo test --test task_flow workspace::` |
| 提交、预览失效或发布冲突 | `cargo test --test task_flow board_review::` 和工作区集成测试 |
| 对话归档缺行、迟到增量或遮盖异常 | `cargo test --lib records::redact` 和工作区集成测试 |

默认测试会跳过真实模型和独立故障卷等需要特殊环境的用例。真实磁盘满测试会**填满指定卷**，只能在专门新建、不含其他文件且不超过 64 MiB 的一次性挂载卷上显式执行。日常回归通过 SQLite 页数上限与事务故障注入覆盖回滚路径。

部署前核对[配置与目录](configuration.md#部署前检查)及[备份范围](deployment.md#停机备份)。

<a id="project-worktrees"></a>

## 项目工作区验收

以下用例对应 [R-WS-23 至 R-WS-25](../architecture/requirements.md#24-工作区与交付r-ws-)、[项目工作区交互](../ui/gui-spec.md#project-workspace)和[工作树查询](../api/README.md#project-worktrees)。

| 操作 | 预期 |
|---|---|
| 准备两个含同名文件的项目，用快速切换进入其一，再从任务交接材料打开文件、刷新并返回 | 项目和任务归属无误，链接只含标识和相对路径，原任务与筛选可恢复。失效链接不切换到另一项目 |
| 配置非默认主分支和资料分支，在首个提交前查看任务，随后提交、结束、发布并重开 | 分支以实际值为准。首次提交前仍有变更数，结束后档案新增改动能被发现，筛选不会遮住汇总提示，重开沿用同一行 |
| 准备跨多页的历史任务，首个已结束且有改动的任务在第二页 | 第一页总数为「未知」，另列已加载范围与已确认数。翻页后计入该任务，收起历史仍可定位。重开后移出终态汇总，列表无重复 |
| 同组有一个已结束任务工作树缺失，另一个只有忽略项 | 缺失行说明原因且变更数为未知，只有忽略项时为零。翻完页后总数仍为「未知」，另列已确认数和未知数量。刷新不修复或新建工作树 |
| 项目有效时移走 `main/public/`，随后重读使项目进入 `broken_teams` | 首次刷新主工作树单独报错，禁止上移到 `main/` 浏览。项目损坏后总览提示修复，不再用缓存路径访问。修复并成功重读后重新查询 |
| 注册一个带多个 Git 工作树的外部源码目录，另开普通直接对话 | 两类目录均可按授权浏览文件，工作树总览只列受管库。主工作树只开放 `public/`，不能从复制的路径、链接或重叠根浏览受限区域 |
| 从资料工作树编辑项目规则，同时保留未提交的正式记忆改动 | 保存后可核对受影响实例，服务重读不替换会话。资料提交须单独预览并确认，变更数与预览均排除 `memory/` |
| 让其中一组配置校验失败 | 总览和项目页均可直达修复。全局配置可分别检查磁盘配置和运行引擎，修复并重读后核对实际生效状态 |

<a id="reload-failures"></a>

## 按实例重载的工作区验收

同一项目角色在任务 A、B 分别运行，另有未选同一技能的角色 C。各任务保留一份未提交的工作文件。用 fake 引擎按[角色重载设计](../architecture/config-and-skills.md#role-reload)核对下列结果。v39 和更早版本的历史记录不覆盖本节。

1. 在 Git 中仅修改一个已启用技能的包内文件并提交，再手动更新来源。只有 A、B 的实例提示待重载。单纯改变 Git 提交号不产生新提示。
2. 仅在任务 A 确认重载。检查 A 中活动分派记为中断，旧审批、消息和模型上下文不转入新会话。任务工作树、未提交文件、看板和 `cycle` 保留。B 继续使用旧副本，C 不受影响。
3. 删除所选技能后更新来源，已有实例继续使用原副本。重载预检失败保留原实例。改选或移除后重新确认。无变更时也能主动清空上下文。
4. 对任务外直接对话和管理员分别重载。直接对话复用原目录，管理员重新分配专用空目录，按[管理员档案规则](../architecture/workspace-and-records.md#conversation-archives)核对历史。
5. 在独立用例中确保 A、B 的技能均可用。选中 A 和 B 后仅让 A 进入新轮次，再用旧 `expected` 批量确认。A 返回 `rejected` 和 `stale_target`，不停止当前会话。B 仍可独立成功。重复请求不能再次中断 B。
6. 让 fake 引擎通过预检、在旧实例停止后启动失败。该项返回 `start_failed`，无新活动会话。核对工作树、未提交内容、旧档案和 `cycle`，确认没有自动重试、恢复或重放。
7. 管理员停止后让旧档案核对失败。该项返回 `start_failed` 和 `archive_error`，不启动新实例，不清理唯一数据和待核对目录。修复并核对完成后，用户才可在新目录启动。

## 2026-12-26 用量统计 v42 本地验收

使用隔离数据目录与本机固定响应验证，未连接线上模型。客户端协议 v42，外置适配器 v4，SQLite v27。

- Codex CLI 0.179.0 经 app-server 和 daemon 跑两轮。第一轮包含一次工具往返。每轮 300 输入（含 75 缓存读取）与 30 输出（含 9 推理），会话历史的本轮折算均为 $0.0003825，两轮累计 $0.000765。
- `npm --prefix adapters/banzi-pi run test:daemon` 检查两次请求合计 300 普通输入、30 输出、15 缓存读取，折算 $0.0004515，SDK 上报金额 $0.0003675 单列。agy 的恢复和工具往返用录制帧回放检查。
- `tests/task_flow/kanban.rs` 覆盖重复通知、只上报引擎累计、只有应答费用和按轮累计。外置 `banzi fake-agent /usage` 对照 100 万普通输入、20 万输出、50 万缓存读取，折算 $2.05。
- `test:e2e` 检查 Web 普通会话和 320 像素窄屏。分派内折算 $0.00024，上报完成后的追问折算 $2.05。实时推送、任务重开、时间线和看板均显示累计 $2.05024。`test:memory` 检查管理员会话仅有引擎累计值时的展示。

## 2026-12-26 项目角色与工作区 v40 本地验收

按 `0f6309f`、`d662668` 两次设计修订核对。环境为 macOS、Git 2.55.0、Node.js 26.15.1 和 Python 3.14.5。客户端协议 v40，适配器协议 v4，SQLite v26。

| 范围 | 验收结果 |
|---|---|
| Rust | Rust 1.95.0 和 1.100.0 分别通过 362 项，失败 0 项，默认跳过 12 项。两套工具链均通过格式、严格 Clippy 与分层检查。 |
| 角色与技能 | `cargo test --test task_flow roles::` 验证三个任务独立使用各自的技能版本、撤销授权、按角色查询模型和阻止移除仍有引用的角色。逐字比对预览与适配器收到的提示词。另核对批量重载中的过期确认、旧审批与在途投递，以及引擎启动失败、管理员档案核对失败后的数据保留。 |
| 技能来源 | 使用临时 Git 仓库和本机 HTTPS 服务，按指定分支导入。断开服务后仍可浏览和读取，显式更新报告失败并保留原副本，源工作区的未提交文件未改变。 |
| 工作区 | 三组 CLI 验收通过。`script/orchestration-acceptance.py --engine fake` 生成的项目配置通过检查。任务集成测试另核对跨页顺序、变更数、首个提交前的分支、缺失和归属不符的工作树。 |
| Web | 52 项单测与生产构建通过。Chromium 连接本机服务，`test:e2e`、`test:config` 和 `test:memory` 通过。覆盖角色草稿与规则页往返、配置文件丢失和重读、跨项目复制不继承同名目录授权、技能导入与预览、资料提交、成员与管理员重载以及窄屏操作。验证项目损坏后清空工作树与提交预览，修复后重新查询。 |
| 适配器 | Pi 14 项测试通过。真实 daemon 连接 Pi SDK 和本地模拟模型，核对两轮任务与档案。另用 Codex CLI 0.179.0 单独执行两项无需请求模型的测试，核对默认权限、会话设置与新实例的原生技能目录。 |

默认跳过的用例中，已单独跑过上述两项 Codex 测试。8 项 Luna、1 项 agy 真实模型测试和 1 项独立卷写满测试未运行。技能导入只用本机仓库和 HTTPS 服务，未连接第三方 Git 托管平台。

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
