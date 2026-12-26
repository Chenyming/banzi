# banzi（班子）系统设计总览

banzi 是面向单用户的自托管多智能体协作管理系统。服务端（daemon）、CLI、Web 指挥台、ACP 编辑器桥接与内置 Pi 运行环境打包在同一个 `banzi` 二进制中。它将现成的编码智能体（Codex、Antigravity CLI、Pi、外置自定义 Agent 等）组织为可复用的**项目组**，围绕**任务看板**、**工作树隔离**、**统一授权**与**分治记忆**展开可控协作。

> 本仓库使用[客户端协议 v44](api/README.md)、适配器协议 v4 和 SQLite v29。[记忆工作台](ui/web-guide.md#memory-workbench) · [配置手册](ops/configuration.md) · [Memory 设计](memory/design.md) · [验收索引](architecture/requirements.md#memory-requirements)

> **项目工作区、角色与只读技能库。** 从[项目页](ui/gui-spec.md#project-team)进入任务与成员、工作区或角色管理。在项目内为角色选择引擎。技能和配置变化共用「重载角色」入口。[正式设计](architecture/config-and-skills.md) · [界面与操作](ui/web-guide.md#role-management) · [验收场景](architecture/roles-and-skills-review.md#acceptance) · [目标接口](api/README.md#role-api)。协议版本和源码导览仍指当前实现。

## 1. 文档导航

| 我要查什么 | 主要依据 | 相关参考 |
|---|---|---|
| 系统约束、编排与会话 | [核心需求索引](architecture/requirements.md) | [任务看板](architecture/orchestration.md) · [会话与提示词](architecture/sessions-and-prompts.md) · [重开任务](architecture/task-reopen.md) |
| 项目目录、文件权限和档案 | [工作区与任务档案](architecture/workspace-and-records.md) | [项目工作区验收](ops/workspace-acceptance.md#project-worktrees) · [部署前检查](ops/configuration.md#部署前检查) |
| 项目工具、分派钩子与角色环境 | [执行与权限](architecture/tools-and-hooks.md) · [下载交付示例](ops/configuration.md#download-hook) |
| 项目角色、技能与重载 | [角色与只读技能库](architecture/config-and-skills.md) | [角色配置](ops/configuration.md#role-settings) · [提示词预览](architecture/sessions-and-prompts.md#prompt-preview) · [任务和项目组模板](playbook/templates.md) |
| 查阅、整理与发布知识 | [Memory 正式设计](memory/design.md) | [模块导航](memory/README.md) · [Block 与 Git 来源](memory/blocks-and-git.md) · [定义和挂载示例](playbook/memory-blocks.md) |
| 客户端与引擎协议 | [客户端协议](api/README.md) · [会话事件模型](api/event-model.md) | [适配器索引](adapter/README.md) · [适配器协议](adapter/protocol.md) · [fake 测试脚本](api/06-fake.md) |
| 客户端界面与交互 | [GUI 规范](ui/gui-spec.md) | [多端定位与原型](ui/README.md) · [Web 使用与接入](ui/web-guide.md) |
| 日常运行与排障 | [实战手册](playbook/README.md) | [部署与备份](ops/deployment.md) · [运行诊断](ops/diagnostics.md) · [源码导览](ops/source-guide.md) |

---

## 2. 核心定位与设计哲学

### 2.1 系统边界与假设

- **单用户值班模式**：系统只服务于单一用户，通过「网络层（回环监听 + VPN / 反向代理 HTTPS/WSS）+ 长随机设备令牌」作为唯一门禁，门内不设多用户 RBAC 分级。
- **确定性内核，不调用模型**：banzi 自身不调用 LLM、不做语义判断或自动重试/自愈。所有业务判断（选人、拆解、验证结论、记忆整理）交给用户或受约束的 Agent；异常与熔断只做“停下、保留现场、通知用户”。
- **封装现有 Agent，而非自研模型框架**：成员由各引擎官方程序化接口驱动，通过统一的适配器边界屏蔽差异。
- **零外部编辑器耦合**：Web、CLI 与 ACP 编辑器均是平级客户端，共享统一的 daemon 能力。

### 2.2 八条贯穿全局的架构不变量

> 无论人类阅读源码还是 AI 修改代码，都必须遵守以下系统级不变量：

1. **派发入口统一（`R-TASK-12`）**。用户的 `tasks/assign` 与带队人的 `assign_card` 共用 `queue_card_assignment`。委派中的 `hint_dispatch` 在委派事务内处理。身份、成员、队列与业务事件均由 [`Orchestrator`](architecture/orchestration.md) 管理。
2. **并发模型采用锁内决策、锁外执行**：权威状态保存在 SQLite（WAL，单连接同步锁）；`Orchestrator::runtime` 仅保存可重建/可丢弃的运行时状态（待回答 `oneshot`、取消句柄等）。操作分三步：① 同步锁 + SQLite 事务内校验、状态机迁移、写业务事件与 `intents` 意图；② 锁外执行异步副作用（启进程、Git、发 prompt）；③ 结果经 `on_*` 回调重新进锁推进。`MutexGuard` 非 `Send` 由编译器禁止持锁 `.await`。
3. **自研统一会话事件模型（`R-ENG-1`）**：内核、适配器、SQLite 快照与客户端协议共用自研 `src/event.rs` 事件模型（`docs/api/event-model.md`），零外部 ACP schema 耦合。ACP v1 投影仅收敛在 `src/acp_bridge.rs` 边缘模块中。
4. **Prompt 单入口与唤醒合批**：所有发往 Agent 的消息均经 `Router::prompt`（入库并按会话忙碌排队）。`Orchestrator` 按会话收集系统唤醒，空闲时由 `wake::merge` 合并为单条消息投递。
5. **控制直连，不经 MCP 转发（`R-ENG-9`）**：banzi 对 Agent 的所有控制（prompt、取消、换模型/模式/思考强度、权限请求回答、提问回答）直接走适配器与引擎间的官方通道。banzi 提供的编排/记忆/命令工具默认内带（`ToolDelivery::InBand`），仅对不支持内带工具的引擎回退到 `banzi mcp` stdio 转接（`ToolDelivery::Relay`），两条路径在 `tools::ToolService::call` 汇合。
6. **待处理项分离登记与生效**：`router::attention` 只负责登记、先到者生效与推送广播；回答生效后的业务动作（放行工具、恢复任务等）由 `Orchestrator::answer_attention` 统一执行。
7. **上游按能力降级，不认引擎名（`R-ENG-10`）**：引擎特有类型和工具名只允许存在于 `src/engine/<adapter>/` 内部。适配器通过 `engine::Capabilities` 如实声明能力；`host` 与 `orchestrator` 仅按能力字段降级，缺失的能力不伪造、不补做。
8. **角色属于项目（`R-TEAM-8` 至 `R-TEAM-10`）**。全局登记引擎、MCP、技能源等共享资源。每组的 `[superagent]`、`[[members]]` 和可选 `[memory_curator]` 直接配置引擎、模型、参数、提示词及适用资源。一个普通角色对应一个成员。角色按项目独立维护，系统按位置强制工具表、`deny_actions` 和授权。

### 2.3 工作区与版本管理

[每个项目组](architecture/workspace-and-records.md#1-一个项目组的目录)用一个受管 Git 仓库保存项目资料与任务分支。每个任务独占一个分支和工作树，普通成员从各自的 `homes/<成员>/` 启动，交接使用任务根相对路径 `shared/`。用户分别决定提交哪些文件、将哪些成果发布到 `main/public/`。项目程序单独在 `main/tools/` 管理。外部源码通过 `roots` 接入。结束或重开任务保留工作现场。

[项目工作区](ui/web-guide.md#project-workspace)默认展示[受管工作树](architecture/workspace-and-records.md#project-worktrees)，便于核对主分支、资料分支和各任务分支的状态，尤其是已结束仍有变更的任务。「文件浏览」沿用已有的公共资料、任务、直接对话和外部源码入口。项目规则在项目设置中编辑，资料提交从资料工作树发起。

### 2.4 Memory 正式设计

[正式知识](memory/design.md#storage)按 Block 挂载。项目记忆保留在 `meta/memory/`，本组[待审草稿、已采纳原稿与审阅记录](memory/design.md#draft-lifecycle)及管理员对话放在与 `meta/` 同级的 `memory/`。普通 Agent 只按用户明确要求交稿。用户可直接审阅，或请本组管理员在[记忆工作台](ui/gui-spec.md#7-记忆与任务记录)辅助整理。需要新证据时，一批问题由[一个普通任务](memory/design.md#dreaming)承接。

---

## 3. 总体架构与核心链路

### 3.1 进程与数据流架构

```mermaid
flowchart LR
    subgraph clients["客户端一侧"]
        cli["CLI (banzi ...)"]
        bridge["ACP 桥接 (banzi acp)"]
        web["内置 Web SPA (/ws)"]
        app["外部客户端 (banzi 协议 v44)"]
    end

    subgraph daemon["banzi serve (Rust 单体 daemon)"]
        gw["gateway (Unix socket / 回环 WS)"]
        api["api::dispatch (协议路由与鉴权)"]
        tools["tools::ToolService (按角色工具表)"]
        orch["orchestrator (状态机/唤醒/限额/授权/熔断)"]
        router["router (会话流/快照/attention/投递账本)"]
        host["host (实例进程/home/cache/端口段)"]
        engine["engine (codex / agy / external / fake)"]
        ws["workspace / memory / skills / records"]
        store[("store (SQLite WAL)")]
    end

    subgraph runtimes["外部进程与存储"]
        agent["Agent 子进程 / Pi 边车 (banzi pi)"]
        relay["banzi mcp (仅 Relay 引擎)"]
        git["受管仓库 main + meta + 任务分支 / 记忆源 / 技能源"]
    end

    cli & bridge --> gw
    web & app --> gw
    gw --> api --> orch
    api -- "mcp/message" --> tools --> orch
    orch --> router --> host --> engine
    engine <-- "官方控制通道: prompt/取消/审批/提问/InBand工具" --> agent
    agent -. "stdio MCP (Relay 退路)" .-> relay --> gw
    orch --> ws --> git
    orch & router --> store
    engine -. "EngineEvent" .-> host -. "EventWiring" .-> router & orch & tools
    router -. "Push" .-> gw
```

### 3.2 三条核心运行链路（当前实现）

1. **用户发送消息**：
   `gateway` 接收 JSON-RPC `sessions/prompt` → `api::dispatch` → `Orchestrator::user_prompt` → `Router::prompt`（写消息并处理忙时排队与投递账本）→ `Host::prompt` → `EngineSession::prompt`。
   **回流**：适配器产出 `EngineEvent` → `Host` 事件泵 → `daemon::EventWiring` → `Router::publish`（分配单调 `seq`、更新快照）→ 推送 `sessions/event` 给已订阅连接。
2. **权限请求与人工裁决**：
   引擎发出工具授权请求 → 适配器归一成 `EngineEvent::Permission`（含 `ToolAction` 与 `oneshot` 应答通道）→ `Orchestrator::on_engine_event` → `policy::classify` / `decide`。命中自动放行则直接回复；禁止规则文件编辑则直接拒绝；否则创建 `AttentionItem` 并推送各客户端，等待首个 `attention/answer` 回写适配器。
3. **任务分派与成员委派回送**：
   用户通过 `tasks/assign`、带队人通过 `assign_card` 创建分派。同一任务同一成员串行处理。成员可用 `request_delegate` 发起协助或独立移交。`report_task` 与委派均使用任务根相对路径 `shared/文件名`。协助结果经 `wake` 回送给来源会话。

---

## 4. 代码分层架构

仓库是独立 Rust 单 crate（辅以 `web/` 前端与 `adapters/banzi-pi/` 边车）。Rust 源码严格遵守**单向依赖分层**，每层只能依赖排在它前面的层（同层内从左到右），由 `python3 script/check-layers.py` 强制校验：

```text
 1  error  ids  paths  wire           基础错误、强类型 ID、路径解析、有界协议读取
 2  config  event                     配置模型与快照；自研会话事件与引擎控制类型
 3  store                             SQLite (WAL) 存储、追加式迁移、事件与设备表
 4  engine                            适配器边界 trait 与各引擎实现 (codex/agy/external/fake/pi_runtime)
 5  records  workspace  skills  memory  notify   运行记录、Git 工作区、只读技能库、分治记忆、ntfy 通知
 6  host                              实例进程托管、独立 home/cache、端口分配、resume 签名
 7  router                            会话流、历史快照合并、attention 待处理项、投递账本与推送
 8  orchestrator                      核心编排：状态机、看板、委派、授权、限额、唤醒、恢复、熔断
 9  tools                             按角色/位置生成的 banzi 工具目录与 InBand/Relay 统一分发
10  api                               banzi 客户端协议 v44 定义、方法分发、文件读取与 socket 客户端
11  gateway  daemon                   Unix socket / WebSocket 网关、内置 Web 服务、daemon 装配与维护循环
12  acp_bridge  cli                   客户端侧：ACP v1 投影桥接、CLI 命令、fake-agent、adapter-check、独立配置服务
```

---

## 5. 核心概念词典

| 概念 | 定义与作用域 |
|---|---|
| **引擎 (`[engines.<名>]`)** | 对接底层 Agent 运行时的适配器配置（`codex-app-server`、`agy-headless`、`pi`、`external`、`fake`、`claude-headless`）。 |
| **角色（Role）** | 项目内一个成员或特殊位置的完整配置。普通角色以 `member` 标识，换引擎不改变身份。同一角色在不同任务中可有独立的[运行实例](architecture/config-and-skills.md#role-reload) |
| **项目组 (`teams/<组>.toml`)** | 每个项目组绑定一个受管 Git 仓库 `[repo]`，在组内配置外部目录 `[roots]`、带队人 `[superagent]`、成员 `[[members]]`、命令工具 `[[tools]]`、分派钩子 `[[hooks]]` 与任务模板 `[[templates]]`。 |
| **受管仓库** | 由 `[repo]` 标识。资料与任务分支的分工见第 2.3 节。外部目录的 Git 历史由其所属仓库管理。 |
| **任务 (`t_<n>`)** | 一次完整需求及其看板、分派与委派、成员会话、工作文件、交付材料和执行记录。 |
| **分派 (`a_<n>`)** | 任务内向某位成员发出的一次具体工作指派（包括续接）。同一成员串行执行卡片。同一工作轮次内默认复用会话，也可[为每次分派新建会话](architecture/sessions-and-prompts.md#session-policy)。重开后，下一轮沿用文件并新建会话。 |
| **委派 (`c_<n>`)** | 成员通过 `request_delegate` 提交的后续卡片，支持 `assist`（等报告返回后继续）和 `handoff`（独立移交，来源可先完成）。 |
| **驱动方式 (`driver`)** | `me`（默认手动，`superagent` 仅响应直接对话）、`collab`（自动唤醒 `superagent` 并同步用户操作摘要）、`superagent`（由带队人自动接管派发）。 |
| **Skill (`source/name`)** | 用户自行维护 Git 来源，Banzi [只读导入和查看](architecture/config-and-skills.md#skills)。角色按 `skills` 启用、按 `preload` 预加载。更新只提示受影响实例，由用户[主动重载](ui/web-guide.md#role-reload)开启新会话 |
| **Memory Block** | 独立命名和挂载的知识块。[四类 Block](memory/design.md#22-四类-block)包括项目记忆、任务摘要、全局记忆和自定义 Block。目录与 Git 为自定义 Block 的两种来源。 |

---

## 6. 核心协议与版本基线

- **客户端协议**：`banzi` JSON-RPC 2.0 协议版本 **44**（`src/api/mod.rs::PROTOCOL_VERSION`），本机 Unix socket 采用 NDJSON，远程 WebSocket（`/ws`）采用文本帧，单帧上限 16 MiB UTF-8。握手严格校验版本，不做跨版本兼容。
- **外置适配器协议**：版本 **4**（`src/engine/external.rs::ADAPTER_PROTOCOL_VERSION`），stdio JSON-RPC 2.0，供自研 Agent 与 `banzi pi` 等边车实现。
- **数据库 Schema**：SQLite WAL，迁移至 **v29**（`src/store/mod.rs::MIGRATIONS`）。
- **常用命令速览**：
  ```sh
  banzi config check                 # 离线校验全局配置、项目组与模板
  banzi config                       # 启动独立本机配置编辑器
  banzi serve                        # 启动 daemon（含内置 Web 服务）
  banzi devices add web              # 生成 Web/App 设备连接链接
  banzi teams check                  # 核对配置与运行中引擎自检状态
  banzi reload                       # 重读已保存配置与规则，不替换运行实例
  banzi teams worktrees demo         # 列出本项目的受管工作树
  banzi skills catalog               # 查看已导入的技能
  banzi roles instances demo reader  # 核对本组运行实例与待重载差异
  banzi status --watch               # 实时巡检任务与待处理项
  banzi adapter-check -- <cmd>       # 校验外置适配器协议一致性
  ```
