# banzi 客户端与界面体系

[GUI 设计规范](gui-spec.md)定义页面、交互和验收条件。[Web 使用手册](web-guide.md)说明当前部署、操作与接入方法。客户端直接使用 [banzi 协议 v37](../api/README.md)，编辑器还可通过 `banzi acp` 接入。

## 1. 客户端定位

| 客户端 | 接入方式 | 职责范围 |
|---|---|---|
| **Web 指挥台** | daemon 内嵌 SPA，同源 `/ws` WebSocket | 项目与任务管理、引擎权限审批、分屏会话、文件与改动、成果发布、记忆工作台、[项目运维](gui-spec.md#project-team)与[配置编辑](gui-spec.md#config-editor) |
| **CLI (`banzi`)** | 本机 Unix socket（NDJSON） | 管理服务和设备、校验配置、编排任务、应答待办、查询诊断信息，支持 `--json` 脚本输出 |
| **独立配置编辑器 (`banzi config`)** | 本机回环临时 HTTP 服务 | 无需启动 daemon 即可编辑全局、项目组和模板 TOML，校验磁盘配置 |
| **ACP 编辑器 (`banzi acp`)** | stdio ACP v1 桥接 | 发起任务对话或直接对话、审批与提问。看板管理、成果发布与记忆审阅请用 Web |
| **独立客户端（如移动端 App）** | WebSocket `banzi` 协议 v37 | 按协议实现，可聚合多个服务端档案并处理 `ntfy` 通知跳转 |

## 2. 记忆工作台的版本边界

- 运行现有版本时，请查看 [Web v37 操作](web-guide.md#memory-v37)。
- 开发和验收新版时，请查看[记忆工作台交互规范](gui-spec.md#7-记忆与任务记录)、[实现差异](../memory/design.md#implementation)与 [Web 接入要求](web-guide.md#memory-target)。

## 3. 离线原型

| 原型 | 用途 |
|---|---|
| [任务工作台](prototypes/task-desk.html) | 查看工作台的页面组织和操作示例。任务概览与看板以 [GUI 规范](gui-spec.md#task-board-review)为准。 |
| [项目组记忆工作台](prototypes/memory-workbench.html) | 用示例数据体验本组管理员、独立草稿箱和跨组共享条目。刷新后重置，不连接 daemon。截图和原型与正式设计的差异见[记忆工作台规范](gui-spec.md#7-记忆与任务记录)。 |
