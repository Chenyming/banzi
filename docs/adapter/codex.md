# Codex 适配器设计

Codex 使用官方 app-server JSON-RPC over stdio，由 `src/engine/codex.rs` 翻译为 banzi 的 `EngineAdapter` 和 `EngineSession`。Codex 特有的请求、通知和类型只出现在该适配器内部，上游只依赖 `Capabilities`、`SessionSpec` 和统一事件。

## 能力边界

适配器通过 `initialize` 声明取消、换模型、换 reasoning、恢复和工具投递能力。权限请求与 dynamic tools 走 Codex 官方 app-server 通道。Codex 不支持的能力必须填 `false`，banzi 不在上游补做。

## 会话权限模式

普通实例提供 `read-only`、`workspace-write`、`danger-full-access` 三个候选。设置时接受 `full-access` 作为最后一项的别名，生效值使用规范名称。禁止编辑的岗位强制只读，返回空列表并拒绝切换到写入模式。仅包含只读附加目录不会自动收紧已有权限。

2026-12-24 使用 Codex CLI 0.179.0 的本地 app-server 实测启动、切换与岗位限制，未发送模型请求。普通实例同时附加一个只读目录和一个可写目录时，`thread/start` 返回 `dangerFullAccess` 与 `never`。禁止编辑的岗位返回 `readOnly` 与 `untrusted`。目录清单表达授权意图，不能据此承诺隔离任务目录、只读公共文件或阻止 Shell 访问。可用 `cargo test --test codex_live codex_default_permissions_and_per_session_settings -- --ignored --exact` 复核。

## 原生记忆隔离

启用默认的 `memory.isolate_native` 时，适配器在实例独立的 `config.toml` 中将 `features.memories`、`memories.generate_memories` 和 `memories.use_memories` 设为 `false`。启动时再次校验 `options`，拒绝用点分键或嵌套表覆盖约束。项目组的 [Memory 挂载范围](../memory/design.md#storage)和逐轮参考由 daemon 单独核对。

2026-12-25 用本机 Codex CLI 0.179.0 运行 `codex_default_permissions_and_per_session_settings`，在启用隔离的临时目录中验证 app-server 启动、设置切换和岗位权限。`native_memory_isolation_rejects_flat_and_nested_overrides` 验证点分键和嵌套表都不能重新打开原生记忆。这两项均不发送模型请求。真实模型在恢复会话和切换模式后的原生记忆行为需另行运行 `luna_native_memory_isolation_survives_options_resume_and_mode_change` 核对。

## 模型目录

模型目录使用 app-server 的 `model/list`。解析器保留模型 ID、展示名、`supportedReasoningEfforts` 和默认 reasoning effort。上下文长度和输出上限只有在 Codex 明确返回时才填，缺失表示未知。`thinking_levels` 采用[通用协议](protocol.md)的三态语义。

`config/models` 与 `sessions/models` 共用 `ModelCatalog`。缓存键包含完整引擎配置指纹和解析后的 `auth_home`，daemon 重载配置后失效旧缓存。切换模型时，若当前 reasoning 不被新模型支持，适配器在 `session/set_model` 应答中返回默认 effort，或返回 `thinking: null`，确保 daemon 状态和界面一致。

## 对话界面

聊天界面使用模型和 reasoning 下拉列表。目录缺失时显示未知状态，不能按模型名称猜测上下文或 effort。当前模型不在目录时保留为不可用值，等待用户选择目录中的模型。

详细字段和 JSON-RPC 方法见[通用适配器协议](protocol.md)。
