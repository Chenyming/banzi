# fake 适配器设计

`fake` 是测试和 Web 联调使用的确定性适配器，Rust 实现在 `src/engine/fake.rs`，不会连接真实模型。它实现最小会话、取消、工具和模型目录能力，用于 `tests/walking_skeleton.rs`、`tests/external_adapter.rs` 以及前端验收。

fake 的模型目录必须覆盖 `ModelInfo` 的三态 `thinking_levels` 语义，并测试模型切换后设置应答会清除或回退无效推理级别。它不能被用来推断其他适配器的能力。协议字段与外置参考程序 `banzi fake-agent` 的约定见[通用适配器协议](protocol.md)。

内置 `fake` 与 `banzi fake-agent` 均提供 `default`、`strict`、`plan` 会话候选，用于验证客户端仅展示运行实例提供的模式。外置参考程序在 `session/start` 应答中携带 `permission_modes`。

向外置 `banzi fake-agent` 发送 `/usage` 可验证用量统计。输入 1,500,000 包含 500,000 缓存读取，输出 200,000 包含 80,000 推理。按[统一参考价](../api/event-model.md#33-计划设置与用量)折算为 $2.05，应答中的模拟费用 $0.01 单独保留。
