//! 走通骨架的集成测试:临时目录 + fake 引擎 → 装配 daemon → 本机 socket → CLI 客户端。
//! 也是后续集成测试的写法样板:用 `daemon::build` 装配,不经过 `serve`,不依赖真实引擎。
//!
//! 每实现一个方法分组,就在这里(或新的测试文件里)加一条端到端用例;
//! 最后一个用例里的“尚未实现”断言会随之失败,届时改成真实行为的断言。

use banzi::api::dispatch::Services;
use banzi::api::methods;
use banzi::api::types::TeamSummary;
use banzi::cli::client::Client;
use banzi::config::Config;
use banzi::config::watch::ConfigHandle;
use banzi::paths::Dirs;
use banzi::store::Store;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

const GLOBAL: &str = r#"
[engines.fake]
adapter = "fake"

[agents.fake-dev]
engine = "fake"

[superagent]
agent = "fake-dev"
"#;

const TEAM: &str = r#"
name = "demo"

[roots.src]
path = "/tmp"
max_access = "write"
commands = { check = "true" }

[[members]]
id = "dev"
agent = "fake-dev"
description = "开发"
workdir = "src"
mode = "worktree"
tools = ["check"]

[[tools]]
name = "check"
description = "静态检查"
command = "check"
"#;

struct Harness {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    services: Arc<Services>,
}

async fn start() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    std::fs::create_dir_all(dirs.teams_config_dir()).unwrap();
    std::fs::write(dirs.global_config(), GLOBAL).unwrap();
    std::fs::write(dirs.teams_config_dir().join("demo.toml"), TEAM).unwrap();

    // check_fs = false:/tmp 不是 Git 仓库,这里只测接线。
    let config = Config::load(&dirs, false).unwrap();
    let store = Store::open(&dirs.sqlite()).unwrap();
    let services = banzi::daemon::build(dirs.clone(), ConfigHandle::fixed(dirs, config), store);

    let socket = dir.path().join("control.sock");
    tokio::spawn({
        let services = services.clone();
        let socket = socket.clone();
        async move { banzi::gateway::serve_socket(services, &socket).await }
    });
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Harness {
        _dir: dir,
        socket,
        services,
    }
}

#[tokio::test]
async fn hello_and_teams_list_over_local_socket() {
    let harness = start().await;
    let mut client = Client::connect(&harness.socket, "test", None)
        .await
        .unwrap();
    assert_eq!(client.server.protocol, banzi::api::PROTOCOL_VERSION);
    assert_eq!(client.server.device, "local");

    let teams: Vec<TeamSummary> = client.call(methods::TEAMS_LIST, &json!({})).await.unwrap();
    assert_eq!(teams.len(), 1);
    assert!(teams[0].ok, "{:?}", teams[0].errors);
    assert_eq!(teams[0].members[0].id.as_str(), "dev");
    assert_eq!(teams[0].members[0].agent, "fake-dev");
    assert_eq!(teams[0].members[0].engine, "fake");
    // 每个项目组有且只有一个 superagent:这里用的是全局默认的 agent 定义。
    assert_eq!(teams[0].superagent.as_deref(), Some("fake-dev"));
}

#[tokio::test]
async fn protocol_version_mismatch_is_rejected() {
    let harness = start().await;
    let stream = tokio::net::UnixStream::connect(&harness.socket)
        .await
        .unwrap();
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
    let (reader, mut writer) = stream.into_split();
    let hello = json!({
        "jsonrpc": "2.0", "id": 1, "method": "hello",
        "params": { "protocol": 999, "client": { "name": "old-app", "version": "0" } }
    });
    writer
        .write_all(format!("{hello}\n").as_bytes())
        .await
        .unwrap();
    let line = BufReader::new(reader)
        .lines()
        .next_line()
        .await
        .unwrap()
        .unwrap();
    let reply: Value = serde_json::from_str(&line).unwrap();
    // 返回双方版本(R-API-2)。
    assert_eq!(reply["error"]["data"]["client"], 999);
    assert_eq!(
        reply["error"]["data"]["server"],
        banzi::api::PROTOCOL_VERSION
    );
}

#[tokio::test]
async fn fake_engine_self_check_passes() {
    let harness = start().await;
    let health = harness.services.host.self_check().await;
    assert!(health["fake"].ok);
}

#[tokio::test]
async fn implemented_tasks_and_unknown_method_errors() {
    let harness = start().await;
    let mut client = Client::connect(&harness.socket, "test", None)
        .await
        .unwrap();
    let task = client
        .call::<_, Value>(methods::TASKS_CREATE, &json!({"team":"demo","prompt":"x"}))
        .await
        .unwrap();
    assert_eq!(task["state"], "running");
    let error = client
        .call::<_, Value>("no/such_method", &json!({}))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("未知方法"), "{error}");
}

#[tokio::test]
async fn attention_reconnect_replays_original_added_and_resolved_snapshots() {
    use banzi::router::attention::{Answer, AttentionKind, NewAttention};
    let h = start().await;
    let attention = &h.services.router.attention;
    let item = attention
        .add(NewAttention {
            kind: AttentionKind::Question,
            team: None,
            task: None,
            assignment: None,
            session: None,
            title: "请选择".into(),
            payload: json!({"question":"颜色"}),
            options: vec![],
        })
        .unwrap();
    attention
        .resolve(
            &item.id,
            "phone",
            Answer {
                option: None,
                text: Some("Blue".into()),
                updated_input: None,
            },
        )
        .unwrap();
    let mut client = Client::connect(&h.socket, "reconnected", None)
        .await
        .unwrap();
    let subscribed: Value = client
        .call(
            methods::SUBSCRIBE,
            &json!({"resource":"attention","cursor":0}),
        )
        .await
        .unwrap();
    assert_eq!(subscribed["cursor"], 2);
    let first = client.next_frame().await.unwrap();
    let second = client.next_frame().await.unwrap();
    assert_eq!(first["method"], methods::N_ATTENTION_ADDED);
    assert!(first["params"]["resolution"].is_null());
    assert_eq!(first["params"]["cursor"], 1);
    assert_eq!(second["method"], methods::N_ATTENTION_RESOLVED);
    assert_eq!(second["params"]["resolution"]["answer"]["text"], "Blue");
    assert_eq!(second["params"]["cursor"], 2);
    assert!(attention.open_items().unwrap().is_empty());
}
