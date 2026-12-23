# agy 适配器设计

agy 通过官方 headless stream-json 接口接入，Rust 实现在 `src/engine/agy.rs`。适配器只翻译 agy 的流事件和控制命令，不把 agy 特有类型泄漏到编排层。

## 会话权限模式

`set_mode=false`。权限模式在启动时配置，会话期间只读显示，不提供切换列表。

## 模型目录与 effort

模型列表优先解析 `agy models` 的结构化输出。若该版本只返回 ID 和展示名，完整刷新不得为每个候选模型启动 `agy -p "/effort"`。只有用户选中具体模型并打开 effort 选择器时，才按需执行 `agy -p "/effort" --model <id> --output-format json`，结果由 `ModelCatalog` 缓存。

按需探测必须在空 `tempdir` 中执行，禁用工具、MCP、会话恢复和写入能力，不暴露项目工作区路径。单次探测和整个探测流程均有硬超时，整个预算为 8 秒。预算用尽时立即返回模型列表，将该模型的 `thinking_levels` 保持为未知，不阻塞模型选择。并发请求按模型配置指纹和 `auth_home` 合并。

agy 没有明确返回的上下文长度不得猜测。`thinking_levels` 使用通用协议的三态语义，未知和明确不支持必须区分。

## 状态同步

`session/set_model` 必须校验当前 effort。切换后旧 effort 无效时，适配器返回新模型默认 effort，或返回 `thinking: null`。前端只展示 daemon 返回的 `settings_changed`，不能单独清空下拉框。

详细协议字段见[通用适配器协议](protocol.md)。
