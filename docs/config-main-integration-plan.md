# 配置界面集成主界面与热加载技术方案

## 1. 调研结论

当前仓库已经具备配置编辑和运行时重载的基础能力，但两者仍是两条用户路径。

| 能力 | 当前实现 | 集成缺口 |
| --- | --- | --- |
| 配置表单 | `web/src/config/`，包含全局配置、项目组、模板、引擎模型查询 | 只由独立 `config.html` 使用，主 SPA 没有路由入口 |
| 独立编辑器 | `banzi config` 启动回环地址临时 HTTP 服务，使用 `/api` 和短期 Bearer token | 主界面的 WebSocket 连接不能复用这套接口 |
| 保存配置 | `src/cli/config_editor/files.rs`，支持路径白名单、目录锁、乐观并发检查和原子替换 | 逻辑位于 CLI 编辑器模块，无法被 daemon API 直接复用 |
| 配置重载 | `daemon/reload` 和 `banzi reload` 已调用 `Orchestrator::reload_config()` | 主界面只能在总览或项目组设置处单独点击重载，配置表单保存后没有联动 |
| 快照与代数 | `ConfigHandle` 使用 `Arc<RwLock<Arc<Config>>>` 和代数通知 | 没有面向配置编辑页的文件目录、读取、保存 RPC |

建议把配置编辑器集成到主 SPA，并把“热加载”定义为保存后在当前 daemon 进程内加载新快照，不重启 daemon。默认采用用户明确触发的重载，避免多个配置文件分步保存时把半成品自动加载进运行时。

## 2. 推荐架构

```text
主 SPA 路由 #/config
  ├─ 主界面 Sidebar 的“配置”入口
  ├─ 项目组页的“编辑项目组配置”快捷入口
  └─ ConfigWorkspace（复用现有表单和草稿状态）
       └─ ConfigTransport
           ├─ RpcConfigTransport → WebSocket banzi 协议 config/*
           └─ HttpConfigTransport → banzi config 的本机 /api

config/* RPC
  → api::dispatch 仅解析参数和转发
  → config::editor 负责文件索引、解析、校验、原子写入
  → daemon/reload
  → Orchestrator::reload_config
  → ConfigHandle 替换快照并写入 config_changed 业务事件
```

不建议在主界面中嵌入 `config.html` iframe。iframe 会产生第二套页面壳、第二个认证生命周期和两套主题及导航状态，移动端布局也需要额外处理。复用 React 组件和传输接口可以保留独立编辑器，同时让主界面使用同一份表单实现。

## 3. 前端改造

### 3.1 抽取配置工作区

将 `web/src/config/App.tsx` 拆成以下部分。

- `ConfigWorkspace.tsx` 保留文件导航、表单、草稿、检查、保存和新建流程。
- `ConfigTransport.ts` 定义 `request<T>(operation, params)` 接口。
- `HttpConfigTransport` 保留当前独立编辑器的 Bearer token 请求方式。
- `RpcConfigTransport` 将操作映射为 `config/index`、`config/read` 等 WebSocket 方法。
- `ConfigApp` 只负责独立编辑器主题和 HTTP transport。

主界面的 `App.tsx` 增加 `config` 路由，渲染 `ConfigWorkspace`。外层继续使用主界面的 Sidebar、主题、连接状态和 Toaster。配置工作区保留文件列表作为内部子导航，桌面端显示在内容区左侧，窄屏端使用内部抽屉，避免出现两个全屏侧栏。

主导航增加“配置”入口。项目组页现有的项目组配置区增加“编辑文件配置”按钮，点击后进入 `#/config/<team>`，进入后自动选中对应的 `teams/<team>.toml`。快速切换也加入“配置”。

### 3.2 配置页动作

配置页顶部显示当前已生效的配置代数、磁盘检查状态和当前文件状态。建议提供三个动作。

| 动作 | 行为 |
| --- | --- |
| 保存文件 | 调用 `config/save`，只写入磁盘，不改变运行时快照 |
| 保存并热加载 | 先保存当前文件，再调用 `daemon/reload`。保存失败时不执行重载 |
| 重载已保存配置 | 只调用 `daemon/reload`，适合连续保存多个文件后一次性生效 |

“保存并热加载”应在当前文件无未完成输入且磁盘检查通过后可用。重载成功后刷新项目组列表、当前配置代数和检查结果。重载返回的 `broken_teams` 逐项展示，不能把“全局重载成功”和“某项目组不可用”合并成一个绿色状态。

可选的后续增强是增加“保存后自动热加载”开关。开关只监听本页面的保存动作，并使用 300 至 500 毫秒防抖。暂不监听配置目录的外部文件变化，避免编辑器保存中间态、多个文件尚未完成和其他工具写文件时引入不可预测的运行时状态。

## 4. daemon 协议与后端改造

### 4.1 新增配置方法

建议使用 `config/` 命名空间，避免与独立编辑器的内部 `op` 名称混淆。

| 方法 | 参数 | 返回值 |
| --- | --- | --- |
| `config/index` | `{}` | `Catalog`，包括 `version`、`directory`、`files`、`team_files` |
| `config/schema` | `{}` | 全局、项目组和任务模板的 JSON Schema |
| `config/read` | `{ file }` | `{ text, data?, exists?, error? }` |
| `config/render` | `{ text, changes }` | `{ text, data?, error? }` |
| `config/save` | `{ file, previous, text, changes }` | 渲染后的文档和磁盘检查结果 |
| `config/check` | `{}` | `{ ok, errors }` |
| `config/models` | `{ engine_name, auth_home? }` | `{ supported, models }` |

`config/save` 必须继续支持 `previous` 乐观并发检查。文件路径只能是 `config.toml`、`teams/*.toml`、`team-templates/*.toml` 和合法项目组目录下的任务模板。服务端不得信任浏览器传入的相对路径，也不得跟随配置目录中的符号链接。

`config/models` 只接受已保存且通过校验的引擎名称，不接受未保存的完整 `EngineConfig`、`command` 或 `args`。服务端在配置目录锁内从磁盘读取并校验 `config.toml` 后解析目标引擎，禁止通过远程请求临时启动任意 `external` 命令。模型查询必须设置显式超时，超时后回收适配器进程并返回可读错误。`auth_home` 只能引用已保存配置中的认证目录，不能直接信任客户端路径。

### 4.2 代码落点

把 `src/cli/config_editor/files.rs` 和 `document.rs` 中与 HTTP 无关的逻辑抽到 `src/config/editor.rs`，至少包含以下函数。

- `index(&Dirs)`
- `read(&Dirs, file)`
- `render(text, changes)`
- `save(&Dirs, file, previous, text)`
- `check(&Dirs)`
- 配置文件写入锁的获取和释放

模型查询放在 `src/engine/`，由 `engine::query_models` 或同层模块通过已保存的引擎配置调用现有 `engine::ModelQuery`。独立配置编辑器和 `api::dispatch` 都调用该引擎层入口。`src/config/editor.rs` 只处理配置文件、TOML 和写入锁，不能依赖 `engine`，以符合 `script/check-layers.py` 的模块顺序。

配置 RPC 仅允许 `Identity::Me`。本机 socket 和已认证 WebSocket 都属于用户操作，agent 身份仍只能调用 `mcp/message`。`config/save` 与 Skill 迁移共用配置目录文件锁，保存沿用临时文件 `sync_all`、原子 `persist` 和冲突错误语义。

### 4.3 协议版本和通知

当前协议采用严格版本匹配。新增 `config/*` 方法后应提升 `api::PROTOCOL_VERSION`，同步更新 `docs/api/README.md`、CLI 方法表和前端握手版本。

建议增加 `daemon/config_changed` 通知，载荷直接复用 `ReloadOutcome`。`reload_config()` 完成快照发布后立即产生该通知，表示 daemon 已替换配置快照。随后异步执行 `initialize_memory()`，其失败单独记录并返回诊断，不改变已发布快照的通知语义。这样同一设备的多个标签页能够在另一标签页重载后刷新配置代数和项目组列表。当前请求的响应仍是权威结果，通知只负责刷新界面。通知不需要新的持久游标，断线重连后通过 `config/index` 和 `teams/list` 全量读取即可。

## 5. 热加载语义

重载继续复用已有 `Orchestrator::reload_config()`，不另起一套加载器。

1. daemon 启动并完成实际绑定时，在 `ConfigHandle` 或 `Orchestrator` 中记录 `boot_gateway`，包含实际生效的 `listen` 和 `socket`。同时取得 `reloading` 互斥锁，防止 CLI、多个浏览器标签页和自动操作并发重载。
2. 通过 `workspace::managed::load` 读取全局配置、项目组、模板和规则正文。
3. 全局配置失败时保留上一代快照，返回 `ok = false` 和错误文本。
4. 单个项目组校验失败时，新快照保留该项目组的 `Broken` 状态，其他项目组继续使用新配置。
5. 成功替换快照后递增 generation，并将新配置的 `gateway.listen`、`gateway.socket` 与 `boot_gateway` 比较。`ReloadOutcome` 增加 `restart_required: Vec<String>`，固定记录需要重启的字段，即使后续重载只修改成员描述也继续返回该提示。
6. 写入 `config_changed` 业务事件并广播通知。通知表示快照已经发布，不等待后续记忆初始化。
7. 初始化记忆配置的流程继续由 `daemon/reload` 在成功后调用，失败结果单独记录。

生效边界保持现有设计。

| 配置内容 | 生效时机 |
| --- | --- |
| 项目组列表、成员、目录、工具和授权校验 | 下一次查询、分派、工具调用或授权请求 |
| Agent 模型、模式、思考强度、MCP、技能和规则 | 下一次创建或恢复会话 |
| 正在运行的会话 | 保留启动时的设置和系统提示词，不强行重启 |
| 空闲后可重建的实例级设置 | 下次启动实例时使用新配置 |
| `gateway.listen` 和 `gateway.socket` | 必须重启 daemon，页面应明确提示 |

主界面应显示“已写入磁盘”和“已加载到 daemon”两个独立状态，避免用户误以为保存已经改变运行中的会话。

## 6. 安全和一致性要求

- 继续禁止 agent 修改配置目录。配置文件中不保存密钥，只保留环境变量名或凭据路径引用。
- 配置写入使用 `previous` 比对。收到冲突时保留浏览器草稿，并提供“重新读取后合并”的操作。
- `config/check` 读取磁盘文件，不把浏览器草稿当作运行时配置。
- 保存后先检查当前文件，再按用户动作决定是否重载。跨文件引用错误不得覆盖当前有效快照。
- 热加载失败时不能回滚磁盘文件。运行时继续使用上一代有效快照，并在页面显示修复入口。
- 配置目录、规则文件和模型查询返回的路径信息沿用当前已认证 Web 设备的访问边界。
- 配置文件写入使用 `config` 层导出的跨进程目录文件锁，Skill 迁移和 `config/save` 必须取得同一把锁。
- `config/index`、`config/read`、`config/save`、`config/check` 的同步文件操作在 `api::dispatch` 中通过 `tokio::task::spawn_blocking` 执行。
- 允许远程已认证 `Identity::Me` 保存配置意味着该设备被信任修改命令、Hook 和引擎启动配置。若部署不接受这一信任边界，应将 `config/save` 和相关模型查询限制为本机连接。

## 7. 分阶段实施

### 阶段一，后端共享编辑服务

1. 新建 `src/config/editor.rs`，迁移文件索引、文档渲染、保存和检查逻辑。
2. 让 `banzi config` 改用共享模块，保持现有独立编辑器行为不变。
3. 增加 `config/index`、`config/schema`、`config/read`、`config/render`、`config/save`、`config/check`、`config/models`。
4. 增加路径穿越、符号链接、并发保存和原子写入测试。
5. 更新协议文档并提升协议版本。

### 阶段二，主 SPA 集成

1. 抽取 `ConfigWorkspace` 和 transport 接口。
2. 增加 `#/config` 及项目组快捷入口。
3. 复用现有表单和 `config.css`，适配主界面内嵌布局与窄屏抽屉。
4. 增加保存、保存并热加载、重载已保存配置三个动作。
5. 接入配置代数、错误项目组和网关重启提示。

### 阶段三，通知与自动化体验

1. 增加 `daemon/config_changed` 通知和多标签页刷新。
2. 增加可选的保存后自动热加载，默认关闭。
3. 在总览和项目组页统一显示当前配置代数与最后一次重载结果。

## 8. 验收用例

### 后端单测与协议测试

- 未认证连接和 agent 连接调用 `config/save` 均被拒绝。
- `../config.toml`、绝对路径和符号链接路径均被拒绝。
- 两个客户端使用同一 `previous` 保存时只有一个成功，另一个收到冲突并能保留草稿。
- 全局 TOML 错误时 generation 不变，daemon 继续服务旧配置。
- 单个项目组错误时 generation 递增，错误项目组标记为 broken，其他项目组仍可查询。
- `gateway.listen` 修改后重载结果明确提示需要重启。
- daemon 启动后修改 `gateway.listen`，再次只修改成员描述并重载，结果仍保留 `restart_required`。
- 远程请求不能通过 `config/models` 启动未保存的任意 `external` 命令，模型查询超时后适配器进程被回收。

### Web 单测和端到端测试

- 主界面导航可以进入配置页，项目组快捷入口自动选中对应文件。
- 表单编辑、TOML 编辑、新建项目组、模板复制和模型查询与独立编辑器保持同样结果。
- “保存并热加载”成功后项目组列表立即刷新，页面显示新 generation。
- 热加载失败时显示错误，旧任务和现有会话保持可用。
- 新会话读取修改后的模型或规则，已有会话保留旧设置。
- 另一标签页收到 `daemon/config_changed` 后刷新配置代数，不丢失本地未保存草稿。
- 独立 `banzi config` 的现有 E2E 继续通过，证明共享模块没有改变离线编辑行为。

## 9. 方案取舍

| 方案 | 结论 | 原因 |
| --- | --- | --- |
| iframe 复用 `config.html` | 不推荐 | 认证、主题、路由、移动布局和错误状态都需要双重维护 |
| 主界面只打开独立配置页 | 可作为临时过渡 | 交互仍割裂，保存后无法自然联动主界面状态 |
| 主 SPA 复用组件，daemon 提供 `config/*` RPC | 推荐 | 保留现有表单投资，统一认证和错误处理，适配 Web、CLI 与后续 App |
| daemon 监听文件变化自动加载 | 默认不做 | 多文件分步保存会加载半成品，外部编辑器和原子替换的事件语义也不稳定 |

## 10. 完成标准

用户从 banzi 主界面进入“配置”，可以编辑并保存所有现有配置文件，点击一次“保存并热加载”后让后续分派和新会话使用新配置，整个过程不重启 daemon。重载失败时旧快照继续工作，页面准确显示错误和需要重启的配置项。独立 `banzi config` 仍然可用，两个入口共享同一套文件校验和写入实现。
