# banzi 工作约定

banzi 是自托管的智能体管理系统,Codex 主链路已实现,正在补齐全部验收。

## 先读

1. `docs/HANDOFF.md`:骨架的设计要点、目录结构、分阶段填充指南。**每次开始工作前先看第 3、5、6 节。**
2. `docs/design/banzi-01-方向讨论.md` 第 1、2 节介绍前提、简化原则和已定决策。
3. 按需求编号查阅 `docs/design/banzi-02-需求设计.md`，实现机制见 `docs/design/banzi-03-方案设计与实现.md`。

## 当前起点

用户要求推进全部已定功能。Codex `gpt-5.6-luna` 的协议实测、Rust 适配器和最小三任务闭环已通过;fake/external、ACP、阶段 2b/3 主链路已有测试。周期清理、配置隔离、记忆修改、部署模板和 adapter-check 已实现。当前继续补真实任务稳定性、恢复与进程边界、完整记忆约束。先完成核心验收，之后优先接入 Antigravity CLI（`agy`），Claude 适配器降为后续优先级。单请求取消、失败升级、有界协议输入、设备完整链接和 CLI 可读输出已补齐;原生记忆 v1/v2 canary、resume/换模式与 options 隔离已实测;规则文件已补审批拒绝,完整保护仍缺无审批 shell/新目录覆盖。旧 workspace requirements 失败源于探针漏配 default_permissions,已更正,不要继续等待所谓上游恢复。ACP 持续离线/握手超时、真实测试卷 ENOSPC 与日志失败恢复已补齐。以 HANDOFF 第 1、6、10 节为实际进度,不可把占位或单个冒烟测试视为全部完成。真实引擎行为先实测,回填方案第 13 节;差异先登记 HANDOFF 第 8 节。

## 规则

- 所有回复、注释、文档、提交信息用中文;标识符、命令、协议字段保持英文。
- 设计文档分层:方向 > 需求 > 方案 > 开发计划,冲突时以上层为准。实现与设计不一致时,先在 `docs/HANDOFF.md` 第 8 节登记,不要悄悄按自己的理解写。
- 模块依赖顺序见 `src/lib.rs`;改动后运行 `python3 script/check-layers.py`。
- 引擎特有的类型和工具名只能出现在 `src/engine/` 的各个适配器子模块内部;上游按 `engine::Capabilities` 降级,不按引擎名分支。
- 对 agent 的控制(prompt、取消、换模型、权限请求、提问)全部走适配器自己的通道,不经 MCP 转发。banzi 工具默认由适配器内带投递,`banzi mcp` 转接只是退路。
- agent 定义(全局 `[agents.<名>]`)和位置(项目组的 `[[members]]`、`[superagent]`)分开;superagent 与成员用同一种定义,差别由系统按位置强制(工具表、`deny_actions`、授权),不要写进定义或提示词。指成员的参数一律叫 `member`。
- 编排逻辑只写在 `src/orchestrator/`;`api`、`tools`、`cli` 只做解析和分发。业务事件只在 `Orchestrator` 里写。
- 系统不调用模型、不做判断。不要引入多用户、权限分级、协议兼容层、成员之间直接通信、自动重试和自愈。
- 未实现的函数返回 `nyi("阶段", "说明")`,不用 `todo!()` / `unimplemented!()`;daemon 路径上不用 `unwrap()`。
- 规则明确的逻辑先写成纯函数并带测试;集成测试用 fake 引擎,写法见 `tests/walking_skeleton.rs`。
- 线上格式(banzi 协议)有变化时,同步修改 `docs/api/` 并提升 `api::PROTOCOL_VERSION`。
- 适配器协议(`docs/adapter-protocol.md`,版本 1)是 `engine::Capabilities`、`SessionSpec`、`event::ToolAction` 等类型的 JSON 形式:这些类型的字段有变化时同步改这份文档和 `banzi fake-agent`,不兼容的变化提升 `ADAPTER_PROTOCOL_VERSION`。
- 引擎没有的能力在 `Capabilities` 里填否,不补做(没有权限控制的引擎不开发权限相关功能)。
- 涉及 Claude Code / Codex 行为的地方先实测,结论回填方案文档第 13 节。

## 提交前

```sh
cargo test && cargo clippy --all-targets && python3 script/check-layers.py
```
