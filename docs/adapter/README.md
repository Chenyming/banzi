# banzi 适配器文档

本目录集中描述 banzi 与各类 agent 适配器的协议、能力和实现边界。

| 文档 | 内容 |
|---|---|
| [通用协议](protocol.md) | stdio JSON-RPC、能力声明、模型目录、会话控制和统一事件 |
| [Pi](pi.md) | Pi SDK TypeScript 边车的配置、工具授权、模型目录和验收 |
| [Claude Code](claude.md) | Claude Code headless 适配器与控制通道 |
| [Codex](codex.md) | Codex app-server 适配器和模型/reasoning 目录 |
| [agy](agy.md) | Antigravity CLI 适配器、effort 查询和安全边界 |
| [external](external.md) | 自研 agent 与第三方边车接入通用协议的实现要求 |
| [fake](fake.md) | 测试适配器与参考程序的最小能力 |

所有适配器都通过 `engine::Capabilities` 向上游声明能力。上游按能力和协议字段降级，不按引擎名称分支。模型目录由 `ModelCatalog` 统一缓存和超时，详情见[通用协议](protocol.md)与[Pi 设计](pi.md)的模型目录章节。

[Memory 目标设计下的会话边界](protocol.md#memory-target)说明如何传递记忆参考、限制管理员工具及避免恢复旧上下文。各适配器的现行实测记录仍按对应版本查阅。
