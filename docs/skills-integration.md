# 项目组技能选配与成员原生加载

项目组决定从哪里取技能，成员通过自己的引擎原生技能目录使用已同步的副本。可用技能由名称清单确定。

## 选择来源和成员技能

每个项目组的 `[skills].source` 默认是 `"local"`。全局 `[skills].local_library` 指定本地库。使用 skit 的项目组把来源改为 `"skit"`，并在全局 `[skills]` 中按需设置可执行文件 `skit` 和缓存路径 `cache`。

```toml
# teams/demo.toml 中的配置片段
[skills]
source = "skit"

[superagent]
agent = "lead"
skills = ["planning"]

[[members]]
id = "developer"
agent = "coder"
workdir = "repo"
mode = "worktree"
skills = ["release-check"]
preload = ["release-check"]
```

全局 `[agents.<名称>].skills` 是角色自带项，每个项目成员可追加自己的 `skills`。superagent 使用自己的角色清单和 `[superagent].skills`。Web 项目组设置页可浏览目录、按名称或标签筛选并勾选具体技能。保存后的配置记录技能名称。

## 发布到成员目录

1. 手工编辑 TOML 后运行 `banzi reload`，加载显式清单。
2. 运行 `banzi skills sync demo developer` 同步单个成员，或用 `banzi skills sync demo` 同步全组。Web 项目组设置页也可发起同步。只有上游内容变化时可以直接同步。
3. 对 skit 来源，daemon 用 `skit search "" --json` 读取项目组目录，用 `skit load <名称> --json --verify` 取得选中的技能。本地来源按 `SKILL.md` 声明的 `name` 选择技能。清单和同步都会跳过无法读取或解析的条目，daemon 日志记录对应文件。选中的名称缺少有效定义或有多个有效定义时，同步失败。
4. 同步会复制整个技能目录，包括脚本、引用和资源，并写入 `.manifest.json`。成功后原子发布到 `<数据目录>/teams/<项目组>/homes/<成员>/synced-skills/current/`。失败时继续使用上次发布的内容。已有活跃会话的成员会被跳过，返回结果列出相关会话。

## 会话使用

适配器按同步清单把成员私有副本提供给 Codex、agy 或 Pi 的原生技能加载器。引擎在自己的实例目录中发现技能。分派中的可选 `preload` 只从已同步且已选中的技能读取正文，写入首条任务消息。分派记录包含发布清单的版本信息。会话启动、恢复及技能使用均独立于项目组此时能否访问上游。

[完整配置项](configuration.md)
