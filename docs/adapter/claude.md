# Claude Code 适配器设计

Claude Code 通过 headless `stream-json` 通道接入，Rust 实现在 `src/engine/claude.rs`。适配器负责把控制消息、权限请求和流式事件翻译为 banzi 统一类型。

Claude Code 的模型和 effort 目录只有在官方接口明确返回时才发布。未知目录保持 `thinking_levels = null`，不能按模型名称推断。切换模型后由适配器校验 `--effort`，返回默认值或 `thinking: null`，daemon 以设置应答作为状态权威。

模型查询与 `config/models`、`sessions/models` 共用 `ModelCatalog` 的超时、请求合并、配置指纹缓存和重载失效规则。具体字段与会话控制见[通用适配器协议](protocol.md)。
