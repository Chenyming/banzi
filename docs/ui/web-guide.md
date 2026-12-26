# banzi Web 指挥台使用与接入架构

Web 前端位于同仓 `web/`（React 19 + TypeScript + Zustand），构建产物由 Cargo 嵌入 `banzi` 二进制中，由 daemon 直接提供静态页面与同源 `/ws` WebSocket 接口。

[GUI 设计规范](gui-spec.md) · [客户端协议 v39](../api/README.md) · [会话事件模型](../api/event-model.md)

升级时同步更新 daemon、前端资源和其他客户端。[记忆工作台](#memory-workbench)说明如何查阅、整理、归档与推送，[第 5 节](#memory-target)说明其协议接入。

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

### 2.2 资源游标隔离与状态合并

| 资源 | 订阅时机 | 游标类型 | 推送通知与同步方式 |
|---|---|---|---|
| `attention` | 连接就绪后常驻 | 独立持久通知 `cursor` | 先订阅缓冲 → `attention/list` → 按 `id` 合并 `attention/added` / `attention/resolved`（已解决状态优先；权限审批入口仅统计未决 `permission`） |
| `board` | 总览或导航可见 | 全局业务事件 `seq` | 收到 `board/updated`（≤1 次/秒）后防抖刷新 `board/get` |
| `task:<id>` | 打开对应任务页 | 全局业务事件 `seq` | 收到 `tasks/updated` 后刷新 `tasks/get` |
| `session:<id>` | 打开对应会话（工作台首次进入按需挂载） | 会话内 `seq` | 先订阅缓冲 → `sessions/get` + `sessions/history` → 丢弃 `seq <= last_seq` 的帧后顺序应用增量 |
| `memory_curator:<team>:<session>` | 管理员当前会话运行时 | 当前会话 `seq` | 首次从 0 订阅，重连从最后收到的序号继续。服务端拒绝越界游标时清空旧片段，点「重试」从 0 重新读取同一活动会话。已结束的会话无法恢复 |

- `sessions/history` 返回已合并快照（含 `tool_call_updated.origin`），不得作为增量二次追加。
- 增量事件通过 `requestAnimationFrame`（约 16ms）批量提交 Zustand store，控制高频流式输出的渲染开销。
- `workspace/browse`、`files/read`、`tasks/worktree_changes` 和 `tasks/worktree_status` 限制同页并发 ≤ 3，避免阻塞高优先级审批与发送。

---

## 3. 主要页面与操作指南

以下操作适用于 Web v39。侧栏底部可切换主题。收起侧栏后，仍可从图标栏进入总览、工作区文件、记忆工作台和配置。各页顶栏都有「权限审批」和「快速切换」（`⌘/Ctrl + K`），提问在对应会话内回答。

| 要做的事 | 操作路径 |
|---|---|
| 进入任务与会话 | 在项目组「任务与成员」中选任务。用「概览」查看进度，在[任务看板](gui-spec.md#task-board-review)派发与暂停。待核查投递从任务提示进入「工作台」处理。 |
| 查文件、提交与发布 | 从「工作区文件」或[任务工作区](gui-spec.md#independent-workspace)定位文件。在「改动」里选择文件提交到任务分支。发布成果需单独预览 `shared/` 到 `main/public/` 的目标。 |
| 继续已完成的任务 | 从原任务页[重开任务](gui-spec.md#reopen-task)。核对上轮结果和待核查投递，补充需求后发起对话或派卡。 |
| 运维项目 | 在[项目运维](gui-spec.md#project-team)检查引擎、重载、选配技能或提交项目资料。保存技能选择后先重载再同步。 |
| 修改配置 | 在 `#/config` 按路径筛选文件，再选分组。检查磁盘配置后，选择「仅保存」或「保存并生效」。独立编辑器使用 `banzi config`，运行中的服务需另行重载。 |

<a id="memory-workbench"></a>

### 3.1 记忆工作台

从总览的项目组卡片点「记忆」或「待审草稿」，可直接进入对应组。在任务、直接对话或工作区文件中点侧栏「记忆工作台」，会沿用当前项目组。也可从内嵌全局配置的「记忆」或已登记项目组的「基本与角色」进入。

从任务或直接对话进入后，点「返回原任务」或「返回原对话」继续原来的工作，未发送的输入会保留。切到其他项目组后，该入口暂时隐藏。窄屏下返回入口在「更多记忆操作」里。要同时看范围、列表、正文和管理员，可收起主侧栏，给工作台留出至少 `1110px` 宽度。

1. 核对顶栏项目组，选择「全部记忆」、块或「草稿收件箱」。输入编号、路径、关键词、`#标签` 或 `tag:标签`，点筛选按钮限定范围。选中「已丢弃的操作记录」后可按草稿编号、来源和丢弃时间筛选。翻页或切换筛选后返回，列表会恢复滚动位置，仍在结果中的已选条目会重新选中。手机上用返回按钮在范围、列表、正文和管理员之间切换。
2. 阅读区可看 Markdown、版本历史、关联与反向引用。用「复制引用」取得 `@memory:research/notes/a.md`。整块和目录引用只提供导航。普通会话和管理员对话中的「记忆参考」区分候选、已注入、已读取和不可用。
3. 在「管理记忆块」选择「登记自定义 Block」。只读目录填写路径，Git 填写仓库、分支和访问方式。保存全局登记后再保存本组挂载。首次挂载已登记的 Git 块会进入详情。已有分支先获取远端更新，可写的新分支需核对并确认初始化。说明和已启用的对象映射可从块详情核对。
4. 「写草稿」保存完整正文、私有依据和可选的公开依据。可以从会话选取消息，或明确要求普通成员按已有任务要求投稿。任务页「任务记忆」可按工作轮次选取报告、摘要和草稿。草稿、私有依据与对话只在本组保留。
5. 在收件箱对比正文、依据和基线。同一稿被他人改动时保留未保存编辑，刷新核对修订号。正式版本变化时打开「更新基线」，逐段选取或编辑合并结果。确认更新基线只更新草稿。废弃的条目可用「仅查看已废弃」筛选，再按原键恢复。
6. 「审核并归档」逐项核对共享组、发布文件、YAML、索引、差异、提交说明和身份。确认只写本地。外部 Git 分支在详情中另点「预览推送」。分叉时先预览合并，可选择单个原始冲突段请管理员协助。当前窗口按组和分支保留编辑，重新预览时须核对共同基线和两端版本。解决冲突后重新预览，再确认双亲提交。失败时核对本地状态，避免重复归档。
7. 需要协助时在项目组设置中配置[记忆管理员](../ops/configuration.md#memory-target)。可把选择加入对话，用「本轮管理员范围」分别缩小可读和可提议范围。单条、整块、目录或多选均可发起 Dreaming，核对排除项与版本后开始。停止会保留已入箱草稿。建议调查时，核对目标、引用与交付要求后确认创建一个普通任务。
8. 最大化、还原和折叠沿用当前对话。切换项目组分别保留未发输入和编辑，同一共享条目可继续阅读。「新会话」会结束并归档当前对话，未保存内容不再可用。写档失败时先核对原文件，再用「重新核对档案」。

模型与权限候选见[配置与会话异常处理](#配置与会话异常处理v39)，归档和推送结果见[记忆接口](../api/README.md#memory-target)。

### 页面定位与返回

- 内嵌全局配置使用 `#/config/%40global/<section>`，子页标识为 `basic`、`engines`、`agents`、`skills`、`mcp`、`memory`、`limits`。独立编辑器使用查询参数 `section`，保留原有连接片段。未完成的控件输入会阻止切页，离开有改动的文件时需要确认放弃。
- 文件定位使用 `#/files/<team>/<task 或 ->/<root>/<relative>`，各段独立编码。根标识为 `public`、`root:<名称>`、`task` 或 `direct:<会话>`。直接对话从 `sessions/get` 取 `cwd`，任务从 `tasks/get` 取 `task_dir`。刷新重新解析标识，根失效时显示错误。同一页面内返回保留原视图。

### 配置与会话异常处理（v39）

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
npm --prefix web run test:memory
npm --prefix web run test:e2e
```

---

<a id="memory-target"></a>

## 5. 记忆工作台接入

[GUI 规范](gui-spec.md#7-记忆与任务记录)定义交互，[记忆接口](../api/README.md#memory-target)定义服务端约束。入口位于 `web/src/pages/memory.tsx`，阅读、审阅、管理员、来源管理等组件在 `web/src/memory/`。

| 接入点 | Web 实现与联调 |
|---|---|
| 视图与请求 | 按服务端、项目组和当前会话隔离输入、选中项和订阅。切组或换会话后丢弃旧请求的迟到响应。范围变更时重新校验共享条目的阅读位置、挂载与可用操作。 |
| 管理员窗口 | 折叠、最大化与还原复用组件和订阅。发送、停止、新建绑定预期会话，重连只重订仍活动的会话。首次发送时若只发送了核准部分，原稿绑定实际接收会话。状态刷新失败可继续编辑，重试核对会话后才能发送。正常新建等待服务端旧会话写档回执。管理员对话不进浏览器持久缓存和通用历史。 |
| 引用与投递 | 保留用户确认的原文，受限引用退回编辑区。按会话与序号合并 [`memory_reference` 事件](../api/event-model.md#memory-reference)，过滤重放帧，保留每次实际工具读取。 |
| 草稿与归档 | 按组和草稿 ID 定位，编辑与丢弃携带 `expected_revision`。清空适用范围或公开依据后，归档预览会移除对应的 YAML 字段。过期时展示[三方合并](../memory/design.md#baseline)，用户确认更新基线后重新预览。归档只提交用户核对的 `preview_token`，逐项展示结果。敏感匹配不阻断、不增加确认。 |
| 版本与来源 | 分开显示正式条目的「已废弃」和草稿的「已采纳」。前者支持同键恢复，后者通过本组正式版本查原稿。丢弃子稿不自动关闭源稿。 |
| Git 分支 | 分开显示 `archived`、`push_state` 和 `sync_state`。分叉时联调[合并预览与确认](../memory/blocks-and-git.md#git-merge)，推送单独确认。 |
| 手动 Dreaming | 同一次确认沿用 `request_id`，停止时传回本批 ID。忙时不排队，切换会话不迁移进度。中断后核对已入箱草稿，不在浏览器保存待恢复清单。 |
| 批量调查 | 用户在管理员对话中确认整批目标后只提交一次 `tasks/create`。按来源任务和工作轮次定位交付的草稿。 |

联调范围见[模块职责](../memory/design.md#implementation)和[验收场景](../memory/design.md#tests)。
