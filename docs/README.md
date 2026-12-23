# banzi（班子）系统设计总览

banzi 是面向单用户的自托管多智能体协作管理系统。服务端（daemon）、CLI、Web 指挥台、ACP 编辑器桥接与内置 Pi 运行环境打包在同一个 `banzi` 二进制中。它将现成的编码智能体（Codex、Antigravity CLI、Pi、外置自定义 Agent 等）组织为可复用的**项目组**，围绕**任务看板**、**工作树隔离**、**统一授权**与**分治记忆**展开可控协作。

> **工作区设计正在调整。** 设计评审请看[工作区与任务档案](architecture/workspace-and-records.md)、[重开已完成任务并沿用工作文件](architecture/task-reopen.md)和[待确认事项](architecture/workspace-and-records.md#7-待确认的实施细节)。部署、排障与核对现有数据请看[现行工作区](architecture/workspace-current.md)。本文的协议版本与运行链路仍对应当前实现。

---

## 1. 文档导航（人与 AI 快速索引）

| 目录 / 文档 | 定位 | 适用读者 |
|---|---|---|
| **[architecture/](architecture/orchestration.md)** | **系统核心机制**：[编排与任务看板](architecture/orchestration.md)、[会话与提示词注入](architecture/sessions-and-prompts.md)、[工作区与任务档案](architecture/workspace-and-records.md)、[现行目录与恢复](architecture/workspace-current.md)、[配置与共享技能源](architecture/config-and-skills.md)、[核心需求索引](architecture/requirements.md) | 架构师、后端开发、AI 编程助手 |
| **[adapter/](adapter/README.md)** | **引擎适配层**：[适配器总览](adapter/README.md)、[外置适配器协议 v4](adapter/protocol.md)、[Codex](adapter/codex.md)、[agy](adapter/agy.md)、[Pi](adapter/pi.md)、[Claude](adapter/claude.md)、[external](adapter/external.md)、[fake](adapter/fake.md) | 引擎接入、边车开发 |
| **[memory/](memory/README.md)** | **知识与记忆系统**：[记忆总览](memory/README.md)、[Memory Block 与 Git 分支隔离](memory/blocks-and-git.md)、[提炼、审阅与来源复核](memory/curation-and-review.md)、[创建 Skill](memory/banzi-create-memory-block/SKILL.md) | 知识库维护、记忆功能开发 |
| **[api/](api/README.md)** | **协议与事件模型**：[客户端协议 v36](api/README.md)、[会话事件模型](api/event-model.md)、[fake 测试脚本 v2](api/06-fake.md) | Web/App 客户端、CLI、测试开发 |
| **[ui/](ui/README.md)** | **界面与交互**：[多端定位](ui/README.md)、[GUI 设计规范](ui/gui-spec.md)、[Web 使用与后端接入](ui/web-guide.md)、[离线交互原型](ui/prototypes/task-desk.html) | 前端开发、UI/UX、终端用户 |
| **[ops/](ops/configuration.md)** | **配置、运维与源码**：[TOML 配置手册](ops/configuration.md)、[部署与恢复](ops/deployment.md)、[运行诊断](ops/diagnostics.md)、[源码目录导览](ops/source-guide.md) | 运维、排障、代码定位 |
| **[playbook/](playbook/README.md)** | **实战手册**：[Playbook 总览](playbook/README.md)、[任务模板与项目组模板](playbook/templates.md)、[定义与挂载 Memory Block](playbook/memory-blocks.md) | 日常配组、流程沉淀、AI 辅助配置 |

---

## 2. 核心定位与设计哲学

### 2.1 系统边界与假设

- **单用户值班模式**：系统只服务于单一用户，通过「网络层（回环监听 + VPN / 反向代理 HTTPS/WSS）+ 长随机设备令牌」作为唯一门禁，门内不设多用户 RBAC 分级。
- **确定性内核，不调用模型**：banzi 自身不调用 LLM、不做语义判断或自动重试/自愈。所有业务判断（选人、拆解、验证结论、记忆整理）交给用户或受约束的 Agent；异常与熔断只做“停下、保留现场、通知用户”。
- **封装现有 Agent，而非自研模型框架**：成员由各引擎官方程序化接口驱动，通过统一的适配器边界屏蔽差异。
- **零外部编辑器耦合**：Web、CLI 与 ACP 编辑器均是平级客户端，共享统一的 daemon 能力。

### 2.2 八条贯穿全局的架构不变量

> 无论人类阅读源码还是 AI 修改代码，都必须遵守以下系统级不变量：

1. **派发入口统一（`R-TASK-12`）**：用户通过 CLI/Web 调用 `tasks/assign`，`superagent` 调用 `assign_card` 工具，二者均在 `Orchestrator` 内校验身份、成员与队列，共用 `queue_card_assignment` 落库和写业务事件。
2. **并发模型：锁内决策，锁外执行**：权威状态保存在 SQLite（WAL，单连接同步锁）；`Orchestrator::runtime` 仅保存可重建/可丢弃的运行时状态（待回答 `oneshot`、取消句柄等）。操作分三步：① 同步锁 + SQLite 事务内校验、状态机迁移、写业务事件与 `intents` 意图；② 锁外执行异步副作用（启进程、Git、发 prompt）；③ 结果经 `on_*` 回调重新进锁推进。`MutexGuard` 非 `Send` 由编译器禁止持锁 `.await`。
3. **自研统一会话事件模型（`R-ENG-1`）**：内核、适配器、SQLite 快照与客户端协议共用自研 `src/event.rs` 事件模型（`docs/api/event-model.md`），零外部 ACP schema 耦合。ACP v1 投影仅收敛在 `src/acp_bridge.rs` 边缘模块中。
4. **Prompt 单入口与唤醒合批**：所有发往 Agent 的消息均经 `Router::prompt`（入库并按会话忙碌排队）。`Orchestrator` 按会话收集系统唤醒，空闲时由 `wake::merge` 合并为单条消息投递。
5. **控制直连，不经 MCP 转发（`R-ENG-9`）**：banzi 对 Agent 的所有控制（prompt、取消、换模型/模式/思考强度、权限请求回答、提问回答）直接走适配器与引擎间的官方通道。banzi 提供的编排/记忆/命令工具默认内带（`ToolDelivery::InBand`），仅对不支持内带工具的引擎回退到 `banzi mcp` stdio 转接（`ToolDelivery::Relay`），两条路径在 `tools::ToolService::call` 汇合。
6. **待处理项分离登记与生效**：`router::attention` 只负责登记、先到者生效与推送广播；回答生效后的业务动作（放行工具、合并分支、恢复任务等）由 `Orchestrator::answer_attention` 统一执行。
7. **上游按能力降级，不认引擎名（`R-ENG-10`）**：引擎特有类型和工具名只允许存在于 `src/engine/<adapter>/` 内部。适配器通过 `engine::Capabilities` 如实声明能力；`host` 与 `orchestrator` 仅按能力字段降级，缺失的能力不伪造、不补做。
8. **定义与位置分离；`superagent` 是一个位置（`R-TEAM-8`、`R-TEAM-9`）**：全局 `[agents.<名>]` 描述 Agent 能力配置（引擎、模型、思考强度、系统提示词、MCP）；项目组中的 `[superagent]` 与 `[[members]]` 是位置，负责引用 Agent 定义并绑定项目级目录权限、命令工具、委派开关和技能清单。`superagent` 与 `memory_curator` 的工具限制与 `deny_actions` 由系统按位置强制执行，不写入 Agent 定义。

### 2.3 工作区的设计方向

项目组只用一个受管 Git 仓库保存 banzi 数据。任务只支持 `independent`，每个任务有自己的 orphan 分支和工作树。**同一任务共用工作树，普通成员各自从私有目录启动。** 系统按位置、工具校验与目录约定划分逻辑边界。用户决定何时提交，结束任务保留未提交现场。

| 范围 | 当前实现 | 目标设计 |
|---|---|---|
| 项目资料与源码 | `repo/` 的业务分支派生成员工作树 | `main/` 是 Git 主工作树。公共资料和正式成果放在 `main/public/`。普通成员与直接对话自动获得只读 `main/public/`，带队人用专用工具查阅。源码一律经 `roots` 接入 |
| 规则与记忆 | `meta/` 独立资料分支 | 保留 `meta/`，按规则和记忆工具边界访问 |
| 任务与分派 | `tasks/t_1/worktrees/<成员>/`，成员分支逐个合并 | 带队人的 `cwd` 为任务根 `tasks/t_1/`，普通成员的 `cwd` 为其下的 `homes/<成员>/`。系统主动加载任务入口，给普通成员附加可写 `shared/`。交付路径[相对任务根](architecture/workspace-and-records.md#13-会话与命令工具的起始目录)，用户选择正式成果发布到 `main/public/` |
| 任务档案 | 分派附件及 `records/`，引擎原始帧按会话存放 | `AGENTS.md` 为任务入口，`.banzi/` 保存任务快照、业务事件、按成员追加的统一会话事件和命令日志。写入前脱敏，均纳入版本管理。终态后整理与发布可产生新差异 |
| 直接对话和记忆整理 | 分别使用 `direct-worktrees/` 下的独立检出和任务 `records/curation/` | 直接对话使用 `direct-workspaces/` 下可保留的普通目录。记忆整理使用 `runtime/` 下按会话分配的临时空目录 |
| 引擎环境 | 项目组级 `homes/` | 迁至项目组级 `runtime/`，与任务私有工作文件分开 |

---

## 3. 总体架构与核心链路

### 3.1 进程与数据流架构

```mermaid
flowchart LR
    subgraph clients["客户端一侧"]
        cli["CLI (banzi ...)"]
        bridge["ACP 桥接 (banzi acp)"]
        web["内置 Web SPA (/ws)"]
        app["外部客户端 (banzi 协议 v36)"]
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
        store[("store (SQLite v23 WAL)")]
    end

    subgraph runtimes["外部进程与存储"]
        agent["Agent 子进程 / Pi 边车 (banzi pi)"]
        relay["banzi mcp (仅 Relay 引擎)"]
        git["受管仓库 repo + meta / 记忆源 / 技能源"]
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
   用户（`tasks/assign`）或带队人（`assign_card`）在 `queue_card_assignment` 创建分派（同任务同成员串行）。成员执行时可用 `request_delegate` 投递协助（`assist`）或独立移交（`handoff`）；执行方调用 `report_task` 上报并归档附件到 `artifacts/<分派 ID>/`，系统将报告经 `wake` 机制送回原来源会话。

---

## 4. 代码分层架构

仓库是独立 Rust 单 crate（辅以 `web/` 前端与 `adapters/banzi-pi/` 边车）。Rust 源码严格遵守**单向依赖分层**，每层只能依赖排在它前面的层（同层内从左到右），由 `python3 script/check-layers.py` 强制校验：

```text
 1  error  ids  paths  wire           基础错误、强类型 ID、路径解析、有界协议读取
 2  config  event                     配置模型与快照；自研会话事件与引擎控制类型
 3  store                             SQLite (WAL) 存储、追加式迁移 (v1–v23)、事件与设备表
 4  engine                            适配器边界 trait 与各引擎实现 (codex/agy/external/fake/pi_runtime)
 5  records  workspace  skills  memory  notify   运行记录、Git 工作区、共享技能源、分治记忆、ntfy 通知
 6  host                              实例进程托管、独立 home/cache、端口分配、resume 签名
 7  router                            会话流、历史快照合并、attention 待处理项、投递账本与推送
 8  orchestrator                      核心编排：状态机、看板、委派、授权、限额、唤醒、恢复、熔断
 9  tools                             按角色/位置生成的 banzi 工具目录与 InBand/Relay 统一分发
10  api                               banzi 客户端协议 v36 定义、方法分发、文件读取与 socket 客户端
11  gateway  daemon                   Unix socket / WebSocket 网关、内置 Web 服务、daemon 装配与维护循环
12  acp_bridge  cli                   客户端侧：ACP v1 投影桥接、CLI 命令、fake-agent、adapter-check、独立配置服务
```

---

## 5. 核心概念词典

| 概念 | 定义与作用域 |
|---|---|
| **引擎 (`[engines.<名>]`)** | 对接底层 Agent 运行时的适配器配置（`codex-app-server`、`agy-headless`、`pi`、`external`、`fake`、`claude-headless`）。 |
| **Agent 定义 (`[agents.<名>]`)** | 全局可复用的能力模板：绑定引擎、默认模型、权限模式、思考深度、`options`、系统提示词文件与外部 MCP。不含项目特定路径与技能。 |
| **项目组 (`teams/<组>.toml`)** | 协作单元：绑定唯一受管 Git 仓库 `[repo]`、外部可读/写目录 `[roots]`、1 个 `[superagent]` 位置、多个 `[[members]]` 位置、命令工具 `[[tools]]` 与任务模板 `[[templates]]`。 |
| **受管仓库** | 由 `[repo]` 标识。当前分支布局与目标数据仓库的差异见第 2.3 节。外部目录的 Git 历史由其所属仓库管理。 |
| **任务 (`t_<n>`)** | 一次完整需求及其看板、分派与委派、成员会话、工作文件、交付材料和执行记录。 |
| **分派 (`a_<n>`)** | 任务内向某位成员发出的一次具体工作指派（包括续接）。同一工作轮次内同一成员复用会话且串行执行卡片。按重开草案，下一轮沿用文件并新建会话。 |
| **委派 (`c_<n>`)** | 成员通过 `request_delegate` 提交的后续卡片，支持 `assist`（等报告返回后继续）和 `handoff`（独立移交，来源可先完成）。 |
| **驱动方式 (`driver`)** | `me`（默认手动，`superagent` 仅响应直接对话）、`collab`（自动唤醒 `superagent` 并同步用户操作摘要）、`superagent`（由带队人自动接管派发）。 |
| **Skill (`source/name`)** | 由具名 Git 技能源 `[skill_sources.<源>]` 管理的可复用工作方法，在项目组位置显式配置 `skill_sources`、`skills` 和 `allow_skill_propose`，手动同步至成员私有目录原生加载。 |
| **Memory Block** | 独立命名、挂载和护盘的知识块（内置 `team:<组>`、`tasks:<组>`、`global`，以及只读目录或同仓按分支隔离的独立 Git 记忆源）。 |

---

## 6. 核心协议与版本基线

- **客户端协议**：`banzi` JSON-RPC 2.0 协议版本 **36**（`src/api/mod.rs::PROTOCOL_VERSION`），本机 Unix socket 采用 NDJSON，远程 WebSocket（`/ws`）采用文本帧，单帧上限 16 MiB UTF-8。握手严格校验版本，不做跨版本兼容。
- **外置适配器协议**：版本 **4**（`src/engine/external.rs::ADAPTER_PROTOCOL_VERSION`），stdio JSON-RPC 2.0，供自研 Agent 与 `banzi pi` 等边车实现。
- **数据库 Schema**：SQLite WAL，迁移至 **v23**（`src/store/mod.rs::MIGRATIONS`）。
- **常用命令速览**：
  ```sh
  banzi config check                 # 离线校验全局配置、项目组与模板
  banzi config                       # 启动独立本机配置编辑器
  banzi serve                        # 启动 daemon（含内置 Web 服务）
  banzi devices add web              # 生成 Web/App 设备连接链接
  banzi teams check                  # 核对配置与运行中引擎自检状态
  banzi reload                       # 热重载已保存的配置文件与规则
  banzi status --watch               # 实时巡检任务与待处理项
  banzi adapter-check -- <cmd>       # 校验外置适配器协议一致性
  ```
