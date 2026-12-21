# 共享 Git 技能源与成员原生加载

Skill 是独立于项目组和 agent 定义的可复用对象。Skill 由 Git 仓库管理，项目组选择来源和技能，成员位置决定实际暴露范围。第一版只支持 Git 技能源，不支持普通目录或 `skit` 作为运行时来源。

## 技能源登记

banzi 配置具名 Git 技能源。来源名称是稳定标识，多个项目组可以引用同一个来源。`url` 表示 Git clone / fetch / push 来源，可以是 SSH、HTTPS 或本地 Git 仓库地址。banzi 在全局数据目录维护自己的 checkout，配置中的地址不会被直接当作审核写入目标。

```toml
[skill_sources.common]
url = "git@github.com:me/skills-common.git"
branch = "main"
root = "skills"
```

第一版使用固定的仓库布局。`root` 下每个直接子目录是一个技能包，目录名、`SKILL.md` frontmatter 中的 `name` 和技能引用中的名称必须一致。

```text
skills-common/
└── skills/
    ├── code-review/
    │   ├── SKILL.md
    │   ├── scripts/
    │   └── references/
    └── release-check/
        └── SKILL.md
```

Skill 的唯一身份是 `source/name`，例如 `common/code-review`。不同来源可以有同名 Skill，项目组和成员必须引用完整身份。来源之间不做隐式覆盖或优先级解析。同一成员位置的 `skills` 清单中，`name` 部分必须唯一，不能同时暴露 `common/code-review` 和 `team-a/code-review`。不同项目组或不同成员仍可以使用不同来源的同名 Skill。

来源必须是 Git 仓库。banzi 将 checkout 放在 `<数据目录>/skill-sources/<来源>/`，所有审核写入、校验和提交只作用于这个内部 checkout。配置中的本地地址只读取已提交 Git 历史，不直接修改用户工作树。banzi 检查来源的工作树、当前分支和版本状态。用户显式触发刷新时，内部 checkout 存在未提交修改则停止操作并报告原因。banzi 不自动拉取、合并或覆盖用户的本地修改。

## 项目组和成员的选择

Skill 不写在全局 agent 定义中。项目组的 superagent 和成员位置分别维护来源授权与技能暴露清单。

```toml
[superagent]
agent = "lead"
skill_sources = ["common"]
skills = ["common/orchestration"]
preload = ["common/orchestration"]

[[members]]
id = "developer"
agent = "coder"
skill_sources = ["common", "release"]
skills = ["common/git-commit", "release/release-check"]
preload = ["release/release-check"]
allow_skill_propose = true
```

- `skill_sources` 允许成员浏览来源，并限制新 Skill 提议的目标仓库。它本身不授予提议写权限。
- `skills` 决定进入成员原生技能目录的 Skill，也决定成员可读取已有 Skill。
- 成员位置的 `allow_skill_propose` 独立控制创建、更新、删除和重命名提议，默认关闭。`memory_curator` 和 superagent 位置不提供该配置字段，由系统强制关闭。
- `preload` 只能引用 `skills` 中已经同步的 Skill，将正文加入首条分派消息。
- agent 定义不再提供 Skill 默认清单，成员位置不继承或追加 agent 定义中的 Skill。
- 任务和卡片不能临时扩大成员的 Skill 暴露范围。

适配器收到成员已发布的私有技能目录，只能加载该成员清单中的 Skill。成员私有副本与任务 worktree 分开保存。

## agent 的技能管理操作

允许 Skill 提议的普通成员可以通过 banzi 技能工具执行以下操作：

- 读取已暴露 Skill 的 `SKILL.md` 和资源
- 在当前成员已授权的 `skill_sources` 中创建 Skill 提议
- 对已暴露 Skill 提交更新、删除或重命名提议
- 查看自己的提议状态

对应的 agent 工具为 `skill_read`、`skill_propose` 和 `skill_proposals`。`skill_propose` 只负责把经过校验的包写入待审目录，不直接修改来源 checkout；用户审核和发布仍由技能工作台负责。

agent 不能直接修改 Git 技能源。新 Skill 的目标来源必须来自当前成员的 `skill_sources`，且调用方必须显式启用 `allow_skill_propose`。更新、删除和重命名已有 Skill 时，目标 Skill 必须在当前成员的 `skills` 中。superagent 和 `memory_curator` 不接收 Skill 提议工具，`[superagent]` 配置中出现 `allow_skill_propose` 时由配置检查报错。

## 提议、审核和发布

banzi 在数据目录保存每个提议的完整技能包、目标 `source/name`、提议类型、提交 agent、项目组、会话、基线 Git commit 和内容摘要。agent 先在当前会话允许的任务工作区或系统暂存目录准备技能包，再通过 `bundle_path` 提交。banzi 只接受位于允许根目录内的路径，并复制到自己的提议目录。更新提议的基线发生变化时，批准操作拒绝发布，要求 agent 重新读取当前版本后提交。

现有工作台增加独立的技能提议列表和详情页。用户可以查看差异、编辑提议、批准发布或驳回。驳回保留原提议和原因，用户可以编辑后再次提交。

批准发布前，banzi 检查来源仓库状态、Skill 引用关系、技能包格式、大小和疑似密钥。提议接收、用户编辑和批准发布都扫描整个技能包，命中疑似密钥时拒绝继续。第一版只接受 UTF-8 文本文件和文本脚本，拒绝二进制资源。批准并写入会把内容写入来源 checkout 并创建本地 Git commit。推送是独立操作，也可以在批准时勾选。推送失败保留本地 commit，并标记为待推送。用户手动推送后，banzi 可重新读取来源状态。

共享来源中的 Skill 变更可能影响多个项目组。审核页显示引用该 Skill 的项目组和成员，以及各自当前同步的 commit。删除仍被成员清单引用的 Skill 时，阻止发布。重命名作为一次迁移操作，审核页列出受影响引用。`skill_publish` intent 记录受影响 TOML 路径、基线哈希、目标内容和来源目标 commit。批准前先校验所有 TOML 未被外部修改，再提交来源 Git，随后逐个原子替换 TOML。全部替换成功后，daemon 直接调用配置重载逻辑更新内存配置，不要求用户再次执行 `banzi reload`。

如果 daemon 在来源提交后中断，恢复逻辑逐个核对 TOML。已经是目标内容的视为完成，仍是基线内容的继续原子替换，出现其他内容时保留冲突并阻止继续同步。配置迁移完成前不清除 intent。

来源操作按规范化仓库和分支加锁，固定顺序为 `branch_lock -> repo_lock`。仓库级锁保护 fetch、索引和远端状态，分支级锁保护 checkout、提议发布和本地提交。所有同时需要两把锁的路径都遵守该顺序，禁止反向获取。批准写入前在 SQLite `intents` 中登记 `skill_publish` 意图，构造临时结果并原子替换，提交和配置迁移完成后再清除意图。daemon 重启时核对意图、工作树、索引、HEAD 和 TOML 基线，无法确认时保留现场并阻止继续发布。

## 技能包校验

- 必须包含 `SKILL.md`。
- `SKILL.md` frontmatter 的 `name` 必须与技能目录名一致。
- 可以包含 UTF-8 脚本、引用和资源文件。
- 禁止符号链接和特殊文件。
- 默认单文件上限为 `4 MiB`。
- 默认技能包上限为 `16 MiB`。
- 全局配置可以调整两个上限。

## 发布到成员目录

1. 用户保存项目组位置的 `skill_sources`、`skills` 和 `preload` 后运行 `banzi reload`。
2. 用户执行 `banzi skills sync <team> [member]`，或在 Web 工作台触发同步。
3. daemon 从具名 Git 来源的指定分支和 `root` 解析 `source/name`，复制整个技能目录，包括脚本、引用和资源。
4. 同步写入 `.manifest.json`，记录 `source`、`name`、Git commit、内容摘要和同步时间。
5. banzi 通过一次原子切换发布成员私有目录。失败时保留上次成功发布的内容。
6. 有活跃会话的成员跳过同步并返回提示。当前会话继续使用旧版本，空闲后再次同步才使用新版本。

来源 checkout 位于 `<数据目录>/skill-sources/<来源>/`。私有副本位于 `<数据目录>/teams/<项目组>/homes/<成员>/synced-skills/`。适配器按引擎原生机制加载这些目录，分派记录保存当时的技能清单和版本。

## 管理入口

第一版同时提供：

- Web 工作台的技能目录、技能提议和发布状态
- CLI 的来源检查、提议审核、提交、推送和成员同步命令
- agent 使用的读取、提议和状态查询工具

CLI、Web 和 agent 工具共用同一套编排逻辑。技能事件和发布版本写入业务记录，便于追溯某次分派使用的 Skill。
