# external 适配器设计

`adapter = "external"` 用于自研 agent 和第三方边车。banzi 负责启动进程、限制 stdout 帧、转发 JSON-RPC 和清理进程组，外部程序实现 [`protocol.md`](protocol.md) 定义的通用协议。

## 接入要求

外部程序必须在 `initialize` 声明真实能力，并实现声明过的方法。stdout 只能发送单行 JSON-RPC 帧，日志写 stderr，单帧不超过 16MiB。会话只有一个进程一个会话，权限、提问和 banzi 工具调用都走同一条通道。

支持 `set_mode` 的程序可在 `session/start` 应答中返回 `permission_modes` 数组，以当前实例的实际可选范围为准。省略、格式错误或空列表时，Web 只读显示当前值。详见[启动应答](protocol.md)。

`models/list` 可以在 `initialize` 后调用。模型项使用 `ModelInfo` 的可选字段，`thinking_levels` 省略或为 `null` 表示未提供目录，空数组表示明确不支持推理。`auth_home` 只能使用 banzi 根据已保存配置推导的受信目录，外部程序不得将客户端任意路径当作凭据来源。

实现 `session/set_model` 时，必须在应答中返回因模型切换而改变的 `thinking`。旧值失效时返回默认值或 `thinking: null`，保证 daemon 和聊天界面使用同一状态。

自研 agent 接入前应运行 `banzi adapter-check`，并为真实输出添加契约测试。通用字段变化需要同步[协议文档](protocol.md)、`src/engine/external.rs`、`banzi fake-agent` 和客户端 API 文档。
