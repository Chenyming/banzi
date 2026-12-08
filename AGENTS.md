# banzi 仓库约束

- Git 提交标题和正文（如有）均使用英文。
- 回复、注释和文档使用中文，标识符、命令和协议字段保持英文。

## 先读

1. `docs/HANDOFF.md`:骨架的设计要点、目录结构、分阶段填充指南。**每次开始工作前先看第 3、5、6 节。**
2. `docs/design/banzi-01-方向讨论.md` 第 1、2 节介绍前提、简化原则和已定决策。
3. 按需求编号查阅 `docs/design/banzi-02-需求设计.md`，实现机制见 `docs/design/banzi-03-方案设计与实现.md`。
4. 当前进度和验收结果见 `docs/HANDOFF.md` 第 1、6、10 节。

## 开发规则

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
- 适配器协议(`docs/adapter-protocol.md`,版本 3)是 `engine::Capabilities`、`SessionSpec`、`event::ToolAction` 等类型的 JSON 形式:这些类型的字段有变化时同步改这份文档和 `banzi fake-agent`,不兼容的变化提升 `ADAPTER_PROTOCOL_VERSION`。
- 引擎没有的能力在 `Capabilities` 里填否,不补做(没有权限控制的引擎不开发权限相关功能)。
- 涉及 Claude Code / Codex 行为的地方先实测,结论回填方案文档第 13 节。

## 提交前

```sh
cargo test && cargo clippy --all-targets && python3 script/check-layers.py
```

## 云端与本地协作（GitHub + Google Drive）

- **通道分工**：本地 → 云端走 GitHub（`origin/main`）；云端 → 本地走 `Google Drive/banzi/`（本地路径 `/Users/chen/gdrive/banzi`）下的**单个自包含 `.patch`**。
- **云端拉取**：新一轮改动前从 GitHub 拉取最新 `origin/main`；若本地尚未合入、云端继续修改，保留现有改动并仍以 `origin/main` 为基准重打全量 diff（若 `origin/main` 已前进则先变基/合并再导出）。
- **云端导出**：排除临时产物/凭据后 `git add -A`，用 `git diff --binary --cached origin/main` 导出到仓库外，文件名必须带时间戳（`banzi-<YYYYMMDD-HHMMSS>-<short_base>.patch`，写至 `/tmp/`），头部附 `# Base: <origin/main SHA>` 与摘要，确保覆盖新增/删除文件且不被二次暂存。
- **云端上传**：`Google Drive/banzi/` 下只保留最新一份 patch——写入前先删除上次的旧 `.patch`，再上传新文件。
- **本地合入**：同步后核对 `# Base:`，用 `git apply --check` / `git apply` 合入，跑提交前检查后英文提交并 `git push origin main`，可顺手删掉已应用的 `.patch`。
