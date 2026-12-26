# banzi 客户端与界面体系

[GUI 设计规范](gui-spec.md)定义页面、交互和验收条件。[Web 使用手册](web-guide.md)说明部署、操作与接入方法。客户端直接使用 [banzi 协议 v39](../api/README.md)，编辑器还可通过 `banzi acp` 接入。

> **设计状态**　[项目工作区](gui-spec.md#project-workspace)和[项目角色、技能库与重载](../architecture/config-and-skills.md#roles)已定稿。新导航、[工作树查询](../api/README.md#project-worktrees)和[角色接口](../api/README.md#role-api)尚待实现。

## 1. 客户端定位

| 客户端 | 接入方式 | 职责范围 |
|---|---|---|
| **Web 指挥台** | daemon 内嵌 SPA，同源 `/ws` WebSocket | 项目与任务管理、角色管理、技能库、实例重载、引擎权限审批、分屏会话、[项目工作区](gui-spec.md#project-workspace)、成果发布、记忆工作台与[配置编辑](gui-spec.md#config-editor) |
| **CLI (`banzi`)** | 本机 Unix socket（NDJSON） | 管理服务和设备、校验配置、编排任务、应答待办、查询诊断信息，支持 `--json` 脚本输出 |
| **独立配置编辑器 (`banzi config`)** | 本机回环临时 HTTP 服务 | 无需启动 daemon 即可编辑全局、项目组角色和模板 TOML，校验磁盘配置。在 Web 指挥台管理运行实例 |
| **ACP 编辑器 (`banzi acp`)** | stdio ACP v1 桥接 | 发起任务对话或直接对话、审批与提问。看板管理、成果发布与记忆审阅请用 Web |
| **独立客户端（如移动端 App）** | WebSocket `banzi` 协议 v39 | 按协议实现，可聚合多个服务端档案并处理 `ntfy` 通知跳转 |

## 2. 从项目进入工作区和设置

[项目页](gui-spec.md#project-team)保留「任务与成员」「工作区」「角色管理」三个页签。页眉提供「记忆工作台」「项目设置」「新建任务」。全局侧栏不再单列文件页，原「项目运维」页签移除。

| 操作 | 入口 |
|---|---|
| 核对分支、路径、最近提交与未提交改动 | 项目 → [工作区 → 工作树](web-guide.md#project-workspace)。任务行可直达对应任务的「改动」页 |
| 查看公共资料、任务文件、直接对话文件与外部源码 | 项目 → [工作区 → 文件浏览](gui-spec.md#project-workspace)。任务内也可原地浏览 |
| 编辑规则、提交资料 | [项目设置 → 项目规则](gui-spec.md#project-rules)单独保存。提交从资料工作树发起，正式记忆另走记忆工作台 |
| 检查配置和引擎、重读服务配置 | 在[全局配置](gui-spec.md#config-editor)检查磁盘配置，在「引擎」下检查服务已加载的引擎。总览和全局配置均可重读，异常项目可直接修复 |

## 3. 记忆工作台

- 使用步骤见 [Web 操作手册](web-guide.md#memory-workbench)。
- 开发和验收时，请查看[记忆工作台交互规范](gui-spec.md#7-记忆与任务记录)、[模块职责](../memory/design.md#implementation)与 [Web 接入要求](web-guide.md#memory-target)。

## 4. 项目角色与技能库

| 操作 | 路径与交互规范 | Web 操作说明 |
|---|---|---|
| 配置角色 | [项目 → 角色管理](gui-spec.md#role-management) · [组合提示词预览](gui-spec.md#role-preview) | [配置与保存](web-guide.md#role-management) |
| 导入和查看技能 | [全局配置 → 技能库](gui-spec.md#skill-library) | [更新来源与角色选用](web-guide.md#skill-library) |
| 应用变更或清空上下文 | [项目角色、任务成员、会话三个入口](gui-spec.md#role-reload) | [查看差异和重载结果](web-guide.md#role-reload) |

## 5. 离线原型

离线示例和现有截图只用于参考布局，项目导航、工作区、角色配置、技能库和重载以 [GUI 规范](gui-spec.md)为准。

| 原型 | 用途 |
|---|---|
| [任务工作台](prototypes/task-desk.html) | 查看工作台的页面组织和操作示例。任务概览与看板以 [GUI 规范](gui-spec.md#task-board-review)为准。 |
| [项目组记忆工作台](prototypes/memory-workbench.html) | 用示例数据体验本组管理员、独立草稿箱和跨组共享条目。刷新后重置，不连接 daemon。截图和原型与正式设计的差异见[记忆工作台规范](gui-spec.md#7-记忆与任务记录)。 |
