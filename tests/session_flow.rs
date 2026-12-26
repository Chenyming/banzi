//! 配置、daemon、本机 socket、真实 fake 事件泵的会话闭环。
mod support;
use banzi::{
    api::{dispatch::Services, methods as m},
    cli::client::Client,
    config::{Config, watch::ConfigHandle},
    paths::Dirs,
    store::Store,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

// 每套隔离夹具都要克隆仓库、建资料工作树和初始化数据库。限制无关测试同时建库的数量，
// 在首次连通后立即释放，不限制各用例内部的并发请求、断线重连或重复启动。
static COLD_STARTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

struct Harness {
    _dir: tempfile::TempDir,
    services: Arc<Services>,
    client: Client,
    socket: std::path::PathBuf,
    server: tokio::task::JoinHandle<banzi::Result<()>>,
}
impl Drop for Harness {
    fn drop(&mut self) {
        self.server.abort();
    }
}
async fn harness(turns: Value) -> Harness {
    let _startup = COLD_STARTS.acquire().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    std::fs::create_dir_all(dirs.teams_config_dir()).unwrap();
    support::init_repo(&dirs.config.join("fixture"));
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(
        dirs.global_config(),
        "[engines.fake]\nadapter='fake'\nscript='scenario.json'\n",
    )
    .unwrap();
    std::fs::write(
        dirs.config.join("scenario.json"),
        json!({"version":2,"turns":turns}).to_string(),
    )
    .unwrap();
    std::fs::write(dirs.teams_config_dir().join("demo.toml"),format!("name='demo'\nrepo.url='./fixture'\nsuperagent.engine='fake'\n[roots.src]\npath='{}/src'\nmax_access='write'\n[[members]]\nid='dev'\nengine='fake'\ndescription='测试'\nadd_dirs.src='read'\n",dir.path().display())).unwrap();
    let config = Config::load_with(&dirs, false, banzi::workspace::managed::prepare).unwrap();
    let store = Store::open(&dirs.sqlite()).unwrap();
    let services = banzi::daemon::build(dirs.clone(), ConfigHandle::fixed(dirs, config), store);
    let socket = dir.path().join("control.sock");
    let server = tokio::spawn({
        let s = services.clone();
        let p = socket.clone();
        async move { banzi::gateway::serve_socket(s, &p).await }
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while !socket.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let client = Client::connect(&socket, "test", None).await.unwrap();
    Harness {
        _dir: dir,
        services,
        client,
        socket,
        server,
    }
}
async fn call(c: &mut Client, method: &str, params: Value) -> Value {
    tokio::time::timeout(Duration::from_secs(3), c.call(method, &params))
        .await
        .expect("请求超时")
        .unwrap()
}
async fn create(h: &mut Harness) -> String {
    call(
        &mut h.client,
        m::SESSIONS_CREATE,
        json!({"team":"demo","member":"dev"}),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .into()
}
async fn prompt(h: &mut Harness, id: &str, text: &str) {
    call(
        &mut h.client,
        m::SESSIONS_PROMPT,
        json!({"session":id,"content":[{"type":"text","text":text}]}),
    )
    .await;
}
async fn idle(h: &Harness, id: &str) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if h.services.router.turn_state(&id.into()) == banzi::router::TurnState::Idle {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}
async fn attention(h: &Harness) -> banzi::router::attention::AttentionItem {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(item) = h
                .services
                .router
                .attention
                .open_items()
                .unwrap()
                .into_iter()
                .next()
            {
                break item;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn queued_prompts_snapshot_and_lossless_replay_survive_reopen() {
    let mut h=harness(json!([{"steps":[{"type":"message","text":"A"},{"type":"delay","ms":30},{"type":"message","text":"B"}]},{"steps":[{"type":"message","text":"C"}]}])).await;
    let id = create(&mut h).await;
    prompt(&mut h, &id, "一").await;
    prompt(&mut h, &id, "二").await;
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let history = h
                .services
                .router
                .history(&id.as_str().into(), None, 50)
                .unwrap();
            if history
                .entries
                .iter()
                .any(|e| serde_json::to_value(&e.event).unwrap()["text"] == "C")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    idle(&h, &id).await;
    let events = h
        .services
        .router
        .events_after(&id.as_str().into(), 0)
        .unwrap();
    assert_eq!(events.len(), 9);
    assert_eq!(
        events.iter().map(|e| e.seq).collect::<Vec<_>>(),
        (1..=9).collect::<Vec<_>>()
    );
    let history = call(
        &mut h.client,
        m::SESSIONS_HISTORY,
        json!({"session":id,"limit":2}),
    )
    .await;
    assert_eq!(history["entries"].as_array().unwrap().len(), 2);
    assert!(history["before"].is_number());
    let older = call(
        &mut h.client,
        m::SESSIONS_HISTORY,
        json!({"session":id,"before":history["before"],"limit":6}),
    )
    .await;
    assert!(
        older["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["event"]["text"] == "AB")
    );
    assert_ne!(events[0].turn_id, events[5].turn_id);
    let mut reconnect = Client::connect(&h.socket, "reconnect", None).await.unwrap();
    call(
        &mut reconnect,
        m::SUBSCRIBE,
        json!({"resource":format!("session:{id}"),"cursor":2}),
    )
    .await;
    let mut seqs = Vec::new();
    while seqs.len() < 7 {
        let f = tokio::time::timeout(Duration::from_secs(2), reconnect.next_frame())
            .await
            .unwrap()
            .unwrap();
        if f["method"] == m::N_SESSIONS_EVENT {
            seqs.push(f["params"]["seq"].as_u64().unwrap());
        }
    }
    assert_eq!(seqs, (3..=9).collect::<Vec<_>>());
    let disk = Store::open(&h._dir.path().join("data/state.sqlite")).unwrap();
    // 使用实际 sqlite 路径重开,确认历史并非只存在于内存。
    let persisted: i64 = disk
        .conn()
        .query_row("SELECT count(*) FROM session_events", [], |r| r.get(0))
        .unwrap();
    assert_eq!(persisted, 9);
    drop(disk);
    h.services.host.stop(&id.as_str().into()).await.unwrap();
}

#[tokio::test]
async fn permission_first_answer_wins_and_cancel_invalidates_question() {
    let mut h=harness(json!([{"steps":[{"type":"permission","tool_name":"fake","input":{},"action":{"kind":"other"},"on_allow":[{"type":"message","text":"允许后"}]}]},{"steps":[{"type":"question","question":"等回答"}]},{"steps":[{"type":"message","text":"继续成功"}]}])).await;
    let id = create(&mut h).await;
    prompt(&mut h, &id, "开始").await;
    let pending = attention(&h).await;
    call(
        &mut h.client,
        m::ATTENTION_ANSWER,
        json!({"id":pending.id,"option":"allow"}),
    )
    .await;
    let again = h
        .client
        .call::<_, Value>(
            m::ATTENTION_ANSWER,
            &json!({"id":pending.id,"option":"deny"}),
        )
        .await;
    assert!(again.unwrap_err().to_string().contains("已由"));
    idle(&h, &id).await;
    prompt(&mut h, &id, "提问").await;
    let question = attention(&h).await;
    call(&mut h.client, m::SESSIONS_CANCEL, json!({"session":id})).await;
    idle(&h, &id).await;
    assert!(h.services.router.attention.open_items().unwrap().is_empty());
    assert!(
        h.client
            .call::<_, Value>(
                m::ATTENTION_ANSWER,
                &json!({"id":question.id,"text":"迟到"})
            )
            .await
            .is_err()
    );
    let session = banzi::ids::SessionId::from(id.clone());
    let replay = h.services.router.events_after(&session, 0).unwrap();
    let refs: Vec<_> = replay
        .iter()
        .filter_map(|e| match &e.event {
            banzi::event::EventPayload::AttentionRef {
                attention_id,
                status,
                ..
            } if attention_id == pending.id.as_str() => Some(*status),
            _ => None,
        })
        .collect();
    assert_eq!(
        refs,
        [
            banzi::event::CardStatus::Pending,
            banzi::event::CardStatus::Resolved
        ]
    );
    let history = h.services.router.history(&session, None, 100).unwrap();
    assert_eq!(history.entries.iter().filter(|e|matches!(&e.event,banzi::event::EventPayload::AttentionRef{attention_id,..} if attention_id==pending.id.as_str())).count(),1);
    prompt(&mut h, &id, "继续").await;
    idle(&h, &id).await;
    assert!(
        call(&mut h.client, m::SESSIONS_HISTORY, json!({"session":id}))
            .await
            .to_string()
            .contains("继续成功")
    );
    h.services.host.stop(&id.as_str().into()).await.unwrap();
}

#[tokio::test]
async fn direct_rule_file_permission_is_denied_without_user_attention() {
    let mut h = harness(json!([{"steps":[{"type":"permission","tool_name":"fake","input":{},"action":{"kind":"edit","paths":["AGENTS.md"]},"on_deny":[{"type":"message","text":"RULE_DENIED"}],"on_allow":[{"type":"message","text":"SHOULD_NOT_ALLOW"}]}]}])).await;
    let id = create(&mut h).await;
    prompt(&mut h, &id, "尝试写规则").await;
    idle(&h, &id).await;
    let history = call(&mut h.client, m::SESSIONS_HISTORY, json!({"session":id}))
        .await
        .to_string();
    assert!(history.contains("RULE_DENIED") && !history.contains("SHOULD_NOT_ALLOW"));
    assert!(h.services.router.attention.open_items().unwrap().is_empty());
    h.services.host.stop(&id.as_str().into()).await.unwrap();
}

#[tokio::test]
async fn native_memory_setting_change_invalidates_running_definition() {
    let mut h = harness(json!([])).await;
    let id = create(&mut h).await;
    let session = id.as_str().into();
    assert!(!h.services.host.needs_restart(&session).unwrap());
    let path = h.services.orchestrator.dirs.global_config();
    let config = std::fs::read_to_string(&path).unwrap();
    std::fs::write(path, format!("{config}\n[memory]\nisolate_native=false\n")).unwrap();
    h.services.config.reload().unwrap();
    assert!(h.services.host.needs_restart(&session).unwrap());
    h.services.host.stop(&session).await.unwrap();
}

#[tokio::test]
async fn invalid_session_id_never_selects_first_session() {
    let mut h = harness(json!([])).await;
    let id = create(&mut h).await;
    for bad in ["garbage", "s_0", "t_1"] {
        assert!(h.services.router.get_session(&bad.into()).is_err());
    }
    h.services.host.stop(&id.as_str().into()).await.unwrap();
}

#[tokio::test]
async fn websocket_auth_health_and_revocation() {
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio_tungstenite::tungstenite::Message;
    let h = harness(json!([])).await;
    let reservation = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = reservation.local_addr().unwrap();
    drop(reservation);
    let services = h.services.clone();
    let server =
        tokio::spawn(
            async move { banzi::gateway::serve_websocket(services, &addr.to_string()).await },
        );
    let mut tcp = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Ok(tcp) = tokio::net::TcpStream::connect(addr).await {
                break tcp;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    tcp.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .unwrap();
    let mut health = String::new();
    tcp.read_to_string(&mut health).await.unwrap();
    assert!(health.starts_with("HTTP/1.1 200"));
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let origin = format!("http://{addr}");
    let page = http
        .get(format!("{origin}/?device=web"))
        .send()
        .await
        .unwrap();
    assert_eq!(page.headers()["content-type"], "text/html");
    let html = page.text().await.unwrap();
    let script = html
        .split('"')
        .find(|s| s.starts_with("/assets/") && s.ends_with(".js"))
        .unwrap();
    let asset = http.head(format!("{origin}{script}")).send().await.unwrap();
    assert_eq!(asset.status(), 200);
    assert!(
        asset.headers()["content-type"]
            .to_str()
            .unwrap()
            .contains("javascript")
    );
    assert!(
        asset.headers()["content-length"]
            .to_str()
            .unwrap()
            .parse::<usize>()
            .unwrap()
            > 0
    );
    assert!(asset.bytes().await.unwrap().is_empty());
    let missing = http
        .get(format!("{origin}/missing.js"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    assert_eq!(
        http.get(format!("{origin}/ws"))
            .send()
            .await
            .unwrap()
            .status(),
        426
    );
    let token = h.services.store.add_device("test-phone").unwrap();
    let (mut socket, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .unwrap();
    socket.send(Message::Text(json!({"id":1,"method":"hello","params":{"protocol":banzi::api::PROTOCOL_VERSION,"client":{"name":"test","version":"1"},"token":token}}).to_string().into())).await.unwrap();
    let response = socket.next().await.unwrap().unwrap();
    let response: Value = serde_json::from_str(response.to_text().unwrap()).unwrap();
    assert_eq!(response["result"]["device"], "test-phone");
    h.services.store.revoke_device("test-phone").unwrap();
    socket
        .send(Message::Text(
            json!({"id":2,"method":"teams/list","params":{}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match socket.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                Some(Ok(Message::Text(text))) => panic!("吊销后不应再返回数据:{text}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let (mut invalid, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
        .await
        .unwrap();
    invalid.send(Message::Text(json!({"id":3,"method":"hello","params":{"protocol":banzi::api::PROTOCOL_VERSION,"client":{"name":"test","version":"1"},"token":"bad"}}).to_string().into())).await.unwrap();
    let frame = invalid.next().await.unwrap().unwrap();
    assert!(
        serde_json::from_str::<Value>(frame.to_text().unwrap())
            .unwrap()
            .get("error")
            .is_some()
    );
    server.abort();
}

#[test]
fn tokens_are_unique_hashed_revocable_and_server_identity_persists() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.sqlite");
    let store = Store::open(&path).unwrap();
    let a = store.add_device("a").unwrap();
    let b = store.add_device("b").unwrap();
    assert_ne!(a, b);
    assert_eq!(a.len(), 64);
    let saved: String = store
        .conn()
        .query_row("SELECT token_hash FROM devices WHERE name='a'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_ne!(a, saved);
    assert_eq!(store.verify_device(&a).unwrap(), Some("a".into()));
    assert_eq!(store.verify_device("bad").unwrap(), None);
    assert!(store.add_device("a").is_err());
    store.revoke_device("a").unwrap();
    assert_eq!(store.verify_device(&a).unwrap(), None);
    let identity = store.server_id().unwrap();
    drop(store);
    assert_eq!(Store::open(&path).unwrap().server_id().unwrap(), identity);
}

#[tokio::test]
async fn acp_stdio_permission_question_and_cancel() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let h=harness(json!([
        {"steps":[{"type":"permission","tool_name":"fake","input":{},"action":{"kind":"other"},"on_allow":[{"type":"message","text":"ACP_ALLOWED"}]},
            {"type":"update","event":{"type":"usage_updated","turn":{"input_tokens":30,"output_tokens":5}}},
            {"type":"end","cost_usd":0.00025}]},
        {"steps":[{"type":"question","question":"选颜色","answers":{"Blue":[{"type":"message","text":"ACP_BLUE"}]}}]},
        {"steps":[{"type":"delay","ms":30000}]}
    ])).await;
    let dirs = &h.services.orchestrator.dirs;
    let config = std::fs::read_to_string(dirs.global_config()).unwrap();
    std::fs::write(
        dirs.global_config(),
        format!("{config}\n[gateway]\nsocket={:?}\n", h.socket),
    )
    .unwrap();
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"))
        .args([
            "--config-dir",
            dirs.config.to_str().unwrap(),
            "--data-dir",
            dirs.data.to_str().unwrap(),
            "acp",
            "--team",
            "demo",
            "--member",
            "dev",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    async fn send(input: &mut tokio::process::ChildStdin, v: Value) {
        input.write_all(format!("{v}\n").as_bytes()).await.unwrap();
    }
    async fn until(
        output: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
        p: impl Fn(&Value) -> bool,
    ) -> Value {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let line = output.next_line().await.unwrap().expect("ACP 提前退出");
                let v: Value = serde_json::from_str(&line).expect("stdout 必须只有 JSON");
                if p(&v) {
                    return v;
                }
            }
        })
        .await
        .expect("ACP 超时")
    }
    send(
        &mut input,
        json!({"id":1,"method":"initialize","params":{"protocolVersion":1}}),
    )
    .await;
    assert_eq!(
        until(&mut output, |v| v["id"] == 1).await["result"]["protocolVersion"],
        1
    );
    send(
        &mut input,
        json!({"id":2,"method":"session/new","params":{"cwd":"/ignored","mcpServers":[]}}),
    )
    .await;
    let new = until(&mut output, |v| v["id"] == 2).await;
    assert!(new.get("error").is_none(), "{new}");
    let session = new["result"]["sessionId"].clone();
    send(&mut input,json!({"id":3,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":"权限测试"}]}})).await;
    let permission = until(&mut output, |v| v["method"] == "session/request_permission").await;
    send(&mut input,json!({"id":permission["id"],"result":{"outcome":{"outcome":"selected","optionId":"allow"}}})).await;
    let end = until(&mut output, |v| v["id"] == 3).await;
    assert_eq!(end["result"]["stopReason"], "end_turn", "{end}");
    assert_eq!(end["result"]["_meta"]["turn"]["input_tokens"], 30);
    assert_eq!(end["result"]["_meta"]["cost_usd"], 0.00025);
    assert_eq!(end["result"]["_meta"]["session_cost_usd"], 0.00025);
    assert_eq!(
        end["result"]["_meta"]["usage"]["reference_cost_usd"],
        0.000055
    );
    assert_eq!(
        end["result"]["_meta"]["session_usage"]["reference_cost_usd"],
        0.000055
    );
    send(&mut input,json!({"id":4,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":"提问测试"}]}})).await;
    let end = until(&mut output, |v| v["id"] == 4).await;
    assert!(end.get("error").is_none(), "{end}");
    send(&mut input,json!({"id":5,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":"Blue"}]}})).await;
    let end = until(&mut output, |v| v["id"] == 5).await;
    assert!(end.get("error").is_none(), "{end}");
    send(&mut input,json!({"id":6,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":"取消测试"}]}})).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    send(
        &mut input,
        json!({"method":"session/cancel","params":{"sessionId":session}}),
    )
    .await;
    assert_eq!(
        until(&mut output, |v| v["id"] == 6).await["result"]["stopReason"],
        "cancelled"
    );
    drop(input);
    assert!(child.wait().await.unwrap().success());
}

#[tokio::test]
async fn acp_reconnects_after_daemon_restart_and_resumes_direct_session() {
    acp_restart_case("idle", false).await;
}

#[tokio::test]
async fn acp_reports_unknown_delivery_while_daemon_remains_offline() {
    acp_restart_case("offline", false).await;
}
#[tokio::test]
async fn acp_active_output_disconnect_reports_unknown_delivery_without_replay() {
    acp_restart_case("output", false).await;
}
#[tokio::test]
async fn acp_pending_permission_disconnect_invalidates_late_answer() {
    acp_restart_case("permission", false).await;
}
#[tokio::test]
async fn acp_pending_tool_disconnect_does_not_replay_the_call() {
    acp_restart_case("tool", false).await;
}

#[tokio::test]
#[ignore = "需要已登录的 Codex 0.156.0 和 gpt-5.6-luna;显式运行"]
async fn luna_acp_pending_tool_disconnect_does_not_replay_the_call() {
    acp_restart_case("tool", true).await;
}

#[tokio::test]
#[ignore = "需要已登录的 Codex 0.156.0 和 gpt-5.6-luna;显式运行"]
async fn luna_acp_restarts_across_idle_output_permission_and_offline() {
    for mode in ["idle", "output", "permission", "offline"] {
        acp_restart_case(mode, true).await;
        eprintln!("真实 Codex ACP 场景通过：{mode}");
    }
}

async fn acp_restart_case(mode: &str, real_codex: bool) {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let startup = COLD_STARTS.acquire().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    let repo = dir.path().join("repo");
    let socket = dir.path().join("daemon.sock");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(dirs.teams_config_dir()).unwrap();
    support::init_repo(&dirs.config.join("fixture"));
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    let (engine, role) = if real_codex {
        (
            "adapter='codex-app-server'\nversion='0.156.0'",
            "model='gpt-5.6-luna'\nthinking='low'\nmode='read-only'\noptions={project_doc_max_bytes=0}",
        )
    } else {
        ("adapter='fake'", "")
    };
    std::fs::write(
        dirs.global_config(),
        format!("[gateway]\nlisten='127.0.0.1:0'\nsocket={socket:?}\n[engines.test]\n{engine}\n"),
    )
    .unwrap();
    std::fs::write(dirs.teams_config_dir().join("demo.toml"),format!("name='demo'\nrepo.url='./fixture'\nsuperagent.engine='test'\n[roots.src]\npath={repo:?}\nmax_access='read'\n[[members]]\nid='dev'\nengine='test'\ndescription='测试'\nadd_dirs.src='read'\n{role}\n")).unwrap();
    if mode != "idle" && !real_codex {
        let text = std::fs::read_to_string(dirs.global_config()).unwrap();
        std::fs::write(
            dirs.global_config(),
            text.replace("adapter='fake'", "adapter='fake'\nscript='scenario.json'"),
        )
        .unwrap();
        let step = match mode {
            "permission" => {
                json!({"type":"permission","tool_name":"fake","input":{},"action":{"kind":"other"},"on_allow":[{"type":"message","text":"SHOULD_NOT_RESUME"}]})
            }
            "tool" => {
                json!({"type":"tool","name":"memory_propose","arguments":{"block":"global","operation":"create","key":"acp","content":"测试提议","evidence":"故障验收"},"on_error":[{"type":"message","text":"SHOULD_NOT_RESUME"}],"on_success":[{"type":"message","text":"SHOULD_NOT_RESUME"}]})
            }
            _ => json!({"type":"wait"}),
        };
        std::fs::write(dirs.config.join("scenario.json"), json!({"version":2,"turns":[{"steps":[{"type":"message","text":"BEFORE_RESTART"},step]}]}).to_string()).unwrap();
    }
    let tool_entered = dir.path().join("tool-entered");
    let tool_release = dir.path().join("tool-release");
    let base = || {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"));
        command
            .arg("--config-dir")
            .arg(&dirs.config)
            .arg("--data-dir")
            .arg(&dirs.data)
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        if mode == "tool" {
            // 从夹具目录调用 git，允许临时目录以 noexec 挂载。
            let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/acp/tool-wait");
            let path = std::iter::once(bin).chain(
                std::env::split_paths(&std::env::var_os("PATH").unwrap()).collect::<Vec<_>>(),
            );
            command
                .env("PATH", std::env::join_paths(path).unwrap())
                .env("BANZI_TEST_MEMORY_ROOT", dirs.global_memory())
                .env("BANZI_TEST_TOOL_ENTERED", &tool_entered)
                .env("BANZI_TEST_TOOL_RELEASE", &tool_release);
        }
        command
    };
    async fn connect(socket: &std::path::Path) -> Client {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(client) = Client::connect(socket, "restart-test", None).await {
                    return client;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap()
    }
    async fn request(
        input: &mut tokio::process::ChildStdin,
        output: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
        id: u32,
        method: &str,
        params: Value,
    ) -> (Value, String) {
        input
            .write_all(
                format!(
                    "{}\n",
                    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(90), async {
            let mut notifications = String::new();
            loop {
                let line = output.next_line().await.unwrap().expect("桥接提前退出");
                let frame: Value = serde_json::from_str(&line).unwrap();
                if frame["id"] == id {
                    assert!(frame.get("error").is_none(), "{frame}");
                    return (frame["result"].clone(), notifications);
                }
                notifications.push_str(&line);
            }
        })
        .await
        .expect("桥接重连/应答超时")
    }
    let mut daemon = base().arg("serve").spawn().unwrap();
    let mut control = connect(&socket).await;
    drop(startup);
    let mut bridge = base()
        .args(["acp", "--team", "demo", "--member", "dev"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = bridge.stdin.take().unwrap();
    let mut output = BufReader::new(bridge.stdout.take().unwrap()).lines();
    request(
        &mut input,
        &mut output,
        1,
        "initialize",
        json!({"protocolVersion":1}),
    )
    .await;
    let (created, _) = request(
        &mut input,
        &mut output,
        2,
        "session/new",
        json!({"cwd":"/ignored","mcpServers":[]}),
    )
    .await;
    let session = &created["sessionId"];
    let mut permission_id = None;
    if mode == "idle" {
        let prompt = if real_codex {
            "只回复 BEFORE_RESTART，不使用工具。"
        } else {
            "BEFORE_RESTART"
        };
        let (_, before) = request(
            &mut input,
            &mut output,
            3,
            "session/prompt",
            json!({"sessionId":session,"prompt":[{"type":"text","text":prompt}]}),
        )
        .await;
        assert!(before.contains("BEFORE_RESTART"));
        call(&mut control, m::DAEMON_RESTART, json!({})).await;
        tokio::time::timeout(Duration::from_secs(10), daemon.wait())
            .await
            .unwrap()
            .unwrap();
    } else {
        let prompt = if real_codex {
            match mode {
                "tool" => {
                    "BEFORE_RESTART。立即调用一次 memory_propose，参数 block=global、operation=create、key=acp、content=测试提议、evidence=故障验收。等工具结果到达。"
                }
                "permission" => {
                    "BEFORE_RESTART。使用命令工具执行一次 python3 -c 'from pathlib import Path; Path(\"late-permission.txt\").write_text(\"ran\")'。需要权限就申请，等待人工决定。不要改用其他工具。"
                }
                _ => {
                    "从 BEFORE_RESTART 开始回复。接下来逐行写出 1 到 500 的整数，每行一项，不缩写。直接流式输出，不调用工具。"
                }
            }
        } else {
            "BEFORE_RESTART"
        };
        input.write_all(format!("{}\n", json!({"jsonrpc":"2.0","id":3,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":prompt}]}})).as_bytes()).await.unwrap();
        tokio::time::timeout(
            Duration::from_secs(if real_codex { 90 } else { 10 }),
            async {
                let mut message = String::new();
                loop {
                    let line = output.next_line().await.unwrap().unwrap();
                    let frame: Value = serde_json::from_str(&line).unwrap();
                    assert_ne!(frame["id"], 3, "活动轮次不应提前完成:{frame}");
                    if mode == "permission" && frame["method"] == "session/request_permission" {
                        permission_id = Some(frame["id"].clone());
                        break;
                    }
                    if mode == "tool"
                        && real_codex
                        && frame.pointer("/params/update/title") == Some(&json!("memory_propose"))
                    {
                        break;
                    }
                    if (matches!(mode, "output" | "offline") || mode == "tool" && !real_codex)
                        && frame.pointer("/params/update/sessionUpdate")
                            == Some(&json!("agent_message_chunk"))
                        && let Some(text) = frame
                            .pointer("/params/update/content/text")
                            .and_then(Value::as_str)
                    {
                        message.push_str(text);
                        if message.contains("BEFORE_RESTART") {
                            break;
                        }
                    }
                }
            },
        )
        .await
        .unwrap();
        if mode == "tool" {
            tokio::time::timeout(Duration::from_secs(5), async {
                while !tool_entered.is_file() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("未进入内带工具调用");
        }
        // 强杀真实 daemon 进程,不是优雅结束轮次。
        daemon.kill().await.unwrap();
        daemon.wait().await.unwrap();
        if mode == "tool" {
            std::fs::write(&tool_release, "").unwrap();
        }
        if !real_codex {
            let text = std::fs::read_to_string(dirs.global_config()).unwrap();
            std::fs::write(
                dirs.global_config(),
                text.replace("script='scenario.json'\n", ""),
            )
            .unwrap();
        }
    }
    if mode != "idle" {
        // daemon 仍然离线时就应结束旧 prompt,不能依赖下一次成功重连。
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let line = output
                    .next_line()
                    .await
                    .unwrap()
                    .expect("桥接不应因 daemon 强杀而退出");
                let frame: Value = serde_json::from_str(&line).unwrap();
                if frame["id"] == 3 {
                    assert!(
                        frame["error"]["message"]
                            .as_str()
                            .unwrap()
                            .contains("送达状态未知"),
                        "{frame}"
                    );
                    break;
                }
                assert!(!line.contains("BEFORE_RESTART"), "已收到的输出不得重复投影");
            }
        })
        .await
        .unwrap();
        if mode == "offline" {
            assert!(bridge.try_wait().unwrap().is_none(), "桥接应继续等待重连");
            bridge.kill().await.unwrap();
            bridge.wait().await.unwrap();
            return;
        }
    }
    daemon = base().arg("serve").spawn().unwrap();
    control = connect(&socket).await;
    if mode != "idle" {
        let attention = call(&mut control, m::ATTENTION_LIST, json!({})).await;
        assert!(
            attention
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["kind"] != "permission")
        );
        if let Some(id) = permission_id {
            input.write_all(format!("{}\n",json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"selected","optionId":"allow"}}})).as_bytes()).await.unwrap();
        }
    }
    // 同一个桥接进程和会话 ID;stdin 可在重连期间排队。
    let prompt = if real_codex {
        "不要使用工具，只回复 AFTER_RESTART。"
    } else {
        "AFTER_RESTART"
    };
    let (result, after) = request(
        &mut input,
        &mut output,
        4,
        "session/prompt",
        json!({"sessionId":session,"prompt":[{"type":"text","text":prompt}]}),
    )
    .await;
    assert_eq!(result["stopReason"], "end_turn");
    assert!(after.contains(if real_codex {
        "AFTER_RESTART"
    } else {
        "fake: AFTER_RESTART"
    }));
    assert!(!after.contains("SHOULD_NOT_RESUME"));
    assert!(!after.contains("BEFORE_RESTART"));
    let history = call(
        &mut control,
        m::SESSIONS_HISTORY,
        json!({"session":session}),
    )
    .await;
    let entries = history["entries"].as_array().unwrap();
    let input_count = |marker: &str| {
        entries
            .iter()
            .filter(|event| {
                event["source"] == "me"
                    && event
                        .pointer("/event/text")
                        .and_then(Value::as_str)
                        .is_some_and(|text| text.contains(marker))
            })
            .count()
    };
    assert_eq!(input_count("BEFORE_RESTART"), 1, "旧 prompt 只应记录一次");
    assert_eq!(input_count("AFTER_RESTART"), 1, "新 prompt 只应记录一次");
    if !real_codex {
        assert_eq!(history.to_string().matches("BEFORE_RESTART").count(), 2);
    }
    if real_codex && mode == "permission" {
        assert!(!repo.join("late-permission.txt").exists());
    }
    if mode == "tool" {
        assert_eq!(std::fs::read_to_string(&tool_entered).unwrap(), "entered\n");
        let proposals = call(&mut control, m::INBOX_LIST, json!({"team":"demo"})).await;
        assert_eq!(proposals["items"], json!([]), "中断的提议不能成为待审记录");
    }
    drop(input);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), bridge.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    call(&mut control, m::DAEMON_RESTART, json!({})).await;
    assert!(
        tokio::time::timeout(Duration::from_secs(10), daemon.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn daemon_drain_rejects_new_rounds_accepts_answer_and_flushes_before_exit() {
    let startup = COLD_STARTS.acquire().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(dirs.teams_config_dir()).unwrap();
    support::init_repo(&dirs.config.join("fixture"));
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    let socket = dir.path().join("daemon.sock");
    std::fs::write(dirs.global_config(),format!("[gateway]\nlisten='127.0.0.1:0'\nsocket={socket:?}\n[engines.fake]\nadapter='fake'\nscript='scenario.json'\n")).unwrap();
    std::fs::write(dirs.teams_config_dir().join("demo.toml"),format!("name='demo'\nrepo.url='./fixture'\nsuperagent.engine='fake'\n[roots.src]\npath={repo:?}\nmax_access='read'\n[[members]]\nid='dev'\nengine='fake'\ndescription='测试'\nadd_dirs.src='read'\n")).unwrap();
    std::fs::write(dirs.config.join("scenario.json"),json!({"version":2,"turns":[{"steps":[{"type":"permission","tool_name":"test","input":{},"action":{"kind":"other"},"on_allow":[{"type":"message","text":"DRAIN_FINISHED"}]}]}]}).to_string()).unwrap();
    let spawn = || {
        tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"))
            .arg("--config-dir")
            .arg(&dirs.config)
            .arg("--data-dir")
            .arg(&dirs.data)
            .arg("serve")
            .env("BANZI_LOG", "info")
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    };
    let mut child = spawn();
    let mut c = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("daemon 未完成监听就退出：{status}");
            }
            if let Ok(client) = Client::connect(&socket, "drain-test", None).await {
                break client;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(startup);
    // 第二个 daemon 必须在接管状态或清理进程前被锁拒绝。
    let mut duplicate = spawn();
    assert!(
        !tokio::time::timeout(Duration::from_secs(5), duplicate.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    let session = call(
        &mut c,
        m::SESSIONS_CREATE,
        json!({"team":"demo","member":"dev"}),
    )
    .await["id"]
        .clone();
    call(
        &mut c,
        m::SESSIONS_PROMPT,
        json!({"session":session,"content":[{"type":"text","text":"PRIVATE_PROMPT_123"}]}),
    )
    .await;
    let attention = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let items = call(&mut c, m::ATTENTION_LIST, json!({})).await;
            if let Some(item) = items.as_array().unwrap().first() {
                break item.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    call(&mut c, m::DAEMON_RESTART, json!({"drain":true})).await;
    assert!(child.try_wait().unwrap().is_none());
    assert!(
        c.call::<_, Value>(
            m::SESSIONS_PROMPT,
            &json!({"session":session,"content":[{"type":"text","text":"不能开始新轮次"}]})
        )
        .await
        .is_err()
    );
    call(
        &mut c,
        m::ATTENTION_ANSWER,
        json!({"id":attention["id"],"option":"allow"}),
    )
    .await;
    assert!(
        tokio::time::timeout(Duration::from_secs(10), child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    let store = Store::open(&dirs.sqlite()).unwrap();
    let events: String = store
        .conn()
        .query_row("SELECT group_concat(event) FROM session_events", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(events.contains("DRAIN_FINISHED"));
    let log = std::fs::read_to_string(dirs.daemon_log()).unwrap();
    assert!(
        !log.contains("DRAIN_FINISHED")
            && !log.contains("PRIVATE_PROMPT_123")
            && !log.contains("不能开始新轮次")
    );
    let rows: Vec<Value> = log
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let record = |key: &str| {
        rows.iter()
            .find(|r| r["event"] == key)
            .unwrap_or_else(|| panic!("缺少 {key}"))
    };
    assert_eq!(
        rows.iter().filter(|r| r["event"] == "daemon.start").count(),
        1
    );
    assert!(
        rows.iter()
            .all(|r| r["boot_id"] == record("daemon.start")["boot_id"])
    );
    assert_eq!(rows.last().unwrap()["event"], "daemon.stop");
    let sent = record("prompt.submitted");
    assert_eq!(sent["session_id"], session);
    assert_eq!(sent["rpc_method"], m::SESSIONS_PROMPT);
    assert!(sent["request_id"].is_u64() && sent["turn_id"].is_string());
    assert!(rows.iter().any(|r| r["event"] == "delivery.state"
        && r["state"] == "queued"
        && r["delivery_id"] == sent["delivery_id"]
        && r["request_id"] == sent["request_id"]));
    for key in [
        "turn.started",
        "attention.pending",
        "attention.resolved",
        "turn.first_update",
        "turn.first_text",
        "turn.completed",
    ] {
        assert_eq!(record(key)["turn_id"], sent["turn_id"], "{key}");
        assert_eq!(record(key)["session_id"], session);
    }
    assert!(record("turn.completed")["elapsed_ms"].is_u64());
    assert!(record("rpc.failed")["error_code"].is_i64());
    let unresolved: i64 = store
        .conn()
        .query_row(
            "SELECT count(*) FROM attention WHERE resolved_at IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(unresolved, 0);
    assert!(!socket.exists());
}

#[tokio::test]
async fn engine_settings_notifications_update_the_snapshot_without_changing_user_overrides() {
    let mut h = harness(json!([{"steps":[
        {"type":"update","event":{"type":"settings_changed","model":"automatic","thinking":"off"}}
    ]}]))
    .await;
    let id = create(&mut h).await;
    call(
        &mut h.client,
        m::SESSIONS_SET_MODEL,
        json!({"session":id, "model":"chosen"}),
    )
    .await;
    prompt(&mut h, &id, "报告运行时设置").await;
    idle(&h, &id).await;
    let info = call(&mut h.client, m::SESSIONS_GET, json!({"session":id})).await;
    assert_eq!(info["settings"]["model"], "automatic");
    assert_eq!(info["settings"]["thinking"], "off");
    let saved: String = h
        .services
        .store
        .conn()
        .query_row(
            "SELECT setting_overrides FROM sessions WHERE id=?",
            [banzi::store::seq_of(&id)],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&saved).unwrap(),
        json!({"model":"chosen"})
    );
}

#[tokio::test]
async fn launch_requires_a_registered_session_before_contacting_the_engine() {
    use banzi::host::{LaunchRequest, SessionRole};
    use banzi::ids::{InstanceId, SessionId};

    let h = harness(json!([])).await;
    let cwd = h
        .services
        .orchestrator
        .dirs
        .direct_workspaces(&"demo".into())
        .join("session-unregistered");
    std::fs::create_dir_all(&cwd).unwrap();
    let request = LaunchRequest {
        config: h.services.config.current(),
        session: SessionId::from_seq(1),
        team: "demo".into(),
        instance: InstanceId {
            member: "dev".into(),
            index: 1,
        },
        role: SessionRole::Direct,
        task: None,
        cwd,
        system_prompt: Vec::new(),
        max_turns: None,
        resume: None,
    };
    assert!(matches!(
        h.services.host.launch(request).await,
        Err(banzi::Error::Sqlite(rusqlite::Error::QueryReturnedNoRows))
    ));
    assert_eq!(h.services.host.running_count(), 0);
}

#[tokio::test]
async fn standalone_empty_session_keeps_its_working_directory_on_resume() {
    let mut h = harness(json!([{"steps":[{"type":"message","text":"已继续"}]}])).await;
    let orch = &h.services.orchestrator;
    std::fs::write(
        orch.dirs.teams_config_dir().join("demo.toml"),
        "name='demo'\nrepo.url='./fixture'\nsuperagent.engine='fake'\n[[members]]\nid='dev'\nengine='fake'\ndescription='测试'\n",
    )
    .unwrap();
    assert!(orch.reload_config().unwrap().broken_teams.is_empty());
    let team = "demo".into();
    let repo = orch.dirs.team_repo(&team);
    let trees = || banzi::workspace::git::run_ok(&repo, &["worktree", "list", "--porcelain"]);
    let before = trees().await.unwrap();
    h.services.store.conn().execute_batch("CREATE TRIGGER fail_registration BEFORE INSERT ON sessions BEGIN SELECT RAISE(ABORT, 'registration failed'); END;").unwrap();
    assert!(
        h.client
            .call::<_, Value>(m::SESSIONS_CREATE, &json!({"team":"demo","member":"dev"}))
            .await
            .is_err()
    );
    h.services
        .store
        .conn()
        .execute_batch("DROP TRIGGER fail_registration")
        .unwrap();
    assert_eq!(trees().await.unwrap(), before);
    assert_eq!(
        std::fs::read_dir(orch.dirs.direct_workspaces(&team))
            .unwrap()
            .count(),
        0
    );
    let session = call(
        &mut h.client,
        m::SESSIONS_CREATE,
        json!({"team":"demo","member":"dev"}),
    )
    .await;
    let cwd = &std::path::PathBuf::from(session["cwd"].as_str().unwrap());
    let id = &session["id"].as_str().unwrap().to_owned();
    assert!(cwd.starts_with(orch.dirs.direct_workspaces(&team)));
    assert_eq!(std::fs::read_dir(cwd).unwrap().count(), 0);
    assert_eq!(trees().await.unwrap(), before);
    assert!(
        h.client
            .call::<_, Value>(m::SESSIONS_CREATE, &json!({"team":"demo","member":"dev"}))
            .await
            .is_err()
    );
    std::fs::write(cwd.join("private.txt"), "第一份工作区").unwrap();
    h.services.host.stop(&id.as_str().into()).await.unwrap();
    prompt(&mut h, id, "继续").await;
    let resumed = call(&mut h.client, m::SESSIONS_GET, json!({"session":id})).await;
    assert_eq!(resumed["cwd"].as_str(), cwd.to_str());
    assert_eq!(
        std::fs::read_to_string(cwd.join("private.txt")).unwrap(),
        "第一份工作区"
    );
    assert!(!cwd.join(".git").exists());
    assert_eq!(trees().await.unwrap(), before);
    h.services.host.stop(&id.as_str().into()).await.unwrap();
    std::fs::rename(cwd, cwd.with_file_name("saved")).unwrap();
    let error = h
        .client
        .call::<_, Value>(
            m::SESSIONS_PROMPT,
            &json!({"session":id,"content":[{"type":"text","text":"继续"}]}),
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("工作区目录缺失"), "{error}");
    assert!(!cwd.exists());
}

#[tokio::test]
async fn stopped_direct_session_restarts_on_prompt_without_losing_history() {
    let mut h = harness(json!([{"steps":[{"type":"message","text":"持续对话"}]}])).await;
    let session = create(&mut h).await;
    call(
        &mut h.client,
        m::SESSIONS_SET_MODEL,
        json!({"session":session, "model":"test-model"}),
    )
    .await;
    call(
        &mut h.client,
        m::SESSIONS_SET_THINKING,
        json!({"session":session, "thinking":"high"}),
    )
    .await;
    prompt(&mut h, &session, "第一轮").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let page = call(
                &mut h.client,
                m::SESSIONS_HISTORY,
                json!({"session":session}),
            )
            .await;
            if page.to_string().contains("持续对话") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    h.services
        .host
        .stop(&session.as_str().into())
        .await
        .unwrap();
    // 刻意不等旧 Exited 消息处理完;恢复必须先排空该会话的旧事件泵。
    prompt(&mut h, &session, "第二轮").await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let page = call(
                &mut h.client,
                m::SESSIONS_HISTORY,
                json!({"session":session}),
            )
            .await;
            let text = page.to_string();
            if text.matches("持续对话").count() == 2 {
                assert!(text.contains("第一轮") && text.contains("第二轮"));
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(h.services.host.is_running(&session.as_str().into()));
    let info = call(&mut h.client, m::SESSIONS_GET, json!({"session":session})).await;
    assert_eq!(info["settings"]["model"], "test-model");
    assert_eq!(info["settings"]["thinking"], "high");
    h.services
        .host
        .stop(&session.as_str().into())
        .await
        .unwrap();
    h.services.host.flush_events().await;
}

#[tokio::test]
async fn oversized_unterminated_socket_input_closes_only_its_connection() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut h = harness(json!([])).await;
    let mut stream = tokio::net::UnixStream::connect(&h.socket).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        // 没有换行,服务端也必须及时拒绝,不能等待发送方 EOF。
        let _ = stream
            .write_all(&vec![b'x'; banzi::wire::MAX_FRAME_BYTES + 1])
            .await;
        let mut byte = [0u8; 1];
        match stream.read(&mut byte).await {
            Ok(0) => (),
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::BrokenPipe
                ) => {}
            other => panic!("超限连接未关闭:{other:?}"),
        }
    })
    .await
    .unwrap();
    let result = call(&mut h.client, m::TEAMS_LIST, json!({})).await;
    assert!(!result.as_array().unwrap().is_empty());
}

#[tokio::test]
async fn device_links_validate_before_creation_and_cli_supports_text_and_json() {
    let mut h = harness(json!([])).await;
    for url in [
        None,
        Some("file:///private"),
        Some("wss://user:secret@example.invalid/"),
        Some("https://example.invalid/#fragment"),
    ] {
        let result: banzi::Result<Value> = h
            .client
            .call(m::DEVICES_ADD, &json!({"name":"phone","url":url}))
            .await;
        assert!(result.is_err());
        assert!(
            h.services.store.list_devices().unwrap().is_empty(),
            "地址无效时不能创建无法取回令牌的设备"
        );
    }
    let dirs = &h.services.orchestrator.dirs;
    let config = std::fs::read_to_string(dirs.global_config()).unwrap();
    std::fs::write(dirs.global_config(), format!("{config}\n[gateway]\nsocket={:?}\npublic_url='https://banzi.example.invalid/rpc?via=vpn&name=手机'\n",h.socket)).unwrap();
    h.services.config.reload().unwrap();
    let result = call(&mut h.client, m::DEVICES_ADD, json!({"name":"phone"})).await;
    let link = reqwest::Url::parse(result["link"].as_str().unwrap()).unwrap();
    assert_eq!(link.scheme(), "banzi");
    assert_eq!(link.host_str(), Some("add"));
    let query: std::collections::HashMap<_, _> = link.query_pairs().into_owned().collect();
    assert_eq!(query.len(), 2);
    assert_eq!(
        query["url"],
        "wss://banzi.example.invalid/rpc?via=vpn&name=%E6%89%8B%E6%9C%BA"
    );
    assert_eq!(
        h.services
            .store
            .verify_device(&query["token"])
            .unwrap()
            .as_deref(),
        Some("phone")
    );
    let command = |args: &[&str]| {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"));
        command
            .arg("--config-dir")
            .arg(&dirs.config)
            .arg("--data-dir")
            .arg(&dirs.data)
            .args(args);
        command
    };
    let output = command(&[
        "devices",
        "add",
        "cli-phone",
        "--url",
        "wss://other.example.invalid/",
    ])
    .output()
    .await
    .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("设备:cli-phone"));
    let link = reqwest::Url::parse(text.lines().nth(1).unwrap()).unwrap();
    assert_eq!(
        link.query_pairs().find(|(key, _)| key == "url").unwrap().1,
        "wss://other.example.invalid/"
    );
    let output = command(&["devices", "list", "--json"])
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    let listed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert!(
        !String::from_utf8(output.stdout)
            .unwrap()
            .contains(&query["token"])
    );
    let output = command(&["status"]).output().await.unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("运行实例")
    );
    let output = command(&["--json", "status"]).output().await.unwrap();
    assert!(output.status.success());
    assert!(serde_json::from_slice::<Value>(&output.stdout).unwrap()["running"].is_array());
}

#[tokio::test]
async fn structured_attention_exposes_diff_and_sends_selected_id() {
    let mut h = harness(json!([{"steps":[
        {"type":"permission","tool_name":"edit","action":{"kind":"other"},"input":{},
         "proposed_diff":[{"path":"example.txt","patch":"-before\\n+after"}]},
        {"type":"question","question":"选择","options":[{"id":"run","label":"执行","desc":"继续执行检查"}],
         "answers":{"run":[{"type":"message","text":"selected-id"}]}}
    ]}])).await;
    let id = create(&mut h).await;
    prompt(&mut h, &id, "测试").await;
    let item = attention(&h).await;
    assert_eq!(item.payload["proposed_diff"][0]["path"], "example.txt");
    call(
        &mut h.client,
        m::ATTENTION_ANSWER,
        json!({"id":item.id,"option":"allow"}),
    )
    .await;
    let item = attention(&h).await;
    assert_eq!(
        serde_json::to_value(&item.options).unwrap(),
        json!([{"id":"run","label":"执行","desc":"继续执行检查"}])
    );
    call(
        &mut h.client,
        m::ATTENTION_ANSWER,
        json!({"id":item.id,"option":"run","text":"显示文本"}),
    )
    .await;
    idle(&h, &id).await;
    let history = h
        .services
        .router
        .events_after(&id.as_str().into(), 0)
        .unwrap();
    assert!(history.iter().any(|e|matches!(&e.event,banzi::event::EventPayload::AssistantDelta{text} if text=="selected-id")));
}
