# banzi:现有代码审查与改进建议

> 审查日期:2026-11-30。审查基线:仓库 `src/`（约 24.1k 行 Rust）与 `tests/`，含新接入的 `agy-headless` 适配器。
> 本文按风险优先级（P0 / P1 / P2）列出真实存在的并发、安全、可靠性、性能与可维护性问题，并给出可直接落地的修复方案。

## 1. 总体评价

banzi 的整体架构边界非常清晰：

* 模块分层由 `script/check-layers.py` 强制约束，编排逻辑集中在 `src/orchestrator/`，引擎特有类型严格收敛在 `src/engine/` 内。

* 安全意识扎实：配置目录防符号链接逃逸、命令参数 POSIX 单引号转义、`gateway` 强制只绑回环地址、有界协议帧（16 MiB）防 OOM、基于真实录制的契约测试。

当前主要隐患集中在**进程信号与系统调用边界、高并发下的同步锁与连接限流、单文件膨胀、以及适配器传输层重复代码**四个方面。

## 2. P0（高优先级：稳定性与安全边界）

### 2.1 `external_adapter` 集成测试存在并发抖动（Flaky Test）

* **位置**：`tests/external_adapter.rs:362`（`adapter_check_reports_observed_capabilities_and_rejects_missing_trigger`）

* **现象**：全量并发运行 `cargo test` 时该用例偶发失败（`适配器检查失败,见逐项报告`），单独运行则稳定通过（0.15s）。

* **根因方向**：全量测试高 CPU 负载下，子进程启动或握手/触发步骤撞上了 `cli/adapter_check.rs` 的紧凑超时窗口或测试间资源争抢。

* **建议**：

  1. 在 `adapter_check.rs` 失败报错中打印出具体失败的检查项名称与原因，避免只输出笼统的“见逐项报告”；

  2. 为 `adapter_check` 的测试超时增加合理余量或支持可配置超时，确保 `cargo test` 在 2 核机器全并发下 100% 稳定。

### 2.2 `gateway/remote.rs` 缺少最大并发未认证连接数限制与健康检查逐字节读取

* **位置**：`src/gateway/remote.rs:20–74`、`L108–114`

* **问题**：

  1. 失败计数在握手 + 首帧认证失败后才写入 `failures`（`L109`），攻击者可在首轮 10 次失败落账前瞬间建立大量并发连接绕过限流；

  2. `L44–54` 使用 `stream.peek()` + `sleep(5ms)` 轮询最长 5 秒且没有全局未认证连接并发上限，容易被慢速连接占满任务槽或 FD；

  3. `L60–67` 处理 `GET /health` 时逐字节 `stream.read_u8().await` 读取请求头，开销偏高。

* **建议**：

  1. 使用 `tokio::sync::Semaphore` 限制同时处于握手/未认证阶段的连接数（如上限 32）；

  2. 限流窗口同时计入“握手/首帧超时或格式非法”的连接，而不仅是 `hello` 认证失败；

  3. `/health` 请求头改用固定栈缓冲 `read(&mut buf)` 批量读取。

### 2.3 多处 `unsafe { libc::kill(-(pid as i32), SIGKILL) }` 缺少 PID 合法性保护

* **位置**：

  * `src/engine/codex/transport.rs:268, 333, 335`

  * `src/engine/agy/transport.rs:128, 165, 173`

  * `src/engine/external.rs:388, 438, 444`

  * `src/workspace/command.rs:129`

  * `src/host/mod.rs:567`

* **问题**：在 POSIX `kill(2)` 中，传 `0` 会杀掉整个当前进程组，传 `-1` 会杀掉当前用户的所有进程。虽然正常 `spawn` 的 `pid > 1`，但把裸 `unsafe { libc::kill(-(pid as i32), ...) }` 分散写在 5 个文件里，缺少统一的 `pid > 1 && pid <= i32::MAX as u32` 守卫。

* **建议**：在公共模块（如 `src/engine/process.rs` 或 `src/paths.rs` 同级）封装唯一的 `pub fn kill_process_group(pid: u32)`，统一做 `pid <= 1 || pid == std::process::id() || pid > i32::MAX as u32` 拦截，消除散落的 `unsafe` 块。

## 3. P1（中优先级：并发性能、跨平台与可维护性）

### 3.1 全局同步 `Mutex<Connection>` 阻塞 Tokio 工作线程，且未配置 `busy_timeout`

* **位置**：`src/store/mod.rs:33, 55–57, 72`

* **问题**：

  1. 整个 daemon 共用一把 `std::sync::Mutex<rusqlite::Connection>`，在 Tokio 异步任务中直接执行同步 SQLite I/O（含 `router/snapshot.rs` 的 `json_extract` 查询与写入）。多成员并发高频流式输出时，会阻塞 Tokio worker 线程并拉高 WebSocket 响应延迟。

  2. `Store::init()` 开启了 `WAL` 与 `foreign_keys`，但未设置 `PRAGMA busy_timeout = 5000`，若外部 CLI/备份工具同时打开 `state.sqlite`，可能直接报 `SQLITE_BUSY`。

* **建议**：

  1. 立即在 `Store::init()` 中补齐 `conn.busy_timeout(Duration::from_secs(5))?`；

  2. 对重查询（`tasks/trace`、`tasks/export`、大分页 `sessions/history`）改用 `tokio::task::spawn_blocking`，避免长时间占用异步工作线程。

### 3.2 `host/mod.rs` 残留进程校验硬编码 `/bin/ps`

* **位置**：`src/host/mod.rs:597–606`

* **问题**：`Command::new("/bin/ps")` 假设 `ps` 一定位于 `/bin/ps`（部分现代 Linux 发行版或精简环境位于 `/usr/bin/ps` 或未装 `procps`），且每次检查每个 PID 都要 fork 一次外部进程；同时 `lstart` 精度只到秒级。

* **建议**：

  * `#[cfg(target_os = "linux")]` 直接读取 `/proc/{pid}/stat` 提取第 22 字段 `starttime`（内核启动后的 tick 数，零子进程开销、毫秒级精度、不依赖 `ps`）；

  * `#[cfg(target_os = "macos")]` 保留 `ps`（使用 `"ps"` 查 `PATH` 或回退 `/bin/ps`）。

### 3.3 `workspace/command.rs` 截断大日志时可能劈裂多字节 UTF-8 字符

* **位置**：`src/workspace/command.rs:144–153`

* **问题**：`offset = length.saturating_sub(256 * 1024)` 直接按字节偏移 `Seek`，若偏移恰好落在中文等多字节 UTF-8 字符中间，首行会产生 `U+FFFD` 替换字符，且该残缺行会被计入 `tail_lines`。

* **建议**：当 `offset > 0` 时，丢弃读出缓冲区中第一个 `\n` 之前的不完整残行（保证后续每一行都是完整 UTF-8 行）；同时把同步文件读取放进 `spawn_blocking` 或 `tokio::fs`。

### 3.4 `src/orchestrator/flow.rs` 膨胀至 2,445 行，维护风险高

* **位置**：`src/orchestrator/flow.rs`（占全仓 `src/` 总行数 10%+）

* **问题**：任务创建/审批、分派与续接、合并事务、唤醒投递、控制权交接、模板生成全部堆在一个 2,445 行文件中，内部共享大量私有辅助函数，修改一条状态边容易误伤其他链路。

* **建议**：按状态机领域拆分为 4 个同级子模块（对外 API 零变化）：

  * `orchestrator/task_flow.rs`（任务创建、计划审批、finish/fail/cancel、驱动方切换）

  * `orchestrator/assign_flow.rs`（分派、排队、续接、report 处理）

  * `orchestrator/merge_flow.rs`（`propose_merge`、顺序 `merge --no-ff` 与合并后 `check`）

  * `orchestrator/wake_flow.rs`（唤醒合并投递与限额熔断触发）

## 4. P2（低优先级：工程质量、去重与规约一致性）

### 4.1 适配器子进程托管存在三份高度重复的样板代码

* **位置**：`src/engine/codex/transport.rs`、`src/engine/agy/transport.rs`、`src/engine/external.rs`

* **问题**：三处各自重复实现了 `process_group(0)`、`PR_SET_PDEATHSIG`、`RotatingLog` stderr 收集、有界 `wire::Lines` 读取、stdin 异步写队列、3 秒超时 `SIGKILL` 进程组监督器。后续接入 Claude Code、pi、opencode 时会继续复制粘贴。

* **建议**：抽取统一的 `src/engine/process.rs`（封装 `ManagedProcess::spawn`），各内置/外置适配器只关注协议帧编解码与纯函数翻译。

### 4.2 `host::definition()` 使用 `Debug` 输出作为配置变更签名

* **位置**：`src/host/mod.rs:582–596`

* **问题**：通过 `format!("{:?}", (agent, member, ...))` 生成运行定义哈希来决定实例是否需要重启或失效 `resume`。这有两个隐患：

  1. `Debug` 格式不保证跨 Rust 版本稳定；

  2. 修改与进程行为无关的字段（如 `description` 文案微调）也会触发成员实例重启并阻止 `resume`。

* **建议**：改为显式构造一个只包含进程级有效字段（`engine`、`model`、`mode`、`thinking`、`options`、`mcp`、`skills`、`workdir`、`isolate_native`）的 `#[derive(Serialize)]` 结构并计算 SHA-256。

### 4.3 `router/snapshot.rs` 的反射开销与无索引 `json_extract`

* **位置**：`src/router/snapshot.rs:18–125`

* **问题**：每次写入都把强类型事件 `to_value` 再 `from_value`，并用 `WHERE session_id=?1 AND json_extract(event, ...)=?2` 查询旧快照，随着单会话条目增长会退化为线性扫描。

* **建议**：结合 `banzi-06-自研事件模型迁移方案.md` 的迁移工作，一并将 `merge()` 改为强类型 `EventPayload` 匹配，并为 `snapshot_entries` 增加 `event_type` 和 `call_id` 辅助索引列。

### 4.4 非测试代码中的 `.expect("...锁损坏")` 清理

* **位置**：全仓共约 70 处（集中在 `host/mod.rs`、`codex/transport.rs`、`orchestrator/commands.rs` 等）

* **说明**：`std::sync::Mutex` 锁损坏虽然仅在其他线程已 panic 时触发，但与 `CLAUDE.md` “daemon 路径不用 unwrap/expect”的约定存在形式冲突，且若改用 `parking_lot::Mutex`（已在依赖树中作为传递依赖存在，或封装一个 `lock_unpoisoned` 辅助函数）可以消除全部 `.expect()` 并减少锁开销。

## 5. 推荐改进排期

| 批次 | 项 | 预计收益 | 
| ----- | ----- | ----- | 
| **立即可做（随当前审核）** | 2.1 修 `external_adapter` flaky test；2.3 抽 `kill_process_group`；3.1 补 SQLite `busy_timeout`；3.3 修 UTF-8 日志截断 | 消除 CI 抖动与高危边界 bug，改动极小 | 
| **随 `v0.5.0` 自研事件迁移同步做** | 4.3 `router/snapshot.rs` 强类型化与索引列；4.1 抽 `src/engine/process.rs` | 顺手重构，避免改两次 | 
| **后续专项整理** | 2.2 远程网关并发限流；3.2 Linux `/proc` 进程校验；3.4 拆分 `orchestrator/flow.rs`；4.2 稳定配置签名 | 提升长期可维护性与生产稳定性 | 
