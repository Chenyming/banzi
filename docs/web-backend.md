# banzi Web 端后端与接入架构设计

> 2026-12-16 修订，采用[客户端协议 v27](api/README.md)。会话事件见[会话事件模型](design/banzi-05-会话事件模型.md)，任务交接见[任务看板](design/banzi-06-任务看板.md)。
> Web 前端位于同仓的 `web/`，构建产物随 banzi 二进制分发，由 daemon 提供。远程 HTTPS 可使用反向代理。
> 配套文档：面向 UI/UX 设计师的独立需求与原语规范见 [banzi GUI 产品需求与设计原语规范（三端合一）](gui-spec.md)。

---

## 1. 架构总览与边界原则

banzi 后端已通过 `src/gateway/remote.rs` 与 `src/api/dispatch.rs` 提供完整的 **banzi 协议 over WebSocket**（当前 v27，含 JSON-RPC 2.0 文本帧、设备令牌认证、四条独立游标订阅流、16MiB 帧上限、心跳与吊销检查）。

本机浏览器直接访问 daemon，远程浏览器可通过反向代理访问同一个端口。

```mermaid
flowchart LR
    browser["浏览器 SPA (banzi/web)<br/>React 19 + TS + Zustand"]
    proxy["反向代理 (Nginx / Caddy / frp)<br/>HTTPS 终止 · 请求转发 · Origin 校验"]
    gw["banzi daemon (127.0.0.1:port)<br/>内置页面与资源 · WebSocket · /health"]
    core["api::dispatch → Router / Orchestrator / Host / Store"]

    browser -- "HTTPS GET / (静态资源)" --> proxy
    browser <-- "WSS /ws (banzi 协议 JSON-RPC 2.0)" --> proxy
    proxy <-- "HTTP / WS (回环地址)" --> gw
    browser <-- "本机 HTTP / WS" --> gw
    gw <--> core
```

核心边界：
1. **无中间业务层**：浏览器直接说 banzi 协议，与 Android App、CLI 共享同一套方法与错误码，不引入独立 Node/Go BFF。
2. **协议层与 UI 解耦**：在 `web/src/protocol/` 封装独立的连接、认证、游标同步与状态归约模块，未来如衍生桌面壳（Tauri / Electron）可直接复用。
3. **只靠一道门（`N-SEC-1`）**：`src/gateway/remote.rs:14-18` 强制仅绑定回环地址；公网/内网访问统一经由 VPN 或反向代理（HTTPS/WSS）+ 设备令牌，门内不细分多用户权限。
4. **Web 端 1:1 同源、多服下沉到桌面/移动端**：每台服务器的 daemon 提供对应版本的 Web 界面，浏览器通过多标签页天然隔离多台服务器，Web 网页版**不内置**多服务器连接池或切换器；多服务器档案与跨服轻量保活仅在单一入口的独立桌面版（Tauri 2）与移动端（App / PWA）中按特性开关启用。

---

## 2. 反向代理与安全部署设计

### 2.1 后端网关现状核对（`src/gateway/remote.rs`）

对照当前 Rust 实现，反向代理必须适配以下硬参数：

| 网关行为 | 源码位置与实值 | 反向代理 / Web 端适配要求 |
|---|---|---|
| 监听限制 | `remote.rs:14` 强制 loopback | 反代必须在本机（或经 VPN/frp 隧道）转发至 `127.0.0.1:<port>` |
| 路由分发 | `gateway/web.rs` 提供内置页面和资源，`/health` 返回 `200 ok`，`/ws` 使用 WebSocket | 代理转发整个站点，在 `/ws` 上保留升级头 |
| HTTP 请求头上限 | `remote.rs:70` 固定 8192 字节 | 避免在反代或同域 Cookie 中携带超大头导致握手被拒 |
| 帧与消息上限 | `remote.rs:99-100` `max_message_size = max_frame_size = 16MiB` | 浏览器端与反代均不得发送超 16MiB 文本帧；大文件/长历史走分页接口 |
| 握手超时 | `remote.rs:38` 10 秒内必须完成 WS 升级 + 首帧 `hello` | 浏览器 `onopen` 后立即发 `hello`，不得等待用户交互 |
| 心跳与超时 | `remote.rs:132,156` 每 15s 发 WS `Ping`，45s 无入站帧断开 | 浏览器原生自动回 `Pong`；反代必须将 `proxy_read_timeout` 设为长连接值（如 `3600s`） |
| 握手并发与失败限流 | `remote.rs:19,27-30` 握手并发槽 32；**60 秒内累计 10 次握手/认证失败将全局丢弃新连接** | Web 端遇认证失败（`-32002`）或版本不匹配（`-32001`）必须**立即停止自动重连**（见第 3 节） |

### 2.2 反向代理参考配置

**Nginx 示例（同域部署，零 CORS 问题）**：

```nginx
server {
    listen 443 ssl http2;
    server_name banzi.example.com;

    # 基础安全头
    add_header X-Content-Type-Options nosniff always;
    add_header X-Frame-Options DENY always;
    add_header Referrer-Policy no-referrer always;
    add_header Content-Security-Policy "default-src 'self'; connect-src 'self' wss://banzi.example.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:;" always;

    # 1. WebSocket 协议通道（含 Origin 白名单防 CSWSH）
    location = /ws {
        if ($http_origin != "https://banzi.example.com") {
            return 403;
        }
        proxy_pass http://127.0.0.1:8765;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_read_timeout 3600s;
        proxy_send_timeout 3600s;
        proxy_buffering off;
    }

    # 页面、资源和健康检查由同一 daemon 提供
    location / {
        proxy_pass http://127.0.0.1:8765;
    }
}
```

**Caddy 示例（自动 HTTPS）**：

```caddyfile
banzi.example.com {
    handle /ws {
        @bad_origin not header Origin https://banzi.example.com
        respond @bad_origin 403
        reverse_proxy 127.0.0.1:8765
    }

    handle {
        reverse_proxy 127.0.0.1:8765
    }
}
```

### 2.3 浏览器端凭据管理

- **创建设备**：管理员在本机执行 `banzi devices add web --url wss://banzi.example.com/ws`，获得设备令牌与 `banzi://add?url=...&token=...` 链接。
- **导入与清理**：Web 登录页支持直接粘贴 `banzi://add?...` 链接或手填地址+令牌；若通过 URL hash/query 传入，解析完毕立即调用 `history.replaceState` 清除地址栏参数，防止进入浏览器历史或日志。
- **存储选项**：默认持久化至 `localStorage`（按多服务端列表存储 `{ label, wsUrl, token, serverId }`），同时提供「仅当前会话记住（`sessionStorage`）」开关用于公共/临时设备。
- **安全边界**：令牌绝不写入 Cookie（防止跨站自动携带），仅在 WebSocket 首帧 `hello` JSON 载荷中发送。

---

## 3. 连接生命周期与防雪崩重连策略

### 3.1 状态机

```mermaid
stateDiagram-v2
    [*] --> Disconnected
    Disconnected --> Connecting: connect()
    Connecting --> Handshaking: ws.onopen
    Handshaking --> Ready: hello 成功 (protocol=26)
    Handshaking --> AuthError: -32002 / 未认证 / 设备吊销
    Handshaking --> VersionMismatch: -32001 (含 client/server 版本)
    Ready --> Reconnecting: 网络断开 / 心跳超时 / 异常关闭
    Reconnecting --> Connecting: 退避定时器到期
    AuthError --> [*]: 停止重连，引导更新令牌
    VersionMismatch --> [*]: 停止重连，提示升级前端或服务端
```

### 3.2 防止触发后端 60s 全局限流（关键约束）

`src/gateway/remote.rs:27-30` 对**所有远程连接共享**「60 秒内 10 次失败即拒绝新连接」的限流窗口。若浏览器标签页带着被吊销或写错的令牌疯狂重连，会把同一台服务器上的手机 App 也一起锁死 60 秒。

因此客户端必须强制执行以下规则：
1. **认证或版本错误停止重连。** `hello` 返回 `-32002`（未认证）或 `-32001`（协议版本不匹配）时，提示更新令牌或版本。未收到 `hello` 响应时也计为握手失败，连续两次失败后停止定时重连。
2. **网络恢复时限频探测。** 退避计时期间，恢复联网或回到前台会立即重试。进入网络错误态后，此前成功连接的页面仍可在这两类事件发生时探测一次，每个标签页最多每 60 秒一次。探测失败保持网络错误态，用户可随时手动重试。首次登录连续失败后由用户手动重试。
3. **多标签页防重复冲击**：可选通过 `BroadcastChannel` 同步“某标签页遭遇 `-32002` 令牌失效”信号，令同浏览器其他标签页一并暂停重连。
4. **`server_id` 变更检测**：重连 `hello` 返回的 `server_id` 与上次缓存不一致时，清空全部资源游标（`board`、`attention`、`task:*`、`session:*`）与本地缓存，执行全量重载。

---

## 4. 协议状态同步引擎（`web/src/protocol/`）

### 4.1 四类资源订阅与游标隔离

严格遵守 `docs/api/README.md` 规范——四类游标**不可混用**：

| 资源 | 订阅时机 | 游标类型 | 推送通知 | 同步策略 |
|---|---|---|---|---|
| `attention` | 连接 `Ready` 后常驻订阅 | 独立持久通知 `cursor` | `attention/added`、`attention/resolved` | 先 `subscribe` 并缓冲通知 → `attention/list` → 按 `id` 合并并重放缓冲 |
| `board` | 总览页或左侧栏可见时订阅 | 全局业务事件 `seq` | `board/updated { cursor }`（≤1 次/秒） | 收到提示后防抖调用 `board/get` 更新快照 |
| `task:<id>` | 打开对应任务页时订阅，离开时 `unsubscribe` | 全局业务事件 `seq` | `tasks/updated { task, cursor }` | 收到提示后调用 `tasks/get` 刷新任务树 |
| `session:<id>` | 打开对应会话（含右侧分屏抽屉）时订阅，关闭时 `unsubscribe` | 会话内 `seq` | `sessions/event`（未合并增量）+ `sessions/turn_state`（非持久） | 先 `subscribe` 并缓冲 → `sessions/get` + `sessions/history` → 丢弃 `seq <= last_seq` 的缓冲帧，顺序应用其余增量 |

> 非持久通知处理：`sessions/changed` 会自动推送给所有普通连接，用于刷新侧边栏直接对话列表和标题；打开或重连会话时，用 `sessions/get` 同步 `turn` 和 `settings`。后续设置变更随已订阅会话的 `settings_changed` 事件送达，仅合并事件中出现的字段。

### 4.2 历史快照与实时增量合并规约

- `sessions/history` 返回的是**后端合并后的历史条目**（文本已按消息边界合并，工具更新已按同轮次 `call_id` 合并且 `tool_call_updated.origin` 携带启动时的 `name/kind/input`），前端渲染器必须支持直接从单条 `tool_call_updated(origin)` 重建工具卡片，**绝不可把历史快照当成增量再次追加**。
- **高频流式渲染优化**：LLM 高速输出 `assistant_delta` / `thought_delta` 与 `bash` 的 `output_delta` 时，协议层将一帧内的增量先聚合成批，在 `requestAnimationFrame`（约 16ms）边界一次性提交到 Zustand store，避免单 token 触发 React 全树重渲染。
- **按需翻页**：会话默认拉取最新 50 条历史（`limit: 50`），滚动到顶部时用 `before` 游标向前分页加载，配合虚拟滚动（`@tanstack/react-virtual`）保证千级事件流无卡顿。

---

## 5. Web 页面与接口映射

| 模块 | 页面能力 | 对应协议方法（v27） | 备注 |
|---|---|---|---|
| 连接 | 握手 / 版本与能力校验 | `hello` | `protocol: 26`，`client.name: "banzi-web"` |
| 总览（W1） | 全局看板（进程数/排队/运行中/最近/项目组） | `board/get` + `subscribe("board")` | — |
| 总览（W1） | 项目组详情与成员列表 | `teams/list`、`teams/get`、`teams/check` | `teams/check` 同时提供引擎健康状态；`TeamSummary.roots` 提供工作区根目录 |
| 待处理（W1） | 全局待处理列表与实时增删 | `attention/list` + `subscribe("attention")` | 覆盖 11 类 `AttentionKind` |
| 待处理（W1） | 审批/回答/确认 | `attention/answer` | 注意参数**平铺** `{ id, option?, text?, updated_input? }`；先答生效，后到遇 `-32004` 提示“已由其他端处理” |
| 任务设置 | 任务操作菜单 | `tasks/settings` | 更改上限、切换建议派发 |
| Git 提交 | 批量预览、逐项提交、项目资料 | `tasks/commit_preview_all`、`tasks/commit_all`、`teams/meta_changes`、`teams/commit_meta` | 文件选择变化后刷新预览 |
| 会话（W1） | 直接对话创建/列表/重命名 | `sessions/list`、`sessions/create`、`sessions/rename` | 仅直接对话走 `sessions/create` |
| 任务设置 | 任务操作菜单 | `tasks/settings` | 更改上限、切换建议派发 |
| Git 提交 | 批量预览、逐项提交、项目资料 | `tasks/commit_preview_all`、`tasks/commit_all`、`teams/meta_changes`、`teams/commit_meta` | 文件选择变化后刷新预览 |
| 会话（W1） | 会话流、历史、发消息、取消、关闭/重开 | `sessions/get`、`sessions/history`、`sessions/prompt`、`sessions/cancel`、`sessions/close`、`sessions/reopen` | 首版 `content` 发送 `PromptBlock::Text`。成员在项目组内有未终态分派时，「新开会话」置灰，服务端拒绝 `sessions/reopen`。可重开时在原工作区创建空上下文的会话 |
| 任务设置 | 任务操作菜单 | `tasks/settings` | 更改上限、切换建议派发 |
| Git 提交 | 批量预览、逐项提交、项目资料 | `tasks/commit_preview_all`、`tasks/commit_all`、`teams/meta_changes`、`teams/commit_meta` | 文件选择变化后刷新预览 |
| 会话（W1） | 切换模型/模式/思考深度 | `sessions/set_model`、`sessions/set_mode`、`sessions/set_thinking` | 依 `SessionInfo.capabilities` 展示操作，空闲时可输入模型 ID 或思考强度，保存后对当前会话生效 |
| 任务设置 | 任务操作菜单 | `tasks/settings` | 更改上限、切换建议派发 |
| Git 提交 | 批量预览、逐项提交、项目资料 | `tasks/commit_preview_all`、`tasks/commit_all`、`teams/meta_changes`、`teams/commit_meta` | 文件选择变化后刷新预览 |
| 会话（W1） | 会话级接管/交回 | `sessions/take_over`、`sessions/hand_back` | — |
| 任务（W2） | 新建/列表/详情/取消/恢复/结束/失败 | `tasks/create`、`tasks/list`、`tasks/get`、`tasks/cancel`、`tasks/recover`、`tasks/finish`、`tasks/fail` | — |
| 任务（W2） | 切换驱动方 | `tasks/take_over`、`tasks/hand_over` | 切换后保留待派卡 |
| 任务看板（W2） | 单卡派发、排队编辑、取消、查结果 | `tasks/assign`、`tasks/update_card_brief`、`tasks/cancel_assignment`、`tasks/cancel_tool`、`tasks/get_result` | 关联委派使用 `request_id`。编辑使用 `board.revision` |
| 改动与文件（W2） | 分支、手动提交与按序合并 | `tasks/diff`、`tasks/worktree_changes`、`tasks/commit_worktree`、`tasks/merge` | 提交前预览并校验范围 |
| 改动与文件（W2） | 工作区浏览、文件读取 | `workspace/browse`、`files/read` | `files/read` 默认 64KiB 分段续读（已移除 `PLAN.md` 与 `tasks/shared_write`） |
| 时间线（W2） | 任务业务事件轨迹 | `tasks/trace` | 来源、派发人、执行成员、委派与报告 |

---

## 6. 工作区文件浏览和会话元数据

任务页从 `tasks/get` 读取看板、委派和会话。工作台通过 `task_dir` 浏览任务目录，使用会话的 `cwd` 定位执行成员的工作目录。

### 6.1 文件与会话字段

| # | 涉及位置 | 当前设计 | 解决的问题 |
|---|---|---|---|
| 1 | `TeamSummary`（`src/api/types.rs`、`dispatch.rs`） | 新增 `roots: Vec<{ name, path }>`（返回 `expand_tilde` 后的规范化路径） | Web / App 打开「工作区文件」时可直接列出项目组全部登记根目录 |
| 2 | `TaskInfo`（`src/orchestrator/ops.rs`、`db.rs`） | `task_dir: String` 指向任务目录 | 任务刚创建时也能从工作台浏览文件。上报产物相对于 `artifacts/` 解析。 |
| 3 | `files.rs::allowed()` 回归校验（`src/api/files.rs`） | 经核对 `src/paths.rs:109-113`，worktree 位于 `dirs.task(team, task)/worktrees/<instance>`，**已在现有 `dirs.team(id)/tasks` 白名单内**（且经 `canonicalize` 防符号链接逃逸）；无需新增额外目录规则，已覆盖 worktree 文件读取、目录浏览和越界链接拒绝。前端通过 `SessionInfo.cwd` 或 `<task_dir>/worktrees/<instance>` 定位成员 worktree | 成员会话工具卡可预览 worktree 文件。`report.artifacts` 仍引用任务目录直属、以成员名加点开头的产出文件 |
| 4 | `workspace/browse`（`src/api/files.rs`） | `entries` 新增可选 `size?: u64`（仅在 `kind.is_file()` 时填充，目录与符号链接省略）；扫描目录超过 2000 项时停止扫描、对已扫描的 2000 项按名称排序并返回 `truncated: true`，不再直接报 `-32006`（注：为避免超大目录全量遍历，截断发生在文件系统枚举序而非严格字典序前 2000 项） | 点开文件前即可展示体积；浏览 `node_modules` 等超大目录不再报错中断 |
| 5 | `files/read`（`src/api/files.rs`） | 将 `limit` 下限由 `1` 调整为 `4`（`clamp(4, 1024 * 1024)`）；当 `truncated == true` 且尾部 `Utf8Error::error_len().is_none()`（切在多字节 UTF-8 字符中间）时，向前回退 1–3 字节至 `valid_up_to()` 再计算 `next_offset`（若 `valid_up_to() == 0` 仍报 `-32602` 防零步进死循环）；真二进制/非法 UTF-8 仍返回 `-32602` | 彻底消除大中文文档/代码按 64KiB 分段续读时的误报，同时避免极小 `limit` 导致续读卡死 |
| 6 | `SessionInfo`（`src/router/mod.rs`、`api/types.rs`） | 新增 `settings: Settings`（当前生效 `model/mode/thinking`）与 `capabilities?: Capabilities`（会话所属引擎能力快照） | 前端按能力动态展示模型/模式/思考深度与取消控件，不按引擎名分支，接入 Pi/OpenCode 自动适配 |
| 7 | `tasks/list`、`sessions/list` | 按 ID 降序返回数组；可选 `limit`（默认 100，范围 1–500）、`before`（上页末项 ID，排他）。保持筛选条件，短页结束 | 分页读取任务和会话历史列表 |

### 6.2 面向未来扩展的协议完善建议

结合后续可能演进的功能（历史任务检索、多引擎扩展、Web 传图、代码搜索等），同时守住 `banzi` 简洁底线：

1. **未知枚举前向降级约定（客户端规范）**：
   - 协议端保持 `EventPayload` 已有 `Unknown` 兜底；客户端对 `AttentionKind`、`CardKind` 等枚举同样实现「未知变体通用卡片降级」（展示 `title` + `payload` + `options` 按钮），确保后续新增审批类型时前端不会白屏。
现行记忆接口见[记忆系统当前实现](memory-system.md#8-当前实现与验收)。`memory/inbox_list`、`memory/inbox_read`、`memory/inbox_archive`、`memory/inbox_discard` 供用户审阅草稿。归档时可编辑正文和标签，新建时可指定层和相对路径。用户对终态任务调用 `memory/extract {task}` 发布专用整理卡，在原板查看状态和历史。草稿须审核后才进入正式检索。

2. **未来功能的独立扩展点（首版不实现，保持命名空间清晰）**：
   - **代码/文件名搜索**：后续可在 `workspace/*` 下新增 `workspace/search { root, query, limit? }`，不改动 `workspace/browse`。
   - **浏览器图片/文件附件**：避免把大文件 base64 塞进 16MiB JSON-RPC 帧；后续如需 Web 端发图，建议通过反代受令牌保护的上传端点或 `files/stage` 落盘至受控临时目录，再将返回的路径/ID 传入 `PromptBlock::Attachment`。
   - **记忆工作台专用接口（`memory/*`，客户端 v29，对齐 `docs/memory-system.md`）**：
     - `memory/blocks`（列出已注册及项目组挂载的 Block 清单、挂载顺序、描述和能力。Git 来源按仓库和分支标识 Block，分别展示实际版本和同步状态）；
     - `memory/browse`、`memory/read`、`memory/search`。暂缓 FTS5，`tags` 可传多个标签，匹配同时具备这些标签的条目。空查询按更新时间倒序。
     - `memory/write`、`memory/delete` 只允许用户维护可写块，复核原来源、分支和条目版本。同仓多分支的访问与提交遵循[分支隔离规则](memory-system.md#3-git-记忆源与分支隔离)。
     - `memory/register`、`memory/mounts`、`memory/configure` 用文件修订号保护配置。`memory/sync` 和 `memory/push` 分开调用，`memory/review`、`memory/reviews` 负责按来源核对与查阅结果。参数见[协议目录](api/README.md)。
     - 记忆目录继续保持不进入通用 `files/read` 白名单。
   - **项目组技能选配与空闲同步接口（`skills/*`，W3 规划，对齐 `docs/skills-integration.md`）**：
     - `skills/catalog { team, member }`（查询项目组配置的来源，返回可用技能和成员已选择的名称供筛选、勾选）；
     - `skills/status { team }`（读取各成员私有技能目录 `.manifest.json` 版本快照及当前是否处于空闲态）；
     - `skills/sync { team, member? }`（用户手动触发：仅对无活跃会话的成员原子拷贝更新私有技能目录，忙碌成员返回跳过原因与活跃任务 ID）。
   - **System Prompt 编辑与拼装预览接口（`prompts/*`，W3 规划，对齐 `docs/prompt-constraints.md`）**：
     - `prompts/get { team?, agent? }`（读取平台通用协作协议只读文本、指定 Agent 的 `prompt_file` 与项目组 `rules` / `extra_rules`）；
     - `prompts/save { scope, target, content }`（仅写回登记的 `prompt_file` 或项目组规则文件，平台硬协议只读。用户手动执行 `banzi reload` 后，新会话使用新规则）；
     - `prompts/preview { team, member }`（返回该成员启动时最终拼装的完整 `system_prompt` 与估算长度）。
   - **配置手动重载接口（`daemon/reload`，对 Web 开放，对齐 `banzi-03 §3.4`）**：
     - `daemon/reload`（无参数；与 CLI `banzi reload` 共用同一后端重载流程，重新加载全局配置、项目组、模板与 Prompt/规则正文，返回配置代数、重载结果及校验失败的项目组列表）。
3. **明确不纳入协议的非目标（对齐 `banzi-01` 与 `AGENTS.md`）**：
   - 不引入多用户/RBAC、不在服务端持久化 UI 个人偏好（主题/抽屉宽度放浏览器 `localStorage`）、不引入双向 PTY 终端流。
4. **前端并发节流**：
   - `gateway/remote.rs` 单连接顺序分发 `handle_frame`，前端对 `workspace/browse`、`files/read`、`tasks/diff` 限制同页并发 ≤ 3，确保不阻塞审批与发送消息。
---

### 6.3 项目组、审批及派发会话

项目组根目录可包含 `setup_hook`。审批卡使用 `payload.proposed_diff` 展示拟改动，提问卡根据 `options` 中的 `id`、`label`、可选 `desc` 呈现备选项。点击一项即提交其 ID。任务的 `superagent_session` 在任务获准启动时可用，手动模式保持该会话在线。

## 7. 同仓工程结构与协作规范

前端工程放在仓库根目录 `web/`，完全独立于 Rust `Cargo.toml` 和 `script/check-layers.py`：

```text
banzi/
├── src/                    # Rust daemon，提供内置 Web 和 banzi 协议
├── docs/
└── web/                    # 同仓 Web 前端（Node >= 20, Vite + React 19 + TS）
    ├── package.json        # 声明 engines.node >= 20，提交 package-lock.json
    ├── vite.config.ts      # dev server 内置 /ws 代理指向本机 banzi fake/daemon
    ├── src/
    │   ├── protocol/       # banzi 协议客户端：WS、hello、重连、游标订阅、类型定义
    │   ├── store/          # Zustand 状态切片（connection / board / attention / tasks / sessions）
    │   ├── components/     # 按 GUI 原语文档实现的原子与业务组件
    │   ├── pages/          # Login / Board / TaskWorkbench / SessionView
    │   └── styles/         # One Light / One Dark 语义 Token 与紧凑排版
    └── tests/              # protocol 单测 + 基于 fake daemon 的 E2E 测试
```

**`.gitignore` 与 `.patch` 通道防污染（对齐 `AGENTS.md`）**：
- 动手初始化 `web/` 时，第一时间在根 `.gitignore` 加入 `web/node_modules/` 与 `web/dist/`；
- `web/package-lock.json` 入库锁定依赖，构建机执行 `npm --prefix web ci` 安装依赖，Cargo 构建时把页面编译到 `OUT_DIR/web` 并嵌入二进制。生成的资源不进入 Git 或云端 `.patch`。
- **多端复用与多服务器边界**：`web/` 业务视图与协议层完全共享；Web 网页模式（`multiServer = false`）坚持 1:1 同源直连；独立桌面版（Tauri 2，打包 `web/dist/` + 本机 Unix Socket 桥接与系统托盘）及移动端（App / PWA）开启 `multiServer = true`，按 `serverId` 分片隔离状态，对非当前聚焦的辅服仅保活 `hello` + `subscribe("attention")` + `subscribe("board")` 驱动跨服待处理红点，后端无需任何中心化改造。

---

## 8. 联调与分阶段验收计划

### 8.1 零成本 `fake` 环境联调

使用 [fake 成员](api/06-fake.md) 和隔离的 daemon 验证 Web。运行 `npm --prefix web run test:e2e` 覆盖成员投卡、修改说明、指定执行人、上报和来源会话收到结果，以及菜单关闭、导航折叠、详情宽度与窄屏布局。独立配置编辑器用 `npm --prefix web run test:config` 验证。

### 8.2 分阶段验收标准

- **W1 验收**：
  1. 支持 `banzi://add?...` 链接导入与手动配置连接；`-32001` / `-32002` 准确报错且**不触发** 60s 失败限流。
  2. 断网 10 秒后恢复，自动重连并按四类游标无丢无重续传；服务端重启换 `server_id` 后自动全量刷新。
  3. 总览页实时反映进程槽位、排队数与任务列表；11 类待处理项均可展示完整载荷并原地应答，多端并发抢答给出明确提示。
  4. 会话页完整渲染 `banzi-05` 全部事件类型（含历史合并 `origin` 还原）、支持取消、接管/交回、模型/模式/思考深度切换。
- **W2 验收**：
  1. 任务 4-Tab 指挥台（状态 / 时间线 / 改动 / 文件）+ 右侧可折叠会话分屏完整可用。
  2. 验证手动派发、关联委派、同成员排队、修改执行说明、回传、发消息、取消、手动提交和任务结束。
  3. 工作区文件浏览完整可用：支持在项目组登记根目录、任务共享目录与成员 worktree（只读）间切换、懒加载目录树（含文件大小与超 2000 项 `truncated` 提示）、64KiB 分段续读（含中文多字节边界）、二进制文件占位提示，以及从会话/工具卡路径一键跳转预览。
  4. 反向代理（Nginx/Caddy）实测通过：HTTPS 页面 + WSS `/ws` + Origin 校验 + 长连接 30 分钟空闲不中断。
