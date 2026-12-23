# banzi Web 指挥台使用与接入架构

Web 前端位于同仓 `web/`（React 19 + TypeScript + Zustand），构建产物由 Cargo 嵌入 `banzi` 二进制中，由 daemon 直接提供静态页面与同源 `/ws` WebSocket 接口。

相关规范：[GUI 设计规范](gui-spec.md) · [客户端协议 v35](../api/README.md) · [会话事件模型](../api/event-model.md)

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
| `attention` | 连接就绪后常驻 | 独立持久通知 `cursor` | 先订阅缓冲 → `attention/list` → 合并 `attention/added` / `attention/resolved` |
| `board` | 总览或导航可见 | 全局业务事件 `seq` | 收到 `board/updated`（≤1 次/秒）后防抖刷新 `board/get` |
| `task:<id>` | 打开对应任务页 | 全局业务事件 `seq` | 收到 `tasks/updated` 后刷新 `tasks/get` |
| `session:<id>` | 打开对应会话 | 会话内 `seq` | 先订阅缓冲 → `sessions/get` + `sessions/history` → 丢弃 `seq <= last_seq` 的帧后顺序应用增量 |

- `sessions/history` 返回已合并快照（含 `tool_call_updated.origin`），不得作为增量二次追加。
- 增量事件通过 `requestAnimationFrame`（约 16ms）批量提交 Zustand store，控制高频流式输出的渲染开销。
- `workspace/browse`、`files/read`、`tasks/diff` 限制同页并发 ≤ 3，避免阻塞高优先级审批与发送。

---

## 3. 主要页面与操作指南

- **单层顶栏与双态侧栏**：全局采用 `48px` 单层紧凑顶栏（合并快捷切换 `⌘K` 与全局待处理入口）和双态侧栏（收起时保留 `52px` 图标导航轨，支持直接切换页面与查看待办角标）；全站所有枚举单选与上下文切换统一使用自定义浮层选择器 `Picker`（不混用浏览器原生 `<select>`）。
- **任务页**：固定顶栏展示项目组、任务名、状态、累计花费与常驻「审批」入口（隐藏内部数字代号与投递编号，以可读送达状态呈现）。概览区上方为驱动切换控制条、Agent 状态卡片与直接输入舱（支持休眠唤醒、无分派对话及紧凑型模型/思考强度 `Picker`），下方默认纵排状态列并支持切换带时间刻度的甘特图；看板支持全板/单卡暂停、仅此卡继续与排队编辑。
- **工作区文件与任务工作台**：「工作区文件」（`#/files`）默认首项挂载项目组受管业务仓库只读检出树（`@repo · <branch>`），其后列出已登记外部目录 `roots`（即使未配外部 `roots` 也可直接浏览仓库代码）。任务「工作台」上半区按成员工作树、受管仓库基准、任务共享目录与外部目录分组浏览，下半区为 Agent 侧栏与多会话分屏，支持两级独立全屏（`Esc` 逐层退出）。
- **改动与提交**：「提交全部」逐个预览成员工作树（自动跳过非文本新增/修改文件）并核对版本后逐项提交；项目组页「项目运维」分区提供引擎健康自检、位置级技能选配/同步与提议审核、提示词拼装预览，以及「提交项目资料」（单独提交 `banzi/meta` 分支中除 `memory/` 外的变更）。
- **记忆工作台（`#/memory`）**：按项目组筛选有效块，提供「全部记忆」「草稿收件箱」「来源复核」「管理记忆块」四个页签。「全部记忆」使用**单一复合搜索框**同时支持全文/键名检索与 `#标签`（或 `tag:标签`）精确筛选，未输入任何条件时默认按更新时间倒序展示全部有效记忆（区分空库初始引导与搜索无匹配态）；「草稿收件箱」采用左草稿列表 + 右差异对照与归档编辑双栏工作台；保存本地修订与推送 Git 远端分开确认。
- **内嵌配置工作区（`#/config`）**：全宽铺满右侧可用空间，左侧文件树与右侧表单区各自独立纵向滚动（消除双顶栏、`1080px` 窄框留白与长卡片列表无法滚动问题）。表单采用清爽纯中文命名（无冗余 TOML 键名后缀与废弃字段说明），完整支持具名 Git 技能源 `[skill_sources]` 与项目组位置级技能配置；保存操作按状态精简为「保存并生效」与「仅保存」（无草稿时为「重载生效」），与独立离线 `banzi config` 共享同一后端文件服务。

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
