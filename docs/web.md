# Banzi Web

Web 指挥台实现 [GUI 规范 v0.15](gui-spec.md) 的总览、待处理、实时会话、任务控制面板和文件浏览。浏览器通过同源 `/ws` 直接连接 daemon 的 [v9 协议](api/README.md)。

## 本地启动

需要 Node.js 20.19+（20.x）或 22.12+。从 Banzi 仓库根目录运行：

```sh
cargo build
npm --prefix web ci
npm --prefix web run dev
```

在另一终端启动已配置 Team 的 daemon，生成浏览器设备链接：

```sh
target/debug/banzi serve
target/debug/banzi devices add web --url ws://127.0.0.1:5173/ws
```

打开 Vite 打印的地址，粘贴 `banzi://add?…`，也可在手动输入区填写设备令牌。设备链接的地址须与页面的域名、端口和 `/ws` 路径一致。若 Vite 使用了其他端口，生成链接时使用该端口。Vite 默认将 `/ws` 转发至 `127.0.0.1:8765`，可通过 `BANZI_WS_TARGET` 环境变量指定 daemon 的监听地址。

## 构建与部署

```sh
npm --prefix web run build
```

反向代理托管 `web/dist/`，同一域名的 `/ws` 转发至 daemon 的回环监听地址。浏览器从 HTTPS 页面自动使用 WSS。Nginx、Caddy、Origin 校验与长连接配置见 [接入架构](web-backend.md#2-反向代理与安全部署设计)。

Web 支持桌面、窄屏与折叠屏布局，提供添加至主屏幕的应用清单。每个浏览器标签页连接当前站点的 daemon。

## 操作说明

- 总览页置顶展示待处理项。其他页面从工具栏的「待处理」进入；会话里的裁决卡与全局待处理实时同步。
- 任务包含「概览」「Agents」「文件」「改动」「时间线」。执行成员在概览可查看，superagent 和各执行成员的对话在 Agents 可平铺或单独聚焦。
- 消息用 `⌘/Ctrl + Enter` 或发送按钮提交，`Enter` 换行。会话草稿按服务器和会话 ID 保存在当前浏览器。历史分页和流式增量使用独立的会话游标。
- 已完成的成员分派仍可从改动行提交批注。提交时续接符合条件的原分派，批注携带 `file:line`。合并后前端读取任务状态，核对哪些分支已合并。
- Team 的根目录、初始化命令与成员配置由服务器 TOML 管理。模型和权限控件按会话能力显示。协议 v9 提供当前设置值，支持切换时可输入目标值。回复级原生 Fork 需新增协议接口。

## 复测

```sh
npm --prefix web test
npm --prefix web run build
```

端到端测试启动独立的 daemon、fake 引擎和 Vite。先运行 `cargo build`，再执行：

```sh
npm --prefix web exec -- playwright install chromium
npm --prefix web run test:e2e
```

可用 `BANZI_WEB_CHROMIUM` 指定已安装的 Chromium，`BANZI_WEB_TEST_BIN` 指定 daemon，`BANZI_WEB_TEST_TMP` 指定临时目录，`BANZI_WEB_SCREENSHOTS` 指定截图目录。设置 `BANZI_WEB_PREVIEW=1` 可测试已构建的静态产物。测试会创建并清理自己的隔离数据目录。
