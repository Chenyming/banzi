# Block 组织、Git 记忆源与挂载

[记忆总览](README.md) · [检索、整理、审阅与来源复核](curation-and-review.md)

---

## 1. 如何组织一个 Block

围绕“下次查询时用户手里有什么线索”来决定对象粒度与目录结构：

| 查询线索 | 对象识别方式 | 推荐条目路径 |
|---|---|---|
| 完整 Ticket 编号 | 站点内唯一编号 | `PROJ-1234.md` |
| 模块、函数名、故障表现 | 模块内独立调查主题 | `bluetooth/reconnect.md` |
| 设备型号及固件版本 | 同型号不同版本结论并存 | `model-a/power.md`（正文按版本分段） |
| 长期架构或设计决策 | 同一决策主题及其适用范围 | `decisions/session-lifecycle.md` |

- **拆块时机**：仅增加模块时在原块中新增子目录即可；当知识来自不同数据源、面向不同共享范围或需要独立的复核/授权规则时拆分新 Block。
- **`MEMORY.md` 编写要点**：说明块回答什么问题、不收录什么内容、稳定键到路径的映射、至少包含哪些证据字段（区分原始事实、调查判断与待核实项）、原地修订 vs 多版本并存条件，以及过期冲突处理原则。

---

## 2. 独立 Git 记忆源与分支隔离

**同一仓库，不同分支对应不同 Block。** 每个独立 Git 记忆源由 `(url, branch)` 唯一确定；所绑定分支的根目录即为该块的根目录，子目录仅用于块内分类。

### 2.1 配置示例

```toml
# ~/.config/banzi/config.toml
[memory.blocks.jira_main]
source = "git"
url = "ssh://git.example.com/knowledge.git"
branch = "jira"
description = "主线 Jira 记录"
access = "propose"

[memory.blocks.jira_v2]
source = "git"
url = "ssh://git.example.com/knowledge.git"
branch = "release/2.x"
description = "2.x 维护线 Jira 记录"
access = "read_only"
```

```toml
# ~/.config/banzi/teams/demo.toml
[memory]
blocks = ["team:demo", "tasks:demo", "jira_main", "jira_v2", "global"]
```

- `url` 须为不含明文凭据的 Git URL 或绝对路径（Git 凭据由宿主机管理）；禁止与 `path` 同时填写。
- 同时搜索多个分支块时，各自独立返回所属 `block`、`branch` 和 `commit`。修订时必须显式选定 Block。

### 2.2 首次登记与自动初始化分支

登记新的可写 Git 块（`access = "propose"`）时：
- 若远端已有目标分支：拉取并绑定该分支，保留已有历史。
- 若远端可访问且确认目标分支不存在（含已有空仓库）：在本地自动创建一个**无父提交的独立分支（orphan）**，首个提交仅包含根据块名和简介生成的 `MEMORY.md`，不复制其他分支内容；待用户首次推送时在远端创建同名分支（以远端分支仍不存在为前提）。
- 若为只读块、仓库离线/权限未知或曾同步成功的远端分支已被删除：绝不自动建分支，保留本地缓存与草稿并提示用户核对。

### 2.3 共享对象缓存、来源锁与版本窗口

- **物理隔离与锁粒度**：同仓库复用 `<数据目录>/memory-sources/<URL 摘要>/objects.git`，每个分支维护独立的检出工作区与同步状态。远端网络操作移出全局读写锁，采用**分支级来源锁**与**仓库级 `FETCH_HEAD` 锁**，某个远端卡顿不阻塞其他 Block 读取。
- **审核版本窗口**：
  1. 打开 Git 来源草稿时**离线读取**本地正文并展示上次 `sync_error`；
  2. 用户确认归档前先同步对应 Block，再次核对远端 HEAD、本地 HEAD、目标条目版本与草稿指纹；
  3. 提交仅包含该提议涉及的条目与必要索引，随后按核对时的远端引用执行 `--force-with-lease` 推送；
  4. **本地提交与远端推送结果分开呈现**：若推送失败，保留本地提交并返回 `archived: true, pushed: false, push_error` 等待用户后续补推，不自动强推或跨分支合并。

---

## 3. 创建与挂载操作

### 3.1 通过 Web 工作台（推荐）

进入「记忆工作台 → 管理记忆块」：
1. 点击「登记 Git 分支」，填写不含凭据的仓库 URL 并查询远端分支（或输入新分支名），设置简介与 `read_only` / `propose` 权限；
2. 在当前项目组勾选需要挂载的块并调整顺序后保存；
3. 在块卡片下核对同步状态与待推送提交，确认后手动触发推送。

### 3.2 登记本地只读目录

可将宿主机本地的 Markdown 目录（或使用 [banzi-create-memory-block](../../skills/banzi-create-memory-block/SKILL.md) 生成说明后的目录）作为只读块登记：

```toml
[memory.blocks.jira]
description = "历史 Jira 问题与本地验证。先读 MEMORY.md，再按完整编号查找。"
path = "reference/jira"     # 相对配置目录、~/ 或绝对路径
inject = "search_only"      # "index" 注入 _index.md；"search_only" 仅注入简介
```

随后在项目组 `teams/<项目组>.toml` 的 `[memory].blocks` 中加入 `"jira"`，执行 `banzi config check` 与 `banzi reload` 后，可通过 `banzi memory blocks <组>` 与 `banzi memory read <组> <块> <键>` 验证。
