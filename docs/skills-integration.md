# 共享 Git 技能源与成员原生加载

Skill 是独立于项目组和 agent 定义的可复用对象。Skill 由 Git 仓库管理，项目组选择来源和技能，成员位置决定实际暴露范围。第一版只支持 Git 技能源，不支持普通目录或 `skit` 作为运行时来源。

## 技能源登记

banzi 配置具名 Git 技能源。来源名称是稳定标识，多个项目组可以引用同一个来源。`url` 可以是 SSH / HTTPS Git 地址，也可以是本地 Git 工作树路径。banzi 在数据目录维护自己的 checkout，配置中不暴露内部 checkout 路径。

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

Skill 的唯一身份是 `source/name`，例如 `common/code-review`。不同来源可以有同名 Skill，项目组和成员必须引用完整身份。来源之间不做隐式覆盖或优先级解析。

来源必须是 Git 仓库。banzi 检查来源的工作树、当前分支和版本状态。用户显式触发刷新时，工作树存在未提交修改则停止操作并报告原因。banzi 不自动拉取、合并或覆盖用户的本地修改。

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
```

- `skill_sources` 允许成员浏览来源并为这些来源提交新 Skill 提议。
- `skills` 决定进入成员原生技能目录的 Skill，也决定成员可读取和修改提议的已有 Skill。
- `preload` 只能引用 `skills` 中已经同步的 Skill，将正文加入首条分派消息。
- agent 定义不再提供 Skill 默认清单，成员位置不继承或追加 agent 定义中的 Skill。
- 任务和卡片不能临时扩大成员的 Skill 暴露范围。

适配器收到成员已发布的私有技能目录，只能加载该成员清单中的 Skill。成员私有副本与任务 worktree 分开保存。

## agent 的技能管理操作

所有 agent 都可以通过 banzi 技能工具执行以下操作：

- 读取已暴露 Skill 的 `SKILL.md` 和资源
- 在当前成员已授权的 `skill_sources` 中创建 Skill 提议
- 对已暴露 Skill 提交更新、删除或重命名提议
- 查看自己的提议状态

agent 不能直接修改 Git 技能源。新 Skill 的目标来源必须来自当前成员的 `skill_sources`。更新、删除和重命名已有 Skill 时，目标 Skill 必须在当前成员的 `skills` 中。

## 提议、审核和发布

banzi 在数据目录保存每个提议的完整技能包、目标 `source/name`、提议类型、提交 agent、项目组、会话、基线 Git commit 和内容摘要。更新提议的基线发生变化时，批准操作拒绝发布，要求 agent 重新读取当前版本后提交。

现有工作台增加独立的技能提议列表和详情页。用户可以查看差异、编辑提议、批准发布或驳回。驳回保留原提议和原因，用户可以编辑后再次提交。

批准发布前，banzi 检查来源仓库状态、Skill 引用关系、技能包格式和大小。批准并写入会把内容写入来源 checkout 并创建本地 Git commit。推送是独立操作，也可以在批准时勾选。推送失败保留本地 commit，并标记为待推送。用户手动推送后，banzi 可重新读取来源状态。

共享来源中的 Skill 变更可能影响多个项目组。审核页显示引用该 Skill 的项目组和成员，以及各自当前同步的 commit。删除或重命名仍被成员清单引用的 Skill 时，阻止发布，直到引用关系调整完成。

## 技能包校验

- 必须包含 `SKILL.md`。
- `SKILL.md` frontmatter 的 `name` 必须与技能目录名一致。
- 可以包含脚本、引用和资源。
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

私有副本位于 `<数据目录>/teams/<项目组>/homes/<成员>/synced-skills/`。适配器按引擎原生机制加载这些目录，分派记录保存当时的技能清单和版本。

## 管理入口

第一版同时提供：

- Web 工作台的技能目录、技能提议和发布状态
- CLI 的来源检查、提议审核、提交、推送和成员同步命令
- agent 使用的读取、提议和状态查询工具

CLI、Web 和 agent 工具共用同一套编排逻辑。技能事件和发布版本写入业务记录，便于追溯某次分派使用的 Skill。
