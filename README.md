# banzi（班子）

banzi 是自托管的智能体管理系统。它把 Codex 等 agent 组织成项目组。你可以自己分派任务，也可以交给 superagent 编排，并通过 CLI 或 ACP 编辑器查看会话、审核改动和合并结果。

## 编译

在 `banzi` 目录运行命令。需要 macOS 或 Linux、Rust/Cargo 稳定版、Git 和 C 编译工具链。本地使用 Rust 1.98 验证。

```sh
cargo build --locked
export PATH="$PWD/target/debug:$PATH"
banzi --version
```

用于部署时编译 release 版，可执行文件位于 `target/release/banzi`。

```sh
cargo build --locked --release
```

## 配置

### 配置真实项目

在新终端中以默认配置目录为例。复制时保留已有配置文件。

```sh
mkdir -p ~/.config/banzi
cp -Rn config.example/. ~/.config/banzi/
```

| 位置 | 要配置的内容 |
|---|---|
| [config.toml](config.example/config.toml) | 在 `[engines.codex]` 填写本机 Codex 可执行文件和实际版本，在 `[agents.*]` 选择已登录账号可用的模型。先完成 Codex 登录，确认 `[auth].codex_home` 指向其登录目录。独立部署时可在这里设置监听地址和 Unix socket。 |
| [teams/zed.toml](config.example/teams/zed.toml) | 将示例里的 `/home/me/…` 换成本机路径。删除无需的路径及其成员引用。需要 worktree 的路径应是已有提交的 Git 仓库。 |
| `[[members]]` | 每个成员引用一个 `agent`，指定 `workdir`、工作模式和命令工具。模式 `read` 用于只读，`worktree` 用于隔离修改，`direct` 在已允许直接写入的配置目录工作。 |
| `[[capabilities]]` | 声明可发起的请求、允许调用的成员、输入和结果格式。执行成员通过 `capabilities = ["build"]` 等声明可承接的能力。命令在 `[roots.*].commands` 登记，再通过 `[[tools]]` 和成员的 `tools` 授权。 |

随仓库提供的示例把开发、检出和构建分给不同成员。`request_build` 可直接使用配置好的构建源码目录。验证指定提交时，可以先由 `request_checkout` 准备源码，再由构建请求引用检出结果。示例的 `server-build-src` 需要指向已准备好的源码目录，并拥有要检出的 Git 提交。

配置目录默认是 `~/.config/banzi`，数据目录默认是 `~/.local/share/banzi`。可用 `BANZI_CONFIG_DIR`、`BANZI_DATA_DIR` 或 `--config-dir`、`--data-dir` 覆盖。daemon 和客户端应使用同一套配置，才能找到正确的 socket。

### 无需模型账号的本地试跑

以下命令用 fake 引擎建立独立的项目组和数据库。它会在第一次分派时上报完成，可用于验证 CLI 和 daemon 是否接通。

```sh
mkdir -p tmp
demo_dir=$(mktemp -d "$PWD/tmp/banzi-demo.XXXXXX")
export BANZI_CONFIG_DIR="$demo_dir/config" BANZI_DATA_DIR="$demo_dir/data"
mkdir -p "$BANZI_CONFIG_DIR/teams" "$demo_dir/source"
git -C "$demo_dir/source" init -b main
git -C "$demo_dir/source" -c user.name=banzi-demo -c user.email=demo@example.invalid \
  commit --allow-empty -m "初始化演示仓库"

cat > "$BANZI_CONFIG_DIR/config.toml" <<TOML
[gateway]
listen = "127.0.0.1:0"
socket = "$demo_dir/control.sock"

[engines.fake]
adapter = "fake"
script = "member.json"

[agents.demo]
engine = "fake"
description = "演示成员"

[superagent]
agent = "demo"
TOML

cat > "$BANZI_CONFIG_DIR/teams/demo.toml" <<TOML
name = "demo"

[roots.source]
path = "$demo_dir/source"
max_access = "read"

[[members]]
id = "reader"
agent = "demo"
workdir = "source"
mode = "read"
TOML

cat > "$BANZI_CONFIG_DIR/member.json" <<'JSON'
{"version":1,"turns":[{"steps":[{"type":"tool","name":"report","arguments":{"status":"done","summary":"演示任务已执行"}}]}]}
JSON

printf '演示目录 %s\n' "$demo_dir"
```

## 运行

在装有 `banzi` 的终端执行。首次启动用前台运行，便于直接看到日志。

```sh
banzi teams check
BANZI_LOG=info banzi serve
```

在另一个终端同样将可执行文件放入 `PATH`，再运行 `banzi teams list` 和 `banzi status` 检查连接。如果使用了上面的演示配置，先把第二个终端的 `BANZI_CONFIG_DIR` 和 `BANZI_DATA_DIR` 设为演示目录下的 `config` 和 `data`。

daemon 默认在 `127.0.0.1:8765` 提供 WebSocket。本机 CLI 和 ACP 桥接使用 `[gateway].socket`，默认为 `~/.local/state/banzi/control.sock`。项目配置修改后可运行 `banzi reload`，监听地址或 socket 变更需重新启动 daemon。

前台运行时用 Ctrl-C 停止。`banzi restart --drain` 会等待活动轮次空闲再退出。由进程管理器托管时，它会按配置重新拉起。手动前台运行时，退出后再执行一次 `banzi serve`。恢复中断的任务用 `banzi recover <任务 ID>`。正式部署见 [部署说明](docs/deployment.md)。

## Web 前端

Banzi Web 位于 `web/`，可通过浏览器访问任务指挥台、待处理、Agent 会话和工作区文件。开发、运行与部署方法见 [Web 前端说明](docs/web.md)。

## 使用

### 创建任务与分派成员

以下用本地试跑的 `demo` 项目组演示。命令里的 `t_1` 和 `a_1` 应换成实际返回的 ID。用 `tasks status` 确认分派为 `done` 后再结束任务。

```sh
banzi tasks create --team demo "本地试跑"
banzi tasks assign t_1 reader --brief "验证分派和结果上报"
banzi tasks status t_1
banzi tasks result a_1
banzi tasks finish t_1 --summary "本地试跑完成"
```

真实项目默认由你驱动。创建时可以传 `--driver superagent`，也可以用 `banzi tasks hand-over t_1 --driver collab` 让 superagent 接手，你仍可介入。用 `banzi tasks take-over t_1` 收回驱动权。superagent 提交计划后，如需审批，可运行 `banzi tasks approve-plan t_1`。权限和提问可通过 `banzi attention list` 查看，再按提示用 `banzi attention answer` 应答。

### 处理能力请求

当 `server-dev` 调用 `request_build` 后，`banzi tasks status t_1` 会显示形如 `c_1` 的待分派请求。由你驱动时，可把它关联到执行成员。

```sh
banzi tasks assign t_1 server-build --request c_1 --brief "构建当前请求指定的目标"
banzi tasks result c_1
banzi tasks trace t_1
```

由 superagent 驱动时，banzi 会通知它选择成员。开启历史代分派后，符合当前权限且历史选择唯一的请求可由 banzi 直接分派，依据会记入轨迹。这个任务级开关默认关闭，在任何驱动模式下都可随时切换。

```sh
banzi tasks assignment-replay t_1 on
banzi tasks assignment-replay t_1 off
```

`banzi tasks cancel-tool c_1` 可取消能力请求，`r_1` 等 ID 则用于命令工具请求。若想把已结束任务的分派用于后续任务，可运行 `banzi tasks save-template t_1 --id team-build`，审阅生成的模板后用 `banzi tasks create --team zed --template team-build` 创建任务。若模板有占位符，用 `--arg 名称=值` 补齐。

### 从编辑器或远程客户端使用

- 在支持 ACP 的编辑器中，把 `banzi acp --team zed` 配为 stdio agent，并传入与 daemon 相同的配置和数据目录。可加 `--task t_1 --member server-dev`，在指定任务中创建成员分派。
- 远程客户端需支持 banzi 协议 v9。通过 VPN 或反向代理访问时，设好 `[gateway].public_url`，或使用 `banzi devices add phone --url wss://banzi.example.com/` 注册设备。旧 acp-mux 客户端需要迁移协议后才能连接。
- 常用查看命令可加 `--json`。例如 `banzi --json status`、`banzi tasks status t_1 --json`。调试时可用 `BANZI_LOG=debug`，成员进程日志在数据目录的 `logs/agents/` 下。

## 测试与文档

```sh
mkdir -p tmp docs/tmp
export TMPDIR="$PWD/docs/tmp" TEMP="$PWD/docs/tmp" TMP="$PWD/docs/tmp"
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
python3 script/check-layers.py
```

- [交接文档](docs/HANDOFF.md)记录实现进度与验证范围。
- [banzi 协议](docs/api/README.md)记录任务、请求和客户端接口。
- [适配器协议](docs/adapter-protocol.md)说明如何接入外置 agent，可用 `banzi adapter-check -- <程序> [参数…]` 自检。
- [Pi 适配器](docs/pi-adapter.md#6-工程目录结构与运行方式)说明 Pi 边车的构建、配置和验收步骤。
- [方向](docs/design/banzi-01-方向讨论.md)、[需求](docs/design/banzi-02-需求设计.md)、[方案](docs/design/banzi-03-方案设计与实现.md)和[开发计划](docs/design/banzi-04-开发计划.md)位于 `docs/design/`。

许可证 [GPL-3.0-or-later](LICENSE)。
