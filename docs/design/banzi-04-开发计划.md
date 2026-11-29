# banzi:开发计划

> 版本:v0.5.0(2026-11-29)。上层文档:[方向讨论](banzi-01-方向讨论.md)、[需求设计](banzi-02-需求设计.md)、[方案设计与实现](banzi-03-方案设计与实现.md)、[会话事件模型](banzi-05-会话事件模型.md)
> 工作量按一人估算,包含测试;能力实测的结果可能带来偏差

## 1. 两条线

banzi 和 App 分开开发,只通过**接口文档**约定:完全自研的 banzi 协议(方案第 11.2 节)与自研[会话事件模型](banzi-05-会话事件模型.md),彻底脱离 ACP schema。

| 线 | 负责 | 操作方式 |
|---|---|---|
| banzi | daemon、CLI、ACP 桥接(编辑器单向投影)、MCP 转接程序、引擎适配器、接口文档、fake 环境 | 开发期间用 CLI 和 ACP 编辑器 |
| App | 按接口文档单独设计、单独排期,在 fake 环境中开发和测试 | 在 App 项目的 `docs/requirements.md`、`issues/` 中管理 |

**接口文档的约定:**
- 文件放在 banzi 仓库 `docs/api/`,按阶段追加章节;每次变更提升协议版本号,fake 环境与接口文档同版本发布。
- 不做旧版本兼容。App 连接版本不匹配的 banzi 时直接报错并显示双方版本。
- 由于不兼容旧的 ACP + `_zed.dev/acpMux/` 接口,现有 App 在完成里程碑 A1 之前连不上 banzi;在此之前 Zed fork 中的 acp-mux 保持可用。

## 2. banzi 的阶段

每个阶段列出内容、交付物和验收标准;验收标准引用需求编号。

### 阶段 1:独立运行(3–4 周)

**目标:** banzi 作为独立 daemon 跑起来,能替代现有 acp-mux 的全部功能,并完成引擎能力实测。

| 内容 | 对应需求 |
|---|---|
| 迁出为独立仓库(`GPL-3.0-or-later`);替换 Zed 的 `paths` crate;新的配置目录和完全自研的 banzi 协议与会话事件模型;模块按方案第 1 节划分 | N-MAINT-1 |
| 全局配置、引擎、agent 定义、项目组配置解析与校验,`teams check`,热加载 | R-TEAM-1…5 |
| 引擎适配器 trait 与 banzi 自研统一事件模型;**Codex 适配器(官方 app-server;权限请求、取消、换模型走控制消息,不经 MCP)**;适配器能力声明;fake 适配器;系统自己按 agent 定义启动 agent 进程(每个实例一个);成员运行目录与凭据链接 | R-ENG-1、3、4、5、9、10;方案第 2、6.1 节 |
| stdio 桥接 `banzi acp`(在桥接层将自研事件单向投影为 ACP v1);忽略客户端 cwd | 3.2 |
| SQLite 持久化:会话快照按条目存储、历史分页(旧 M2);进程日志轮转 | R-REC-1、R-REC-5 |
| 设备令牌:`devices add/list/revoke`、二维码链接、失败限流 | N-SEC-1 |
| banzi 协议:握手、会话流与会话方法、订阅与游标、待处理项(权限请求部分)、设备;acp-mux 扩展方法迁移为协议方法;`banzi acp` 的 ACP 投影 | N-API-1、R-API-1…4、6、8、9 |
| 可选进程托管模板(部署方式不限定,无需 systemd/launchd 专项验收);崩溃重启和外部通知脚本;stdio 桥接重连 | R-REC0-1、R-REC0-7 |
| **官方接口实测**(方案第 13 节,Codex 先行,固定 `gpt-5.6-luna`;首要项是 app-server 的权限请求、取消、换模型、内带工具;结果和缺口见方案第 13 节) | 第 13 节、R-ENG-8 |
| **接口文档第一版:** 握手、自研会话事件结构、会话方法、订阅、设备、待处理项(权限请求) | N-API-1 |
| **fake 环境:** banzi + fake 适配器,可配置回复序列、权限请求、崩溃 | N-TEST-1、R-ENG-4 |

**验收:** 现有 App 通过 A1 后能完成和今天一样的操作;ACP 编辑器通过桥接能新建会话、发消息、审批;daemon 重启后历史可翻页;实测清单每项有结论。

### 阶段 2a:最小编排闭环(3 周)

**目标:** 一个项目组、worktree 模式成员,从发起任务到合并走通。**先由我驱动(CLI + 编辑器桥接)跑通编排接口,再把 superagent(方案 A)接到同一套接口上**,尽早验证方案 A 是否可行。

| 内容 | 对应需求 |
|---|---|
| 任务、分派状态机;驱动方(默认我;`hand-over` 让 superagent 接入、`take-over` 拿回);任务工作区目录;`max_concurrent_tasks`、`max_workers`、`max_instances`、`max_agents_total` | R-TASK-1、R-TASK-9、R-TASK-11、R-TASK-14、R-LIM-1 |
| **编排接口(内部操作 + banzi 协议 `tasks/*` + CLI `tasks assign/msg/…`)**;桥接参数 `--task --member` 等价分派;我驱动的任务全流程 | R-TASK-12、R-TASK-15 |
| superagent(方案 A):提示词、工具关闭;编排 MCP 作为同一接口的第二种暴露:`get_team`、`list_members`、`assign`(含 `continue_of`)、`status`、`get_result`、`read_transcript`、`send_message`、`cancel`、`diff`、`shared_write`、`propose_merge`、`finish_task`、`fail_task`、`ask_me`;协作模式下我的操作告知 superagent | R-TASK-3…7、R-TASK-10、R-TASK-13、R-AUTH-3 |
| 成员工具包括 `report`、`team_info` 和命令工具 | R-TASK-7、R-TOOL-1…5 |
| 项目组配置声明成员能力、请求工具和权限。banzi 受理后通知驱动方，由我通过 CLI 或 superagent 通过同一编排接口指定执行人。支持构建使用成员配置的目录或 worktree，覆盖取消、超时和单名额调度 | R-TOOL-7…9，方案第 4.3 节 |
| 直接执行目录的独占租约。独立的 `request_checkout` 及其结果交接，构建前核对目录与版本 | R-WS-8、R-TOOL-11，方案第 5.4 节 |
| banzi 工具的内带投递(Codex 的 dynamicTools、fake 引擎直接发工具调用) | R-ENG-9;方案 4.2 |
| worktree 创建、自动提交、`diff`、合并(含顺序和 check)、`PLAN.md` 保护、共享文件约定 | R-WS-1…7 |
| 唤醒(合并投递、次数上限);分派轮次和墙钟上限;任务级限额 | R-TASK-4、R-LIM-2…4、R-LIM-6 |
| 授权:按模式的默认策略、成员覆盖、推送给我;问题路由;插话;来源标注 | R-AUTH-1…5、R-AUTH-7 |
| 计划审批 | R-TASK-2 |
| 事件表和手动分派轨迹，协作时通知 superagent，接手时提供摘要并可查详情 | R-REC-3、R-TASK-13、R-TASK-14 |
| 技能原生加载(按成员链接本地技能库) | R-SKILL-1、R-SKILL-2 |
| CLI:`tasks create/list/cancel/approve-plan`、全部编排子命令、`attention list/answer`、`status`、`sessions list` | 3.1 |
| **方案 A 验证:** 先由我驱动完成 3 个真实任务(单成员实现、双成员并行、审查后修改),再让 superagent 驱动同类任务,对比遵守流程的程度、我的介入次数、提示词长度、唤醒与我的消息是否互相干扰 | 方向第 7 节风险 |

**验收:** 需求设计 1.3 的典型场景在我驱动和 superagent 驱动两种方式下都走通;同一个任务里 CLI 和 superagent 各做一次分派,事件记录除来源外相同(R-TASK-12);一个典型实现分派全程不需要我批准(R-AUTH-2);superagent 在轮次上限处被停下(R-LIM-3);方案 A 验证有书面结论(继续 / 开始定制版 / 暂只保留我驱动)。

**能力请求验收**覆盖我驱动和 superagent 驱动。默认由驱动方指定执行成员，即使配置中只有一名合格成员，请求也显示为等待分派。在 `max_workers = 1` 时，请求方结束本轮后，选中的成员能用配置好的源码目录或 worktree 构建并回送结果。另验收由独立成员检出后再构建、交接期间版本变化时拒绝构建、调用方直接编译被拒绝，以及取消和超时结果回送。

我手动分派一次构建后再交接任务。superagent 能辨认这是我的分派，查到原请求、所选成员、分派说明和已有结果。协作模式下复测通知和详情查询。

仅编辑项目组配置新增一项能力和请求工具，验证获准成员可以提出请求，驱动方可以在已声明该能力的成员中选择。选择同一请求的两个并发分派操作只能创建一条关联分派。

### 阶段 2b:外围机制(3–4 周)

**目标**是补齐可观测、可恢复、可远程操作的部分。

| 内容 | 对应需求 |
|---|---|
| 原始消息流 NDJSON、压缩、保留期;`transcript.md`;`tasks trace/export`、`sessions log --raw` 按需统计 | R-REC-2、R-REC-4、R-REC-6 |
| 异常恢复:残留进程清理、副作用核对、标记中断、`recover`、`restart --drain`、`auto_resume`、磁盘写满处理 | R-REC0-2…6 |
| 熔断:成员进程、命令工具;手动重置 | R-BRK-1…3 |
| 直接写入模式的检查点和 `require_clean` | R-WS-8 |
| 会话级接管与交还 | R-AUTH-6 |
| 从任务的分派轨迹生成模板草案，后续任务按所选模板注入参考流程 | R-TASK-8、R-TASK-16、R-TASK-17 |
| 任务级历史代分派开关，CLI 和 App 即时控制。我驱动与 superagent 驱动共用匹配、权限校验和分派记录 | R-TOOL-12，方案第 4.3 节 |
| 任务树显示命令工具请求和能力请求，支持查状态、取消和中断恢复 | R-TOOL-6、R-TOOL-10 |
| 外部资源隔离变量;生命周期清理命令 | R-WS-9、R-WS-10 |
| 费用统计与费用上限 | R-LIM-5 |
| ntfy 通知带点击链接(旧 M3 服务端部分) | R-NTF-1 |
| 排队发送(旧 M4) | — |
| 技能 center 模式:注入技能中心本地 MCP、skit 预加载、缓存只读挂载、加载记录(技能中心可用时) | R-SKILL-3、R-SKILL-4 |
| `board/*`、`tasks/*` 全集、`attention/*` 全集、`sessions/take_over`、`breakers/*` 等方法;`banzi status --watch` | 3.1、3.3 |
| **接口文档补充:** 任务、编排、总览、待处理项全集、控制权、熔断 | N-API-1、R-API-5、7 |

**验收**要求 daemon 崩溃后无残留进程、中断任务可恢复（R-REC0-3、4），两个任务同时跑测试不抢端口（R-WS-9），以及 App 按接口文档在 fake 环境渲染总览和任务页。

在任务运行中开启代分派，分别验收待分派和新请求。我驱动、superagent 驱动以及切换驱动方后使用同一开关。关闭后未绑定请求回到驱动方。另验收匹配冲突、成员权限变化、与手动分派同时发生时只创建一条分派，以及时间线可查代派依据。

### 阶段 3:记忆(1–2 周)

| 内容 | 对应需求 |
|---|---|
| 全局和项目组记忆仓库;`memory_search/read/propose` MCP;密钥扫描 | R-MEM-1、R-MEM-5 |
| 任务结束后记忆管理员整理;`proposals/`;`memory list/accept/reject` | R-MEM-2、R-MEM-3 |
| 推送注入、superagent 挑选 | R-MEM-4 |
| `memory/proposals`、`memory/decide` 方法;接口文档补充记忆部分 | N-API-1 |

**验收:** 一次任务结束后出现提议,接受后下一个任务的首条 prompt 中包含该记忆;含 token 样式的提议被拒绝。

### 阶段 4：核心验收后的适配器与后续功能

先完成[核心验收](../HANDOFF.md#9-没做需要我决定的事)，并同步将内核、现有适配器（Codex / fake）、`acp_bridge` 与 `docs/adapter-protocol.md` 切换到自研[会话事件模型](banzi-05-会话事件模型.md)。下一批优先接入 Antigravity CLI（`agy`，R-ENG-15）。首测命令为 `agy --input-format stream-json --output-format stream-json`，覆盖多轮输入、流式输出、恢复和运行目录隔离。取消、权限和工具投递按实测能力确定，再选内置或外置适配器，直接按自研事件模型实现（不涉及 ACP）。

Claude Code（R-ENG-2）排在 agy 之后。pi、opencode、自研 agent（R-ENG-11…13）仍在后续计划，顺序待定。外置适配器可复用同步更新后的协议、参考程序 `banzi fake-agent` 和 `banzi adapter-check`。

按需:方向讨论第 8 节的可加回功能;定期整理(dreaming);定时任务(旧 M6);未读、置顶、斜杠命令(旧 M4 其余部分);定制版 superagent(按阶段 2a 的验证结论)。

## 3. App 的里程碑

App 的需求、设计和验收在 App 项目中完成。这里只给里程碑和对 banzi 的依赖。

| 里程碑 | 内容 | 依赖 banzi |
|---|---|---|
| A1 连上 banzi | 去 Zed 品牌;设备令牌导入;传输层与事件解析层改为完全自研的 banzi 协议及[会话事件模型](banzi-05-会话事件模型.md)(握手、订阅与续传、会话方法;经薄映射层复用现有会话页渲染组件);现有会话页在 banzi 上可用 | 阶段 1 的接口文档和 fake 环境 |
| A2 总览与任务 | 总览、任务页成员状态面板、"需要我处理"、问题回答、合并确认、会话级和任务级接管和交还、会话页的角色和来源标注、新建任务(含驱动方和模板)、**任务页上的编排操作(分派、发消息、取消、合并、结束)**、历史代分派开关;ntfy 通知跳转 | 阶段 2b 的接口文档 |
| A3 记忆与配置 | 记忆提议的查看和审阅、项目组配置只读查看 | 阶段 3 的接口文档 |
| A4 平板 | 平板布局 | 无 |

A2 可以在 2a 结束后按 2a 已有的方法先做部分界面(任务列表、分派树),但状态面板的完整数据要等 2b。

## 4. 旧文档各项的去向

旧需求文档 [`zedmux-acpmux-next-requirements.md`](../../../docs/zedmux-acpmux-next-requirements.md) 的里程碑:

- M0(读文件保护)→ 取消,理由见方案第 12 节;
- M1(配对、设备凭据、权限范围)→ 简化为设备令牌,banzi 阶段 1;App 侧 A1;
- M2(持久化)→ banzi 阶段 1;
- M3(通知)→ 服务端部分 banzi 阶段 2b,App 跳转 A2;
- M4 → 排队发送 banzi 阶段 2b;其余阶段 4;
- M5(检查点)→ worktree 模式改用分支 diff;检查点用于直接写入模式的审阅,阶段 2b;
- M6 → 定时任务阶段 4;worktree 会话已由工作区设计覆盖。

**Zed fork 中的 acp-mux:** banzi 阶段 1 完成之前保持可用,只修缺陷;banzi 能够替代之后冻结,其中的会话不迁移。

## 5. 估算与风险

| 阶段 | 估算 |
|---|---|
| 1 独立运行 | 3–4 周 |
| 2a 最小编排闭环 | 3 周 |
| 2b 外围机制 | 3–4 周 |
| 3 记忆 | 1–2 周 |
| 合计 | 10–13 周 |

- 现有 acp-mux 约 8.5k 行 Rust;按模块清单估计 banzi 会到 25k 行以上,估算仍偏乐观,阶段 2a 结束时重新估一次。
- 核心验收仍需确认 superagent 方案 A 在复杂任务中的稳定性。新增适配器的排期取决于 agy 官方进程对权限、取消、工具和恢复的实测结果。
- 阶段内的顺序:每个阶段先做"接口文档 + fake 环境"的部分,让 App 线能并行。

## 6. 工作约定

- banzi 使用独立 Git 仓库，许可证为 `GPL-3.0-or-later`。接口文档位于 `docs/api/`，设计文档位于 `docs/design/`，工作区的 [原文档索引](../../../docs/agent-manager-direction.md) 指向仓库内的文档。
- 每个阶段结束:更新方案文档(实现与设计的差异)、接口文档版本、本计划的估算;方向文档只在决策变化时改。
- 实测结论写进方案第 13 节的表格,不另开文档。
- 需求变更先改需求设计并标注优先级,再改方案;跳过需求直接改方案的,下次整理时回填。
