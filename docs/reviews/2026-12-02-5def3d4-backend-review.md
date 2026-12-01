# 后端实现代码审核报告：`5def3d4`（常驻 superagent 与协议 v9）

- **审核提交**：`5def3d464c636eea974b2c214cd8f705b661f9cc`（*Implement resident superagents and client protocol v9*，37 个文件，+751 / -186）
- **审核日期**：2026-12-02
- **基线验证**：
  - `python3 script/check-layers.py`：通过（0 错误）
  - `cargo test --locked`：通过（166 passed / 0 failed / 13 ignored）

---

## 1. 总体评价

本次提交的核心架构改动清晰、边界严格：
- SQLite v9 迁移（`src/store/turn-source-v9.sql`）增加 `sessions.turn_source`，配合 `Router::prompt` 在 SQL 层过滤 `Driver::Me` 下的 `Source::System` 唤醒，以及 `deliver_next` / `turn_ended` / `close_session` 的状态维护，从源头消除了切驾驶权与系统唤醒之间的竞态。
- `authorize_task_on`（`src/orchestrator/db.rs`）清晰区分只读查询（`authorize_task_lookup`）与变更编排（`authorize_task`），并同步收口了 `propose_memory`（`src/orchestrator/task_flow.rs`）。
- `switch_driver` 在 `Me -> Collab/Superagent` 切换时保留运行中 `superagent` 会话并投递自上次 `task_taken_over` 以来的事件轨迹，避免了上下文断层。
- `proposed_diff` 与结构化 `QuestionOption`（含 legacy 字符串反序列化兼容）在 Codex、External、Fake 适配器及 `AttentionItem` 全链路打通。

---

## 2. 审核问题与修改建议

### P1（高优先级，建议优先修复）

#### 1. `schedule_flow` 持全局锁执行长达 600s 的 `setup_hook`，会阻塞全 daemon 调度与切驾驶权
- **位置**：`src/orchestrator/assign_flow.rs:235-236`、`305`、`379`、`632-638`
- **现象与影响**：
  - `schedule_flow` 在入口同时持有 `self.scheduling` 与 `self.launching` 两把异步互斥锁，并在持锁循环中直接调用 `start_assignment` → `run_worktree_setup` → `workspace::command::run`（默认超时 600 秒）。
  - 只要任意一个 worktree 正在执行耗时初始化命令（如 `pnpm install`、`cargo fetch`、`uv sync`），全 daemon 所有其他任务/分派的调度、`switch_driver`、`recover_task` 都会阻塞在锁上。
  - `setup_hook` 子进程未纳入 `cancel_commands` 追踪；执行期间用户取消分派或任务无法立即中断 hook，634–638 行的状态复查必须等到 hook 退出或 600 秒超时后才会生效。
- **修改建议**：
  - 将 `run_worktree_setup` 移出 `self.launching` / `self.scheduling` 临界区（例如在持锁阶段记录准备中状态或 `worktree_setup` 进行中标记后释放锁，异步执行 `setup_hook`，完成后重新获取锁校验任务/分派状态再启动会话）。
  - 将 `setup_hook` 子进程纳入 `cancel_commands`（或等效取消通道），确保取消分派/任务时可立即终止初始化进程。

---

### P2（中优先级，边界条件与配置校验）

#### 2. `worktree_setup` intent 写入过早，且移除 `setup_hook` 配置后会绕过脏目录拦截
- **位置**：`src/orchestrator/assign_flow.rs:345-370`、`611-631`
- **现象与影响**：
  - `prepare_worktree_setup` 在 `worktree::ensure` 之前就插入了 `worktree_setup` intent。若 `worktree::ensure` 在创建目录后中途失败，intent 会残留；下次重试命中 `path.try_exists() == true` 时会报错 `"worktree 初始化未完成，请核对日志并移除该 worktree 后再分派"`，但此时 `setup_hook` 从未运行过，提示指向的日志文件也不存在。
  - 若某次 `setup_hook` 失败留下了半残 worktree，随后用户从 `team.toml` 移除或注释 `setup_hook`，611 行 `if let Some(command) = &root.setup_hook` 变为 `None`，会跳过 `intents` 检查并直接把未初始化完成的目录交给 worker 复用。
- **修改建议**：
  - 先检查该 `path` 是否存在未完成的 `worktree_setup` intent（无论当前配置是否仍有 `setup_hook`），存在则一律拦截。
  - 仅在 `worktree::ensure` / `worktree::ensure_detached` 成功新建目录后再写入 `worktree_setup` intent 并执行 `run_worktree_setup`。

#### 3. `src/config/validate.rs` 缺少对 `setup_hook` 的校验
- **位置**：`src/config/team.rs`、`src/config/validate.rs`
- **现象与影响**：
  - 若用户在 `team.toml` 中写入 `setup_hook = ""` 或纯空白字符串，`RootConfig.setup_hook` 会反序列化为 `Some("")`，每次创建 worktree 仍会触发 `prepare_worktree_setup`、执行空命令并记录 `WorktreeSetupFinished` 事件。
  - 若在 `max_access = "read"` 的路径上配置了 `setup_hook`，该字段永远不会生效，但 `teams check` 不会提示。
- **修改建议**：
  - 在 `validate_team` 中校验 `setup_hook`：若为 `Some(s)` 且 `s.trim().is_empty()` 则报错；若所在 root 的 `max_access == Access::Read` 则报错提示只读路径不支持 `setup_hook`。

---

### P3（低优先级，协议约定与代码清晰度）

#### 4. `attention.answer` 的 `option` / `text` 优先级变更需在协议文档中明确
- **位置**：`src/orchestrator/sessions.rs:535`、`tests/session_flow.rs:1208`、`docs/api/README.md`
- **说明**：`responder.send(...)` 已由 `answer.text.or(answer.option)` 调整为 `answer.option.or(answer.text)`，使客户端在同时传选中项 ID（`option`）与展示文本（`text`）时优先回传 ID。需在 `docs/api/README.md` 明确写明：当 `option` 与 `text` 同时存在时以 `option` 为准；客户端发送"其他/自由输入"文本时**必须省略 `option` 或传 `null`**。

#### 5. `Router::prompt` 静默过滤 `Driver::Me` 下的系统提示词
- **位置**：`src/router/mod.rs:386`
- **说明**：SQL `WHERE NOT (s.role='superagent' AND t.driver='me' AND ?3)` 优雅地避免了竞态，但 0 行插入时仍返回 `Ok(())`。建议在方法注释中显式说明该静默丢弃语义（或返回 `Result<bool>` 标识是否实际入队），避免后续调用方误判。

---

## 3. 已确认设计决策

### `Driver::Me` 下常驻 `superagent` 异常退出行为 → 选定方案 A（保持现状，强挂起）
- **位置**：`src/orchestrator/wake_flow.rs:240-258`
- **确认结论**：保持当前实现不变。无论任务当前 `driver` 为 `me`、`collab` 还是 `superagent`，只要运行中（`TS::Running`）任务的常驻 `superagent` 意外退出，统一执行：
  1. 记录 `member_failed(&task, "superagent", ...)`；
  2. 通过 `TE::Suspended` 将任务挂起为 `WaitingForMe`；
  3. 发出带 `recover / cancel` 选项的 `AK::TaskWaiting` 提醒卡片，由用户显式恢复或取消。
- **决策依据**：
  - 空闲回收（`recovery.rs:346`）不会回收非终态任务的 `superagent`，触发该分支的均为真正的异常退出；
  - 统一强挂起保持状态机单一，避免引入"任务仍在 `Running` 但 `superagent` 已死"的中间态，同时遵循 `AGENTS.md` 中不做自动重启/自愈的原则。
- **后续动作**：不改动 `wake_flow.rs` 行为，在集成测试中补齐该路径的断言即可。

---

## 4. 建议补充的集成测试

1. **`Driver::Me` 下 `superagent` 异常退出与恢复（对应已确认方案 A）**：验证 `Driver::Me` 任务运行期间 `superagent` 意外退出后，任务转为 `WaitingForMe`、生成 `TaskWaiting(recover/cancel)` 卡片，调用 `recover_task` 后恢复 `Running` 且重新拉起 `superagent`。
2. **`setup_hook` 异常边界**：
   - `worktree::ensure` 失败时不残留无日志的 `worktree_setup` intent；
   - `setup_hook` 失败后从 `team.toml` 移除 `setup_hook` 并热加载，再次分派仍拦截未初始化完成的 worktree；
   - `validate_team` 拒绝空/纯空白 `setup_hook` 及只读路径上的 `setup_hook`。
3. **运行中切换驾驶权**：`superagent` 正在执行用户发起的 `Source::Me` 轮次期间调用 `switch_driver(Me -> Collab)`，验证交接消息正确排队且 `turn_source` 生命周期无泄漏。
