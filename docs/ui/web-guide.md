# banzi Web 指挥台使用与接入架构

Web 前端位于同仓 `web/`（React 19 + TypeScript + Zustand），构建产物由 Cargo 嵌入 `banzi` 二进制中，由 daemon 直接提供静态页面与同源 `/ws` WebSocket 接口。

相关规范：[GUI 设计规范](gui-spec.md) · [客户端协议 v36](../api/README.md) · [会话事件模型](../api/event-model.md)

本手册说明现行 Web 的成员工作树、文件根与分支提交操作。[独立任务工作区的界面设计](gui-spec.md#independent-workspace) 尚未接入，当前路由与根标识仍按下文解析。

---

## 1. 启动、访问与反向代理

### 1.1 本机访问

启动 `banzi serve` 后，在浏览器打开 `http://127.0.0.1:8765/`，在另一终端生成设备连接链接并粘贴至登录页：

```sh
banzi devices add web --url ws://127.0.0.1:8765/ws
```

### 1.2 安全边界与网关参数（`src/gateway/remote.rs`）

- **单门禁原则**：`gateway.listen` 强制仅监听回环地址；远程访问须通过 VPN、SSH 端口转发或 HTTPS 反向代理，配合高强度设备令牌（绝不写入 Cookie，仅在 WS 首帧 `hello` 载荷发送）。
- **连接约束**：
  - HTTP 请求头上限 `8192` 字节；WS 文本帧上限 **16 MiB**（大文件与长历史走分页接口）。
  - WS 升级后 **10 秒**内必须完成首帧 `hello` 握手。
  - 心跳：服务端每 15 秒发送 `Ping`，45 秒无入站帧断开。
  - **全局失败限流**：60 秒内累计 **10 次**握手或认证失败将全局丢弃新远程连接。

### 1.3 反向代理参考配置

**Nginx（同域部署，含 Origin 校验防 CSWSH）**：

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

**Caddy**：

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

远程访问生成设备链接时须使用浏览器实际访问的 `wss://` 地址：`banzi devices add web --url wss://banzi.example.com/ws`。

---

## 2. 连接生命周期与同步引擎（`web/src/protocol/`）

### 2.1 防雪崩重连策略

- 遇认证失败（`-32002`）或协议版本不匹配（`-32001`）时**立即停止自动重连**，避免触发服务端 60 秒全局失败限流锁死其他设备。
- 未收到 `hello` 响应连续失败两次后停止定时重连，仅在网络恢复或页面回到前台时按每分钟至多一次进行受限探测，或由用户手动重试。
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
- `workspace/browse`、`files/read`、`tasks/diff` 限制同页并发 ≤ 3，避免阻塞高优先级审批与发送。

---

## 3. 主要页面与操作指南

- **单层顶栏、双态侧栏与纯净权限审批**：全局采用 `48px` 单层紧凑顶栏与双态侧栏（收起时保留 `52px` 图标轨）；`⌘/Ctrl + K` 快速切换覆盖总览、文件、记忆、全局配置七页及项目/任务/对话。全局、项目组与任务顶栏的**「权限审批」**仅统计尚未处理的引擎权限请求（`kind === 'permission' && !resolution`，含直接对话权限），取消目录请求与分派结束的强制已读确认，提问、恢复、委派、合并与记忆草稿各归其位。
- **任务页（固定三栏概览与对齐看板）**：固定顶栏展示项目组、任务名、状态、累计花费与「权限审批 N」。概览上方为驱动切换条与 Agent 状态卡，下方固定展示**「未开始 · 执行中 · 已完成」**三栏（无甘特图）；任务卡完整换行展示一句动宾短描述（绝不固定 10 字截断）、`来源 → 执行者` 流向与本次真实起止时间，异常终态在「已完成」栏头醒目标出异常计数。任务看板用独立底色突出表头，任务概要左对齐，其他四列的表头和内容居中对齐。卡片详情专注业务说明、交接材料、执行报告与产物。待核查和可重发的投递统一显示在工作台会话区顶部，包含历史会话记录。
- **工作区文件全局定位与防裁切工作台**：取消全局文件预览侧滑抽屉；点击任何位置（产物、交接材料、会话、审批、时间线）的文件名链接均路由至全局「工作区文件」（`#/files`）自动选中对应根（含受管仓库 `@repo`、外部 `roots` 及按需加载的「任务共享与产物」和成员工作树）并展开高亮阅读，文件名旁配同级独立的「复制绝对路径」按钮。任务「工作台」首次进入按需挂载，会话输入舱采用可收缩换行与保底高度设计，确保在所有视口、长模型值与缩放下「发送 / 停止」按钮完整可达、不被裁切。
- **项目组**　「任务与成员」先列任务，再列成员。所有屏幕均为单列。展开任务列表可加载更早的记录，点击成员正在执行的任务可直达会话。
- **项目运维**　「配置与引擎」检查服务和重载配置。「成员技能」管理技能选择、提议与同步，保存选配后先重载再同步。「项目资料」编辑规则、预览提示词和提交资料分支的选定文件。各项操作的结果显示在对应分组内。
- **改动与提交**　「改动」页支持统一视图、双栏对比和行号旁的批注入口。「提交全部」过滤新增或修改的二进制文件并校验版本后逐项提交。
- **记忆工作台（`#/memory`）**：提供「全部记忆」「草稿收件箱」「来源复核」「管理记忆块」四页签。「全部记忆」使用单一复合搜索框支持全文与 `#标签` 检索，无条件时默认列出全部有效记忆；「草稿收件箱」采用双栏对照审阅并将「丢弃草稿」与「审核并归档」分开摆放；新建/修订与块策略表单统一单列纵排。
- **配置工作区（`#/config`）**　左侧切换文件，顶部页签切换分组。全局配置有基础与服务、引擎、Agent、技能、MCP、记忆、限额与策略七个页签，共享同一份草稿。已有的具名条目默认收起，按名称跳转或新建时展开。配置项逐行纵排，默认带队人仍在 Agent 页签内。思考强度、权限模式和记忆管理员使用下拉选择。
- **工作树授权策略**　在「限额与策略」中按类别勾选「自动放行」或「需审批」。只有引擎上报的请求参与判断。两组同时勾选时自动放行优先，取消「需审批」也不会自动授权。

![按成员分支和文件预览本地提交](prototypes/batch-commit.png)

---

## 4. 构建与测试

构建环境需要 Node.js 22.19.0+、npm 与 Python 3：

```sh
npm --prefix web ci
npm --prefix adapters/banzi-pi ci
cargo build --locked
```

前端热更新调试时，可运行 `npm --prefix web run dev`（默认代理目标由 `BANZI_WS_TARGET` 指定，默认 `ws://127.0.0.1:8765`），并为开发端口生成设备链接：

```sh
banzi devices add web-dev --url ws://127.0.0.1:5173/ws
```

单元测试与 Playwright 端到端测试：

```sh
npm --prefix web test
npm --prefix web run build
npm --prefix web exec -- playwright install chromium
npm --prefix web run test:config
npm --prefix web run test:e2e
```

### 页面定位与返回

- 内嵌全局配置使用 `#/config/%40global/<section>`，子页标识为 `basic`、`engines`、`agents`、`skills`、`mcp`、`memory`、`limits`。独立编辑器使用查询参数 `section`，保留原有连接片段。未完成的控件输入会阻止切页，离开有改动的文件时需要确认放弃。
- 文件定位使用 `#/files/<team>/<task 或 ->/<root>/<relative>`，各段独立编码。根标识使用 `@repo`、`root:<名称>`、`task`、`member:<工作树对应的首个分派 ID>` 或 `direct:<会话>`。直接对话从 `sessions/get` 获取原工作树，任务从 `tasks/get` 获取共享目录和成员工作树。刷新重新解析标识，根失效时显示错误。同一页面内返回保留打开文件前的视图状态。

### 配置与会话异常处理

- 会话权限模式只显示运行中实例声明的候选。未提供候选、岗位限制或不支持切换时，可查看当前值和限制说明。
- 全局配置的记忆页逐组读取挂载。若文件未进入索引或读取失败，保留其他项目组的管理员候选，列出问题文件和修复入口。修复后可点「重新读取挂载」，全局配置草稿会保留。候选范围不完整时，保存前应核对共享块的其他挂载组。
- 选配成员技能时，无法读取的来源独立提示，已保存选择保留且不可编辑。健康来源仍可浏览和选配。全部失败时明确显示加载失败。
- 取消离开未保存配置时，浏览器回到原历史位置，再次后退仍可访问先前页面。
