# banzi 记忆系统

[Memory 正式设计](design.md)规定产品行为和验收条件。用户决定记什么、如何分块和何时发布。常规查阅由当前 Agent 完成，用户可自行归档，也可请本组管理员辅助整理。

## 按问题查阅

| 问题 | 规范与示例 |
|---|---|
| 如何选择、组织和挂载 Block | [四类 Block 与共享范围](design.md#storage) · [来源与 Git 分支隔离](blocks-and-git.md) · [配置实战](../playbook/memory-blocks.md) |
| 如何编写块说明 | [自包含说明](design.md#23-block-自包含) · [创建说明的 Skill](../../skills/banzi-create-memory-block/SKILL.md) |
| 如何查阅和关联知识 | [文字引用](design.md#reference) · [自动关联、分层读取与去重](design.md#recall) |
| 草稿如何提交、追溯和处理冲突 | [草稿格式](design.md#drafts) · [状态与留存](design.md#draft-lifecycle) · [条目版本](design.md#entry-version) · [三方合并与更新基线](design.md#baseline) |
| 如何发布、恢复和同步 | [审阅与归档](design.md#archive) · [同键恢复](design.md#restore) · [分支合并](blocks-and-git.md#git-merge) · [推送](blocks-and-git.md#git-push) |
| 如何配置或重载记忆管理员 | [项目角色](../architecture/config-and-skills.md#roles) · [管理员边界](design.md#curator) · [重载运行实例](../architecture/sessions-and-prompts.md#instance-reload) |
| 如何整理并核实一批问题 | [管理员会话](design.md#curator) · [手动 Dreaming 与普通任务](design.md#dreaming) · [权威快照](design.md#authority) |
| 如何使用工作台 | [交互规范](../ui/gui-spec.md#7-记忆与任务记录) · [管理员最大化](../ui/gui-spec.md#memory-curator) · [保留的 Demo](../ui/prototypes/memory-workbench.html) |
| 如何开发和验收 | [职责与交付范围](design.md#implementation) · [接口](../api/README.md#memory-target) · [事件](../api/event-model.md#memory-reference) · [需求与场景对照](../architecture/requirements.md#memory-requirements) |

<a id="versions"></a>
## 使用与接入

角色配置、提示词预览和按实例重载属于[目标设计](../api/README.md#role-api)。现有记忆功能以客户端协议 v39 为基线，参阅 [Web 操作手册](../ui/web-guide.md#memory-workbench)、[TOML 配置手册](../ops/configuration.md#记忆-memory)和[用户方法与工具](../api/README.md#memory-target)。工作台按组管理草稿，外部 Git 来源在本地归档后另行确认推送。
