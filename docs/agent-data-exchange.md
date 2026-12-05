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

## 2. 当前实现基线（v1 现状与痛点）

当前代码已提供 4 条受控通道：

| 通道 | 载体与接口 | 适用数据 |
| :--- | :--- | :--- |
| **控制面结构化消息** | `assign(brief, done_criteria, result_format)` / `send_message` → `report(status, summary, artifacts)` → `get_result` | 任务简报、验收标准、结构化结果摘要 |
| **任务共享文件** | `tasks/<task>/PLAN.md`（仅驱动方可写，带 `PLAN.md.saved` 防篡改校验）、`tasks/<task>/<member>.<name>`、`tasks/<task>/scratch/` | 任务计划、非代码产出物、临时草稿 |
| **代码分支与审查** | 各成员独立 worktree（`tasks/<task>/worktrees/<instance>`）+ `assign(..., review_of)` + 按序 `tasks/merge` | 源码改动与代码审查 |
| **受控能力委派** | `request_capability(capability, arguments)` → 专员执行并回传 `report` + `artifacts` | 构建、测试等跨成员专职能力调用 |

**v1 在多轮协作中的两个核心痛点**：
1. **产出物根目录平铺易冲突**：`shared::validate_artifact` 强制要求产出物必须直属 `tasks/<task>/` 根目录且文件名以 `<member>.` 开头。同一成员多轮分派容易互相覆盖，且难以交付一组相关文件（如契约文档 + Schema + 测试报告）。
2. **上下游交接缺少结构化引用**：`assign` 只有自由文本 `brief`，`superagent` 把上游成员的产出交给下游时，只能手工抄大段文本（浪费 token 易遗漏）或手拼文件路径（容易出错）。

---

## 3. v2 目标设计

### 3.1 通道收敛：保持 4 条受控通道，不开放自由 P2P

维持 Hub-and-Spoke 架构不变，成员之间不直接互发自由对话消息；跨成员数据流转严格走以下 4 条可审计路径：
- **中枢分派与上报**：`assign` / `send_message` / `report` / `get_result`；
- **按分派存放的产物**：上游向 `tasks/<task>/artifacts/<assignment_id>/` 交付，下游按 Prompt 约定读取；
- **代码分支与审查**：独立 worktree + `review_of` + 按序 `tasks/merge`；
- **结构化能力请求**：`request_capability`（唯一允许的跨成员请求通道，仍由编排器管控并留痕）。

### 3.2 产出物按分派存放（`artifacts/<assignment_id>/`）

产物从任务根目录移入各分派的子目录。各路径的用途如下。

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

- **上报校验。** v2 在 `report` 入口按当前分派解析并校验每个产物的真实路径，仅接受位于自身 `artifacts/<assignment_id>/` 内的交付物。成员通过编辑器或 shell 直接改写其他文件仍可能成功；上报校验只决定哪些文件可以登记为本次交付。
- **支持成组交付**：单次分派可交付多个文件或完整报告目录，`report.artifacts` 仅需记录相对该分派目录的路径。
- **生命周期**：`scratch/` 仍在 `finish_task` 时自动清理；`artifacts/` 与 `PLAN.md`、`records/` 一并保留，随 `archive_task` 打包归档。

### 3.3 按引用传递（`assign.inputs` Pass-by-Reference）

在 `tasks/assign` 参数中新增可选的结构化 **`inputs`** 字段，用于显式声明下游分派需要消费的上游产出：

```json
{
  "task": "t_42",
  "member": "web-dev",
  "brief": "按最新协议契约实现记忆工作台前端视图",
  "inputs": [
    { "from_assignment": "a_101", "artifact": "api-contract.md" },
    { "from_assignment": "a_101", "artifact": "schema.json" }
  ]
}
```

- **系统自动校验与注入**：
  - 分派创建前，编排器校验每个 `from_assignment` 属于当前任务且目标 `artifact` 文件存在；
  - 在下游成员的首条 prompt 中自动生成 `# 上游输入（只读参考）` 区块，附带规范化路径和上游分派的一句话 `summary`；
  - 下游成员按需自行读取完整文件，彻底避免 `superagent` 在 `brief` 中重复抄录大段内容。
- **数据与指令边界**：首条 prompt 明确标注上游 `inputs` 与 `artifacts` 仅作为参考数据，最终执行目标与验收标准仍以本次 `assign.brief`、`done_criteria` 及 `PLAN.md` 为准。
- **有关联的分派顺序交接。** 例如，小王上报接口说明后暂停工作，小李按引用读取原文件并开发。小李上报结果后，驱动方再让小王检查。每次交接传递已上报的文件路径，下游直接读取，省去为交接复制文件或冻结版本的步骤。

### 3.4 代码级上下游依赖策略

当下游成员需要依赖上游尚未合入的代码改动（例如后端改完协议，前端接着对接）时：
- **默认采用策略 A（接口先行 + 尽早合并）**：
  1. 上游先完成并上报接口契约或类型定义，驱动方再通过 `assign.inputs` 交给下游开发。
  2. 如果下游需要检出已合入的实现，可在上游合并后创建下游任务。新任务记录此时的本地基准提交，再从该提交创建 worktree。
- **暂缓 `base_of` 链式分支派生**：不从上游未合并的 worktree 直接拉下游分支，避免上游被打回重改时引入级联 rebase 与冲突处理复杂度。

### 3.5 配置重载与已有任务（本期设计）

daemon 启动时加载配置。运行期间，用户可以先编辑并保存多份文件，全部准备好后手动执行一次 `banzi reload`（本机 RPC `daemon/reload`），重新读取全局配置、项目组、模板和引用的 Prompt 规则正文。保存到磁盘后、手动 reload 前，运行时继续使用上次加载的配置。

全局加载失败时继续使用上一份快照。单个项目组校验失败时，该组标记为不可用，其余有效项目组采用新配置。重载事件包含配置代数、结果和出错项目组。[加载器](../src/config/mod.rs) · [重载事件](../src/orchestrator/mod.rs)

**实现差异。** 当前 daemon 仍会启动配置目录监视器，创建会话和读取项目规则时也会直接读 Markdown 文件。落实本设计时，应移除后台配置重载入口，并让这些运行时读取使用启动或手动 reload 时加载的正文。[配置监视入口](../src/daemon.rs) · [角色 Prompt 读取](../src/host/spec.rs) · [项目规则读取](../src/orchestrator/task_flow.rs)

#### 手动 reload 成功后各项配置何时生效

| 生效点 | 配置及对已有工作的影响 |
| --- | --- |
| 下一次通知、设备链接或配置查询 | `notify.ntfy_url` 在成功重载后更新；新设备链接使用最新的 `gateway.public_url`。项目组列表、别名、成员及路径查询读取当前配置。 |
| 下一次分派、工具或授权请求 | 成员与工作目录绑定、`roots` 的访问与直接写入条件、命令工具、能力目录及其参数和调用额度、成员授权覆盖和全局 `policies` 在对应操作中读取。登记命令使用本次调用的定义，`setup_hook` 在需要初始化工作树时使用。执行中的命令继续使用启动时的参数。 |
| 工具表送达引擎 | daemon 在每次 banzi 工具调用前校验当前可用工具。引擎侧工具列表在启动或分派续接时刷新；支持 `live_tool_update` 的适配器可在刷新时更新列表，其余适配器在可安全重启时加载。reload 本身完成配置替换后，不会向所有活跃会话广播新工具表。[调用校验](../src/tools/mod.rs) · [续接处理](../src/orchestrator/assign_flow.rs) |
| 下一次调度、熔断判断或周期维护 | `limits`、成员实例与任务并发上限、`breakers`、空闲回收、`records.raw_retention_days` 和 `workspace.cache_disk_limit_gb` 按各自检查时机生效。调低任务限额或分派墙钟上限可能让正在运行的任务挂起或分派超时。传给引擎的 `max_turns` 则在会话启动时设置。[周期维护](../src/orchestrator/recovery.rs) |
| 创建任务或会话 | 任务创建时记录模板生成的目标、驱动方、计划审批开关和代分派模板快照；后续分派仍按当前模板的成员范围校验。新会话按当前位置解析 Agent 或默认 superagent 定义，加载引擎命令及参数、模型、模式、思考深度、引擎选项、MCP、原生工具范围、实例环境、技能配置和原生记忆隔离配置。凭据来源路径在准备实例 home 时读取，已有凭据链接的处理取决于适配器。[任务创建](../src/orchestrator/task_flow.rs) · [实例启动](../src/host/mod.rs) |
| Prompt 与规则正文 | 新会话从生效配置中拼装 `prompt_file`、`rules_file` 和适用的 `extra_rules`。已有会话保留启动时的系统提示词，运行中成员可用 `team_info` 读取最近一次成功加载的项目规则。 |
| daemon 启动与恢复 | `gateway.listen` 和 `gateway.socket` 在 daemon 启动时绑定，变更监听地址须重启 daemon。`recovery.auto_resume` 在下次启动恢复时读取。[监听绑定](../src/daemon.rs) · [启动恢复](../src/orchestrator/recovery.rs) |

**专题方案的生效点。** v2 技能清单在手动 reload 后生效，私有技能副本由用户手动同步，随后启动的实例加载已同步版本。v2 记忆工具按最近一次手动加载的挂载清单校验每次调用，已卸载的 Block 从下一次调用起停止提供内容，已经进入会话的文本仍保留在上下文中。[技能同步设计](skills-integration.md) · [记忆挂载设计](memory-system.md)

#### 已有任务的外部路径（本期设计）

用户负责保持已登记路径稳定。本期不处理排队期间同名路径改指，也不为执行中移除成员或撤回目录权限增加交接流程。

- **更新目录清单。** 在项目组配置中新增外部路径后，用户手动执行 `banzi reload`。已有任务的驱动方可以查询新目录，后续分派按成员配置使用它。正在执行的成员继续当前工作，reload 不会主动给它发消息或替换它的工作目录。
- **更新目录中的文件。** 成员直接读外部路径时，每次打开的都是磁盘上的文件。比如小王改了共用目录里的接口说明，小李下次读这个路径就能看到修改，无需 reload 或 rebase。已经读进对话的旧文本要重新读文件才会更新。
- **使用独立 Git worktree。** 只有为新增外部仓库创建任务 worktree 时，才需要为它选取起点，按首次创建时该仓库检出的本地提交建分支。已有 worktree 继续使用自己的分支，reload 不执行 Git 同步。当前实现仅在创建任务时记录 Git 基准，给已有任务的新增仓库创建 worktree 仍需补上这一步。[记录基准](../src/orchestrator/task_flow.rs) · [分派工作目录](../src/orchestrator/assign_flow.rs)

### 3.6 与长期记忆系统的边界

- 任务内的 `PLAN.md`、`artifacts/`、`records/` 全部属于**任务工作态**，随任务归档，**不自动写入任何长期记忆 Block**；
- 仅在用户认为某次任务产出具有跨任务长期价值时，手动触发 `banzi memory extract <task>`（或人工将某份 `artifact` 整理归档）单向沉淀至长期记忆（详见 [记忆系统设计与演进方案](memory-system.md)）。

---

## 4. 演进路线图

| 阶段 | 目标 | 核心改动 |
| :--- | :--- | :--- |
| **Phase 1（按分派交付）** | 避免同一成员多次交付时默认路径重名 | 创建 `artifacts/<assignment_id>/`，在分派 Prompt 给出读写约定，更新 `shared::validate_artifact` 的上报校验、目录文档与归档清理逻辑 |
| **Phase 2（按引用传递）** | 消除 `superagent` 手工搬运大文本与路径拼错 | `tasks/assign` 新增 `inputs` 结构化参数；分派前校验引用存在性并在首条 prompt 自动注入只读路径与上游摘要 |
| **Phase 3（Web UI 溯源展示）** | 提升多 Agent 数据流转的可观测性 | 任务「文件」Tab 按分派分组展示 `artifacts/`；分派说明卡与时间线展示 `inputs` 上游引用路径芯片（点击直达文件预览） |

### 明确取消 / 暂缓项
- 用适配器强制执行每次分派的目录写入范围，作为[分派目录写入白名单备选方案](workspace-write-allowlist.md)单独保留。
- 成员之间自由点对点（P2P）聊天通道（坚持 Hub-and-Spoke 中枢调度）；
- `assign.base_of` 链式分支派生与自动级联 rebase（默认采用接口先行 + 尽早合并）。
