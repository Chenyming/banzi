# banzi 客户端与界面体系

banzi 核心与服务端完全独立，客户端通过自研的 [banzi 协议 v37](../api/README.md)（或经 `banzi acp` 做单向 ACP v1 投影）接入同一套编排与会话能力。

## 1. 客户端定位

| 客户端 | 接入方式 | 职责范围 |
|---|---|---|
| **Web 指挥台** | daemon 内嵌 SPA，同源 `/ws` WebSocket | 跨项目权限审批、三栏任务概览与任务看板、分屏工作台、全局工作区文件定位（含公共资料、任务工作文件与档案）、任务重开、手动提交与成果发布、记忆工作台、[项目组与技能运维](gui-spec.md#project-team)、[按页签分组的单列配置表单](gui-spec.md#config-editor) |
| **CLI (`banzi`)** | 本机 Unix socket（NDJSON） | 完整服务端管理（`serve` / `restart` / `reload`）、设备管理、配置校验、任务与分派编排、待办应答、诊断查询（支持 `--json` 脚本输出） |
| **独立配置编辑器 (`banzi config`)** | 本机回环临时 HTTP 服务 | 无需启动 daemon 即可编辑全局/项目组/模板 TOML 与校验磁盘配置 |
| **ACP 编辑器 (`banzi acp`)** | stdio ACP v1 桥接 | 编辑器内会话子集投影：发起任务对话或与成员直连对话、审批与提问；不支持看板管理、成果发布与记忆审阅 |
| **独立客户端（如移动端 App）** | WebSocket `banzi` 协议 v37 | 按协议文档实现，支持多服务端档案聚合与 `ntfy` 通知跳转 |

## 2. 子目录文档

| 文档 | 内容 |
|---|---|
| [GUI 设计规范](gui-spec.md) | 信息架构、页面导航、任务概览与看板、会话流交互、工作区操作、配置与记忆工作台视觉规范 |
| [Web 指挥台与后端接入](web-guide.md) | 内置 Web 使用、开发调试、反向代理（Nginx/Caddy）、防雪崩重连、四类游标同步引擎及接口映射 |
| [离线交互原型](prototypes/task-desk.html) | 任务工作台（`task-desk.html`）、记忆工作台（`memory-desk.html`）及视觉方向 A（`banzi-gui-direction-a.html`）可交互参考原型 |
