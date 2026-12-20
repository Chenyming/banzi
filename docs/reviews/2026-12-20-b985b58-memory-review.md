# Memory 系统整体设计评审与改进建议（复核版）

- **评审基线**：`b985b58`（*Implement banzi memory blocks and review workflow*，复核自 `81d5629`）
- **评审日期**：2026-12-20
- **评审范围**：`docs/memory-system.md`、`src/memory.rs`、`src/memory/{blocks,git_source,recovery,review,task_records}.rs`、`src/orchestrator/{curation,memory_desk,memory_review,task_flow,assign_flow,sessions}.rs`、`src/config/global.rs`、`src/records/trace.rs`、`src/store/memory-v23.sql`

---

## 1. 总体结论

在 `b985b58` 中，`banzi` 的 `memory` 系统完成了一次大幅跃升：从基础的“团队/全局 Markdown + 事后整理”演进为完整的 **Memory Block 分治 + 独立 Git 分支记忆源 + 作用域交集裁剪 + 软废弃 + Dreaming 独立来源复核** 体系。整体设计依然克制、可审计，分支隔离（`objects.git` 共享对象 + 独立 worktree）、`--force-with-lease` 推送保护、修订目标绑定校验（`check_binding`）和 `authority` 快照边界控制都非常扎实。

对照上轮（`81d5629`）评审结论：
- **已解决并移除**：无 `# ` 标题回退为 `"记忆"`、缺少条目废弃与验证时间机制。
- **已部分缓解但需细化**：`superagent` 记忆注入已支持通过 `memory_blocks` 显式收窄。
- **依然存在且在新版本中放大**：全局单一 `self.writes` 互斥锁现已包裹最长 45s 的远端 Git 网络操作，风险从“磁盘 IO 串行”升级为“单仓网络抖动阻塞全 daemon 记忆读写”。
- **本次新增发现**：全块复核循环内逐条发起 30s 远端 `ls-remote`、多组共享块定时复核结果不可跨组可见、`review_task` 强耦合已结束历史任务看板等。

---

## 2. 上轮评审项核对清单

| 上轮项（`81d5629`） | 当前状态（`b985b58`） | 处置 | 说明 |
| :--- | :--- | :--- | :--- |
| `memory_title()` 无 `# ` 时统一回退 `"记忆"` | **已解决** | **移除** | `src/memory.rs:1375-1390` 已改为回退取正文首行非空文本（最长 120 字符）。 |
| 缺少过期记忆废弃机制与验证时间 | **已解决** | **移除** | 已实现 `banzi_archived: true` 软废弃（自动退出搜索、读取与 `_index.md`），并在 `memory_reviews` 表中记录 `checked` / `verified` / `fingerprint`。 |
| `superagent` 注入完整 12,000 字符索引 | **部分解决** | **降级保留** | `Memory::scoped()` 已支持配置 `superagent.memory_blocks` 收窄或置空，但默认未配置时仍继承全组完整索引。 |
| `_index.md` 末尾追加导致最新经验最先被截断 | **未解决** | **保留** | `updated_index()`（`src/memory.rs:1078-1103`）仍在末尾追加；有显式引用时索引预算进一步压至 3,000 字符，截断更早发生。 |
| `self.writes` 互斥锁 + 同步扫描 + 非空查询无排序 | **未解决且放大** | **升级为 P0** | `sync_mount()` / `push_block()` 现也在持 `self.writes` 期间执行 45s 超时网络 Git 操作，影响面大幅扩大。 |
| `scan_secrets` 误报触发整段抹除 | **未解决** | **保留** | `task_records.rs:17`、`curation.rs:267` 仍将整段文本替换为 `〔疑似密钥，已略〕`。 |
| `proposal_diff()` 全删全增、缺少去重提醒 | **未解决** | **保留** | `src/memory.rs:1105-1126` 仍非行级 unified diff；`_inbox/` 仍无近似重复提示。 |
| `curation.rs` 单实例残留与历史目录债 | **未解决** | **保留** | 仍保留 `InstanceId { member, index: 1 }`、仅防同任务重入、`memory-decisions/*.json` 无限累积、旧 `proposals/` 兼容逻辑。 |

---

## 3. 本轮有效问题清单（含新增）

### 3.1 【P0 · 升级】全局唯一 `self.writes` 互斥锁包裹 45s 远端 Git 网络操作
- **代码位置**：`src/memory/git_source.rs:316, 353`、`src/memory.rs:311-460, 990`、`src/memory/blocks.rs:152, 221, 321, 381`。
- **问题**：`sync_mount()`（最长 45s `ls-remote`/`fetch`）与 `push_block()`（最长 45s `push`）全程持有全局唯一的 `self.writes: tokio::sync::Mutex<()>`，而所有项目组的 `injection()`、`search_blocks()`、`list_blocks()`、`document()`、`agent_entries()`（甚至逐条加解锁）均竞争同一把锁。单个远端仓库网络卡顿会直接阻塞全 daemon 所有项目组的记忆读取与会话启动。
- **建议**：按仓库（`url` 摘要）拆分写锁，远端网络 I/O 移出读锁范围；本地只读访问改用 `RwLock` 并将同步 `std::fs` 遍历移入 `tokio::task::spawn_blocking`。

### 3.2 【P0 · 保留】`_index.md` 末尾追加导致最新经验最先失明，且缺少死链同步
- **代码位置**：`src/memory.rs:1020-1037, 1078-1103`。
- **问题**：新条目追加在 `_index.md` 末尾，但 `injection()` 从头截断（无引用 12,000 字符，有显式引用时索引总预算压至 3,000 字符），最新沉淀的经验最先被截断；用户手工在 Git 中删除/重命名文件后 `_index.md` 残留死链。
- **建议**：新条目插入 `_index.md` 头部（或按 `updated_at` 倒序生成），并提供 `banzi memory reindex` 清理死链。

### 3.3 【P1 · 新增】全块复核循环内逐条发起 30s 远端 `ls-remote`
- **代码位置**：`src/memory/review.rs:97-113`、`src/orchestrator/memory_review.rs:78-116`。
- **问题**：`review_range(..., key = "")` 遍历块内每条记忆时都会调用 `review_evidence()`，而后者每次都会对独立 Git 块执行一次 `git ls-remote`（30s 超时）。若块内有上百条记忆，一次全块复核会串行发起上百次远端握手（且全程持有 `self.memory_reviews` 锁），极慢且易触发远端限流。
- **建议**：在 `review_range` 入口对整个块核对一次 `remote_head` 并在循环内复用，仅在触发 `automatic` 自动写回前复核一次。

### 3.4 【P1 · 新增】多组共享块时，定时复核结果对其他项目组不可见且失败无退避
- **代码位置**：`src/orchestrator/memory_review.rs:12-51`。
- **问题**：
  1. `scheduled_memory_review()` 为避免重复执行，只在首个挂载该块的项目组运行一次，但 `memory_reviews` 表按 `(team, block, binding, entry)` 写入与查询，导致**其他共享该块的项目组在工作台看不到定时复核状态**。
  2. `memory_schedules.started` 在调用 `review_range` 之前即已更新，若因瞬时网络抖动失败，会直接等到下一个 `review_hours` 周期才重试。
- **建议**：共享块的只读复核状态按 `(block, binding, entry)` 查询（仅将修订草稿归属到触发组），并对瞬时失败提供短退避重试或显式失败标记。

### 3.5 【P1 · 保留】`scan_secrets` 误报导致只读摘要整段抹除
- **代码位置**：`src/records/trace.rs:140-186`、`src/memory/task_records.rs:17`、`src/orchestrator/curation.rs:267`。
- **问题**：`>= 48` 字符且香农熵 `> 4.5` 的 token 易误命中长 URL、Base64 或构建哈希；在 `task_records` 与 `curation` 材料构造中命中一次即把整段 summary 替换为 `〔疑似密钥，已略〕`。
- **建议**：只读摘要路径改为仅替换命中的疑似 token（如 `[REDACTED]`），保留提议入库时的严格拒绝。

### 3.6 【P1 · 保留】非空检索召回与排序脆弱、Diff 可读性差
- **代码位置**：`src/memory.rs:347-445, 1105-1126`。
- **问题**：非空 `query` 仍为小写子串匹配，无相关性/时间排序，超过 50 条直接截断；传入 `tags` 时跳过 `tasks:<team>`；`proposal_diff()` 仍是旧全文全 `-`、新全文全 `+`。
- **建议**：短期用行级 unified diff（如 `similar` crate）改善审阅；中期引入可重建的 SQLite FTS5 派生索引（保持 Markdown + Git 为唯一真值源）。

### 3.7 【P2 · 新增/细化】扩展性与架构衔接细节
- **`superagent` 默认注入偏重（`src/memory/blocks.rs:95-107`、`src/orchestrator/task_flow.rs:342-346`）**：已支持配置收窄，但默认未配置 `superagent.memory_blocks` 时仍继承全组完整索引，建议为弱化后的 `superagent` 提供更轻量的默认策略（如仅注入块简介）。
- **`review_task` 强耦合已结束历史任务（`src/orchestrator/memory_review.rs:143-172`）**：块级语义复核必须挂靠到某个已结束任务的看板上，独立 Git 知识库往往不对应单一历史任务，中期可支持独立于任务的块级复核队列。
- **`sync_fields` 仅限 `status` / `fix_version`（`src/config/global.rs:545`、`src/memory/review.rs:118`）**：前后端校验一致，适合初期收敛，但后续扩展非 Jira 类块（如固件矩阵、规格版本）时需放开为安全的字段名规则并在文档中明确边界。
- **历史债与文档笔误**：`curation.rs` 仍保留 `InstanceId { member, index: 1 }` 与仅防同任务重入检查；`memory-decisions/*.json` 无限累积；`docs/memory-system.md:283` 存在一处字面量 `\n- [存储测试]` 未换行。

---

## 4. 坚持不要做的边界

- **不取消人工审阅门禁**：除已明确授权且可确定性映射的 `authority` 字段外，继续禁止 agent 自动直写长期记忆。
- **不将记忆混入 `AGENTS.md` / `CLAUDE.md`**：保持规则、任务记录、长期经验与派发历史四者分离。
- **不过早引入向量库或知识图谱**：在个人与小团队规模下，“Markdown + Git + 派生 FTS5 + 人工审阅”在可调试性、可回滚性与低幻觉成本上仍是最优解。
