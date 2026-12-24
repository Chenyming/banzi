# banzi Web 指挥台使用与接入架构

Web 前端位于同仓 `web/`（React 19 + TypeScript + Zustand），构建产物由 Cargo 嵌入 `banzi` 二进制中，由 daemon 直接提供静态页面与同源 `/ws` WebSocket 接口。

[GUI 设计规范](gui-spec.md) · [客户端协议 v37](../api/README.md) · [会话事件模型](../api/event-model.md)

第 1–4 节适用于客户端协议 v37。升级时同步更新 daemon、前端资源和其他客户端。[第 5 节](#memory-target)单列新版记忆工作台的开发要求。

---

## 1. 启动、访问与反向代理

### 1.1 本机访问

启动 `banzi serve` 后，在浏览器打开 `http://127.0.0.1:8765/`。在另一终端执行以下命令，将生成的设备连接链接粘贴至登录页。

```sh
banzi devices add web --url ws://127.0.0.1:8765/ws
```

### 1.2 安全边界与网关参数（`src/gateway/remote.rs`）

`gateway.listen` 仅监听回环地址。远程访问请使用 SSH 端口转发或 HTTPS 反向代理。设备令牌只在 WebSocket 首帧 `hello` 中发送，不写入 Cookie。

- HTTP 请求头上限 `8192` 字节。WebSocket 消息和单帧上限均为 **16 MiB**。大文件与长历史使用分页接口。
- 新连接的 HTTP 请求头读取、WebSocket 升级与 `hello` 认证共用 **10 秒**期限。网关最多同时处理 32 个接入中的连接。
- 服务端每 15 秒发送 `Ping`，超过 45 秒无入站帧时断开。
- 60 秒内累计 **10 次**接入失败后，网关丢弃新连接，直至滚动时间窗内的失败数降至 10 以下。

### 1.3 反向代理参考配置

**Nginx（同域部署，校验 Origin）**

```nginx
server {
    listen 443 ssl http2;
    server_name banzi.example.com;

    add_header X-Content-Type-Options nosniff always;
    add_header X-Frame-Options DENY always;
    add_header Referrer-Policy no-referrer always;
    add_header Content-Security-Policy "default-src 'self'; connect-src 'self' wss://banzi.example.com; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:;" always;

    location = /ws {
        if ($http_origin != "https://banzi.example.com") { return 403; }
        proxy_pass http://127.0.0.1:8765;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_read_timeout 3600s;
        proxy_send_timeout 3600s;
        proxy_buffering off;
    }

    location / {
        proxy_pass http://127.0.0.1:8765;
    }
}
```

**Caddy**

```caddyfile
banzi.example.com {
    handle /ws {
        @bad_origin not header Origin https://banzi.example.com
        respond @bad_origin 403
        reverse_proxy 127.0.0.1:8765
    }
    handle { reverse_proxy 127.0.0.1:8765 }
}
```

生成设备链接时使用浏览器实际访问的地址，例如 `banzi devices add web --url wss://banzi.example.com/ws`。

---

## 2. 连接生命周期与同步引擎（`web/src/protocol/`）

### 2.1 防雪崩重连策略

- 遇认证失败（`-32002`）或协议版本不匹配（`-32001`）时**立即停止自动重连**，避免触发服务端 60 秒全局失败限流锁死其他设备。
- 连续两次握手失败后停止定时重连。曾连接成功的页面可在网络恢复或回到前台时探测，每分钟至多一次。首次连接一直失败时，请核对配置后手动重试。
- `server_id` 变更时自动清空本地资源游标并全量刷新。

### 2.2 四类资源游标隔离与状态合并

| 资源 | 订阅时机 | 游标类型 | 推送通知与同步方式 |
|---|---|---|---|
| `attention` | 连接就绪后常驻 | 独立持久通知 `cursor` | 先订阅缓冲 → `attention/list` → 按 `id` 合并 `attention/added` / `attention/resolved`（已解决状态优先；权限审批入口仅统计未决 `permission`） |
| `board` | 总览或导航可见 | 全局业务事件 `seq` | 收到 `board/updated`（≤1 次/秒）后防抖刷新 `board/get` |
| `task:<id>` | 打开对应任务页 | 全局业务事件 `seq` | 收到 `tasks/updated` 后刷新 `tasks/get` |
| `session:<id>` | 打开对应会话（工作台首次进入按需挂载） | 会话内 `seq` | 先订阅缓冲 → `sessions/get` + `sessions/history` → 丢弃 `seq <= last_seq` 的帧后顺序应用增量 |

- `sessions/history` 返回已合并快照（含 `tool_call_updated.origin`），不得作为增量二次追加。
- 增量事件通过 `requestAnimationFrame`（约 16ms）批量提交 Zustand store，控制高频流式输出的渲染开销。
- `workspace/browse`、`files/read`、`tasks/worktree_changes` 和 `tasks/worktree_status` 限制同页并发 ≤ 3，避免阻塞高优先级审批与发送。

---

## 3. 主要页面与操作指南

以下操作适用于 Web v37。使用 `⌘/Ctrl + K` 快速定位已加载的项目组、任务和对话。权限审批集中在「权限审批」入口，提问在对应会话内回答。

| 要做的事 | 操作路径 |
|---|---|
| 进入任务与会话 | 在项目组「任务与成员」中选任务。用「概览」查看进度，在[任务看板](gui-spec.md#task-board-review)派发与暂停。待核查投递从任务提示进入「工作台」处理。 |
| 查文件、提交与发布 | 从「工作区文件」或[任务工作区](gui-spec.md#independent-workspace)定位文件。在「改动」里选择文件提交到任务分支。发布成果需单独预览 `shared/` 到 `main/public/` 的目标。 |
| 继续已完成的任务 | 从原任务页[重开任务](gui-spec.md#reopen-task)。核对上轮结果和待核查投递，补充需求后发起对话或派卡。 |
| 运维项目 | 在[项目运维](gui-spec.md#project-team)检查引擎、重载、选配技能或提交项目资料。保存技能选择后先重载再同步。 |
| 修改配置 | 在 `#/config` 选文件和分组，检查磁盘配置，选择「仅保存」或「保存并生效」。独立编辑器使用 `banzi config`，运行中的服务需另行重载。 |

<a id="memory-v37"></a>

### 3.1 当前记忆工作台（Web v37）

1. 打开 `#/memory`，选择项目组。在「全部记忆」检索正文或 `#标签`，在「草稿收件箱」对比并编辑本组草稿。终态任务的「提炼记忆草稿」会向原任务看板添加整理卡。
2. 「审核并归档」写入外部 Git 块时可能随即尝试推送。若本地已归档、远端推送失败，在「管理记忆块」核对分支和待推提交后补推，避免重复归档。
3. 在「管理记忆块」登记 Git 分支并保存本组挂载。在「来源复核」指定条目键或留空复核整块。v37 按块选择管理员，候选来自各挂载组共有的管理员成员 ID。全局配置提示挂载读取失败时，按提示修复并点「重新读取挂载」，保留当前草稿，再核对候选。

有关模型和权限候选，见[配置与会话异常处理](#配置与会话异常处理v37)。归档和推送结果见 [v37 记忆接口](../api/README.md#文件记忆管理)。项目组管理员窗口和手动 Dreaming 属于[新版接入设计](#memory-target)。

### 页面定位与返回

- 内嵌全局配置使用 `#/config/%40global/<section>`，子页标识为 `basic`、`engines`、`agents`、`skills`、`mcp`、`memory`、`limits`。独立编辑器使用查询参数 `section`，保留原有连接片段。未完成的控件输入会阻止切页，离开有改动的文件时需要确认放弃。
- 文件定位使用 `#/files/<team>/<task 或 ->/<root>/<relative>`，各段独立编码。根标识为 `public`、`root:<名称>`、`task` 或 `direct:<会话>`。直接对话从 `sessions/get` 取 `cwd`，任务从 `tasks/get` 取 `task_dir`。刷新重新解析标识，根失效时显示错误。同一页面内返回保留原视图。

### 配置与会话异常处理（v37）

- 编辑 Agent 定义时，模型与思考强度的候选取自所选引擎，权限模式受适配器支持范围约束。若会话内不能切换权限模式，请查看当前值、运行实例提供的候选与岗位限制。
- 选配成员技能时，无法读取的来源独立提示，已保存选择保留且不可编辑。健康来源仍可选配。全部失败时检查来源配置。
- 取消离开未保存配置时，浏览器回到原历史位置。再次后退仍可访问先前页面。

---

## 4. 构建与测试

准备 Node.js 22.19.0+、npm 与 Python 3 后安装依赖并构建。

```sh
npm --prefix web ci
npm --prefix adapters/banzi-pi ci
cargo build --locked
```

前端热更新调试时，可运行 `npm --prefix web run dev`（默认代理目标为 `ws://127.0.0.1:8765`，可用 `BANZI_WS_TARGET` 修改）。为开发端口生成设备链接。

```sh
banzi devices add web-dev --url ws://127.0.0.1:5173/ws
```

按以下顺序执行前端构建、单元测试与 Playwright 端到端测试。

```sh
npm --prefix web test
npm --prefix web run build
npm --prefix web exec -- playwright install chromium
npm --prefix web run test:config
npm --prefix web run test:e2e
```

---

<a id="memory-target"></a>

## 5. 新版记忆工作台接入设计

本节供升级客户端协议时联调使用。[GUI 规范](gui-spec.md#7-记忆与任务记录)定义完整交互，[目标接口](../api/README.md#memory-target)定义服务端约束。当前 v37 尚未提供以下行为。

| 接入点 | Web 实现与联调 |
|---|---|
| 视图与请求 | 按服务端、项目组和当前会话隔离输入、选中项和订阅。切组或换会话后丢弃旧请求的迟到响应。范围变更时重新校验共享条目的阅读位置、挂载与可用操作。 |
| 管理员窗口 | 折叠、最大化与还原复用组件和订阅。发送、停止、新建绑定预期会话，重连只重订仍活动的会话。正常新建等待服务端旧会话写档回执。管理员对话不进浏览器持久缓存和通用历史。 |
| 引用与投递 | 保留用户确认的原文，受限引用退回编辑区。按会话与序号合并 [`memory_reference` 事件](../api/event-model.md#memory-reference)，过滤重放帧，保留每次实际工具读取。 |
| 草稿与归档 | 按组和草稿 ID 定位，编辑与丢弃携带 `expected_revision`。过期时展示[三方合并](../memory/design.md#baseline)，用户确认更新基线后重新预览。归档只提交用户核对的 `preview_token`，逐项展示结果。敏感匹配不阻断、不增加确认。 |
| 版本与来源 | 分开显示正式条目的「已废弃」和草稿的「已采纳」。前者支持同键恢复，后者通过本组正式版本查原稿。丢弃子稿不自动关闭源稿。 |
| Git 分支 | 分开显示 `archived`、`push_state` 和 `sync_state`。分叉时联调[合并预览与确认](../memory/blocks-and-git.md#git-merge)，推送单独确认。 |
| 手动 Dreaming | 同一次确认沿用 `request_id`，停止时传回本批 ID。忙时不排队，切换会话不迁移进度。中断后核对已入箱草稿，不在浏览器保存待恢复清单。 |
| 批量调查 | 用户在管理员对话中确认整批目标后只提交一次 `tasks/create`。按来源任务和工作轮次定位交付的草稿。 |

联调范围见[实现差异](../memory/design.md#implementation)和[验收场景](../memory/design.md#tests)。
