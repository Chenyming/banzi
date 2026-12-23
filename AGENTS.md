# banzi 仓库约束

- Git 提交标题和正文（如有）均使用英文。
- 回复、注释和文档使用中文，标识符、命令和协议字段保持英文。

## 先读

1. `docs/README.md`：系统总览、定位原则、架构与数据流、模块分层和子目录导航。
2. `docs/architecture/`：核心机制设计（编排与任务看板、会话与提示词注入、工作区与运行记录、配置与技能、需求编号索引 `R-XXX-n`）。
3. `docs/adapter/`、`docs/memory/`、`docs/api/`、`docs/ui/`、`docs/ops/`：按模块查阅专项设计与参考手册。

## 开发规则

- 模块与文档需保持一致，实现调整时同步更新 `docs/` 下对应最新设计文档。
- 模块依赖顺序见 `src/lib.rs`;改动后运行 `python3 script/check-layers.py`。
- 引擎特有的类型和工具名只能出现在 `src/engine/` 的各个适配器子模块内部;上游按 `engine::Capabilities` 降级,不按引擎名分支。
- 对 agent 的控制(prompt、取消、换模型、权限请求、提问)全部走适配器自己的通道,不经 MCP 转发。banzi 工具默认由适配器内带投递,`banzi mcp` 转接只是退路。
- agent 定义(全局 `[agents.<名>]`)和位置(项目组的 `[[members]]`、`[superagent]`)分开;superagent 与成员用同一种定义,差别由系统按位置强制(工具表、`deny_actions`、授权),不要写进定义或提示词。指成员的参数一律叫 `member`。
- 编排逻辑只写在 `src/orchestrator/`;`api`、`tools`、`cli` 只做解析和分发。业务事件只在 `Orchestrator` 里写。
- 系统不调用模型、不做判断。不要引入多用户、权限分级、协议兼容层、成员之间直接通信、自动重试和自愈。
- 未实现的函数返回 `nyi("阶段", "说明")`,不用 `todo!()` / `unimplemented!()`;daemon 路径上不用 `unwrap()`。
- 规则明确的逻辑先写成纯函数并带测试;集成测试用 fake 引擎,写法见 `tests/walking_skeleton.rs`。
- 线上格式(banzi 协议)有变化时,同步修改 `docs/api/` 并提升 `api::PROTOCOL_VERSION`。
- 适配器协议(`docs/adapter/protocol.md`,版本 4)是 `engine::Capabilities`、`SessionSpec`、`event::ToolAction` 等类型的 JSON 形式:这些类型的字段有变化时同步改这份文档和 `banzi fake-agent`,不兼容的变化提升 `ADAPTER_PROTOCOL_VERSION`。
- 引擎没有的能力在 `Capabilities` 里填否,不补做(没有权限控制的引擎不开发权限相关功能)。
- 涉及 Claude Code / Codex 行为的地方先实测,并将能力边界更新至对应适配器文档(`docs/adapter/`)。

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
