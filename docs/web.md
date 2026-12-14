# Banzi Web

Web 指挥台实现 [GUI 规范 v0.15](gui-spec.md) 的总览、待处理、实时会话、任务控制面板和文件浏览。浏览器通过同源 `/ws` 直接连接 daemon 的 [banzi 协议](api/README.md)。

## 使用内置 Web

部署时复制 `banzi` 可执行文件并准备项目配置。启动 `banzi serve` 后，在本机打开 `http://127.0.0.1:8765/`。用以下命令生成设备链接并粘贴到页面，浏览器会连接同一端口的 `/ws`。

```sh
banzi devices add web --url ws://127.0.0.1:8765/ws
```

通过 HTTPS 域名访问时，反向代理将页面、资源和 WebSocket 转发到同一个 daemon 端口，设备链接使用该域名的 `wss://…/ws` 地址。[代理配置](web-backend.md#2-反向代理与安全部署设计)

## 构建与本地开发

从仓库根目录运行。构建完整的 banzi 需要 Node.js 22.19.0 或更新版本、npm 和 Python 3。Cargo 在自己的构建目录内运行 Vite，将产物嵌入二进制。修改页面后重新编译即可得到新版。

```sh
npm --prefix web ci
npm --prefix adapters/banzi-pi ci
cargo build --locked
```

开发时可另开终端运行 `npm --prefix web run dev` 使用 Vite 热更新。在 daemon 端执行 `banzi devices add web-dev --url ws://127.0.0.1:5173/ws`，端口与 Vite 打印的地址一致。`BANZI_WS_TARGET` 可覆盖 Vite 的代理目标，默认值是 `ws://127.0.0.1:8765`。

Web 支持桌面、窄屏与折叠屏布局，提供添加至主屏幕的应用清单。每个浏览器标签页连接当前站点的 daemon。

## 操作说明

- 总览页置顶展示待处理项。其他页面从工具栏的「待处理」进入；会话里的裁决卡与全局待处理实时同步。
- 任务包含「概览」「Agents」「文件」「改动」「时间线」。在「概览 → 任务编排」编辑草稿、设置前置卡片和输入、发布或设置暂停点。卡片显示已绑定的分派、选人理由及历史版本。执行成员在概览可查看，superagent 和各执行成员的对话在 Agents 可平铺或单独聚焦。
- 消息用 `⌘/Ctrl + Enter` 或发送按钮提交，`Enter` 换行。会话草稿按服务器和会话 ID 保存在当前浏览器。历史分页和流式增量使用独立的会话游标。
- 已完成的成员分派仍可从改动行提交批注。提交时续接符合条件的原分派，批注携带 `file:line`。合并后前端读取任务状态，核对哪些分支已合并。
- Team 的根目录、初始化命令与成员配置由服务器 TOML 管理。模型和权限控件按会话能力显示。协议 v9 提供当前设置值，支持切换时可输入目标值。回复级原生 Fork 需新增协议接口。

## 复测

```sh
npm --prefix web test
npm --prefix web run build
```

端到端测试用浏览器访问独立 daemon 提供的内置页面，并通过 fake 引擎运行任务。先运行 `cargo build`，再执行以下命令。

```sh
npm --prefix web exec -- playwright install chromium
npm --prefix web run test:e2e
```

可用 `BANZI_WEB_CHROMIUM` 指定已安装的 Chromium，`BANZI_WEB_TEST_BIN` 指定 daemon，`BANZI_WEB_TEST_TMP` 指定临时目录，`BANZI_WEB_SCREENSHOTS` 指定截图目录。另行运行 `npm --prefix web run build` 后，设置 `BANZI_WEB_PREVIEW=1` 可测试 Vite 提供的 `web/dist/`。测试会创建并清理自己的隔离数据目录。
