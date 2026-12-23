# 现行工作区、运行记录与恢复机制

本文用于排查当前版本（客户端协议 v36）的运行现场。目录由 [`Dirs`](../../src/paths.rs) 等构造。规划中的 `main/`、任务级工作树、`runtime/` 与 `.banzi/` 见[工作区与任务档案目标设计](workspace-and-records.md)。不要按目标目录手动移动现有仓库或运行数据。

---

## 1. 目录全景

Linux 与 macOS 使用一致的默认路径，解析优先级为：**命令行参数 → 环境变量（`BANZI_CONFIG_DIR` / `BANZI_DATA_DIR`）→ 默认路径**。

```text
<配置目录>  ~/.config/banzi/                        任何 Agent 不可写
├─ config.toml                                      全局配置（引擎、Agent 定义、技能源、记忆块、策略）
├─ prompts/                                         Agent prompt_file 的相对根目录
├─ team-templates/*.toml                            可复用的项目组模板（仅配置编辑时使用）
├─ teams/<项目组>.toml                               项目组配置
└─ teams/<项目组>.templates.d/<模板>.toml            独立任务模板（含 save-template 导出）

<数据目录>  ~/.local/share/banzi/                   banzi 托管运行态数据
├─ state.sqlite                                     SQLite (WAL, v23)：任务、分派、投递、会话快照、事件、意图
├─ daemon.lock                                      单实例进程锁与 socket 定位元数据
├─ logs/banzi.log                                   daemon 主日志（JSON Lines, 20MiB × 5 轮转, 0600）
├─ skill-sources/<来源>/                            具名 Git 技能源共享 checkout
├─ memory/                                          全局长期记忆（独立 Git 仓库）
│  ├─ _index.md / _pinned.md / <条目>.md
│  └─ _inbox/<提议 ID>/                              跨项目组统一暂存的待审记忆草稿（Git 忽略）
├─ memory-sources/<URL 摘要>/                       独立 Git 记忆源（objects.git + 按分支隔离 worktree）
├─ sessions/<会话>/                                 任务外直接对话的记录
├─ tmp/checkpoints/                                 检查点临时 Git 索引
└─ teams/<项目组>/
   ├─ repo/                                         项目组唯一受管业务 Git 仓库
   ├─ meta/                                         同仓 `banzi/meta` 资料分支 worktree（rules.md、memory/）
   ├─ logs/agents/<成员>-<会话 ID>.log               实例 stderr（10MiB × 4 轮转, 0600）
   ├─ homes/<成员>/synced-skills/                   成员私有已同步技能目录（原子切换）
   ├─ homes/<成员>/<任务 ID 或 direct>/              实例私有引擎运行目录（CODEX_HOME 等）
   ├─ cache/<成员>/<任务 ID 或 direct>/              实例私有构建缓存（{cache}）
   ├─ direct-worktrees/session-<随机>/repo/          直接对话的独立 detached worktree
   └─ tasks/<任务>/
      ├─ artifacts/<分派 ID>/report-<随机>/          正式上报的归档交付物（只读）
      ├─ worktrees/<成员>/                           成员私有 worktree（分支 banzi/<组>/<任务>/<成员>）
      ├─ scratch/<成员>/<分派 ID>/                   成员私有交付准备区（outbox）与临时草稿
      └─ records/
         ├─ sessions/<会话>.ndjson[.zst]             原始引擎消息流（结束后 zstd 压缩）
         ├─ curation/                               记忆整理会话专用工作目录
         ├─ tools/<请求>.log / setup-<分派>.log      命令工具与 worktree 初始化日志
         ├─ transcript.md                           任务终态生成的精简可读记录
         └─ manifest.json                           任务记录清单
```

---

## 2. 受管双轨仓库与访问权限边界

### 2.1 唯一受管仓库（`repo/` + `meta/`）

每个项目组仅配置一个受管 Git 仓库 `[repo]`，通过**双轨分支**彻底隔离业务代码与项目治理资料：

- **业务分支与成员 worktree**：创建任务时固定业务分支和基准提交，首次派发给成员时从该提交拉出 `tasks/<任务>/worktrees/<成员>/`，分支名 `banzi/<项目组>/<任务>/<成员>`。同任务同成员复用。配置了 `repo.setup_hook` 时在新建工作树时执行（默认超时 10 分钟），日志落盘至 `records/tools/setup-<分派>.log`。
- **规则副本**：[现行兜底逻辑](../../src/workspace/managed.rs)保留项目已有的 `AGENTS.md`，在满足条件时写入未跟踪的规则副本并用 Git 的 `info/exclude` 排除。当前副本不具备目标任务入口的归档语义。
- **资料分支（`meta_branch`，默认 `banzi/meta`）**：独立 orphan 分支检出在 `teams/<项目组>/meta/`，存放项目规则 `rules.md` 与项目长期记忆 `memory/`。资料分支不合并入业务分支，而是通过运行时加载（`banzi reload` / `memory_*` 工具）生效，且由用户在项目组页面单独预览提交（排除 `memory/`）。
- **外部目录（`[roots.<名>]`）**：声明宿主外部目录及上限 `max_access`（`read` / `write`）；成员通过 `add_dirs` 逐项选择只读或读写，权限取最严交集。

### 2.2 客户端文件 API 白名单

`src/api/files.rs` 对客户端开放的 `workspace/browse` 与 `files/read` 接口执行 `canonicalize` 路径校验，仅允许访问：
1. 当前有效项目组受管业务仓库的本地检出目录 `teams/<组>/repo/`；
2. 当前有效项目组已登记的外部目录 `roots.<名>.path`；
3. `teams/<组>/direct-worktrees/`；
4. `teams/<组>/tasks/`（含 `artifacts/`、`worktrees/`、`records/`）。

配置目录、`state.sqlite`、`teams/<组>/meta/`（项目规则与项目记忆走专用 `prompts/*`、`teams/meta_changes` 与 `memory/*` 接口）、全局与外部记忆仓库、`skill-sources/`、`homes/`、`cache/`、`logs/` 与 `tmp/` 均不在通用文件接口白名单中。`workspace/browse` 至多返回前 2000 项及 `truncated` 标志；`files/read` 默认分段 64 KiB，在 UTF-8 字符边界安全回退并返回 `next_offset`。

**现行边界。** 上述私有位置没有单独列为允许根。当前的路径前缀匹配未排除允许根内的 `.git` 文件、目录及其对象，也不能保证覆盖私有位置的外部父目录被拒绝。[目标文件读取边界](../api/README.md#workspace-file-boundary)要求浏览与读取共用排除规则。

---

## 3. 运行记录与脱敏扫描

- **会话历史**：router 为每条会话事件分配会话内单调递增的 `seq`。`session_events` 保存逐条事件供按游标续传，`snapshot_entries` 保存合并后的历史条目供 `sessions/history` 分页。
- **业务事件（SQLite `events`）**：每个状态迁移与关键编排动作都在同一事务内写入业务事件，作为 `board` 与 `task:<id>` 的订阅游标基准以及 `tasks/trace` 的数据源。
- **原始消息流（`records/raw.rs`）**：非阻塞记录 banzi 与引擎间的原生协议帧（带时间戳与方向），会话结束后使用 `zstd` 压缩，默认保留 `raw_retention_days = 90` 天。若遭遇磁盘写满（`ENOSPC`），写入线程停止追加但不中断 Agent 主会话，重启打开时自动截断末尾半行。
- **任务记录导出与密钥扫描**：任务终态生成 `transcript.md`。`tasks/export` 与记忆提议在输出前通过 `scan_export` / `scan_secrets` 扫描疑似密钥与私钥；只读摘要对命中片段局部脱敏，提议入库遇密钥则直接拒绝。
- **归档与清理**：现行 `tasks/archive` 和 `tasks/export` 将终态任务目录打包为同级 `<任务>.tar.gz`，保留原目录，后者另做导出扫描。包内的 linked worktree 仍引用外部 Git 数据库。`tasks/cleanup_worktrees` 另行清理干净的成员工作树，Git 忽略文件可能随之删除，成员分支与任务记录保留。见[现行 API](../api/README.md)。

---

## 4. 异常恢复与优雅退出

- **优雅停止（`banzi restart --drain`）**：停止受理新轮次，等待活动会话进入空闲状态（期间仍允许回答挂起待办），关闭引擎进程、排空日志队列并执行 SQLite WAL checkpoint 后退出。
- **崩溃重启恢复（`orchestrator/recovery.rs`）**：
  1. 清理残留的 Agent 进程（基于记录的 PID 与启动时间核对）；
  2. 释放陈旧租约并核对未完成的 worktree / `merge` / `skill_publish` / `memory-decisions` 恢复意图（`intents` 表）；
  3. 截断不完整的原始日志末尾半行，将尚未结束的任务与在途分派标记为 `interrupted`，任务进入 `waiting_for_me` 并设置 `recovery_pending = true`；
  4. **禁止自动重启或重发未知投递**：等待用户核对现场后显式调用 `banzi recover <任务>`（原会话不可用时需用户确认 `--allow-fresh`），或通过 `tasks/review_delivery` 人工核查状态为 `uncertain` 的投递记录。
- **缓存盘空间淘汰**：当成员构建缓存总体积超过 `[workspace].cache_disk_limit_gb` 时，按修改时间从最久未用开始清理**空闲（非活跃）**实例的缓存目录。
