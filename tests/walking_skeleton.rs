//! 走通骨架的集成测试:临时目录 + fake 引擎 → 装配 daemon → 本机 socket → CLI 客户端。
//! 也是后续集成测试的写法样板:用 `daemon::build` 装配,不经过 `serve`,不依赖真实引擎。
//!
//! 每实现一个方法分组,就在这里(或新的测试文件里)加一条端到端用例;
//! 最后一个用例里的“尚未实现”断言会随之失败,届时改成真实行为的断言。

mod support;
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

"#;

const TEAM: &str = r#"
name = "demo"
repo.url = "./fixture"
superagent.engine = "fake"
repo.commands.check = "true"

[roots.src]
path = "ROOT_PATH"
max_access = "write"


[[members]]
id = "dev"
engine = "fake"
model = "test-model"
display_name = "开发者"
description = "开发"
tools = ["check"]

[[tools]]
name = "check"
description = "静态检查"
command = "check"
"#;

struct Harness {
    dir: tempfile::TempDir,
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
    let socket = dir.path().join("control.sock");
    std::fs::write(
        dirs.global_config(),
        format!("{GLOBAL}\n[gateway]\nsocket={socket:?}\n"),
    )
    .unwrap();
    let root = dir.path().join("src");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        dirs.teams_config_dir().join("demo.toml"),
        TEAM.replace("ROOT_PATH", root.to_str().unwrap()),
    )
    .unwrap();

    // 登记目录与任务目录互相独立，便于检查文件访问范围。
    support::init_repo(&dirs.config.join("fixture"));
    let config = Config::load_with(&dirs, false, banzi::workspace::managed::prepare).unwrap();
    let store = Store::open(&dirs.sqlite()).unwrap();
    let services = banzi::daemon::build(dirs.clone(), ConfigHandle::fixed(dirs, config), store);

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
        dir,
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
    assert_eq!(teams[0].roots.len(), 1);
    assert_eq!(teams[0].roots[0].name, "src");
    assert_eq!(teams[0].roots[0].path, harness.dir.path().join("src"));
    assert!(teams[0].ok, "{:?}", teams[0].errors);
    assert_eq!(teams[0].members[0].id.as_str(), "dev");
    assert_eq!(teams[0].members[0].display_name.as_deref(), Some("开发者"));
    assert_eq!(teams[0].members[0].model.as_deref(), Some("test-model"));
    assert_eq!(teams[0].members[0].engine, "fake");
    assert_eq!(teams[0].superagent.as_ref().unwrap().engine, "fake");
    assert!(client.server.capabilities.iter().any(|c| c == "roles"));
}

fn assert_thinking_catalog(response: &Value) {
    let models = response["models"].as_array().unwrap();
    let find = |id: &str| models.iter().find(|model| model["id"] == id).unwrap();
    assert_eq!(
        find("test-model")["thinking_levels"],
        json!(["low", "medium"])
    );
    assert_eq!(find("fake-plain")["thinking_levels"], json!([]));
    assert!(find("fake-unknown").get("thinking_levels").is_none());
}

#[tokio::test]
async fn configuration_editor_methods_use_the_daemon_protocol() {
    let harness = start().await;
    let mut client = Client::connect(&harness.socket, "test", None)
        .await
        .unwrap();
    let catalog: Value = client
        .call(methods::CONFIG_INDEX, &json!({}))
        .await
        .unwrap();
    assert!(
        catalog["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file == "config.toml")
    );
    let schema: Value = client
        .call(methods::CONFIG_SCHEMA, &json!({}))
        .await
        .unwrap();
    assert!(schema["global"].is_object());
    let document: Value = client
        .call(methods::CONFIG_READ, &json!({"file":"config.toml"}))
        .await
        .unwrap();
    assert!(document["text"].as_str().unwrap().contains("engines.fake"));
    let check: Value = client
        .call(methods::CONFIG_CHECK, &json!({}))
        .await
        .unwrap();
    assert_eq!(check["ok"], true);
    let models: Value = client
        .call(methods::CONFIG_MODELS, &json!({"engine_name":"fake"}))
        .await
        .unwrap();
    assert_eq!(models["supported"], true);
    assert_thinking_catalog(&models);

    // 保存到磁盘但尚未重载时，模型查询也必须读取已保存的引擎配置。
    let config_path = harness.dir.path().join("config/config.toml");
    let mut saved_text = std::fs::read_to_string(&config_path).unwrap();
    saved_text.push_str("\n[engines.saved]\nadapter = \"fake\"\n");
    std::fs::write(config_path, saved_text).unwrap();
    let saved_models: Value = client
        .call(methods::CONFIG_MODELS, &json!({"engine_name":"saved"}))
        .await
        .unwrap();
    assert_eq!(saved_models["supported"], true);
    assert!(
        client
            .call::<_, Value>(
                methods::CONFIG_MODELS,
                &json!({"engine_name":"fake","auth_home":"/tmp/banzi-untrusted-auth"}),
            )
            .await
            .is_err()
    );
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
        "params": { "protocol": 8, "client": { "name": "old-app", "version": "0" } }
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
    assert_eq!(reply["error"]["data"]["client"], 8);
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

impl Harness {
    async fn rpc(&self, method: &str, params: Value) -> banzi::Result<Value> {
        use banzi::api::dispatch::{Conn, Origin, dispatch};
        let mut conn = Conn::new(Origin::Local);
        dispatch(
            &self.services,
            &mut conn,
            methods::HELLO,
            json!({"protocol":banzi::api::PROTOCOL_VERSION,"client":{"name":"test","version":"1"}}),
        )
        .await?;
        dispatch(&self.services, &mut conn, method, params).await
    }
}

#[tokio::test]
async fn task_paths_and_worktree_file_access() {
    let h = start().await;
    let task = h
        .rpc(
            methods::TASKS_CREATE,
            json!({"team":"demo","prompt":"检查工作区"}),
        )
        .await
        .unwrap();
    let dir = h
        .services
        .orchestrator
        .dirs
        .task(&"demo".into(), &task["id"].as_str().unwrap().into());
    let tree = h
        .rpc(methods::TASKS_GET, json!({"task":task["id"]}))
        .await
        .unwrap();
    assert_eq!(tree["assignments"], json!([]));
    assert_eq!(tree["task"]["task_dir"], json!(dir));
    assert!(!dir.join("PLAN.md").exists());

    let teams = h.rpc(methods::TEAMS_LIST, json!({})).await.unwrap();
    let repo = h
        .services
        .orchestrator
        .dirs
        .team_repo(&"demo".into())
        .canonicalize()
        .unwrap();
    let main = repo;
    let repo = main.join("public");
    assert_eq!(teams[0]["repo"]["path"], json!(repo));
    assert_eq!(teams[0]["roots"][0]["max_access"], "write");
    std::fs::write(repo.join("sample.txt"), "业务代码").unwrap();
    let listing = h
        .rpc(methods::WORKSPACE_BROWSE, json!({"path":repo}))
        .await
        .unwrap();
    assert!(
        listing["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == "sample.txt")
    );
    assert_eq!(
        h.rpc(methods::FILES_READ, json!({"path":repo.join("sample.txt")}))
            .await
            .unwrap()["content"],
        "业务代码"
    );
    std::os::unix::fs::symlink("../../meta", repo.join("meta-link")).unwrap();
    std::os::unix::fs::symlink("../.git", repo.join("objects-link")).unwrap();
    let worktree = dir.join("homes/dev");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join("a"), "班子").unwrap();
    let outside = h.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("private"), "x").unwrap();
    std::os::unix::fs::symlink(&outside, worktree.join("link")).unwrap();
    let browse = h
        .rpc(methods::WORKSPACE_BROWSE, json!({"path":worktree}))
        .await
        .unwrap();
    assert_eq!(browse["truncated"], false);
    assert_eq!(browse["entries"][0]["size"], 6);
    assert_eq!(browse["entries"].as_array().unwrap().len(), 1);
    let listing = h
        .rpc(methods::WORKSPACE_BROWSE, json!({"path":dir}))
        .await
        .unwrap();
    let entries = listing["entries"].as_array().unwrap();
    assert!(!entries.iter().any(|e| e["name"] == ".git"));
    assert!(entries.iter().any(|e| e["name"] == ".banzi"));
    let snapshot = h
        .rpc(
            methods::FILES_READ,
            json!({"path":dir.join(".banzi/task.json")}),
        )
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(snapshot["content"].as_str().unwrap()).unwrap()["id"],
        task["id"]
    );
    std::os::unix::fs::symlink(main.join(".git"), worktree.join("gitdata")).unwrap();
    std::os::unix::fs::symlink(dir.join(".git"), worktree.join("pointer")).unwrap();
    std::os::unix::fs::symlink(main.join(".git/objects"), h.dir.path().join("src/alias")).unwrap();
    assert_eq!(
        h.rpc(methods::FILES_READ, json!({"path":worktree.join("a")}))
            .await
            .unwrap()["content"],
        "班子"
    );
    for (method, path) in [
        (methods::WORKSPACE_BROWSE, main.clone()),
        (methods::WORKSPACE_BROWSE, main.join(".git/objects")),
        (methods::WORKSPACE_BROWSE, repo.join("objects-link")),
        (methods::WORKSPACE_BROWSE, h.dir.path().join("src/alias")),
        (methods::FILES_READ, dir.join(".git")),
        (methods::FILES_READ, worktree.join("pointer")),
        (methods::FILES_READ, worktree.join("gitdata/HEAD")),
        (methods::FILES_READ, repo.join("../.git/HEAD")),
        (methods::WORKSPACE_BROWSE, repo.join("meta-link")),
        (methods::WORKSPACE_BROWSE, worktree.join("link")),
        (methods::FILES_READ, worktree.join("link/private")),
    ] {
        assert_eq!(
            h.rpc(method, json!({"path":path}))
                .await
                .unwrap_err()
                .code(),
            -32005
        );
    }
}

#[tokio::test]
async fn directory_scan_truncates_only_after_two_thousand_entries() {
    let h = start().await;
    let root = h.dir.path().join("src");
    std::fs::create_dir(root.join("0000")).unwrap();
    for i in 1..2000 {
        std::fs::File::create(root.join(format!("{i:04}"))).unwrap();
    }
    for truncated in [false, true] {
        if truncated {
            std::fs::File::create(root.join("2000")).unwrap();
        }
        let listing = h
            .rpc(methods::WORKSPACE_BROWSE, json!({"path":root}))
            .await
            .unwrap();
        let entries = listing["entries"].as_array().unwrap();
        assert_eq!(listing["truncated"], truncated);
        assert_eq!(entries.len(), 2000);
        assert!(
            entries
                .windows(2)
                .all(|w| w[0]["name"].as_str() < w[1]["name"].as_str())
        );
        if !truncated {
            assert_eq!(entries[0]["directory"], true);
            assert!(entries[0].get("size").is_none());
        }
    }
}

#[tokio::test]
async fn utf8_file_pages_preserve_bytes_and_reject_malformed_ranges() {
    let h = start().await;
    let path = h.dir.path().join("src/text");
    for text in ["abc中文🙂".to_owned(), "x".repeat(65535) + "🙂中文"] {
        std::fs::write(&path, &text).unwrap();
        let limit = (text.len() < 100).then_some(1);
        let mut content = String::new();
        loop {
            let offset = content.len();
            let page = h
                .rpc(
                    methods::FILES_READ,
                    json!({"path":path,"offset":offset,"limit":limit}),
                )
                .await
                .unwrap();
            content.push_str(page["content"].as_str().unwrap());
            assert_eq!(page["next_offset"], content.len());
            if page["truncated"] == false {
                break;
            }
            assert!(content.len() > offset);
        }
        assert_eq!(content, text);
    }
    for (bytes, offset) in [
        (b"abc\xffx".as_slice(), 0),
        (b"abc\xf0\x9f", 0),
        ("🙂".as_bytes(), 1),
        (b"ab\0c", 0),
    ] {
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(
            h.rpc(methods::FILES_READ, json!({"path":path,"offset":offset}))
                .await
                .unwrap_err()
                .code(),
            -32602
        );
    }
}

async fn paginated_harness() -> Harness {
    let h = start().await;
    h.services
        .store
        .conn()
        .execute_batch(
            "
        WITH RECURSIVE ids(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM ids WHERE n<105)
        INSERT INTO tasks(team,title,prompt,driver,state,created_at,updated_at)
        SELECT 'demo','x','x','me','new','now','now' FROM ids;
        INSERT INTO sessions(team,member,role,task_id,engine,cwd,created_at,updated_at)
        SELECT team,'dev','member',1,'fake','.','now','now' FROM tasks;
        UPDATE tasks SET state='done', ended_at='now' WHERE id=104;
        UPDATE sessions SET task_id=2 WHERE id=104;",
        )
        .unwrap();
    h
}

#[tokio::test]
async fn list_pages_keep_filters_and_internal_full_scans() {
    let h = paginated_harness().await;
    let mut client = Client::connect(&h.socket, "test", None).await.unwrap();
    for (method, filter, prefix) in [
        (methods::TASKS_LIST, json!({"team":"demo"}), "t_"),
        (
            methods::SESSIONS_LIST,
            json!({"team":"demo","task":"t_1"}),
            "s_",
        ),
    ] {
        let first = h.rpc(method, filter.clone()).await.unwrap();
        assert_eq!(first.as_array().unwrap().len(), 100);
        let mut next = filter.clone();
        next["before"] = first[99]["id"].clone();
        next["limit"] = json!(4);
        let rest = h.rpc(method, next).await.unwrap();
        assert_eq!(rest[0]["id"], format!("{prefix}4"));
        assert_eq!(rest[3]["id"], format!("{prefix}1"));
        let all = client.list_all(method, filter).await.unwrap();
        let ids: Vec<_> = all
            .iter()
            .map(|v| v["id"].as_str().unwrap().to_owned())
            .collect();
        let expected: Vec<_> = (1..=105)
            .rev()
            .filter(|n| *n != 104)
            .map(|n| format!("{prefix}{n}"))
            .collect();
        assert_eq!(ids, expected);
        for invalid in [
            json!({"limit":0}),
            json!({"limit":501}),
            json!({"before":"a_3"}),
            json!({"before":3}),
        ] {
            assert_eq!(h.rpc(method, invalid).await.unwrap_err().code(), -32602);
        }
    }
    let ended = h
        .rpc(
            methods::TASKS_LIST,
            json!({"before":"t_105","all":true,"limit":1}),
        )
        .await
        .unwrap();
    assert_eq!(ended[0]["id"], "t_104");
    let board = h.rpc(methods::BOARD_GET, json!({})).await.unwrap();
    assert_eq!(board["queued"].as_array().unwrap().len(), 104);
    assert_eq!(
        h.services.router.list_sessions(None, None).unwrap().len(),
        105
    );
}

#[tokio::test]
async fn cli_and_acp_follow_list_pages() {
    let h = paginated_harness().await;
    let cli = tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"))
        .arg("--data-dir")
        .arg(&h.services.orchestrator.dirs.data)
        .arg("--config-dir")
        .arg(&h.services.orchestrator.dirs.config)
        .args(["--json", "tasks", "list"])
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_secs(10), cli)
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    assert_eq!(
        serde_json::from_slice::<Vec<Value>>(&output.stdout)
            .unwrap()
            .len(),
        104
    );

    h.services
        .store
        .conn()
        .execute(
            "INSERT INTO sessions(team,member,role,task_id,engine,cwd,created_at,updated_at)
        VALUES('demo','superagent','superagent',1,'fake','.','now','now')",
            [],
        )
        .unwrap();
    let mut bridge = tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"))
        .arg("--data-dir")
        .arg(&h.services.orchestrator.dirs.data)
        .arg("--config-dir")
        .arg(&h.services.orchestrator.dirs.config)
        .args(["acp", "--team", "demo"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let mut input = bridge.stdin.take().unwrap();
        for frame in [
            json!({"id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{"subagents":{}}}}),
            json!({"id":2,"method":"session/load","params":{"sessionId":"s_106"}}),
        ] {
            input
                .write_all(format!("{frame}\n").as_bytes())
                .await
                .unwrap();
        }
    }
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        bridge.wait_with_output(),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(output.status.success(), "{:?}", output.stderr);
    let frames: Vec<Value> = serde_json::Deserializer::from_slice(&output.stdout)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        frames
            .iter()
            .any(|f| f["id"] == 2 && f.get("result").is_some()),
        "{:?}",
        frames.last()
    );
    let children: std::collections::HashSet<_> = frames
        .iter()
        .filter(|f| f["params"]["update"]["sessionUpdate"] == "subagent_update")
        .map(|f| f["params"]["update"]["sessionId"].as_str().unwrap())
        .collect();
    assert_eq!(children.len(), 104);
    assert!(children.contains("s_1"));
}

#[tokio::test]
async fn session_metadata_matches_launch_changes_and_offline_history() {
    let h = start().await;
    let mut observer = Client::connect(&h.socket, "observer", None).await.unwrap();
    let session = h
        .rpc(
            methods::SESSIONS_CREATE,
            json!({"team":"demo","member":"dev"}),
        )
        .await
        .unwrap();
    assert_eq!(session["settings"]["model"], "test-model");
    assert_eq!(session["capabilities"]["set_model"], true);
    assert_eq!(
        session["permission_modes"],
        json!(["default", "strict", "plan"])
    );
    let notice = tokio::time::timeout(std::time::Duration::from_secs(3), observer.next_frame())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notice["method"], methods::N_SESSIONS_CHANGED);
    assert_eq!(notice["params"], session);
    let id = session["id"].as_str().unwrap();
    let catalog = h
        .rpc(methods::SESSIONS_MODELS, json!({"session":id}))
        .await
        .unwrap();
    assert_thinking_catalog(&catalog);
    for (method, field, value) in [
        (methods::SESSIONS_SET_MODEL, "model", "new-model"),
        (methods::SESSIONS_SET_MODE, "mode", "strict"),
        (methods::SESSIONS_SET_THINKING, "thinking", "high"),
    ] {
        let mut params = json!({"session":id});
        params[field] = json!(value);
        h.rpc(method, params).await.unwrap();
    }
    let updated = h
        .rpc(methods::SESSIONS_GET, json!({"session":id}))
        .await
        .unwrap();
    assert_eq!(
        updated["settings"],
        json!({"model":"new-model","mode":"strict","thinking":"high"})
    );
    assert_eq!(
        h.rpc(methods::SESSIONS_LIST, json!({})).await.unwrap()[0],
        updated
    );
    h.services.host.stop(&id.into()).await.unwrap();
    let historical = h
        .rpc(methods::SESSIONS_GET, json!({"session":id}))
        .await
        .unwrap();
    assert_eq!(historical["settings"], updated["settings"]);
    assert!(historical.get("capabilities").is_none());
    assert!(historical.get("permission_modes").is_none());
}
