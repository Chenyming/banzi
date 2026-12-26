# Codex 适配器设计

Codex 使用官方 app-server JSON-RPC over stdio，由 `src/engine/codex.rs` 翻译为 banzi 的 `EngineAdapter` 和 `EngineSession`。Codex 特有的请求、通知和类型只出现在该适配器内部，上游只依赖 `Capabilities`、`SessionSpec` 和统一事件。

## 能力边界

适配器通过 `initialize` 声明取消、换模型、换 reasoning、恢复和工具投递能力。权限请求与 dynamic tools 走 Codex 官方 app-server 通道。Codex 不支持的能力必须填 `false`，banzi 不在上游补做。

## Token 与费用

2026-12-26 在隔离的 `CODEX_HOME` 用 Codex CLI 0.179.0 的 app-server 和本地固定 Responses 响应实测。一次动态工具调用产生两次 `thread/tokenUsage/updated`。两次 `last` 的输入和输出分别为 100 / 10 和 200 / 20，第二次 `total` 为 300 / 30。下一轮 `last` 为 300 / 30，`total` 为 600 / 60。未收到美元费用，`reports_cost=false`。

`last` 表示最近一次模型请求。以本轮第一份 `total - last` 为基线，后续从 `total` 扣除基线，分别计算输入、输出、缓存读取和推理计数。重复快照不会多算。`context_used` 取 `last.totalTokens`，`context_window` 取 `modelContextWindow`。本例第一轮最后的窗口占用为 220 / 7782。恢复线程时，在 `turn/started` 前收到的旧轮统计只更新累计值。

输入已包含缓存读取，适配器设置 `input_includes_cache_read=true`。上述实测每轮输入 300（含 75 缓存读取）、输出 30（含 9 推理）。按[统一参考价](../api/event-model.md#33-计划设置与用量)计算，每轮折算 $0.0003825，第二轮结束时会话累计折算 $0.000765。

## 会话权限模式

普通实例提供 `read-only`、`workspace-write`、`danger-full-access` 三个候选。设置时接受 `full-access` 作为最后一项的别名，生效值使用规范名称。禁止编辑的岗位强制只读，返回空列表并拒绝切换到写入模式。仅包含只读附加目录不会自动收紧已有权限。

2026-12-24 使用 Codex CLI 0.179.0 的本地 app-server 实测启动、切换与岗位限制，未发送模型请求。普通实例同时附加一个只读目录和一个可写目录时，`thread/start` 返回 `dangerFullAccess` 与 `never`。禁止编辑的岗位返回 `readOnly` 与 `untrusted`。目录清单表达授权意图，不能据此承诺隔离任务目录、只读公共文件或阻止 Shell 访问。可用 `cargo test --test codex_live codex_default_permissions_and_per_session_settings -- --ignored --exact` 复核。

岗位限制在 `thread/start` 和 `thread/resume` 之前统一检查。禁委派关闭 `features.multi_agent`，禁编辑或禁 Shell 关闭 `features.code_mode` 和 `features.plugins`，禁执行或禁用 Shell 工具同时关闭 `features.shell_tool`。禁读将 `web_search` 固定为 `disabled`。点分键和嵌套表只接受符合限制的值，冲突时返回配置错误，保留其他选项。只读沙箱仍由岗位强制设置。

2026-12-26 用 Codex CLI 0.179.0 复测了带队人禁用 Shell 和委派的嵌套配置，正常完成会话启动及只读模式检查。`restricted_options_are_unambiguous_in_both_forms` 覆盖适配器对冲突值的拒绝。测试未向模型发送请求。

## 原生记忆隔离

启用默认的 `memory.isolate_native` 时，适配器在实例独立的 `config.toml` 中将 `features.memories`、`memories.generate_memories` 和 `memories.use_memories` 设为 `false`。启动时再次校验 `options`，拒绝用点分键或嵌套表覆盖约束。项目组的 [Memory 挂载范围](../memory/design.md#storage)和逐轮参考由 daemon 单独核对。

2026-12-25 用本机 Codex CLI 0.179.0 运行 `codex_default_permissions_and_per_session_settings`，在启用隔离的临时目录中验证 app-server 启动、设置切换和岗位权限。`native_memory_isolation_rejects_flat_and_nested_overrides` 验证点分键和嵌套表都不能重新打开原生记忆。这两项均不发送模型请求。真实模型在恢复会话和切换模式后的原生记忆行为需另行运行 `luna_native_memory_isolation_survives_options_resume_and_mode_change` 核对。

## 原生技能

宿主把本次选定的只读副本传给适配器。适配器准备实例目录时更新 `skills/` 下的链接，启动前通过 `skills/list` 核对包的真实路径，按本次清单设置启用状态。带队人保持原生读写和执行限制。取消授权后已经运行的实例仍可能保留原生目录，要使其换用新清单须主动重载。

2026-12-26 使用 Codex CLI 0.179.0 的本机 app-server，在隔离目录中执行 `cargo test --test codex_live codex_native_skills_follow_the_pinned_directory_across_fresh_starts -- --ignored --exact`。同一带队人运行目录先后加载两份同名技能，再清空清单，三次 `skills/list` 返回的该技能路径分别指向第一份、第二份和无匹配项。同时复验了上面的权限与会话设置测试。两项均不调用模型。

## 模型目录

模型目录使用 app-server 的 `model/list`。解析器保留模型 ID、展示名、`supportedReasoningEfforts` 和默认 reasoning effort。上下文长度和输出上限只有在 Codex 明确返回时才填，缺失表示未知。`thinking_levels` 采用[通用协议](protocol.md)的三态语义。

`config/models` 用磁盘上的引擎和已保存角色查询，`sessions/models` 用运行实例的启动快照查询。两者各自使用对应的 `auth_home` 和角色参数，遵循[模型查询范围](../api/README.md#role-models)。切换模型时，若当前 reasoning 不被新模型支持，适配器在 `session/set_model` 应答中返回默认 effort，或返回 `thinking: null`，确保 daemon 状态和界面一致。

## 对话界面

聊天界面使用模型和 reasoning 下拉列表。目录缺失时显示未知状态，不能按模型名称猜测上下文或 effort。当前模型不在目录时保留为不可用值，等待用户选择目录中的模型。

详细字段和 JSON-RPC 方法见[通用适配器协议](protocol.md)。
