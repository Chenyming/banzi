# 任务看板与编排机制

banzi 的任务协作围绕**任务看板**、**单卡分派**与**运行时委派**展开。用户与 `superagent` 负责选人派发，banzi 负责受理请求、校验权限与闭环、按成员排队投递、归档交付产物，并将结果按真实来源回送。

---

## 1. 任务模型与驱动方式

每个任务（`t_<n>`）对应一次需求目标、一张任务看板、一组按任务按需拉起的成员实例、独立的成员工作树（worktree）以及交付目录 `artifacts/`。

### 1.1 任务状态机

```text
new ──▶ running ⇄ waiting_for_me ──▶ done / failed / cancelled
```

- `new`：刚创建，尚未发起分派或等待首次启动。
- `running`：存在正在执行的分派、排队等待调度的卡片或自动唤醒周期。
- `waiting_for_me`：等待用户确认（如 daemon 重启后恢复、熔断、合并或人工介入）。
- `done` / `failed` / `cancelled`：任务终态，仅允许用户通过 `tasks/finish`、`tasks/fail`、`tasks/cancel` 触发。写入终态的 SQLite 事务会原子复核活动分派、在途委派与合并状态。终态后禁止新增业务分派，但保留工作树、差异、产物与时间线，用户仍可合并分支、提炼记忆或手动清理干净工作树。

### 1.2 三种驱动方式（`driver`）

| 驱动方式 | `superagent` 行为 | 适用场景 |
|---|---|---|
| `me`（默认） | 常驻在线但不主动唤醒；仅在用户直接发起的对话轮次允许 `superagent` 调用 `assign_card` | 用户全程掌控派发节奏 |
| `collab` | 待分派请求和成员报告自动唤醒 `superagent`；用户的手动派发与合并操作会以系统摘要同步告知它 | 用户与带队人协同推进 |
| `superagent` | 由带队人自动响应待派卡和结果回报并派发 | 高度托管的任务执行 |

任务运行期间可通过 `tasks/take_over`（切回 `me`）和 `tasks/hand_over`（切至 `collab` 或 `superagent`）切换驱动方，不清除待派卡片与已有执行记录。切回自动模式时，系统向 `superagent` 补发自上次接管以来用户的手动操作摘要。

---

## 2. 单卡派发与委派交接

### 2.1 分派与委派的数据流

```mermaid
sequenceDiagram
    participant A as 来源成员 (如 developer)
    participant B as banzi 看板与调度器
    participant D as 派发者 (用户 / superagent / target_hint)
    participant C as 执行成员 (如 builder)

    A->>B: request_delegate (summary, brief, mode, target_hint, refs)
    B-->>A: 返回 request_id (如 c_1)
    alt 任务开启 hint_dispatch 且 target_hint 有效
        B->>B: 同事务直接绑定目标成员并创建分派
    else 等待人工或带队人选人
        B->>D: 呈现待分派请求 c_1
        D->>B: tasks/assign 或 assign_card (member, request_id)
    end
    opt 命中全板或单卡暂停点
        B->>D: 暂缓启动，等待编辑/放行/恢复
    end
    B->>C: 成员空闲且轮到本卡时投递生效说明
    C->>B: report_task (status, summary, request_id, artifacts)
    B->>A: 归档附件并按 mode 将报告送回来源会话
```

### 2.2 派发入口统一与建议派发（`hint_dispatch`）

- **统一入口**：用户调用 `tasks/assign`、`superagent` 调用 `assign_card`、`banzi acp --task --member` 建会话以及启用 `hint_dispatch` 时的自动绑定，均经过 `Orchestrator::queue_card_assignment` 完成相同校验（任务非终态、卡片计数未超限、成员属于模板范围、非 `memory_curator`、无循环等待闭环、非熔断中）。
- **卡片短描述约定**：成员委派直接复用 `request_delegate` 的 `envelope.summary`；带队人（`assign_card`）与用户手动派发（`tasks/assign`）约定在 `brief` 首行写一句独立的动宾短摘要（建议约 12–28 个汉字，说明动作与交付物），次行起为完整执行说明；未启动卡片编辑后优先从最新生效 `brief` 提取。banzi 内核不额外调用模型生成摘要。
- **按建议派发（`hint_dispatch`）**：全局默认 `false`，可在模板或任务设置中独立开启（与 `driver` 正交）。开启后，新提交的 `request_delegate` 若附带 `target_hint`，系统在同一事务内按成员 ID 精确匹配；校验全部通过则立即绑定分派（`dispatch_method = "target_hint"`），否则保留 `pending` 与失败原因交由用户或 `superagent` 处理。

### 2.3 协助（`assist`）与独立移交（`handoff`）

成员在权限允许（`allow_delegate = true`）时调用 `request_delegate` 投递后续工作：

| 模式 | 来源分派状态 | 报告回送方式 | 闭环约束 |
|---|---|---|---|
| `assist`（默认） | 来源分派保留活跃并等待协助结果（可先结束本轮，等待期间同成员不接其他新卡）；未收齐全部协助报告前禁止上报 `done` | 每次协助结束立即送回来源会话；若当前有待答问题则先登记报告，待阻塞解除后投递 | 禁止选择会形成等待环路的执行人（`wait_graph.rs` 检查） |
| `handoff` | 独立移交：来源成员投递后即可结束自身分派；来源分派结束不级联取消移交卡 | 更新原请求记录并在来源会话留作通知，不重开已结束的分派，也不打断来源成员正在执行的新卡 | 不产生等待边，不参与等待闭环检测 |

### 2.4 交付材料与附件归档

各成员拥有独立的 Git worktree，单传相对路径无法保证对方看到未提交改动。因此：
- 成员可通过配置授权的共享目录、提交号或交付物（outbox）交接材料。
- `team_info.outbox` 指向成员专属目录 `tasks/<任务>/scratch/<成员>/<分派 ID>/`。
- 执行方调用 `report_task` 传入相对于 `outbox` 的 `artifacts` 路径，系统校验非越界、非符号链接后将其复制归档至只读目录 `tasks/<任务>/artifacts/<分派 ID>/report-<随机>/`。多次上报同名文件保留各自快照，不相互覆盖。
- 来源成员投卡时可通过 `refs` 引用任务内 `artifacts/` 或 `records/` 下的现有文件。

---

## 3. 派发前暂停与排队编辑

`tasks/control_card` 提供派发前控制，全部状态在 SQLite 中持久化，断线、关闭界面或重启不解除：

- **全板暂停与恢复（`board.paused`）**：暂停当前任务所有尚未启动的卡片及后续新增卡片；已在执行或进入 `preparing`（已取得启动资格并初始化 worktree）的卡片不受影响；不阻断审批应答、报告回送与任务内直接对话。恢复全板时保留单卡独立暂停点。中断分派恢复重排时清除上一轮的准备标记和起止时间，保留会话用于续接。重新取得启动资格后才显示为准备中。
- **单卡暂停与单次放行（`controls[]`）**：可对单张未启动卡设置独立暂停点；全板暂停时可通过 `resume(card)` 设为「仅此卡继续（`released`）」，仅允许该卡穿过本次全板暂停点。
- **编辑与改派（`edit` / `edit_paused` / `tasks/update_card_brief`）**：排队中且尚未启动的卡片可更换执行成员、修改 `brief` 与 `done_criteria`。保留原请求 ID、原始请求信封和回送地址，不重复计卡。使用乐观并发版本号 `board.revision` 防止多端覆盖冲突。

---

## 4. 限额、熔断与故障处理

### 4.1 限额规则

| 维度 | 默认值 | 控制行为 |
|---|---|---|
| 任务卡片上限 `max_cards` | `20`（可在任务设置在线调整） | 直接派发和成员投卡各计 1 次；给已有未派发请求选人不重复计卡；达上限后拒绝新卡，已有工作继续，概览提示可调整上限 |
| 分派轮次上限 `max_turns` | `50`（单次分派可进一步收紧） | 达到上限后终止该分派并标记 `failed`，卡片和时间线展示原因，无需确认已读 |
| 命令工具调用次数 `max_calls_per_task` | `20`（按工具配置） | 单任务内累计达上限后返回错误 |
| 命令单次超时 `timeout_minutes` | 不限时（可选配置） | 仅约束单次命令工具子进程；**分派与委派无墙钟超时** |
| 任务/成员并发与费用 | 无任务/成员并发数上限；费用仅统计 | 等待时长和最近活动供界面展示与人工判断，不因费用或时长自动中止任务 |

### 4.2 未上报提醒与熔断

- **未上报（`unreported`）**：活动分派在轮次结束后，若既未调用 `report_task` 进入终态，也没有待处理的工具请求、协助等待或用户提问，则标为 `unreported` 提示用户介入。
- **熔断（`breaker.rs`）**：
  - **成员熔断**：同一项目组成员在时间窗（默认 10 分钟）内崩溃达阈值（默认 3 次，启动失败立即触发）时打开熔断，暂停拉起该成员、排队其分派、触发 `ntfy` 通知并唤醒 `superagent`。
  - **工具熔断**：同一项目组同名命令工具在时间窗（默认 30 分钟）内失败达阈值（默认 3 次）时打开熔断，后续调用直接返回不可用。
  - **只停不自愈**：熔断后不做自动冷却或试探，必须由用户通过 `breakers/reset` 手动重置。

---

## 5. 手动提交、合并与任务收尾

- **保留现场，绝不自动提交**：成员在 worktree 中的所有改动均保留为未提交状态；成员禁止执行 `git commit` 或切分支。上报、失败、取消或任务结束均不触发自动提交。
- **单工作树与批量提交**：用户通过 `tasks/worktree_changes` 或 `tasks/commit_preview_all` 预览差异，获取校验令牌 `preview` 后手动提交（`tasks/commit_worktree` / `tasks/commit_all`）。预览与提交均自动过滤新增或修改的非文本普通文件（历史二进制文件随父提交保留，允许显式删除）。若工作树在预览后发生外部变更，提交会被阻断并要求重新核对。
- **按分支顺序合并**：用户调用 `tasks/merge` 指定成员分支顺序（允许合入包括最后一次分派失败分支在内的已提交改动；若该成员仍有活动分派则拒绝合并）。系统按序执行 `git merge --no-ff`，每步后运行 `repo.commands.check`；发生冲突或检查失败时立即停在当前步骤并保留现场（不回滚已合入分支），待用户解决后可继续或重试。
- **工作树清理**：仅在任务进入终态后，用户可手动调用 `tasks/cleanup_worktrees`。系统仅删除工作区完全干净的 worktree，存在未提交或未忽略文件时保留目录并报错，分支与 `artifacts/` 永久保留供追溯。
