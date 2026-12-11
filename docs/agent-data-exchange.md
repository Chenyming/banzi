# banzi Agent 间数据交换设计与演进方案

> 文档定位：说明 banzi 的中枢调度与上下游交接。v2 将产物按分派存放在 `artifacts/`，通过 `assign.inputs` 传递引用，减少重复搬运并保留来源。
> 实现锚点：`src/workspace/shared.rs`、`src/orchestrator/assign_flow.rs`、`src/orchestrator/prompts.rs`、`src/orchestrator/capabilities.rs`。
> 上层文档：[工作区与目录结构设计](workspace-layout.md)、[记忆系统设计与演进方案](memory-system.md)、[Agent 技能接入设计与演进方案](skills-integration.md)、[需求设计](design/banzi-02-需求设计.md)（`R-TASK-7`、`R-WS-1`、`R-WS-6`）。

---

## 1. 核心理念与边界

1. **坚持 Hub-and-Spoke，禁止成员自由私聊**：所有任务级协作均经由编排器 / `superagent`（或用户）中枢调度，禁止成员之间自由点对点群聊，避免互相拉扯、上下文失控与责任不清。
2. **小结论走结构化消息，大内容走只读文件引用（Pass-by-Reference）**：控制面只传简短摘要与路径指针，长文本、接口契约、测试日志一律落盘为任务产出物，下游按需读取，不在 prompt 里二次搬运大段原文。
3. **任务目录采用 `full-access` 加 Prompt 约束。** 执行成员按分派使用自己的工作目录、产物目录和草稿目录，将 `PLAN.md`、上游产物和审计记录当作只读资料。分派继续沿用已有的角色、工具和审批配置，外部路径沿用会话原有的访问范围；本期无需从项目组 `roots` 生成文件系统白名单。
4. **代码依赖从简**：默认采用“接口先行 + 尽早合并”，暂不引入复杂的分支链式派生与级联 rebase。

---

## 2. 实施第 78 项前的基线（v1）

v1 提供以下 4 条受控通道：

| 通道 | 载体与接口 | 适用数据 |
| :--- | :--- | :--- |
| **控制面结构化消息** | `assign(brief, done_criteria, result_format)` / `send_message` → `report(status, summary, artifacts)` → `get_result` | 任务简报、验收标准、结构化结果摘要 |
| **任务共享文件** | `tasks/<task>/PLAN.md`（仅驱动方可写，带 `PLAN.md.saved` 防篡改校验）、`tasks/<task>/<member>.<name>`、`tasks/<task>/scratch/` | 任务计划、非代码产出物、临时草稿 |
| **代码分支与审查** | 各成员独立 worktree（`tasks/<task>/worktrees/<instance>`）+ `assign(..., review_of)` + 按序 `tasks/merge` | 源码改动与代码审查 |
| **能力请求** | 项目组能力工具 `request_<id>` → 驱动方分派 → 执行成员上报 | v1 的构建、检出等能力请求 |

**v1 在多轮协作中的两个核心痛点**：
1. **产出物根目录平铺易冲突**：`shared::validate_artifact` 强制要求产出物必须直属 `tasks/<task>/` 根目录且文件名以 `<member>.` 开头。同一成员多轮分派容易互相覆盖，且难以交付一组相关文件（如契约文档 + Schema + 测试报告）。
2. **上下游交接缺少结构化引用**：`assign` 只有自由文本 `brief`，`superagent` 把上游成员的产出交给下游时，只能手工抄大段文本（浪费 token 易遗漏）或手拼文件路径（容易出错）。

---

## 3. v2 目标设计

### 3.1 通道收敛：保持 4 条受控通道，不开放自由 P2P

维持 Hub-and-Spoke 架构不变，成员之间不直接互发自由对话消息；跨成员数据流转严格走以下 4 条可审计路径：
- **中枢分派与上报**：`assign` / `send_message` / `report_task` / `get_result`；
- **按分派存放的产物**：上游向 `tasks/<task>/artifacts/<assignment_id>/` 交付，下游按 Prompt 约定读取；
- **代码分支与审查**：独立 worktree + `review_of` + 按序 `tasks/merge`；
- **统一结构化委派信封**：`request_delegate`（第 78 项的新接口；能力请求以 `kind` 指定目录条目，以 `args` 传递符合其 schema 的参数）。子 agent 不直接向另一子 agent 投递任务，而是由 banzi 强校验后生成结构化信封投递至任务板，由 `superagent` 或用户统一编排分派并全链路留痕。

### 3.2 产出物按分派存放（`artifacts/<assignment_id>/`）

新分派直接使用自己的交付目录。本设计没有存量文件迁移。各路径的用途如下。

```text
tasks/<task_id>/
├─ PLAN.md                          # 驱动方经计划接口维护，执行成员只读参考
├─ artifacts/                       # 正式产出物根目录（长期随任务归档保留）
│  ├─ <assignment_1>/               # assignment_1 的交付目录
│  │  ├─ api-contract.md
│  │  └─ schema.json
│  └─ <assignment_2>/
│     └─ review-findings.md
├─ scratch/                         # 成员临时草稿（任务结束自动清理）
│  └─ <member>-<instance>/
├─ worktrees/                       # 各成员独立代码分支
└─ records/                         # 审计记录、transcript.md 与工具日志
```

- 成员将私有工作目录中的正式交付物写入 `tasks/<task>/artifacts/<assignment_id>/`。例如分派 `a_101` 交付 `artifacts/a_101/reports/build.md` 时，`report_task.artifacts` 填 `["reports/build.md"]`。
- 每项必须是相对本分派交付目录的路径。拒绝绝对路径、含 `..` 的路径、缺失的条目及经符号链接解析后越界的路径。允许多个文件或整个子目录；上报目录时也须核对其内容，拒绝逃逸链接。全部条目通过才接受本次上报并记录清单。请求归属、代次与上报终态规则见[方案第 4.3 节](design/banzi-03-方案设计与实现.md)。
- **生命周期**：`scratch/` 仍在 `finish_task` 时自动清理；`artifacts/` 与 `PLAN.md`、`records/` 一并保留，随 `archive_task` 打包归档。

### 3.3 按引用传递（`assign.inputs` Pass-by-Reference）

在 `tasks/assign` 参数中新增可选的结构化 **`inputs`** 字段，用于显式声明下游分派需要消费的上游产出：

```json
{
  "task": "t_42",
  "member": "web-dev",
  "brief": "按最新协议契约实现记忆工作台前端视图",
  "after": ["a_101"],
  "inputs": [
    { "from_assignment": "a_101", "artifact": "api-contract.md" },
    { "from_assignment": "a_101", "artifact": "schema.json" }
  ]
}
```

- **系统自动校验与注入**：
  - 创建时校验 `from_assignment` 和 `after` 引用本任务中已创建的分派，并校验 `artifact` 的相对路径格式。尚未完成的来源必须列入 `after`，此时允许产物尚未生成。
  - 前置分派全部完成、准备启动下游时，逐项核对引用属于上游已上报的交付清单（含已交付目录内的文件），并重新检查真实路径和存在性。前置失败、取消或中断，或输入缺失、越界时，保留下游分派并通知驱动方，暂停启动。
  - 在下游成员的首条 prompt 中自动生成 `# 上游输入（只读参考）` 区块，附带规范化路径和上游分派的一句话 `summary`；
  - 下游成员按需自行读取完整文件，彻底避免 `superagent` 在 `brief` 中重复抄录大段内容。
- **数据与指令边界**：首条 prompt 明确标注上游 `inputs` 与 `artifacts` 仅作为参考数据，最终执行目标与验收标准仍以本次 `assign.brief`、`done_criteria` 及（如有且被引用的）`PLAN.md` 为准；`PLAN.md` 为空时不注入，非空时仅附带中性路径，是否阅读由驱动方在 `brief` 中决定。
- **有关联的分派顺序交接。** 例如，小王上报接口说明后暂停工作，小李按引用读取原文件并开发。小李上报结果后，驱动方再让小王检查。每次交接传递已上报的文件路径，下游直接读取，省去为交接复制文件或冻结版本的步骤。

### 3.4 代码级上下游依赖策略

当下游成员需要依赖上游尚未合入的代码改动（例如后端改完协议，前端接着对接）时：
- **默认采用策略 A（接口先行 + 尽早合并）**：
  1. 上游先完成并上报接口契约或类型定义，驱动方再通过 `assign.inputs` 交给下游开发。
  2. 如果下游需要检出已合入的实现，可在上游合并后创建下游任务。新任务记录此时的本地基准提交，再从该提交创建 worktree。
- **暂缓 `base_of` 链式分支派生**：不从上游未合并的 worktree 直接拉下游分支，避免上游被打回重改时引入级联 rebase 与冲突处理复杂度。

### 3.5 已有任务的外部路径（本期设计）

全局配置、Prompt 与规则正文的手动重载机制及生效点矩阵见[方案设计与实现 第 3.4 节](design/banzi-03-方案设计与实现.md#34-手动配置重载banzi-reload--daemonreload)。本节仅说明重载后已有任务如何处理外部路径。

用户负责保持已登记路径稳定。本期不处理排队期间同名路径改指，也不为执行中移除成员或撤回目录权限增加交接流程。

- **更新目录清单。** 在项目组配置中新增外部路径后，用户手动执行 `banzi reload`。已有任务的驱动方可以查询新目录，后续分派按成员配置使用它。正在执行的成员继续当前工作，reload 不会主动给它发消息或替换它的工作目录。
- **更新目录中的文件。** 成员直接读外部路径时，每次打开的都是磁盘上的文件。比如小王改了共用目录里的接口说明，小李下次读这个路径就能看到修改，无需 reload 或 rebase。已经读进对话的旧文本要重新读文件才会更新。
- **业务 worktree。** 任务创建时记录项目组受管仓库的基准提交，后续分派使用该提交创建私有 worktree。重载外部目录配置只影响后续分派可使用的外部路径。见[工作区布局](workspace-layout.md)第 3.1 节。

### 3.6 与长期记忆系统的边界

- 任务内的 `PLAN.md`、`artifacts/`、`records/` 全部属于**任务工作态**，随任务归档，**不自动写入任何长期记忆 Block**；
- 全链路的委派信封（`request_delegate`）、分派（`assign` 含 `inputs`/`after`）、投递账本迁徙与强校验 `report_task`（含关联 `request_id` 与共享区文件清单）均持久化记入 SQLite `events`，并在任务结束时物化为 `records/transcript.md` 与 `records/manifest.json`，供溯源与记忆整理使用。
- 仅在用户认为某次任务产出具有跨任务长期价值时，手动触发 `banzi memory extract <task>`（或由 `memory_curator` 基于 `transcript.md` / `manifest.json` 提炼草稿并经人工审阅）单向沉淀至长期记忆（详见 [记忆系统设计与演进方案](memory-system.md)）。

---

## 4. 演进路线图

| 阶段 | 目标 | 核心改动 |
| :--- | :--- | :--- |
| **Phase 1（按分派交付）** | 避免同一成员多次交付时默认路径重名 | 创建 `artifacts/<assignment_id>/`，在分派 Prompt 给出读写约定，更新 `shared::validate_artifact` 的上报校验、目录文档与归档清理逻辑 |
| **Phase 2（按引用传递）** | 消除 `superagent` 手工搬运大文本与路径拼错 | `tasks/assign` 新增 `inputs` 结构化参数；创建时校验来源和依赖，启动前校验清单和真实路径，并在首条 prompt 注入只读路径与上游摘要 |
| **Phase 3（Web UI 溯源展示）** | 提升多 Agent 数据流转的可观测性 | 任务「文件」Tab 按分派分组展示 `artifacts/`；分派说明卡与时间线展示 `inputs` 上游引用路径芯片（点击直达文件预览） |

### 明确取消 / 暂缓项
- 用适配器强制执行每次分派的目录写入范围，作为[分派目录写入白名单备选方案](workspace-write-allowlist.md)单独保留。
- 成员之间自由点对点（P2P）聊天通道（坚持 Hub-and-Spoke 中枢调度）；
- `assign.base_of` 链式分支派生与自动级联 rebase（默认采用接口先行 + 尽早合并）。
