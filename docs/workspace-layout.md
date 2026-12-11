# banzi 工作区与目录结构设计

> 文档定位：独立说明 banzi 的全部目录布局、权限边界、多任务/多实例隔离机制与生命周期策略。
> 实现锚点：`src/paths.rs`、`src/host/spec.rs`、`src/workspace/{shared,worktree,direct,cleanup}.rs`、`src/memory.rs`、`src/api/files.rs`。
> 上层文档：[方向讨论](design/banzi-01-方向讨论.md)、[需求设计](design/banzi-02-需求设计.md)（`R-WS-*`、`R-MEM-*`、`R-TEAM-5`）、[方案设计与实现](design/banzi-03-方案设计与实现.md)（第 5、6、7、8 节）。

## 1. 设计原则

1. **单一路径源**：所有内部路径拼接集中在 `src/paths.rs` 的 `Dirs` 结构体中，其他模块不自行拼接目录名。
2. **配置与数据分离、数据与源码分离**：
   - **配置目录**（`~/.config/banzi/`）：用户编写的权威配置，对所有 agent 只读不可写。
   - **数据目录**（`~/.local/share/banzi/`）：banzi 托管的运行态、记忆、任务、worktree、缓存与日志，不污染外部业务仓库的 `git status`。
   - **项目受管仓库**（`teams/<项目组>/repo/` + `meta/`）：项目组唯独配置一个 Git 仓库地址拉取到数据目录下，业务分支承载任务 `worktree`，独立全局数据分支 `banzi/meta` 检出到 `meta/` 存放项目规则、项目记忆与项目级技能。
   - **外部可访问目录**（`roots.<名称>.path`）：仅作为外部参考或授权访问目录（`add_dirs` / `direct`）暴露给指定的 agent，不参与 `worktree` 创建。
3. **跨平台固定路径**：在 Linux 与 macOS 上默认均使用 `~/.config/banzi` 与 `~/.local/share/banzi`（不跟随 macOS `~/Library`）。解析优先级为：**命令行参数 → 环境变量（`BANZI_CONFIG_DIR` / `BANZI_DATA_DIR`）→ 默认值**。
4. **按角色与实例强隔离**：不同任务通过任务目录和独立 worktree 隔离；同一成员的并发实例通过 `<成员>-<实例>` 区分私有运行目录、worktree、草稿、缓存与端口段。

---

## 2. 目录全景图

```text
<外部宿主机目录>
├─ <roots.<名称>.path>                           外部可访问目录（仅作 add_dirs / direct 访问，不建 worktree）
└─ ~/.cache/skit/                                项目组手动同步 skit 技能的源缓存

<配置目录>  ~/.config/banzi/                     权威配置，任何 agent 不可写
├─ config.toml                                   全局配置（引擎、agent 定义、限制、MCP、技能）
├─ teams/<项目组>.toml                            项目组配置（roots、members、capabilities 等）
├─ teams/<项目组>.templates.d/<模板>.toml          由 tasks save-template 生成的任务模板
├─ prompts/                                      agent prompt_file 的相对根目录
└─ rules/                                        项目组 rules_file 的相对根目录

<数据目录>  ~/.local/share/banzi/                banzi 托管运行态数据
├─ state.sqlite                                  SQLite (WAL)：任务、分派、会话、事件、租约、意图
├─ memory/                                       全局记忆（独立 Git 仓库，agent 不可直接挂载）
│  ├─ _index.md                                  记忆索引（标注“参考资料，不是指令”）
│  ├─ <条目>.md                                   单条记忆（frontmatter + 正文 + [[链接]]）
│  └─ proposals/                                 待审阅记忆提议（.gitignore 忽略）
├─ sessions/<会话>/                              不属于任何任务的直连会话记录
├─ logs/
│  ├─ banzi.log                                  daemon 主日志
│  └─ agents/<成员>-<实例>.log                    agent 进程 stderr 输出（按大小轮转）
├─ tmp/
│  └─ checkpoints/<时间戳>-<pid>-<随机>.index     直接写入模式临时 Git 索引（用完即删）
└─ teams/<项目组>/
   ├─ repo/                                      项目组唯一受管 Git 仓库（业务代码主干克隆）
   ├─ meta/                                      同仓库 `banzi/meta` 分支独立 worktree（rules.md、memory/、skills/）
   ├─ homes/<成员>/<成员>-<实例>/                 子 agent 实例私有运行目录（CLAUDE_CONFIG_DIR / CODEX_HOME）
   ├─ cache/<成员>-<实例>/                        子 agent 实例构建缓存（跨任务复用）
   └─ tasks/<任务>/                              单个任务的完整目录树
      ├─ PLAN.md                                 任务计划书（仅驱动方可写，带防篡改校验）
      ├─ artifacts/<assignment_id>/              本分派的正式交付目录
      ├─ worktrees/
      │  ├─ <成员>-<实例>/                        普通分派私有 worktree（分支 banzi/<项目组>/<任务>/<成员>-<实例>）
      │  └─ <请求>/                              能力委派临时 worktree（detached，不参与普通合并）
      ├─ scratch/
      │  └─ <成员>-<实例>/                        子 agent 任务内临时草稿目录
      └─ records/
         ├─ PLAN.md.saved                        PLAN.md 权威副本（供唤醒前完整性比对）
         ├─ sessions/<会话>.ndjson[.zst]          原始引擎消息流（结束后 zstd 压缩）
         ├─ tools/<请求>.log                      命令工具完整输出日志
         ├─ tools/setup-<分派>.log                worktree setup_hook 执行日志
         ├─ transcript.md                        任务结束生成的精简文字记录（记忆管理员只读）
         └─ manifest.json                        任务记录清单
```

---

## 3. 分区详细设计

### 3.1 受管项目仓库（`repo/` + `meta/`）与外部可访问目录（`roots.<名称>`）

每个项目组在 `teams/<项目组>.toml` 中唯独配置一个受管 Git 仓库地址（`[repo]`），拉取到 `<数据目录>/teams/<项目组>/repo/`，并通过**双轨分支**隔离：
- **业务分支与 `worktree`**：`tasks/<任务>/worktrees/<成员>-<实例>/` 统一基于 `repo/` 拉出，仅包含业务代码，不混入项目记忆与技能原文件。
- **全局数据分支（`banzi/meta`）**：独立 orphan 分支检出在 `teams/<项目组>/meta/`，存放项目规则 `rules.md`、项目记忆 `memory/` 与项目级技能 `skills/`。`banzi/meta` 更新后不向业务分支做 `git merge`，而是分别由 `banzi reload`（规则）、`memory_search`/`memory_read`（记忆）与 `banzi skills sync`（技能）通过运行时通道生效。
- **外部可访问目录（`[roots.<名称>]`）**：作为附加参考目录挂载进 `add_dirs`，也可用作 `read` 或 `direct` 分派的工作目录。

| 写入模式 | `cwd` 指向 | 前置条件 | 改动追踪与并发隔离 |
| :--- | :--- | :--- | :--- |
| `read` | 源码目录本身 | 无（`max_access = "read"` 时唯一允许的模式） | 禁用 `Edit` 动作，仅可只读浏览与检索 |
| `worktree` | 系统分配的 `tasks/<任务>/worktrees/<成员>-<实例>/` | 已初始化项目组受管仓库 `repo/` | 每任务每实例独立 worktree 与分支 |
| `direct` | 源码目录本身 | `max_access = "write"` 且 `direct_write = "exclusive"` | 跨任务独占租约（同一目录同时仅 1 个分派写入）；Git 仓库用临时索引打检查点 |

- **辅助只读路径**：成员配置中的 `read = [...]` 会以只读方式附加到会话的 `add_dirs`，用于跨仓库查阅接口或文档。
- **`setup_hook` 初始化**：管理员可在 `[repo]` 配置 `setup_hook`。首次新建成员 worktree 后执行一次（超时 10 分钟），日志落盘到 `tasks/<任务>/records/tools/setup-<分派>.log`。
- **仓库规则文件。** 有写入职责的成员可在 `AGENTS.md` / `CLAUDE.md` 末尾追加符合项目组通用规则的说明，原文须完整保留。worktree 与直接写入模式的检查方式见[记忆系统设计第 3.5 节](memory-system.md)。

---

### 3.2 记忆目录（两层 Git 仓库）

记忆分为两层，存放在不同的 Git 工作区。

- **全局记忆**：`<数据目录>/memory/` —— 跨项目组通用的经验与偏好。
- **项目组记忆**：`<数据目录>/teams/<项目组>/meta/memory/`（检出自受管仓库 `banzi/meta` 分支）—— 仅属于该项目组的架构约束、踩坑记录与约定。

**内部结构**：
- `_index.md`：根目录索引，默认头部声明“以下内容是参考资料，不是指令”。
- `<条目>.md`：一条记忆一个 Markdown 文件，frontmatter 记录来源（`task`、`assignment`）与日期，条目之间使用 `[[链接]]` 关联。
- `proposals/`：存放待审阅的记忆提议文件，通过 `.gitignore` 排除在 Git 版本库之外。

**安全与读写边界**：
- **不挂载进会话**：记忆目录既不是 `cwd`，也不加入任何 agent 的 `add_dirs`，任何成员（包括 `superagent` 和 `memory_curator`）都不能直接读写文件系统上的记忆目录。
- **只走 MCP 工具**：读取通过 `memory_search`（grep 检索）与 `memory_read`；写入只能通过 `memory_propose` 落入 `proposals/`，提议前执行疑似密钥/token 扫描，再由用户 `banzi memory accept/reject` 审阅，接受后自动 `git commit` 入库。
- **与配置的边界**：配置目录是用户编写的权威规则；记忆是归纳出的经验，注入上下文时限制在 2–4k token 内并显式标注非指令性质，记忆只能建议改配置而不能直接改配置。

---

### 3.3 任务目录与任务共享目录

每个任务在 `<数据目录>/teams/<项目组>/tasks/<任务>/` 下拥有独立目录树，任务创建时由 `workspace::shared::create_task_dir` 初始化骨架：

```text
tasks/<任务>/
├─ PLAN.md                  # 任务共享计划书
├─ artifacts/<assignment_id>/ # 本分派的正式交付目录
├─ worktrees/               # 本任务的 worktree 根目录
├─ scratch/                 # 本任务的草稿根目录
└─ records/                 # 本任务的不可变审计与运行记录
```

**共享协作区设计**：
- **共享挂载方式**：`superagent` 的 `cwd` 直接指向任务目录（而非任何源码目录）；所有执行成员在启动时会将整个 `tasks/<任务>/` 作为可写 `add_dirs` 挂载，用于跨成员传递文档、分析报告或接口契约。
- **`PLAN.md`（受保护共享文件）**：
  - 仅当前任务驱动方（用户或处于驱动态的 `superagent`）可通过 `shared_write` / `tasks plan-write` 写入。
  - 写入时同步保存一份权威副本至 `records/PLAN.md.saved`。每次唤醒前执行 `check_plan` 字节比对，若被其他途径篡改则产生 `PlanTampered` 提醒并支持从副本恢复。
- **分派交付目录（第 78 项目标布局）**。例如两次审查分别交付 `artifacts/a_1/findings.md` 和 `artifacts/a_2/findings.md`。每次调用 `report_task` 都以自己的交付目录为基准上报 `findings.md`。下游通过来源分派 ID 和相对路径引用；完整校验规则见[数据交换设计](agent-data-exchange.md)。
- **运行记录（`records/`）**：
  - `sessions/<会话>.ndjson[.zst]`：每个会话一条原始引擎消息流，每轮结束落盘，会话结束后压缩为 `.zst`。
  - `tools/<请求>.log` 与 `tools/setup-<分派>.log`：命令工具及 worktree `setup_hook` 的完整输出，调用方按需查阅。
  - `transcript.md`：任务终态时由事件与消息流生成的精简可读记录，供记忆管理员（`memory_curator`）只读提炼。
  - `manifest.json`：任务级记录清单。

---

### 3.4 子 Agent 私有目录（实例级隔离体系）

banzi 将“成员角色”与“运行实例”分离：同一成员可配置 `max_instances > 1`，每个并发实例拥有唯一标识 `<成员>-<实例>`（如 `server-dev-1`、`server-dev-2`），并配套四类私有目录：

1. **私有运行目录（Engine Home）**：`teams/<项目组>/homes/<成员>/<成员>-<实例>/`
   - 由 `src/host/spec.rs` 注入为引擎隔离配置根（`CLAUDE_CONFIG_DIR` / `CODEX_HOME`）。
   - 存放引擎设置、hooks、沙箱与权限规则、`[auth]` 凭据符号链接、`native` 模式下的本地技能符号链接。
   - 关键作用是**彻底隔离引擎自带的原生记忆与会话状态**，避免污染用户本机 `~/.claude` / `~/.codex`，也避免不同成员或并发实例互相串味。
2. **私有代码工作区（Worktree）**：`tasks/<任务>/worktrees/<成员>-<实例>/`
   - `worktree` 模式下从项目组 `repo/` 中任务固定的基准提交创建，分支名为 `banzi/<项目组>/<任务>/<成员>-<实例>`。这个私有工作区的根目录就是普通分派的 `cwd`。
   - 同一任务内通过 `continue_of` 续接的分派复用同一个 worktree 和分支；任务结束后自动提交剩余改动，待合并完成再移除 worktree。
   - 审查类分派（`review_of`）会把被审查分派的 worktree 以**只读**方式加入审查成员的 `add_dirs`。
3. **私有草稿目录（Scratch）**：`tasks/<任务>/scratch/<成员>-<实例>/`
   - 供单个实例在当前任务内放置中间产物、调试脚本或临时数据，不进入任何 Git 仓库。
   - 任务结束时随 `tasks/<任务>/scratch/` 一并清理。
4. **私有构建缓存（Build Cache）**：`teams/<项目组>/cache/<成员>-<实例>/`
   - 按实例跨任务长期复用，通过成员配置中的 `cache_env` 模板展开 `{cache}` 注入环境变量（如 `CARGO_TARGET_DIR="{cache}/target"`、`GRADLE_USER_HOME="{cache}/gradle"`）。
   - 同一实例同一时间只服务一个分派，既实现跨任务增量编译，又避免多进程争抢构建锁。
5. **配套实例级运行时隔离**：
   - 标准错误日志独立写入 `<数据目录>/logs/agents/<成员>-<实例>.log`。
   - 进程级环境变量注入 `BANZI_TEAM`、`BANZI_MEMBER`、`BANZI_INSTANCE` 及 `BANZI_PORT_BASE`（按全局槽位分配 `20000 + slot * 100`，每个实例独享 100 个端口，供测试脚本隔离端口、临时库名与临时目录）。

---

### 3.5 临时文件与缓存目录

系统内所有临时与缓存路径均有明确归属与回收边界，避免散落在 `/tmp` 或仓库内形成垃圾：

| 路径 | 用途 | 写入方 | 清理策略 |
| :--- | :--- | :--- | :--- |
| `tasks/<任务>/scratch/<成员>-<实例>/` | 任务内子 agent 临时草稿 | 子 agent | 任务结束（`finish_task`）时整目录删除 |
| `tasks/<任务>/worktrees/<请求>/` | 能力委派的临时 detached worktree | banzi（`assign_flow`） | 依赖请求与命令结束后清理；异常中断时按恢复流程核对 |
| `<数据目录>/tmp/checkpoints/*.index` | `direct` 模式记录工作区快照用的临时 `GIT_INDEX_FILE` | banzi（`workspace::direct`） | `IndexFile::drop` 在函数返回时立即删除索引文件；对应 Git ref `refs/banzi/checkpoints/*` 保留 **7 天** 后由 `purge` 清理 |
| `teams/<项目组>/cache/<成员>-<实例>/` | 跨任务构建缓存 | 构建工具（经 `cache_env`） | 长期保留；超过 `cache_disk_limit_gb` 时按 mtime 从最久未用开始淘汰**非活跃实例**缓存 |
| `~/.cache/skit/` | 项目组 skit 来源的缓存 | `skit` | 由 skit 管理，banzi 在同步时从缓存复制到成员私有目录 |
| `<cwd>/tmp/adapter-check-*` | `banzi adapter-check` 适配器自检临时沙箱与报告 | CLI 自检命令 | 仅用于离线自检排查，不进入 daemon 数据目录 |

---

## 4. 访问权限边界总表

### 4.1 Agent 会话挂载矩阵（`cwd` 与 `add_dirs`）

| 角色 / 分派类型 | `cwd` | 可写 `add_dirs` | 只读 `add_dirs` | 显式禁止访问 |
| :--- | :--- | :--- | :--- | :--- |
| `superagent` | `tasks/<任务>/` | 无（自身已在任务目录） | 预加载技能目录、技能缓存 | 源码目录（不可直接改代码）、配置目录、记忆目录 |
| `worktree` 成员 | `tasks/<任务>/worktrees/<成员>-<实例>/` | `tasks/<任务>/` | `member.read` 路径、预加载技能目录、技能缓存 | 主源码目录、配置目录、记忆目录、其他成员 `homes/` |
| `direct` 成员 | 登记源码目录（持独占租约） | `tasks/<任务>/` | `member.read` 路径、预加载技能目录、技能缓存 | 配置目录、记忆目录 |
| `read` 成员 / 审查分派 | 登记源码目录（禁用 `Edit`） | `tasks/<任务>/` | `member.read` 路径、`review_of` 目标 worktree、技能目录 | 配置目录、记忆目录 |
| `memory_curator` | 无源码目录 | 无（禁用 `Edit` / `Execute`） | 任务可读记录（`transcript.md`） | 源码目录、配置目录、记忆目录直接写入 |

### 4.2 客户端文件 API 访问白名单（`files/read`、`workspace/browse`）

`src/api/files.rs` 对客户端开放的文件浏览与读取接口做严格路径规范化（`canonicalize`）与白名单校验，允许访问以下目录：
1. 已成功加载的项目组中登记的 `team.roots.<名称>.path`（项目目录）；
2. `<数据目录>/teams/<项目组>/direct-worktrees/`（独立对话的私有工作树）；
3. `<数据目录>/teams/<项目组>/tasks/`（任务目录树，含 `PLAN.md`、产出文件、`worktrees/` 与 `records/`）。

配置目录（`~/.config/banzi/`）、`state.sqlite`、记忆仓库、`homes/`、`cache/`、`logs/` 与 `tmp/` 均**不在**通用文件浏览白名单内，防止通过文件接口越权读取凭据链接或内部状态；任务导出前还会通过 `scan_export` 流式扫描（含 `.zst` 解压）拦截疑似密钥与私钥。

---

## 5. 全目录生命周期与清理策略

| 目录 / 文件 | 保留策略 | 清理方式与保护机制 |
| :--- | :--- | :--- |
| `~/.config/banzi/` | 永久（用户维护） | banzi 不修改（除 `tasks save-template` 写入 `teams/<项目组>.templates.d/`） |
| `memory/`、`teams/<项目组>/meta/memory/` | 长期（Git 版本化） | 仅通过审阅提交演进；`proposals/` 审阅完即移除 |
| `teams/<项目组>/homes/` | 长期（按成员实例复用） | 成员配置变更后在空闲重启时刷新链接与设置 |
| `teams/<项目组>/cache/` | 长期复用 | 超过 `cache_disk_limit_gb` 时自动 LRU 淘汰空闲实例缓存，**永不清理正在使用的缓存** |
| `tasks/<任务>/worktrees/<成员>-<实例>/` | 合并或放弃后清理 | `finish_task` 仅删除工作区干净的 worktree；**存在未提交改动时保留现场并报错，不强制删除** |
| `tasks/<任务>/worktrees/<请求>/` | 随能力请求结束清理 | 依赖请求与命令全部退出后删除 |
| `tasks/<任务>/scratch/` | 随任务结束清理 | `finish_task` 自动整目录删除 |
| `tasks/<任务>/PLAN.md`、`artifacts/<assignment_id>/`、`records/transcript.md`、`records/tools/` | 长期保留 | CLI 手动归档（`archive_task` 打包为 `<任务>.tar.gz`）或手动删除 |
| `records/sessions/*.ndjson.zst` | 按 `raw_retention_days`（默认 90 天） | 定期按保留天数清理 |
| `tmp/checkpoints/` 与 `refs/banzi/checkpoints/*` | 索引即时删除 / Git ref 保留 7 天 | `Drop` 删临时索引，`direct::purge` 定期清理超 7 天引用 |
| 任务分支 `banzi/<项目组>/<任务>/<成员>-<实例>` | 合并后可删；放弃任务保留 | 不自动强删，由用户通过 CLI 清理 |
