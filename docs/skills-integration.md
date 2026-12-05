# banzi Agent 技能（Skill）接入设计与演进方案

> 文档定位：独立说明 banzi 的技能接入现状（v1）与重构后的目标架构（v2）——将 `skit` 归位为项目组维度的配置与分发工具，通过拷贝投放到成员私有目录，并由用户手动触发空闲热更新。
> 实现锚点：`src/skills.rs`、`src/config/global.rs`、`src/config/team.rs`、`src/engine/{codex,claude,agy}.rs`。
> 上层文档：[方向讨论](design/banzi-01-方向讨论.md)、[需求设计](design/banzi-02-需求设计.md)（`R-SKILL-1` 至 `R-SKILL-6`）、[方案设计与实现](design/banzi-03-方案设计与实现.md)（第 6.2–6.4 节）、[记忆系统设计与演进方案](memory-system.md)。

---

## 1. 核心理念与定位

1. **分发与执行彻底解耦**：
   - **配置与分发层（Control Plane）**：`skit`（及可选本地技能源）只在项目组配置与同步阶段介入，负责列出可用技能、拉取与版本管理。
   - **执行与发现层（Data Plane）**：Agent 100% 走引擎原生技能加载机制，不再为每个会话挂载额外的 `skit mcp`，消除模型“入口漏触发”问题，天然支持技能自带的 `scripts/`、`references/` 与 `assets/`。
2. **拷贝隔离，绝不混用全局技能**：每个成员拥有独立的私有技能目录，通过**物理拷贝**（而非软链）投放，既与宿主机全局技能目录完全隔离，又杜绝 Agent 通过 shell 顺着软链反向篡改宿主机技能原文件。
3. **显式清单，所见即所得**：配置阶段可用 `skit` 按标签/项目筛选，但落盘到项目组配置的是**明确的技能名白名单**，不因上游技能库变动产生隐式漂移。
4. **手动触发、仅空闲更新**：技能热更新不由后台静默执行，仅在用户手动触发时检查目标成员是否无活跃会话——空闲即原子更新、无需重启 daemon；忙碌则跳过并明确提示。

---

## 2. 当前实现基线（v1 现状与痛点）

当前代码（`src/skills.rs` 及引擎适配器）支持两种模式：

| 模式 | 现状实现 | 主要痛点 |
| :--- | :--- | :--- |
| **`native` 模式** | 扫描 `~/.config/banzi/skills/` 一级目录，按 `skill_scope` 软链进各引擎隔离 home（如 `CODEX_HOME/skills/`、`runtime/.agents/skills/`） | 1. 直接软链原目录，有 shell 权限的 Agent 可反向改写宿主机技能文件；<br>2. 单一扁平目录，不易管理多来源技能；<br>3. `skills` 同时进原生目录又进 `preload`，造成双份上下文浪费 |
| **`center` 模式** | 每会话注入 `skit mcp --tags ...`，分派前调 `skit load --json` 预加载正文，并将 `SKIT_CACHE` 挂入只读附加目录 | 1. 对 Agent 不够原生，模型容易忘调 `search_skills` 导致入口漏触发；<br>2. 每个会话都要拉起额外 MCP 进程，链路重；<br>3. `SKIT_CACHE` 挂入 `add_dirs` 仍是约定只读，缺少硬隔离 |

此外，`src/skills.rs` 当前还存在两个边界小坑：`SkillScope.project` 为单值 `Option<String>`，合并多成员范围时会丢失后续成员的 `project`；`local_library` 目录未创建时直接 `read_dir` 报错。

---

## 3. v2 目标架构：项目组维度 `skit` 选配 + 私有目录拷贝 + 空闲热更新

### 3.1 项目组维度选配与显式配置

- **项目组维度接入 `skit`**：配置项目组时（通过 Web UI 列表勾选或 CLI 命令），`banzi` 调用 `skit` 拉取可用技能清单（含名称、一句话描述、标签、摘要/提交号），由用户为每个成员（含 `superagent`）明确勾选需要暴露的技能。
- **配置落盘为显式清单**（`team.toml`）：

```toml
[skills]
# 技能来源：优先通过 skit 拉取；也可配合本地目录源
source = "skit"

[[members]]
id = "rust-dev"
agent = "coder"
# 显式暴露给该成员的技能清单（拷贝到其私有技能目录）
skills = ["git-commit", "rust-testing", "banzi-conventions"]
# 可选：极少数首轮必读的硬约束技能（必须是 skills 的子集）
preload = ["banzi-conventions"]
```

- **明确边界**：`tags` / `project` 仅作为配置期在 `skit` 里筛选技能的过滤条件，不再在运行期动态匹配决定暴露范围，确保每个成员看到的技能集合完全确定、可审计。

### 3.2 成员私有目录隔离与拷贝投放

1. **独立私有目录（不与系统全局技能混用）**
   - 技能副本直接拷贝到各成员独立的隔离运行目录（基于现有 `homes/<team>/<member>/` 下的引擎原生技能路径）：
     - Codex：`<member_home>/skills/<skill_name>/`（同时保持 `skills.bundled.enabled = false`）
     - Claude：`<member_home>/skills/<skill_name>/`（经 `CLAUDE_CONFIG_DIR` 隔离）
     - Agy：`<member_home>/runtime/.agents/skills/<skill_name>/`
   - 绝不读写宿主机全局技能目录（如 `~/.claude/skills`、`~/.codex/skills`、`~/.agents/skills`）。
2. **拷贝替代软链 + 清单文件（`.manifest.json`）**
   - 同步时由 `banzi` 通过 `skit` 拉取/定位缓存后，将每个技能完整目录**拷贝**到成员私有技能目录，并生成 `.manifest.json`：
     ```json
     {
       "synced_at": "2026-12-05T01:45:00+09:00",
       "skills": [
         { "name": "rust-testing", "digest": "sha256:...", "commit": "abc1234" }
       ]
     }
     ```
   - 拷贝后的副本目录默认去掉写权限（或每次同步/启动前校验哈希，若被意外修改则自动覆盖还原），既保护宿主机原文件，又防止副本被静默篡改。
3. **仓库自带技能隔离**
   - 延续 `R-SKILL-5`：banzi 管理的仓库内不放技能；Codex 适配器继续通过 `skills/list` + `skills/config/write` 禁用仓库路径下的技能，Claude / Agy 适配器按各引擎机制补齐仓库内技能屏蔽，避免目标仓库的 `.claude/skills/` 串味。

### 3.3 手动触发的空闲热更新机制

用户修改成员 `skills` 或 `preload` 清单后，手动执行 `banzi reload` 加载配置，再手动同步技能副本。若只有上游 `skit` 技能内容更新，可直接按已生效的清单同步。

```text
用户手动触发同步（CLI: banzi skills sync <team> [member] 或 Web UI“同步技能”按钮）
  │
  ├─ 对每个目标成员检查活跃会话状态（含 superagent 与正在运行的 assignment）
  │    ├─ 存在活跃会话 → 跳过该成员，不修改其私有目录，明确返回提示：
  │    │                 “成员 <id> 当前有活跃会话（任务 <task>），已跳过，请空闲后重试”
  │    │
  │    └─ 无活跃会话（空闲）
  │         ├─ 通过 skit 拉取/校验清单中所有技能
  │         ├─ 拷贝到同分区临时目录 .skills.staging/ 并生成 .manifest.json
  │         ├─ 原子替换为成员私有技能目录（自动清理已移除的旧技能）
  │         └─ 返回更新摘要（新增 / 更新 / 移除的技能及 commit）
  │
  └─ 下一次会话启动时，引擎原生自动加载最新私有目录，热更新生效
```

- **为什么限定“仅无活跃会话时更新”**：
  - 避免在运行中的会话脚下替换文件导致半读或状态错乱；
  - 无需针对不同引擎维护复杂的运行中 reload RPC 或 `skills_dirty` 延迟重启状态机；
  - 语义完全确定，与“用户可控、零静默变更”的整体原则一致。

### 3.4 审计追溯、`preload` 去重与引擎兜底

- **版本可追溯**：每次任务或分派启动时，将目标成员私有目录下的 `.manifest.json` 摘要记录到任务事件/记录中，替代原 MCP 模式的 `SkillLoaded` 拦截，仍可精确回溯“某次任务执行时实际使用的是哪一版技能”。
- **`preload` 去重**：`preload` 仅用于极少数必须在首条 prompt 强制声明的硬约束技能；若技能已通过 `preload` 注入正文，可选择不重复触发引擎元数据展开，或严格限制 `preload` 数量（建议 ≤ 2 个），避免双份上下文浪费。
- **不支持原生技能的引擎兜底**：若未来接入不支持原生 `SKILL.md` 目录发现的引擎，适配器直接读取成员私有目录下的技能清单与 `SKILL.md` 注入首条 prompt，上层的 `skit` 选配、拷贝与空闲热更新流水线完全复用。

---

## 4. 演进路线图

| 阶段 | 目标 | 核心改动 |
| :--- | :--- | :--- |
| **Phase 1（核心流水线重构）** | 落地私有目录拷贝与手动空闲热更新 | 项目组配置收敛为显式 `skills` 白名单（+ 可选 `preload`）；`skit` 接入配置与同步层，改为物理拷贝到成员私有目录并写 `.manifest.json`；新增 CLI `banzi skills sync <team> [member]`（含活跃会话前置检查与原子目录替换）；任务启动记录技能快照 |
| **Phase 2（Web UI 选配与同步）** | 可视化管理项目组成员技能 | Web UI 项目组配置页接入 `skit` 技能列表（支持按 tag/关键词筛选勾选）、展示当前已同步版本（`.manifest.json`）及“一键同步技能”按钮（展示活跃跳过/更新结果） |
| **Phase 3（多引擎隔离补齐）** | 消除跨引擎技能串味 | 补齐 Claude / Agy 适配器的私有技能目录隔离与仓库内原生技能屏蔽，确保不混入宿主机全局技能与目标仓库自带技能 |

### 明确取消 / 简化项
- 会话级 `skit mcp` 注入与 `SKIT_CACHE` 挂载到 `add_dirs`（回归引擎原生加载，消除入口漏触发与额外 MCP 进程）；
- 运行期按 `tags` / `project` 隐式动态计算技能范围（改为配置期筛选、落盘显式白名单）；
- 软链指向宿主机技能目录（改为物理拷贝到成员私有目录防篡改）；
- 活跃会话中途热重载 RPC 与 `skills_dirty` 延迟自动重启机制（改为用户手动触发时检查无活跃会话再更新）。
