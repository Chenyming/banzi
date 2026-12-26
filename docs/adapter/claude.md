# Claude Code 适配器设计

> 接口草案与动作映射已预留在 `src/engine/claude.rs`，适配器启动尚未启用。角色预览报告 `capability_unknown`，预留的工具、技能和外部 MCP 能力不列作可用项。

2026-12-26 在隔离配置目录核对了 Claude Code 2.1.309 的 `--version` 和 `--help`。帮助中列出 `--append-system-prompt`、`--input-format` 及 `--permission-mode`。本次未启动模型会话，以下接入计划仍待实际联调。

Claude Code 计划通过官方 headless `stream-json` 通道接入（`-p --input-format stream-json --output-format stream-json --permission-prompt-tool stdio`），或通过遵循[外置适配器协议 v4](protocol.md) 的边车对接 Claude Agent SDK。

## 设计约定

- **控制直连**：权限请求（`can_use_tool`）、提问、取消、换模型与内带 MCP 工具均通过同一控制通道收发，不启动独立 `banzi mcp` 进程。
- **目录与能力**：模型和 effort 目录仅在官方接口明确返回时发布；未知目录保持 `thinking_levels = null`，不按模型名称推断。切换模型时校验 `--effort` 并由设置应答返回权威状态。
- **目录共享与缓存**：接入后与 `config/models`、`sessions/models` 共用 `ModelCatalog` 的超时、请求合并、配置指纹缓存和重载失效规则。
