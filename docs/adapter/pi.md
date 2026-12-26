# banzi Pi 适配器设计

> 内置入口：`banzi pi`（引擎配置 `adapter = "pi"`）
> 运行基线：`@earendil-works/pi-coding-agent` `0.76.0`，遵循[外置适配器协议 v4](protocol.md) 与[会话事件模型](../api/event-model.md)。

Pi 适配器作为随 `banzi` 二进制一同分发的内置 Node.js + TypeScript 边车（源码位于 `adapters/banzi-pi/`），封装 Pi 官方 SDK 并通过 stdio JSON-RPC 2.0 对接 banzi 宿主（`src/engine/external.rs`）。

---

## 1. 总体架构与数据流

```mermaid
flowchart LR
    subgraph banzi["banzi daemon (Rust)"]
        orch["Orchestrator<br/>授权策略 / 编排状态机 / 唤醒"]
        tools["tools::ToolService<br/>编排 / report / 命令 / 记忆工具"]
        router["Router<br/>会话流 / 快照 / 待处理项"]
        host["Host<br/>实例托管 / home / env"]
        ext["engine::external<br/>协议 v4 通用外置适配器"]
    end

    subgraph sidecar["banzi pi (内置 Node.js 与 SDK，每实例一个进程)"]
        rpc["JSON-RPC 2.0 传输层<br/>stdin/stdout NDJSON (≤16MiB)<br/>双向并发请求表 + stdout 隔离"]
        ctrl["会话控制器<br/>initialize / start / prompt / cancel<br/>set_model / set_thinking / set_tools / shutdown"]
        trans["事件翻译器 (纯函数)<br/>Pi AgentSessionEvent → banzi EventPayload"]
        norm["动作归一器 (纯函数)<br/>Pi ToolCall → banzi ToolAction<br/>deny_actions → 禁用工具集"]
        piext["Pi 内联扩展 (ExtensionFactory)<br/>1. pi.registerTool (banzi InBand 工具)<br/>2. pi.on('tool_call') (权限拦截转发)"]
        pisdk["@earendil-works/pi-coding-agent SDK<br/>AgentSession / DefaultResourceLoader<br/>SessionManager / ModelRegistry / AuthStorage"]
    end

    orch & tools & router <--> host <--> ext
    ext <-- "stdin / stdout<br/>banzi 适配器协议 v4" --> rpc
    rpc <--> ctrl
    ctrl --> pisdk
    pisdk -- "AgentSessionEvent" --> trans --> rpc
    pisdk <--> piext
    piext --> norm --> rpc
    piext -- "session/tool_call" --> rpc
    rpc -- "stderr 日志" --> host
```

**设计特点：**
1. **原生 `InBand` 工具与热更新**：通过 Pi SDK `pi.registerTool(...)` 与 `session.setActiveToolsByName(...)` 直接注入 banzi 工具，调用走 `session/tool_call`，无需 `banzi mcp` 进程，且 `session/set_tools` 可在不重启会话的情况下生效。
2. **执行前权限钩子**：通过 `pi.on("tool_call")` 异步拦截，将 Pi 内置工具归一为 banzi `ToolAction` 后经 `session/permission` 交由 `Orchestrator::authorize` 裁决（支持 `allow`、`updated_input` 改参、`deny` 拦截）。配置 `args = ["--no-permissions"]` 时可显式关闭逐次审批转发（同时禁用只读模式下的 `bash`）。

---

## 2. 能力声明与配置约定

### 2.1 `initialize` 能力声明（`Capabilities`）

| 字段 | 默认值 | Pi SDK 对应机制 | 说明与边界 |
|---|---|---|---|
| `permission_requests` | `true`（`--no-permissions` 时为 `false`） | `pi.on("tool_call")` 异步拦截 | 普通执行成员 `full-access` 直接执行，显式审批与角色限制经统一授权流裁决 |
| `questions` | `false` | Pi 无原生提问工具 | 缺失能力不伪造，受阻使用 `report_task(status="blocked")` |
| `cancel` | `true` | `session.abort()` | 立即应答 `session/cancel` 并中止当前流/工具/挂起等待 |
| `set_model` | `true` | `session.setModel(model)` | 查 `ModelRegistry` 解析 `provider/modelId` 或唯一 `modelId` |
| `set_mode` | `true` | 会话级 `permission_mode` | `session/start` 的 `permission_modes` 与参数校验共用 `full-access` / `default` / `strict` / `read-only` 列表 |
| `set_thinking` | `true` | `session.setThinkingLevel(level)` | 支持 `off` / `minimal` / `low` / `medium` / `high` / `xhigh` |
| `resume` | `true` | `SessionManager.open` | 首条助手消息落盘后可跨实例续接 |
| `fork` | `true` | `SessionManager.forkFrom` | 复制完整历史为新会话文件 |
| `external_mcp` | `false` | Pi 原生不支持外部 MCP | 项目角色选择外部 MCP 时报告能力冲突 |
| `native_skills` | `true` | `DefaultResourceLoader` | 通过 `additionalSkillPaths` 精准挂载 `skill_dirs` |
| `banzi_tools` | `"in_band"` | `pi.registerTool` | 内带工具直连，不启动转接进程 |
| `live_tool_update` | `true` | `setActiveToolsByName` | 工具表变更即时生效 |
| `reports_cost` | `true` | `AssistantMessage.usage.cost.total` | 仅配置非零单价时上报 `cost_usd`，否则省略 |
| `list_models` | `true` | `ModelRegistry.getAll()` + 动态端点 | 支持枚举已配置凭据与 OpenAI 兼容服务模型 |

### 2.2 配置示例与 `options` 白名单

以下示例采用[项目角色结构](../architecture/config-and-skills.md#roles)。引擎登记与角色分别写在全局和项目文件中。

```toml
# config.toml
[engines.pi]
adapter = "pi"
version = "0.76.0"                 # 可选，校验内置 SDK 版本
# args = ["--no-permissions"]      # 可选，关闭逐次工具审批转发
```

```toml
# teams/demo.toml
[[members]]
id = "pi-coder"
engine = "pi"
model = "anthropic/claude-sonnet-4-5"
thinking = "high"                  # off | minimal | low | medium | high | xhigh
mode = "full-access"               # full-access | default | strict | read-only
description = "使用 Pi 执行代码实现与检查"
options = { auth_home = "~/.pi/agent", auto_compaction = true }
```

未知的 `options` 键在 `session/start` 时直接返回 `-32602`。支持的键如下：

| 键名 | 类型 | 默认值 | 含义 |
|---|---|---|---|
| `auth_home` | `string` | `PI_CODING_AGENT_DIR` 或 `~/.pi/agent` | 查找 `auth.json` 与 `models.json` 的目录（`~` 自动展开） |
| `auto_compaction` | `boolean` | `true` | 上下文接近上限时是否自动压缩 |
| `auto_retry` | `boolean` | `false` | 是否启用对 429/5xx 的瞬态重试 |
| `no_context_files` | `boolean` | `false` | 为 `true` 时禁用 `cwd` 树内 `AGENTS.md` 自动发现 |
| `builtin_tools` | `string[]` | `["read","bash","edit","write","grep","find","ls"]` | 覆盖基础候选内置工具集（仍受 `allow_tools` / `deny_tools` / `deny_actions` 约束） |
| `openai_compatible_base_url` | `string` | — | OpenAI 兼容服务根地址（如 `http://127.0.0.1:8001/v1`），自动请求 `<base>/models` 注册动态模型 |
| `openai_compatible_api_key_env` | `string` | — | 从 daemon 环境变量读取 API Key 的变量名，不把明文密钥写入配置 |
| `openai_compatible_provider` | `string` | `"omlx"` | 动态发现模型的 provider 名称 |

### 2.3 自动获取模型与 OpenAI 兼容服务配置

Pi 边车通过两种来源自动发现可用模型（`models/list` 与 `session/start` 共用同一解析链路），均不将明文凭据返回给客户端：

1. **本地凭据与自定义模型（`auth_home`）**：
   - 解析顺序：`options.auth_home` → 环境变量 `PI_CODING_AGENT_DIR` → `~/.pi/agent`。
   - 读取 `<auth_home>/auth.json` 与 `<auth_home>/models.json`，仅返回已配置凭据（`hasConfiguredAuth`）的模型，并从 `reasoning`、`thinkingLevelMap`、`contextWindow`、`maxTokens` 提取三态 `thinking_levels` 与上下文容量。
2. **OpenAI 兼容服务动态发现（如 oMLX / vLLM / LiteLLM）**：
   - 不要求在 `config.toml` 或 `models.json` 中写死模型清单。只需在项目角色的 `options` 中配置服务地址：

```toml
# config.toml
[engines.pi-local]
adapter = "pi"
```

```toml
# teams/demo.toml
[[members]]
id = "pi-local"
engine = "pi-local"
description = "使用本地 OpenAI 兼容推理服务"
# 省略 model 时默认使用服务返回的第一个模型；多服务可额外指定 openai_compatible_provider
options = { openai_compatible_base_url = "http://127.0.0.1:8001/v1" }

# 需要认证时，仅在配置中写环境变量名，由 daemon 环境注入真实密钥：
# options = {
#   openai_compatible_base_url = "https://llm.example.com/v1",
#   openai_compatible_api_key_env = "LOCAL_LLM_API_KEY",
#   openai_compatible_provider = "local-vllm"
# }
```

- **端点与超时**：边车请求 `<base>/models`（地址未以 `/v1` 结尾时自动补齐为 `<base>/v1/models`），携带 `Bearer <env>` 请求头，请求硬超时 **5 秒**；失败直接返回错误原因给调用方，不回退执行工作区命令。
- **元数据与三态 `thinking_levels`**：
  - 响应 `data` 中的模型项支持解析 `context_window` / `context_length`、`max_output_tokens` / `max_tokens`、`thinking_levels` 与 `reasoning`。
  - 仅返回模型 ID 时，Pi SDK 内部使用 `32768` 上下文窗口和 `4096` 输出上限作兼容兜底，同时在目录中**省略未声明的 `thinking_levels`（`null`）**；明确返回 `reasoning: false` 或 `thinking_levels: []` 时保留空数组 `[]`（明确不支持推理）。
- **[角色查询设计](../api/README.md#role-api)**
  - `config/models` 必须传入已保存的 `engine_name`。指定角色时，`team` 和 `member` 必须成对提供，且角色已保存的引擎要与 `engine_name` 一致，才能采用该角色的 `options`（含 `auth_home`）。缺一项或引擎不匹配时拒绝请求。新建角色或在草稿中切换引擎时只传引擎名，按引擎默认选项查询。不同角色使用同一引擎时，各自的服务地址和凭据路径不能混用。缓存须区分这些选项，不执行草稿中的命令或路径。
  - `sessions/models` 按当前实例启动时的 `options` 与受信 `auth_home` 查询目录。`session/start` 省略 `model` 时自动采用服务返回的第一个可用模型。重载角色后新会话以新的启动配置为准。
  - 模型标识或思考强度与请求值不同时，Pi 在 `session/start` 应答的 `settings` 中直接返回实际值。daemon 在会话可见前完成登记。启动时不额外发送 `settings_changed`，运行中的自主变化仍通过该通知更新。

---

## 3. 传输、生命周期与核心机制

### 3.1 stdout 纯净性与双向并发调度

- **stdout 隔离**：进程入口保存底层 `rawStdoutWrite`，将 `process.stdout.write` 与 `console.*` 重定向至 `stderr`，保证 stdout 仅输出合法的单行 JSON-RPC 2.0 帧。
- **16 MiB 帧上限**：入站按字节计数行读取，超限或非法 UTF-8 立即退出；出站对 `output_delta` / `diff.patch` / `result_summary` 做截断保护并提示查看完整日志路径。
- **非阻塞取消**：收到 `session/cancel` 时**立即应答 `{}`** 再异步调用 `session.abort()`，避免与宿主等待取消挂起 `session/permission`/`session/tool_call` 时产生死锁。

### 3.2 内带工具与权限拦截映射

- 创建 `AgentSession` 时传入 `noTools: "builtin"` 并绑定内联扩展，通过 `session.setActiveToolsByName([...activeBuiltinTools, ...currentBanziToolNames])` 精确控制可见工具，规避 `_allowedToolNames` 锁定导致无法热更新工具表的问题。
- 在 `tool_call` 钩子中对已移除工具的幻觉调用返回拒绝；`ToolAction` 与 `deny_actions` 映射规则如下：

| Pi 工具 | 受限 `deny_actions` | 归一 `ToolAction` | `EventPayload.kind` | `default` 模式是否请求审批 |
|---|---|---|---|---|
| `read` | `read` | `read { paths }` | `read` | 否（`strict` 下发送） |
| `grep` / `find` / `ls` | `read` | `search` | `search` | 否（`strict` 下发送） |
| `edit` / `write` | `edit` | `edit { paths }` | `edit` | 是 |
| `bash` | `execute` | `execute { command }` | `command` | 是 |
| banzi 内带工具 | —（由工具表控制） | `banzi_tool` | `banzi_tool` | 否 |

- **路径防绕过**：`normalize.ts` 复用与 Pi 内置工具一致的前导 `@` 剥离、`~` 展开和 `path.resolve(cwd, p)`，确保 `AGENTS.md` / `CLAUDE.md` 规则文件保护与只读附加目录校验不被路径别名绕过。
- **`deny_actions` 硬上限**：会话级不可变上限，即使通过 `session/set_mode` 切换模式也不得重新启用被禁用的内置工具。

### 3.3 事件翻译、模型切换与会话恢复

**Token 与费用。** 一次 `session/prompt` 可产生多条 `turn_end`。适配器累加各条助手回复的输入、输出、缓存读取、缓存写入和已知费用。`usage_updated.turn` 与最终应答的费用使用同一份统计。`total` 取 `getSessionStats()`，窗口占用仅取最新快照。SDK 的全零占位不会生成用量事件。动态目录没有声明窗口时，内部兜底的容量不对外上报。

Pi SDK 按模型的 `cost` 计算费用，`input`、`output`、`cacheRead`、`cacheWrite` 单位为每百万 Token 的美元单价。自动发现模型时，只有 provider、模型 ID 和服务端点都匹配才沿用已有单价。模型无已知价格且没有上报正金额时省略费用。`test:daemon` 用本机流式响应核对两次请求、缓存命中和小额费用从 SDK 到会话历史的一致性。

SDK 将普通输入、缓存读取与缓存写入分列。daemon 按[统一参考价](../api/event-model.md#33-计划设置与用量)把缓存写入并入普通输入，单算缓存读取。联调样例的 300 输入、30 输出和 15 缓存读取折算为 $0.0004515，SDK 上报的 $0.0003675 单独保存。即使模型没有配置单价，也能按 Token 折算。

- **纯函数翻译（`translate.ts`）**：将 `message_update`、`tool_execution_*`（基于累积快照计算 `bash` 输出增量差分、提取 `edit` 的补丁 diff）、`turn_end` 等事件映射为自研会话事件；被 `session/permission` 拒绝的工具状态映射为 `declined`，取消映射为 `cancelled`。
- **模型切换一致性**：`session/set_model` 必须同步校验当前思考强度，失效时回退新模型的 `default_thinking` 或 `null`，并在应答中返回最终 `{ model, thinking }`，确保 daemon 与客户端界面一致。
- **实例目录隔离与跨实例续接**：`spec.home` 映射为每实例独占 `agentDir`（存放 `sessions/*.jsonl`）；`auth.json` 与 `models.json` 按实例目录 → `auth_home` → 环境变量解析并借助 Pi 文件锁安全共享。`resume` 支持在同成员兄弟实例目录间查找源会话并通过 `SessionManager.forkFrom` 安全落盘到当前实例目录，找不到时返回 `-32003`。
- **`max_turns` 重置**：每次 `session/prompt` 开始时重置边车内部的第二道轮次计数器；无论取消发生在首包前后，均优先返回 `stop_reason = "cancelled"`。

**记忆管理员。** [项目组记忆管理员](protocol.md#memory-target)每次从空上下文启动。banzi 不向该位置提供 `resume`，不从兄弟实例查找或分叉旧会话。运维时须核对管理员专用实例内的 `sessions/*.jsonl` 与原生诊断流的留存，避免在关闭后长期保留脱敏档案之外的对话副本。普通会话沿用上面的恢复能力。提示词里的 `@memory:` 由 banzi 在投递前解析，与 Pi 文件工具参数的前导 `@` 处理相互独立。

---

## 4. 构建、运行时解压与自检

构建完整的 `banzi` 会将 Node.js 运行时（22.23.5）、Pi SDK 0.76.0、编译后的适配器代码以及 `ripgrep` / `fd` 打包嵌入可执行文件（Linux 发布版另附 musl 加载器与 C++/GCC 运行库）：

```sh
npm --prefix web ci
npm --prefix adapters/banzi-pi ci
cargo build --locked --release
```

首次启动探测或二进制摘要变更时，`banzi serve`（或直接运行 `banzi pi`）会将运行包原子解压至 `<数据目录>/runtime/pi/<SHA-256>/`（单次安装上限 15 分钟）。多实例共用同一解压目录，升级后清理旧摘要目录即可。若缓存损坏，停止相关进程并移除对应摘要目录后重启即可重新解压。

`test:daemon` 使用本机模拟模型端点和真实的内置 Pi。测试先经用户预览及确认归档一条组内记忆，再核对文字引用注入和 `memory_read` 返回的全文属于同一版本。用户要求的 `memory_propose` 只进入本组收件箱。测试同时检查启动时的实际设置、立即切换模型后的思考强度和用户覆盖记录、权限、任务重开与档案核对。

开发与集成测试命令如下。

```sh
npm --prefix adapters/banzi-pi test               # 单元测试与 mock-agent 协议矩阵
cargo build --locked
npm --prefix adapters/banzi-pi run test:daemon     # 真实 daemon + 本地模拟模型端点端到端测试
```
