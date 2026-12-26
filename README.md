# banzi（班子）

banzi 是自托管的智能体管理系统。服务端、CLI、Web 界面和 Pi 运行环境打包在同一个 `banzi` 可执行文件中。你可以通过浏览器或 CLI 创建任务、分派成员和审阅结果，也可以从 ACP 编辑器与成员对话。

- **编译安装**　[arm64 macOS](#arm64-macos) · [x86_64 Linux 静态版](#x86_64-linux-静态版)
- **运行**　[写配置](#写配置) → [启动和验证](#启动和验证)
- **系统总览**　[banzi 架构与设计总览](docs/README.md)
- **任务协作**　[任务看板与编排机制](docs/architecture/orchestration.md)
- **配置参考**　[全部 TOML 字段、可选值和配置示例](docs/ops/configuration.md)
- **使用**　[打开 Web 界面](#打开-web-界面) · [参数与环境变量](#命令行参数和环境变量)
- **开发**　[源码目录和文件说明](docs/ops/source-guide.md)

## 编译并安装

以下命令从 Apple Silicon Mac 上的仓库根目录执行。构建机需要 Git、Xcode Command Line Tools（或 Xcode）、rustup、Python 3，以及带 npm 的 Node.js 22.19.0 或更新版本。Cargo 构建 Web 和 Pi 适配器，并按目标平台下载、校验和嵌入 Node.js 运行环境。部署机只需复制对应的 `banzi`。[Rust 工具链安装](https://rustup.rs/)

```sh
export PATH="${CARGO_HOME:-$HOME/.cargo}/bin:$PATH"
rustup toolchain install stable --profile minimal
npm --prefix web ci
npm --prefix adapters/banzi-pi ci
```

### arm64 macOS

在 arm64 终端本机编译，产物为 `target/release/banzi`。SQLite 和 zstd 随程序编入，运行时使用 macOS 自带的系统库。

```sh
rustup run stable cargo build --locked --release
file target/release/banzi
mkdir -p "$HOME/.local/bin"
install -m 755 target/release/banzi "$HOME/.local/bin/banzi"
export PATH="$HOME/.local/bin:$PATH"
banzi --version
```

`file` 应显示 `Mach-O 64-bit executable arm64`。`banzi --version` 显示编译时写入的版本号，格式为 `banzi X.Y.Z`。发布新版本时更新 `Cargo.toml` 的 `[package].version` 并重新构建。

### x86_64 Linux 静态版

在 Mac 上用 Zig 交叉编译。musl、SQLite 和 zstd 均链接进同一个 ELF 可执行文件，可直接复制到 Alpine、Debian 等 x86_64 Linux 主机。Pi 子进程使用运行包自带的 musl 加载器、C++ 和 GCC 运行库。Python 和 Zig 只用于构建。

```sh
rustup target add --toolchain stable x86_64-unknown-linux-musl
mkdir -p tmp
python3 -m venv tmp/banzi-cross
. tmp/banzi-cross/bin/activate
python -m pip install 'cargo-zigbuild==0.24.1' 'ziglang==0.14.1'
CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS='-C target-feature=+crt-static' \
  rustup run stable cargo zigbuild --locked --release --target x86_64-unknown-linux-musl
deactivate
file target/x86_64-unknown-linux-musl/release/banzi
```

`file` 应显示 `x86-64` 和 `statically linked`。已在没有共享库的 x86_64 Linux 环境中验证 daemon 启动、SQLite 数据库创建和 `banzi status` 查询。

将 `ops@server` 替换为目标机的 SSH 用户和主机名。安装后，在目标机配置并启动 daemon。

```sh
scp target/x86_64-unknown-linux-musl/release/banzi ops@server:banzi
ssh ops@server 'mkdir -p ~/.local/bin && install -m 755 ~/banzi ~/.local/bin/banzi && ~/.local/bin/banzi --version'
```

两种部署下，任务工作区和记忆仓库都使用 `git`。创建任务需要支持 `git worktree add --orphan` 的 Git。手动提交采用受管库的 Git 身份，源仓库的本地身份不会随克隆复制。执行登记的命令需要 `sh` 和命令本身，归档由 banzi 写入 `.tar.gz`。Codex 和 agy 按项目配置安装。使用 Pi 时只需部署对应平台的 `banzi` 并配置模型凭据。

## 写配置

运行 `banzi config` 可在浏览器中编辑当前配置目录，也可以从空目录开始。点「新建」可创建项目组、可复用的项目组模板及项目组内的任务模板。编辑器使用独立的本机端口，daemon 可以保持停止。保存后按需手动执行 `banzi reload`。[配置编辑器使用说明](docs/ops/configuration.md#独立配置编辑器)

Linux 和 macOS 使用相同的默认目录。以运行 daemon 的用户身份创建配置，CLI 和服务使用同一套目录。

| 内容 | 默认路径 | 用途 |
| --- | --- | --- |
| 全局配置 | `~/.config/banzi/config.toml` | 登记引擎、技能与记忆来源、外部 MCP、网关和全局策略 |
| 项目组配置 | `~/.config/banzi/teams/<项目组>.toml` | 每组一个 TOML，声明项目路径、带队人、成员、可选记忆管理员、工具和模板 |
| 独立任务模板 | `~/.config/banzi/teams/<项目组>.templates.d/*.toml` | `tasks save-template` 生成，与项目组配置一起加载 |
| 数据目录 | `~/.local/share/banzi/` | `state.sqlite`、记忆仓库、任务工作区、会话记录和成员进程日志 |
| 本机 Unix socket | `~/.local/state/banzi/control.sock` | CLI 和 ACP 连接 daemon，可用 `[gateway].socket` 修改 |
| Web 和 WebSocket 监听 | `127.0.0.1:8765` | 同一回环端口提供页面、`/ws` 和 `/health` |

### 最小可运行项目组

下面的 `demo` 使用内置 fake 引擎，首次试跑无需模型账号。先运行 `mkdir -p ~/.config/banzi/teams ~/src/banzi-demo`。演示需要带初始提交的 Git 仓库。对于新建的空目录，执行 `git -C ~/src/banzi-demo init -b main` 和 `git -C ~/src/banzi-demo commit --allow-empty -m "Initialize demo"`。若已有配置，将示例中需要的表合入现有文件。`repo.url` 指向专用的数据仓库，带队人和成员分别引用已登记引擎。这个示例无需外部代码目录。

**全局文件 `~/.config/banzi/config.toml`**

```toml
[gateway]
listen = "127.0.0.1:8765"
socket = "~/.local/state/banzi/control.sock"
# public_url = "wss://banzi.example.com/ws"

[engines.echo]
adapter = "fake"

[engines.worker]
adapter = "fake"
script = "member.json"
```

**项目组文件 `~/.config/banzi/teams/demo.toml`**

```toml
name = "demo"
repo.url = "~/src/banzi-demo"

[superagent]
engine = "echo"

[[members]]
id = "reader"
engine = "worker"
description = "读取项目资料并上报结果"
```

**演示成员脚本 `~/.config/banzi/member.json`**

成员收到第一次分派时会调用 `report_task` 上报完成。

```json
{
  "version": 2,
  "turns": [{
    "steps": [{
      "type": "tool",
      "name": "report_task",
      "arguments": {"status": "done", "summary": "演示任务已执行"}
    }]
  }]
}
```

### 接入真实项目和模型

需要访问代码时，在项目组文件中添加 `[roots.source]`，把 `path` 指向已有项目目录，设置 `max_access = "read"`，再在 `[[members]]` 下添加 `add_dirs = { source = "read" }`。请为 banzi 单独保留数据仓库。以 Codex 为例，先用运行 daemon 的用户完成登录，在全局文件中添加以下配置，并把项目组文件 `[superagent]` 和 `[[members]]` 中的 `engine` 改为 `"codex"`。切换完成后可以删除两个 fake 引擎的配置。

```toml
[engines.codex]
adapter = "codex-app-server"
command = "codex"             # 服务的 PATH 中须能找到，也可填绝对路径
# version = "0.156.0"         # 需要固定版本时填本机 codex --version 对应的版本

[auth]
codex_home = "~/.codex"       # 已登录账号的凭据来源
```

| 配置项 | 写法和生效范围 |
| --- | --- |
| [项目角色](docs/architecture/config-and-skills.md#roles) | 本组必填 `[superagent]`，各 `[[members]]` 必填 `id`、`description`。各位置直接指定 `engine`，按需填写 `model`、`mode`、`thinking`、`options`、`system_prompt`。 |
| 项目路径和规则 | `[roots.<名称>].path` 使用存在的绝对路径或 `~/`。项目规则只读取资料分支的 `rules.md`，在项目组页面编辑。角色提示词随项目 TOML 保存。 |
| 成员工作目录与外部目录 | 每个任务共用一个独立 Git worktree。普通成员从各自的 `homes/<成员>/` 启动，交付引用统一写作 `shared/<文件>`，只读公共资料在 `main/public/`。可在 `banzi config` 的成员页勾选已登记的外部目录，并逐项选只读或读写。TOML 用 `add_dirs = { source = "read" }`。 |
| 命令工具和委派 | 用 `[[tools]]` 声明程序与参数，`[[hooks]]` 声明分派钩子。命令的 `workdir` 默认是 `home`，也可选择 `shared` 或获准写入的 `root:<名称>`。成员用 `tools = ["check"]` 声明工具。设置 `allow_delegate = false` 可禁止该成员投卡，仍可接单和上报。 |
| 技能、记忆和运行策略 | 在 `[skill_sources.<源>]` 登记 Git 技能源，在全局技能库手动导入。带队人和成员通过 `skills` 选择包，`preload` 选其中需要预加载的入口。`[memory.blocks.<名称>]` 登记记忆块，项目组 `[memory].blocks` 选择挂载项。并发与运行上限在 `[limits]`，授权在 `[policies.*]`，中断恢复在 `[recovery]`。 |

**[项目工具与分派钩子](docs/architecture/tools-and-hooks.md)**　在「项目 → 工作区 → 主工作树 → 管理工具」维护 `main/tools/` 下的脚本和程序。通过角色选择可由 Agent 调用的工具，以及自动执行的准备、验收或收尾钩子。例如[下载角色](docs/ops/configuration.md#download-hook)可在每次分派中自主处理网站，再由程序验证并登记成果。

打开[记忆工作台](docs/ui/web-guide.md#memory-workbench)，按项目组查阅知识和任务摘要。用 `@memory:块名/条目` 引用，或明确要求成员生成草稿。审核后先归档到本机，外部 Git 来源另行确认推送。可选的[项目组记忆管理员](docs/ops/configuration.md#memory-target)在独立会话内整理草稿，按用户选择执行手动 Dreaming。

普通成员按项目角色的权限运行。附加目录的只读标记不会自动降低全权限，原生命令能否受到限制取决于引擎。superagent 和记忆管理员使用各自的工具限制。新会话使用本组角色的 `model` 和 `thinking`。在 Web 会话页可以修改当前会话的模型和思考强度，也可以运行 `banzi sessions set-model s_1 <模型ID>` 和 `banzi sessions set-thinking s_1 high`。修改在空闲时保存，下一轮生效。

多成员配置可参考[全局示例](config.example/config.toml)和[项目组示例](config.example/teams/zed.toml)。照用这组示例时，须替换 `/home/me/…`，登记实际仓库并导入所选技能，或移除示例的技能引用。Antigravity 使用 `agy-headless`，Pi 使用 `adapter = "pi"`，daemon 自动启动同一可执行文件的 `banzi pi` 子命令。首次探测或启动 Pi 时，程序将内置运行包解压至 `<数据目录>/runtime/pi/<SHA-256>/`。后续实例共用运行环境，各自使用独立的会话目录。[Pi 构建和配置](docs/adapter/pi.md)

## 启动和验证

在目标机打开两个终端，确认各自的 `PATH` 都包含 `$HOME/.local/bin`。在第一个终端检查磁盘上的配置，通过后启动前台服务。配置检查会列出项目组及错误，失败时退出码为 1。

```sh
banzi config check && banzi serve
```

在第二个终端运行以下命令。先确认 `demo` 正常，再创建任务。将后续命令中的 `t_1`、`a_1` 换成创建和分派时实际返回的 ID。使用演示配置时，等到 `tasks result` 返回 `done` 且包含“演示任务已执行”，再执行最后的 `finish`。

```sh
banzi teams check
banzi teams list
banzi status
banzi tasks create --team demo "本地试跑"
banzi tasks assign t_1 reader --brief "验证分派和结果上报"
banzi tasks status t_1
banzi tasks result a_1
banzi tasks finish t_1 --summary "本地试跑完成"
```

修改 TOML、提示词或项目规则后，可执行 `banzi config check && banzi reload`，或在检查通过后点击 Web 的「重读配置」。新会话使用生效配置。已运行实例保留启动快照，可在「项目 → 角色管理」检查差异并[逐项确认重载](docs/ui/web-guide.md#role-reload)。重载会立即中断工作，新会话没有旧上下文。修改 `gateway.listen` 或 `gateway.socket` 需要重启 daemon。

在前台按 Ctrl-C 可停止 daemon。需要等活动轮次结束时，在另一个终端执行 `banzi restart --drain`，进程退出后再运行 `banzi serve`。

## 打开 Web 界面

启动 `banzi serve` 后，在同一台机器的浏览器打开 `http://127.0.0.1:8765/`。首次连接时，在另一个终端生成设备链接，粘贴到网页的「设备连接链接」输入框。

```sh
banzi devices add web --url ws://127.0.0.1:8765/ws
```

从自己的电脑访问服务器时，可用 `ssh -L 8765:127.0.0.1:8765 ops@server` 转发端口，再打开上面的本机地址。若通过 HTTPS 域名访问，将整个站点转发到 daemon，并为 `/ws` 启用 WebSocket 转发。设备链接要使用浏览器实际访问的域名和端口，例如 `banzi devices add web --url wss://banzi.example.com/ws`。部署机提供内置页面无需安装 Node.js。[Web 接入与反向代理配置](docs/ui/web-guide.md) · [GUI 设计规范](docs/ui/gui-spec.md)

点击会话顶部的「本轮折算」或用量圆环，可查看原始 Token 与折算明细。各模型每百万 Token 统一按输入 $1、输出 $5、缓存读取 $0.10 折算，方便在任务和看板中比较用量。实际账单以服务商为准。详见[统计口径](docs/api/event-model.md#33-计划设置与用量)。

## 命令行参数和环境变量

`banzi [全局选项] <子命令>`。目录选择的优先级为**命令行参数 → 环境变量 → 默认目录**。

| 全局选项 | 作用 |
| --- | --- |
| `--config-dir <目录>` | 指定含 `config.toml` 和 `teams/` 的目录 |
| `--data-dir <目录>` | 指定数据库和工作区所在目录。本机客户端优先从该目录的 `daemon.lock` 查找运行中服务的 socket |
| `--json` | 输出完整 JSON，供脚本读取 |
| `-h, --help`、`-V, --version` | 查看帮助或版本。子命令也支持 `--help`，如 `banzi tasks assign --help` |

| 环境变量 | 默认值或来源 | 作用 |
| --- | --- | --- |
| `BANZI_CONFIG_DIR` | `~/.config/banzi` | 覆盖配置目录；CLI 和 daemon 使用同一个值 |
| `BANZI_DATA_DIR` | `~/.local/share/banzi` | 覆盖数据目录；同一数据目录只运行一个 daemon |
| `BANZI_LOG` | `info` | 写标准错误的日志级别，可选 `error`、`warn`、`info`、`debug`、`trace` |
| `BANZI_WS_TARGET` | `ws://127.0.0.1:8765` | Vite 开发及预览服务器的 `/ws` 代理目标 |
| `BANZI_TEAM`、`BANZI_MEMBER`、`BANZI_INSTANCE`、`BANZI_PORT_BASE` | banzi 在启动成员实例时注入 | 实例可读取项目组、成员、实例标识和分配的端口段起点。各位置的 `env` 可用 `{ctx.cache}` 引用缓存目录。[完整变量表](docs/architecture/tools-and-hooks.md#31-变量来源) |

外部 MCP 服务的环境变量在全局配置的 `[mcp.<名称>.env]` 中映射。例如 `API_KEY = "MY_SERVICE_TOKEN"` 表示从 daemon 环境里的 `MY_SERVICE_TOKEN` 取值，作为 `API_KEY` 传给该服务。

例如，`banzi --config-dir /srv/banzi/config --data-dir /srv/banzi/data --json status` 会连接使用这套目录的本机 daemon。同时运行多个 daemon 时，为每个实例分别指定数据目录、`gateway.socket` 和 `gateway.listen`。

| 常用命令（现行 v44） | 用途 |
| --- | --- |
| `banzi status --watch` | 持续查看运行中的任务和待处理项 |
| `banzi tasks create --team demo --driver collab "任务说明"` | 选择驱动方，可用 `me`、`collab`、`superagent` |
| `banzi tasks assign t_1 developer --brief "整理改动并交接材料"` | 派发单张任务卡。成员可按进展投递协助，见[任务看板与编排](docs/architecture/orchestration.md) |
| `banzi tasks create --team demo --max-cards 30 --hint-dispatch "任务说明"` | 启用来源建议自动派发，手动驱动也生效 |
| `banzi tasks settings t_1 --max-turns 60 --hint-dispatch false` | 修改当前任务设置，保留已派发卡 |
| `banzi tasks worktree-changes t_1 --path shared/report.md --json`、`banzi tasks commit-worktree t_1 --path shared/report.md --message "Save report" --preview <令牌> --expected-cycle 1` | 在独立任务分支预览并提交选中的文件，确认时核对路径和内容 |
| `banzi tasks publish t_1 shared/report.md reports/report.md --expected-cycle 1` | 预览成果发布。确认时增加 `--preview <令牌>`，只写入 `main/public/`，不自动提交 |
| `banzi teams meta-changes demo`、`banzi teams commit-meta demo --path rules.md --message "Update rules" --preview <令牌>` | 单独提交项目资料。选取部分文件时先用相同的 `--path` 预览 |
| `banzi tasks hand-over t_1 --driver collab`、`banzi tasks take-over t_1` | 将任务交给 superagent 或收回驱动权 |
| `banzi attention list`、`banzi attention answer <ID> --option <选项>` | 查看和应答审批或提问，自由文本用 `--text` |
| `banzi sessions log <会话 ID>`、`banzi tasks trace t_1` | 查看会话记录或任务时间线 |
| `banzi teams worktrees demo` | 分页查看项目的主工作树、资料树及所有任务工作树 |
| `banzi skills refresh <来源>`、`banzi skills catalog`、`banzi skills read <来源/技能> [包内路径]` | 手动导入 Git 版本、查看目录或只读文件 |
| `banzi prompts preview demo reader --scenario member` | 核对系统提示词、首次任务消息及有效能力。可加 `--task t_1 --assignment a_1` |
| `banzi --json roles instances demo reader`、`banzi roles reload demo reader '<目标数组>'` | 核对差异和影响，再逐项提交原 `session` 和 `expected`。见[实例重载](docs/api/README.md#role-instances) |
| `banzi memory blocks <项目组>`、`banzi memory search <项目组> [关键词]`、`banzi memory read <项目组> <块名> <键>` | 查看挂载、检索或按键读取 |
| `banzi memory fetch <项目组> <块名>`、`banzi memory push-preview <项目组> <块名>` | 获取 Git 分支更新或预览待推提交。推送另需确认 |
| `banzi memory list <项目组>`、`banzi memory curator <项目组>` | 查看本组待审稿与当前管理员状态。更多命令见[记忆操作示例](docs/playbook/memory-blocks.md) |
| `banzi acp --team demo` | 将本机 daemon 作为 stdio agent 接入 ACP 编辑器 |
| `banzi recover <任务 ID>` | 核对工作区后恢复中断的分派。确认可新建会话时加 `--allow-fresh` |
| `banzi tasks status t_1` | 查看每张卡的概要、来源、执行方和状态。使用 `--json` 获取完整说明与请求信封 |
| `banzi tasks reopen t_1 --expected-cycle 1` | 在原工作树重开已完成任务，进入第 2 次工作。不会自动投递或启动会话 |
| `banzi tasks add-requirement t_1 "补测移动端" --expected-cycle 2` | 只保存补充需求。需要执行时再明确派卡或向成员发消息 |
| `banzi tasks prompt-member t_1 reader "检查已有文件" --expected-cycle 2 --idempotency-key t1-2-reader-1` | 向当前成员发送新消息，同次工作内复用会话 |
| `banzi tasks check-archive t_1` | 核对任务入口和档案，发现手工改动或残缺记录时保留现场 |

重开后，分派、结束、提交等操作需带实际的 `--expected-cycle`。升级旧版前请先备份并核对 `repo/`、各成员工作树和未提交文件。旧目录不会自动迁移，任务分支不再按成员合并或清理。详见[工作区与运行记录](docs/architecture/workspace-and-records.md)和[重开已完成任务](docs/architecture/task-reopen.md)。

每个任务按需启动一组独立实例。同任务内成员逐卡串行处理，其他任务和直接对话可同时运行。全权限成员须遵守目录和 Git 操作约定，外部目录和设备仍由项目自行协调。任务默认最多 20 张卡，每次分派最多 50 轮。详见[任务设置](docs/ops/configuration.md)。

例如 developer 按项目约定投递编译验证请求 `c_1`，可用 `banzi tasks assign t_1 builder --request-id c_1 --brief "按说明编译并交付日志"` 派发。执行方忙时卡片排队，结果由系统逐卡送回 developer 的会话。用 `banzi tasks result c_1` 查看报告。示例中的成员名须换成项目组里的实际成员。

`banzi tasks save-template <任务> --id <模板>` 将任务保存为模板。详见[配置手册](docs/ops/configuration.md#任务模板)和[协议](docs/api/README.md#运行时委派)。

## 开发与文档

```sh
mkdir -p tmp
export TMPDIR="$PWD/tmp" TEMP="$PWD/tmp" TMP="$PWD/tmp"
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
python3 script/check-layers.py
```

运行 `cargo build --locked` 后，可用 `python3 -B script/workspace-acceptance.py -v` 在隔离目录中验收上述示例、跨重启的任务重开和导出。详见[工作区验收](docs/ops/workspace-acceptance.md)。

远程客户端使用 banzi 协议 v44。外置适配器可用 `banzi adapter-check -- <程序> [参数…]` 自检。[系统总览](docs/README.md) · [客户端协议](docs/api/README.md) · [适配器协议](docs/adapter/protocol.md) · [源码说明](docs/ops/source-guide.md)

许可证为 [GPL-3.0-or-later](LICENSE)。
