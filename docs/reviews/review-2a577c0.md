# `banzi` 代码评审报告：`2a577c0`

- **目标提交**：`2a577c0722f39584a9ad0b4ad451f55934d62787`（*Implement manual config reload, skill sync, and memory review*）
- **变更规模**：45 个文件，`+2106 / -501`
- **评审日期**：2026-12-06
- **评审范围**：手动配置重载、成员技能同步、记忆块挂载与人工草稿审阅、RPC 协议（v10）及前端界面变更

## 1. 验证结果

| 检查项 | 命令 / 方式 | 结果 |
| --- | --- | --- |
| 架构层边界检查 | `python3 script/check-layers.py` | 通过（退出码 0） |
| 单元测试（`--lib`） | `TMPDIR="$HOME/tmp" cargo test --locked --lib` | 75 通过，0 失败 |
| 配置安全测试 | `TMPDIR="$HOME/tmp" cargo test --locked --test config_safety` | 4 通过，0 失败 |
| 任务编排集成测试 | `TMPDIR="$HOME/tmp" cargo test --locked --test task_flow` | 34 通过，0 失败，7 ignored |
| 会话流集成测试 | `TMPDIR="$HOME/tmp" cargo test --locked --test session_flow` | 18 通过，0 失败，2 ignored |
| 存储特性集成测试 | `TMPDIR="$HOME/tmp" cargo test --locked --test storage_features` | 4 通过，0 失败 |
| 最小闭环测试 | `TMPDIR="$HOME/tmp" cargo test --locked --test walking_skeleton` | 11 通过，0 失败 |
| 外部适配器测试 | `TMPDIR="$HOME/tmp" cargo test --locked --test external_adapter` | 14 通过，0 失败 |
| Fake 脚本引擎测试 | `TMPDIR="$HOME/tmp" cargo test --locked --test fake_script` | 13 通过，0 失败 |
| 前端代码与 E2E | 源码与 `web/tests/daemon.e2e.mjs` 静态审查 | 沙盒未安装 `web/node_modules`，未执行浏览器运行 |

**离线 Rust 测试总计**：**173 通过，0 失败**（其余 9 个 `luna_*` / `enospc` 显式用例为 ignored）。

## 2. 实现亮点

1. **手动配置重载与快照一致性扎实**
   - 移除后台 `watch()` 轮询后，`Config::load` 在启动与重载阶段预加载 `agent.prompt_text` 和 `team.rules_text`，派发与主机定义统一读取内存快照，消除了运行中读盘不一致。
   - `daemon.lock` 持久化本机 socket 绝对路径，`Config::local_socket` 读取该路径，避免用户修改 `gateway.socket` 后本机 CLI 失联。
   - `prompts/save` 与 `skills/save` 均实现了基于 `previous` 的乐观并发校验；`skills/save` 使用 `toml_edit` 原位修改 TOML，完整保留注释与其他成员配置，并自动清理失效的 `preload` 项。

2. **技能同步的原子性与竞态防护到位**
   - `prepare_sync` 拷贝技能树时排除 `.git`、拒绝符号链接与特殊文件、将副本文件降权为只读（`& 0o555`），并校验跨技能 `metadata.lib` 依赖的哈希一致性。
   - `PreparedSkills::publish` 通过临时符号链接 `rename` 原子切换 `current` 指向并回收旧版本目录。
   - `sync_skills` 在 `prepare_sync` 前及获取 `self.launching.lock().await` 后两次校验活跃会话，并通过 `Arc::ptr_eq(&config, &self.config.current())` 防止重载期间将陈旧配置同步落盘。

3. **记忆审阅解耦清晰，实例签名覆盖完整**
   - 取消任务结束自动排队 `memory_curator` 与提议自动弹卡，改为手动 `memory/extract` + 草稿箱编辑/打标/归档闭环。
   - `Host::definition` 将 `installed_skills`（来自 `.manifest.json`）、`prompt_text` 与 `rules_text` 纳入实例复用签名，确保规则与技能更新后新会话能正确重建。

## 3. 发现的问题与修复建议

### 中优先级（功能边界 / 并发缺陷）

#### 1. 旧版记忆仓库升级后 `.gitignore` 不会补写 `/_inbox/`
- **位置**：`src/memory.rs:186-188`
- **现象**：`Memory::ensure_repos` 仅在 `!root.join(".gitignore").exists()` 时写入 `/proposals/\n/_inbox/\n`。对于已存在的 v1 `global_memory` 仓库，`.gitignore` 已存在且只包含 `/proposals/\n`，升级后 `/_inbox/` 不会被追加。
- **影响**：`_inbox/` 长期处于 Git untracked 状态，会污染 `git status`，且存在人工操作时被误暂存/提交的风险。
- **修复建议**：当 `.gitignore` 已存在时读取内容，若不包含 `/_inbox/`（按行匹配），则追加 `/_inbox/\n`。

#### 2. 旧版 `proposals/` 待审草稿在 Web 草稿箱打开或归档时会报 `NotFound`
- **位置**：`src/memory.rs:369-383`（`draft`）、`src/memory.rs:395-403`（`edit_draft`）
- **现象**：`proposals()` 同时扫描旧目录 `proposals/` 与新目录 `_inbox/`，因此 `memory/inbox_list` 会返回旧版遗留提议；但 `draft()`（`memory/inbox_read`）和 `edit_draft()`（`memory/inbox_archive`）硬编码读取 `global_memory/_inbox/<id>/content.md`。
- **影响**：升级前若存在未审阅的 v1 提议，会在 Web 草稿箱列表中可见，但点击查看或归档时直接报 `NotFound`。
- **修复建议**：在 `draft()` 与 `edit_draft()` 中按实际所在目录定位草稿（优先 `_inbox/<id>`，兼容回退到旧 `proposals/<id>`），或在启动时一次性将旧 `proposals/` 迁移到 `_inbox/`。

#### 3. 同一成员并发触发 `skills/sync` 存在竞态
- **位置**：`src/orchestrator/task_flow.rs:397`（`sync_skills`）
- **现象**：`sync_skills` 未像 `reloading` 那样加互斥锁。若 Web 双击或 CLI 与 Web 同时对同一成员调用 `skills/sync`，两个请求会基于同一个旧 `current` 并行执行 `prepare_sync`，随后在 `self.launching.lock().await` 处串行 `publish()`。
- **影响**：后提交的 `publish()` 会覆盖先提交的结果、基于过期快照算出失真的 `changes` diff，且只清理最老的 `previous` 目录，导致第一次生成的 `version-XXXXXX` 成为磁盘孤儿目录。
- **修复建议**：在 `Orchestrator` 上增加异步互斥锁（如 `syncing_skills: tokio::sync::Mutex<()>`，或按 `(team, member)` 分片加锁）串行化 `sync_skills`。

#### 4. 空查询检索记忆时 `snippet` 返回的是 YAML frontmatter
- **位置**：`src/memory.rs:233-237`（`search_blocks`）
- **现象**：当 `query` 为空字符串（如按标签筛选或按最近修改时间浏览记忆）时，`text.lines().filter(|s| s.to_lowercase().contains("")).take(3)` 固定截取文件前 3 行，即 `---`、`task: ...`、`assignment: ...` 等 YAML 头字段。
- **影响**：Agent 在按标签或时间检索记忆时，拿到的摘要全是元数据头，无法快速判断正文内容。
- **修复建议**：生成摘要前（至少在 `query.is_empty()` 时）先用 `draft_parts(&text)` 剥离 YAML frontmatter，再从正文提取前 3 行非空内容。

### 低优先级（健壮性与 UI 细节）

#### 5. 外部自定义记忆块会误屏蔽名为 `blocks/`、`proposals/`、`_inbox/` 的子目录
- **位置**：`src/memory.rs:726-731`、`742`（`readable_path`）、`758`（`memory_files`）
- **现象**：两个辅助函数对所有挂载目录统一跳过/拒绝上述三个目录名。
- **影响**：若用户通过 `[memory.blocks.<name>]` 挂载外部文档目录且其中恰好包含 `proposals/`（如 RFC 或设计提案目录）或 `blocks/`，其下 Markdown 文件会被静默忽略且禁止读取。
- **修复建议**：将“是否为 banzi 托管记忆仓库”作为参数传入，仅对 `global_memory` / `team_memory` 屏蔽内部保留目录，对外部 `path` 自定义块仅过滤隐藏目录（`.` 开头）。

#### 6. Web 端 Team 页面保留了过时的“热加载”提示文案
- **位置**：`web/src/pages/board.tsx:209`
- **现象**：页面仍提示“在服务器的 TOML 文件中修改根目录、初始化命令、成员与权限，保存后由 daemon 热加载。”
- **修复建议**：更新为“保存后点击「重载配置」生效”，与本提交改为手动重载的行为保持一致。

#### 7. 路径规范化与前端脏状态判断细节
- **技能路径规范化不一致**（`src/skills.rs:249` vs `src/skills.rs:257`）：`session_skills` 使用 `root.canonicalize()?`，而 `private_preload` 使用 `std::path::absolute(root)?`。在 macOS `/var` → `/private/var` 等符号链接环境下可能导致同一技能的路径前缀不一致，建议统一。
- **技能选择脏状态受数组顺序影响**（`web/src/components/team-settings.tsx:111`）：`SkillPicker` 使用 `JSON.stringify(selected) === JSON.stringify(catalog.selected)` 判断是否有变更，取消勾选再重新勾选同一技能会因数组顺序改变而误亮“保存技能选择”按钮，建议改为排序后比较或集合比较。

## 4. 建议处理顺序

1. **优先修复（建议合入下个小补丁）**：问题 1（`.gitignore` 补写）、问题 2（旧 `proposals/` 兼容）、问题 3（`sync_skills` 并发锁）、问题 4（空查询摘要剥离 frontmatter）。
2. **顺手清理**：问题 5（外部自定义块目录过滤边界）、问题 6（Web 热加载文案）、问题 7（路径规范化与前端脏状态判断）。
