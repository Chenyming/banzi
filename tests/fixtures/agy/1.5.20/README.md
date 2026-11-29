# agy 1.5.20 真实协议录制 fixtures

- **环境**：Linux x86_64，`agy 1.5.20`，`--settings '{"modelProvider":"gemini"}'` + `GEMINI_API_KEY`，固定模型 `gemini-3.6-flash-low`。
- **脱敏**：所有工作目录路径替换为 `<WS>` / `<ADD_DIR>` / `<HOME>`，不包含任何 API Key 或账户信息。
- **文件说明**：
  - `multiturn-and-tools.ndjson`：`init`、`update_steps` 计划帧、`run_command` 命中 `--settings` `permissions.deny` 后的 `state: "ERROR"` 帧，以及 `finished_reason: "print_timeout"` 帧。
  - `resume.ndjson`：新进程带 `--conversation <id>` 恢复并流式（`ACTIVE` + `DONE` `text_delta`）回忆口令 `BANZI_RECALL_9081`。
  - `mcp-relay.ndjson`：`.agents/mcp_config.json` 注入本地 stdio MCP + `--settings` `permissions.allow: ["mcp(banzi/*)"]`，实测 `call_mcp_tool` 执行 `banzi_probe_echo` 并返回 `BANZI_MCP_TOOL_REPLY=BANZI_MCP_PASS_5566`。
  - `sigint-cancel.ndjson`：向运行中进程发送 `SIGINT`，输出 `status: "ERROR"` + `finished_reason: "interrupted"` 后进程退出。
