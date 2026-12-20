# 创建与挂载 Memory Block

[指南首页](README.md) · [组织方式](organization.md) · [使用与维护](usage.md)

已有 Git 知识库时，在 Web 的「记忆工作台 → 管理记忆块」点击「登记 Git 分支」。输入不含凭据的仓库 URL，点「查询远端分支」选择一条已有分支，也可输入新名称。只读块不会创建分支。允许提议时，确认分支缺失后会在本地建立只有 `MEMORY.md` 的独立分支。登记后勾选块并保存本组挂载。在该块下核对同步状态与全部待推送提交，确认后再推送。也可按[配置示例](../memory-system.md#31-配置示例)直接编辑 TOML。

下面以现有项目组 `demo` 为例。目标是在 daemon 所在机器准备一个目录，将它登记为 `jira`，再允许项目组读取。已有资料可以直接使用，练习时建议选择空目录。

## 1. 准备块根目录

选择存放正式资料的目录。下文使用全局配置目录下的 `reference/jira/`。相对路径以 daemon 的配置目录为基准，默认是 `~/.config/banzi/`。若服务使用 `--config-dir` 或 `BANZI_CONFIG_DIR`，以服务实际路径为准。

### 用 Skill 生成说明

Skill 位于 [banzi-create-memory-block](banzi-create-memory-block/SKILL.md)。保留整个目录，内含可按需读取的样例。支持按路径使用技能的 Agent 可直接指定该 `SKILL.md`。若使用 banzi 项目技能，将整个目录放入项目资料分支的 `skills/` 下，选配给负责准备资料的普通成员，再按[技能同步指南](../skills-integration.md)同步。仓库的 `docs/` 不会自动安装技能。

例如为 `demo` 的现有成员 `reviewer` 启用时，在该成员的 `[[members]]` 中将 `"banzi-create-memory-block"` 加入 `skills` 数组，保留已有技能。保存后执行 `banzi reload` 和 `banzi skills sync demo reviewer`，确认同步成功，再从支持原生技能的新会话调用。若成员正忙，同步会跳过该成员。

已加载技能时，可以这样发起对话。

> $banzi-create-memory-block 帮我创建一个 Jira 记忆块。我们只有一个站点，通常拿 Ticket 号查问题，偶尔只有错误提示。我希望 Jira 字段更新时保留本地调查结论。请先补问必要信息，输出完整的 MEMORY.md，我来保存。

也可以指定在可写的目标目录中生成文件。若 Agent 只可读取记忆目录，让它交付 Markdown 正文，由维护者保存到块根目录。生成说明不会修改 banzi 配置、建立远程分支或发布知识。

### 手写或试用示例

手写时可以从下面的简短示例开始，把对象、路径、依据和更新条件换成你的实际约定。也可参考 [Jira 示例说明](banzi-create-memory-block/references/jira/MEMORY.md)。

```markdown
# 设备休眠调查

本块回答各型号的休眠限制，不记录工单进度。
按型号查找，例如演示型号 model-a 对应 model-a/power.md。
只有症状时检索现象或寄存器名，再核对型号和固件版本。
每项结论附规格书版本、章节或测试记录。推测单独标明。
同型号同版本原地修订，其他版本并列保留。缺少新依据时标记待核实。
资料由用户维护，Agent 只读查阅。
```

以下命令从 banzi 仓库根目录执行，复制一份说明和一条虚构记录，仅供试用。目标目录已存在时停止，避免覆盖。

```sh
(
  set -eu
  config_dir="${BANZI_CONFIG_DIR:-$HOME/.config/banzi}"
  mkdir -p "$config_dir/reference"
  mkdir "$config_dir/reference/jira"
  sample="docs/memory/banzi-create-memory-block/references/jira"
  cp "$sample/MEMORY.md" "$sample/PROJ-1234.md" "$config_dir/reference/jira/"
)
```

## 2. 在全局登记目录

把下面的表加入 `config.toml`。已存在同名块时先核对来源，避免重复定义。自定义块名只能包含小写英文字母、数字、短横线和下划线，`global` 是保留名。

```toml
[memory.blocks.jira]
description = "历史 Jira 问题与本地验证。先读 MEMORY.md，再按完整编号查找。"
path = "reference/jira"
inject = "search_only"
```

`search_only` 仅在启动时列出简介。需要展示导航时可改为 `index` 并维护根目录 `_index.md`。这不会自动注入 `MEMORY.md` 正文。

## 3. 在项目组选择挂载

编辑 `teams/demo.toml`。如果已有 `[memory]`，只在原 `blocks` 数组里添加 `"jira"`，保留原来的顺序和其他块。首次显式配置时，下面的写法保留三项默认挂载。

```toml
[memory]
blocks = ["team:demo", "tasks:demo", "global", "jira"]
```

将两个 `demo` 替换为实际项目组名。显式列表会替换默认列表。`blocks = []` 关闭全部记忆挂载。移除字段可恢复默认。共用资料时，在另一个项目组中引用同一登记名即可。

## 4. 检查并试读

使用与服务一致的配置目录，先校验配置。daemon 已运行时再重载。

```sh
banzi config check
banzi reload
```

若尚未启动服务，校验通过后按[启动说明](../configuration.md#最小示例)启动。配置校验只验证配置，不能证明成员已读到正确资料。在 `demo` 下开一个有记忆工具的成员会话，按[试读示例](usage.md#1-先读块说明)核对内容。

正式使用前请移除练习用的虚构条目。若只做了试用，可从项目组挂载清单移除 `jira`，确认没有其他引用后再移除全局登记。卸载不需要删除资料目录。
