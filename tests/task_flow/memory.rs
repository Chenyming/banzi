//! v40 工作台、会话与工具的真实接线。只运行脚本引擎，不调用模型。
use super::*;
use banzi::api::{
    dispatch::{Conn, Identity, Origin, dispatch},
    methods as m,
};
use std::fs;

fn client() -> Conn {
    let mut conn = Conn::new(Origin::Local);
    conn.identity = Some(Identity::Me {
        device: "test".into(),
    });
    conn
}
pub(super) async fn rpc(h: &Harness, method: &str, p: Value) -> banzi::Result<Value> {
    dispatch(&h.s, &mut client(), method, p).await
}
pub(super) async fn call(h: &Harness, method: &str, p: Value) -> Value {
    rpc(h, method, p)
        .await
        .unwrap_or_else(|e| panic!("{method} {e:?}"))
}
fn text(s: &str) -> Value {
    json!([{"type":"text","text":s}])
}
pub(super) async fn with_curator(turns: Value, blocks: &str) -> Harness {
    let h = setup(turns, "read").await;
    let file = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let original = fs::read_to_string(&file).unwrap();
    fs::write(
        file,
        format!("{original}\n[memory_curator]\nengine='fake'\nmemory_blocks={blocks}\n"),
    )
    .unwrap();
    h.s.config.reload().unwrap();
    h.s.memory.ensure_repos(Some(&"demo".into())).await.unwrap();
    h
}
async fn get(h: &Harness) -> Value {
    call(h, m::MEMORY_CURATOR_GET, json!({"team":"demo"})).await
}
async fn idle(h: &Harness) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let status = get(h).await;
            if status["turn"] == "idle" {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}
fn create_item(block: &str, key: &str, content: &str) -> Value {
    json!({"block":block,"operation":"create","key":key,"content":content,"evidence":"仅保存在组内的投稿依据"})
}
async fn publish(h: &Harness, candidate: Value) -> Value {
    let preview = call(
        h,
        m::MEMORY_INBOX_PREVIEW,
        json!({"team":"demo","items":[{"candidate":candidate}]}),
    )
    .await;
    assert!(!preview["preview_token"].is_null(), "{preview}");
    let receipt = call(
        h,
        m::INBOX_ARCHIVE,
        json!({"team":"demo","preview_token":preview["preview_token"]}),
    )
    .await;
    assert_eq!(receipt["items"][0]["archived"], true, "{receipt}");
    receipt["items"][0].clone()
}

#[tokio::test]
async fn curator_is_one_live_instance_with_dedicated_subscription_and_no_history() {
    let h = with_curator(
        json!([{"steps":[{"type":"message","text":"仅限本次会话"}]}]),
        "['global']",
    )
    .await;
    assert!(get(&h).await["session"].is_null());
    assert!(h.s.host.instances().is_empty());
    assert_eq!(
        rpc(&h, m::MEMORY_CURATOR_NEW, json!({"team":"demo"}))
            .await
            .unwrap_err()
            .code(),
        -32602
    );
    let open = || {
        rpc(
            &h,
            m::MEMORY_CURATOR_NEW,
            json!({"team":"demo","expected_session":null}),
        )
    };
    let (a, b) = tokio::join!(open(), open());
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    let sid = a.or(b).unwrap()["session"].clone();
    let s = SessionId::from(sid.as_str().unwrap());
    let info = h.s.router.get_session(&s).unwrap();
    assert!(
        info.cwd
            .ends_with(format!("runtime/memory_curator/curation/{s}/work")),
        "{:?}",
        info.cwd
    );
    assert_eq!(h.s.host.instances().len(), 1);
    assert_eq!(h.s.router.list_sessions(None, None).unwrap().len(), 0);
    for method in [
        m::SESSIONS_GET,
        m::SESSIONS_PROMPT,
        m::SESSIONS_HISTORY,
        m::SESSIONS_CANCEL,
        m::SESSIONS_REOPEN,
        m::SESSIONS_MODELS,
    ] {
        let params = if method == m::SESSIONS_PROMPT {
            json!({"session":s, "content":text("通用入口")})
        } else {
            json!({"session":s})
        };
        assert_eq!(rpc(&h, method, params).await.unwrap_err().code(), -32003);
    }
    let tools = h.s.tools.tools(&s).unwrap();
    assert!(tools.iter().all(|t| t.name.starts_with("memory_")));
    assert!(tools.iter().any(|t| t.name == "memory_suggest_task"));
    assert!(
        rpc(&h, m::SUBSCRIBE, json!({"resource":format!("session:{s}")}))
            .await
            .is_err()
    );
    let delivered = call(
        &h,
        m::MEMORY_CURATOR_SEND,
        json!({"team":"demo","expected_session":s,"content":text("需要核对")}),
    )
    .await;
    assert_eq!(delivered["session"], sid);
    let status = idle(&h).await;
    let request = json!({"resource":format!("memory_curator:demo:{s}"),"cursor":0});
    let mut conn = client();
    dispatch(&h.s, &mut conn, m::SUBSCRIBE, request.clone())
        .await
        .unwrap();
    assert_eq!(
        conn.outbox.len() as u64,
        status["last_seq"].as_u64().unwrap()
    );
    conn.outbox.clear();
    banzi::api::dispatch::replay_subscriptions(&h.s, &mut conn).unwrap();
    assert!(conn.outbox.is_empty());
    let new = call(
        &h,
        m::MEMORY_CURATOR_NEW,
        json!({"team":"demo","expected_session":s}),
    )
    .await;
    assert_ne!(new["session"], sid);
    assert!(rpc(&h, m::SUBSCRIBE, request).await.is_err());
    assert!(
        rpc(
            &h,
            m::MEMORY_CURATOR_SEND,
            json!({"team":"demo","expected_session":s,"content":text("不能错发")})
        )
        .await
        .is_err()
    );
    assert!(!info.cwd.exists());
    let archive = fs::read_to_string(
        h.s.orchestrator
            .dirs
            .curator_conversation(&"demo".into(), &s),
    )
    .unwrap();
    assert!(archive.contains("仅限本次会话") && !archive.contains("不能错发"));
    assert_eq!(
        archive.lines().count() as u64,
        status["last_seq"].as_u64().unwrap()
    );
    for table in ["session_events", "session_prompts", "snapshot_entries"] {
        let count: i64 =
            h.s.store
                .conn()
                .query_row(
                    &format!("SELECT count(*) FROM {table} WHERE session_id=?"),
                    [banzi::ids::parse_seq(s.as_str(), "s_").unwrap()],
                    |r| r.get(0),
                )
                .unwrap();
        assert_eq!(count, 0);
    }
    call(
        &h,
        m::MEMORY_CURATOR_CLOSE,
        json!({"team":"demo","expected_session":new["session"]}),
    )
    .await;
    assert!(h.s.host.instances().is_empty());
}

#[tokio::test]
async fn messages_are_preflighted_for_the_receiver_only() {
    let h = with_curator(
        json!([{"contains":"允许查阅的正文","steps":[]}]),
        "['global']",
    )
    .await;
    publish(&h, create_item("global", "entry", "允许查阅的正文")).await;
    publish(&h, create_item("team:demo", "private", "禁止投递的条目")).await;
    let denied = json!({"team":"demo","action":"send","expected_session":null,"content":text("请读 @memory:team:demo/private")});
    let preview = call(&h, m::MEMORY_CURATOR_PREVIEW, denied.clone()).await;
    assert!(preview["preview_token"].is_null());
    assert!(
        rpc(
            &h,
            m::MEMORY_CURATOR_SEND,
            json!({"team":"demo","expected_session":null,"content":denied["content"]})
        )
        .await
        .is_err()
    );
    assert!(h.s.host.instances().is_empty());
    let raw = text("请读 @memory:team:demo/private 和 @memory:global/entry");
    let preview = call(
        &h,
        m::MEMORY_CURATOR_PREVIEW,
        json!({"team":"demo","action":"send","expected_session":null,"content":raw}),
    )
    .await;
    assert_eq!(preview["excluded"].as_array().unwrap().len(), 1);
    assert!(!preview["content"].to_string().contains("private"));
    let args = json!({"team":"demo","expected_session":null,"content":preview["content"],"preview_token":preview["preview_token"]});
    let mut altered = args.clone();
    altered["content"] = raw;
    assert!(rpc(&h, m::MEMORY_CURATOR_SEND, altered).await.is_err());
    let answer = call(&h, m::MEMORY_CURATOR_SEND, args).await;
    let s: SessionId = serde_json::from_value(answer["session"].clone()).unwrap();
    idle(&h).await;
    let rows = json!(h.s.router.events_after(&s, 0).unwrap());
    assert!(rows.to_string().contains("memory_reference"), "{rows}");
    assert!(!rows.to_string().contains("private") && !rows.to_string().contains("允许查阅的正文"));
    call(
        &h,
        m::MEMORY_CURATOR_CLOSE,
        json!({"team":"demo","expected_session":s}),
    )
    .await;
}

#[tokio::test]
async fn dreaming_is_idempotent_paged_and_preserves_only_submitted_drafts_on_stop() {
    let h = with_curator(
        json!([{"contains":"共 100 项","steps":[{"type":"wait"}]}]),
        "['global','team:demo']",
    )
    .await;
    let root = h.s.orchestrator.dirs.global_memory().join("notes");
    fs::create_dir(&root).unwrap();
    for n in 0..100 {
        fs::write(root.join(format!("item{n:02}.md")), format!("# 条目 {n}")).unwrap();
    }
    let p = call(
        &h,
        m::MEMORY_CURATOR_PREVIEW,
        json!({"team":"demo","expected_session":null,"action":"dreaming",
        "refs":[{"block":"global","key":"notes/"}],"propose_blocks":["global"]}),
    )
    .await;
    assert_eq!(p["included"].as_array().unwrap().len(), 100);
    let args = json!({"team":"demo","expected_session":null,"request_id":"batch-A","preview_token":p["preview_token"]});
    let (first, repeat) = tokio::join!(
        rpc(&h, m::MEMORY_DREAMING, args.clone()),
        rpc(&h, m::MEMORY_DREAMING, args.clone())
    );
    let r = first.unwrap();
    assert_eq!(repeat.unwrap(), r);
    let s: SessionId = serde_json::from_value(r["session"].clone()).unwrap();
    let mut change = args.clone();
    change["content"] = text("另一条要求");
    assert_eq!(
        rpc(&h, m::MEMORY_DREAMING, change)
            .await
            .unwrap_err()
            .to_rpc()
            .data
            .unwrap()["reason"],
        "request_conflict"
    );
    assert!(
        rpc(
            &h,
            m::MEMORY_CURATOR_NEW,
            json!({"team":"demo","expected_session":s})
        )
        .await
        .is_err()
    );
    assert!(
        rpc(
            &h,
            m::MEMORY_CURATOR_SEND,
            json!({"team":"demo","expected_session":s,"content":text("错发")})
        )
        .await
        .is_err()
    );
    let tool = |name, params| h.s.tools.call(&s, name, params);
    let first = tool("memory_dreaming_list", json!({})).await.unwrap();
    assert_eq!(first["next_cursor"], 50);
    let more = tool("memory_dreaming_list", json!({"cursor":50}))
        .await
        .unwrap();
    assert_eq!(more["items"].as_array().unwrap().len(), 50);
    let checked = |doc: &Value| json!({"block":"global","key":doc["key"],"entry_version":doc["entry_version"],"insufficient":true});
    assert!(
        tool("memory_dreaming_check", checked(&first["items"][0]))
            .await
            .is_err()
    );
    for batch in first["items"].as_array().unwrap()[0..40].chunks(5) {
        let items: Vec<_> = batch
            .iter()
            .map(|row| json!({"block":"global","key":row["key"]}))
            .collect();
        let docs = tool("memory_read", json!({"items":items})).await.unwrap();
        for doc in docs.as_array().unwrap() {
            tool("memory_dreaming_check", checked(doc)).await.unwrap();
        }
    }
    for item in first["items"].as_array().unwrap().iter().take(5) {
        tool(
            "memory_propose",
            json!({"block":"global","key":item["key"],"content":"整理后的内容","operation":"revise",
            "entry_version":item["entry_version"],"evidence":"需要进一步核实"}),
        )
        .await
        .unwrap();
    }
    fs::write(root.join("item08.md"), "版本发生变化").unwrap();
    assert!(
        tool(
            "memory_read",
            json!({"block":"global","key":"notes/item08"})
        )
        .await
        .is_err()
    );
    assert!(
        tool(
            "memory_propose",
            create_item("team:demo", "other", "不得写入")
        )
        .await
        .is_err()
    );
    assert_eq!(get(&h).await["progress"]["checked"], 39);
    let suggestion = json!({"title":"核实选中记录","prompt":"调查共性问题","refs":first["items"].as_array().unwrap().iter().take(12)
        .map(|i|json!({"block":"global","key":i["key"]})).collect::<Vec<_>>(),"deliverables":"有依据时提交草稿"});
    tool("memory_suggest_task", suggestion.clone())
        .await
        .unwrap();
    assert_eq!(get(&h).await["suggestion"], suggestion);
    let request_id = get(&h).await["suggestion_id"].clone();
    assert_eq!(request_id.as_str().unwrap().len(), 64);
    tool("memory_suggest_task", suggestion.clone())
        .await
        .unwrap();
    assert_eq!(get(&h).await["suggestion_id"], request_id);
    assert!(
        h.s.orchestrator
            .task_page(None, true, None, None)
            .unwrap()
            .is_empty()
    );
    assert!(
        rpc(
            &h,
            m::MEMORY_CURATOR_STOP,
            json!({"team":"demo","expected_session":s,"request_id":"其他批次"})
        )
        .await
        .is_err()
    );
    call(
        &h,
        m::MEMORY_CURATOR_STOP,
        json!({"team":"demo","expected_session":s,"request_id":"batch-A"}),
    )
    .await;
    let done = idle(&h).await;
    assert_eq!(done["progress"]["changed_skipped"], 1, "{done}");
    assert_eq!(done["progress"]["unchecked"], 60);
    assert_eq!(done["drafts"].as_array().unwrap().len(), 5);
    assert!(
        tool("memory_propose", create_item("global", "late", "迟到"))
            .await
            .is_err()
    );
    assert_eq!(call(&h, m::MEMORY_DREAMING, args.clone()).await, r);
    call(
        &h,
        m::MEMORY_CURATOR_CLOSE,
        json!({"team":"demo","expected_session":s}),
    )
    .await;
    assert!(rpc(&h, m::MEMORY_DREAMING, args).await.is_err());
    assert_eq!(
        call(&h, m::INBOX_LIST, json!({"team":"demo"})).await["total"],
        5
    );
    assert!(get(&h).await["progress"].is_null());
    let create = json!({"team":"demo","idempotency_key":"confirmed","prompt":"调查共性问题","memory":{"refs":suggestion["refs"]}});
    let (a, b) = tokio::join!(
        rpc(&h, m::TASKS_CREATE, create.clone()),
        rpc(&h, m::TASKS_CREATE, create.clone())
    );
    assert_eq!(a.unwrap()["id"], b.unwrap()["id"]);
    assert_eq!(
        h.s.orchestrator
            .task_page(None, true, None, None)
            .unwrap()
            .len(),
        1
    );
    let mut changed = create;
    changed["prompt"] = json!("不同内容");
    assert_eq!(
        rpc(&h, m::TASKS_CREATE, changed)
            .await
            .unwrap_err()
            .to_rpc()
            .data
            .unwrap()["reason"],
        "request_conflict"
    );
}

#[tokio::test]
async fn early_tool_waits_for_the_injected_version_of_the_observed_turn() {
    use banzi::router::{Push, TurnState};
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "read").await;
    let row = publish(&h, create_item("global", "rule", "旧规则")).await;
    let info = call(
        &h,
        m::SESSIONS_CREATE,
        json!({"team":"demo","member":"dev"}),
    )
    .await;
    let s: SessionId = serde_json::from_value(info["id"].clone()).unwrap();
    let mut pushes = h.s.router.subscribe();
    let prompt = rpc(
        &h,
        m::SESSIONS_PROMPT,
        json!({"session":s,"content":text("请修订 @memory:global/rule")}),
    );
    tokio::pin!(prompt);
    loop {
        tokio::select! {
            biased;
            event = pushes.recv() => if matches!(event.unwrap(), Push::TurnState {state: TurnState::Running, ..}) { break },
            result = &mut prompt => panic!("应先观察到轮次开始 {result:?}"),
        }
    }
    let tool = h.s.tools.call(
        &s,
        "memory_propose",
        json!({
            "block":"global","operation":"revise","key":"rule","entry_version":row["entry_version"],
            "content":"新规则","evidence":"用户要求修订"
        }),
    );
    tokio::pin!(tool);
    // 此刻投递还没有完成。不得提前判定用户缺少完整读取凭据。
    assert!(futures_util::poll!(&mut tool).is_pending());
    prompt.await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(3), tool)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result["status"], "pending");
    call(&h, m::SESSIONS_CANCEL, json!({"session":s})).await;
}

#[tokio::test]
async fn session_methods_parse_their_own_parameters_before_looking_up_a_session() {
    let h = setup(json!([]), "read").await;
    let missing = json!({"session":"s_999999"});
    assert!(matches!(
        rpc(&h, m::SESSIONS_SET_MODEL, missing.clone()).await,
        Err(banzi::Error::InvalidParams(_))
    ));
    assert!(matches!(
        rpc(&h, m::SESSIONS_GET, missing.clone()).await,
        Err(banzi::Error::NotFound(_))
    ));
    assert!(matches!(
        rpc(&h, "sessions/unknown", missing.clone()).await,
        Err(banzi::Error::MethodNotFound(_))
    ));
    assert!(rpc(&h, m::SESSIONS_LIST, missing).await.is_ok());
}

#[tokio::test]
async fn ordinary_direct_turn_requires_full_current_read_and_archives_reference_events() {
    let h = setup(
        json!([{"contains":"摘录","steps":[{"type":"wait"}]}]),
        "read",
    )
    .await;
    assert_eq!(get(&h).await["configured"], false);
    let row = publish(
        &h,
        create_item(
            "global",
            "large",
            &format!("{}\n@memory:global/related", "长正文".repeat(800)),
        ),
    )
    .await;
    publish(&h, create_item("global", "related", "关联的正式内容")).await;
    let info = call(
        &h,
        m::SESSIONS_CREATE,
        json!({"team":"demo","member":"dev"}),
    )
    .await;
    let s: SessionId = serde_json::from_value(info["id"].clone()).unwrap();
    let tool = |name, params| h.s.tools.call(&s, name, params);
    assert!(
        tool("memory_propose", create_item("global", "no-user", "未授权"))
            .await
            .is_err()
    );
    let input = "请记录 @memory:global/large，读完并修订";
    call(
        &h,
        m::SESSIONS_PROMPT,
        json!({"session":s,"content":text(input)}),
    )
    .await;
    let candidate = json!({"block":"global","operation":"revise","key":"large","entry_version":row["entry_version"],"content":"修订正文","evidence":"独立无敏感依据"});
    let reference = serde_json::from_value(json!({
        "type":"memory_reference","call_id":"incorrect","kind":"entry","block":"global","key":"large.md",
        "entry_version":row["entry_version"],"origins":["tool"],"deduplicated":0,
        "action":"read","coverage":"full","start_char":0,"chars":2400
    })).unwrap();
    assert!(
        h.s.router
            .publish(&s, banzi::event::Source::Agent, None, reference)
            .is_err()
    );
    assert!(tool("memory_propose", candidate.clone()).await.is_err());
    let mut spoof = candidate.clone();
    spoof["session"] = json!(s);
    let search = tool("memory_search", json!({"block":"global","query":"large"}))
        .await
        .unwrap();
    assert_eq!(search["items"][0]["key"], "large.md");
    let follow = json!({"block":"global","key":"related","via":{"block":"global","key":"large"}});
    assert!(
        tool("memory_read", follow.clone()).await.is_err(),
        "摘录不可作为已读来源"
    );
    for _ in 0..2 {
        let doc = tool("memory_read", json!({"block":"global","key":"large"}))
            .await
            .unwrap();
        assert_eq!(doc["entry_version"], row["entry_version"]);
    }
    assert!(tool("memory_propose", spoof).await.is_err());
    assert_eq!(
        tool("memory_read", follow.clone()).await.unwrap()["key"],
        "related.md"
    );
    let mut forged = follow.clone();
    forged["key"] = json!("large");
    assert!(tool("memory_read", forged).await.is_err());
    let receipt = tool("memory_propose", candidate).await.unwrap();
    publish(&h, json!({"block":"global","key":"large","operation":"revise","entry_version":row["entry_version"],
        "content":"变更后的来源 @memory:global/related","evidence":"模拟另一个端修改"})).await;
    assert!(
        tool("memory_read", follow).await.is_err(),
        "版本改变后需重读来源"
    );
    assert_eq!(receipt.as_object().unwrap().len(), 3);
    assert!(tool("memory_draft_list", json!({})).await.is_err());
    let d = call(
        &h,
        m::INBOX_READ,
        json!({"team":"demo","proposal_id":receipt["proposal_id"]}),
    )
    .await;
    assert_eq!(d["source"]["session"], info["id"]);
    assert_eq!(d["source"]["messages"].as_array().unwrap().len(), 1);
    call(&h, m::SESSIONS_CANCEL, json!({"session":s})).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.s.router.turn_state(&s) != banzi::router::TurnState::Idle {
            tokio::time::sleep(Duration::from_millis(5)).await
        }
    })
    .await
    .unwrap();
    call(&h, m::SESSIONS_CLOSE, json!({"session":s})).await;
    let archive = fs::read_to_string(h.s.orchestrator.dirs.direct_conversation(&s)).unwrap();
    let rows: Vec<Value> = archive
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        rows.iter()
            .find(|r| r["event"]["type"] == "user_message")
            .unwrap()["event"]["text"],
        input
    );
    assert!(
        rows.iter().any(|r| r["event"]["key"] == "related.md"
            && r["event"]["origins"] == json!(["link", "tool"]))
    );
    let refs: Vec<_> = rows
        .iter()
        .filter(|r| r["event"]["type"] == "memory_reference" && r["event"]["key"] == "large.md")
        .collect();
    assert_eq!(
        refs.iter()
            .filter(|r| r["event"]["action"] == "injected")
            .count(),
        1
    );
    assert_eq!(
        refs.iter()
            .filter(|r| r["event"]["action"] == "read")
            .count(),
        2
    );
    assert!(
        !archive.contains("独立无敏感依据")
            && !archive.contains("修订正文")
            && !archive.contains("长正文长正文")
    );
}

#[tokio::test]
async fn interrupted_archive_quarantines_only_its_files_and_never_replays_a_commit() {
    use banzi::workspace::git;
    let h = setup(json!([]), "read").await;
    let team = "demo".into();
    let dirs = &h.s.orchestrator.dirs;
    let m = &h.s.memory;
    m.ensure_repos(Some(&team)).await.unwrap();
    publish(&h, create_item("global", "旁支", "独立的正文")).await;
    let candidate = create_item("global", "恢复", "需要核实的正文");
    let d = call(
        &h,
        m::MEMORY_INBOX_SAVE,
        json!({"team":team,"candidate":candidate}),
    )
    .await;
    let id = d["proposal_id"].as_str().unwrap();
    let blocked = dirs.memory_archive(&team).join(id);
    fs::write(&blocked, "占用归档目录，令正式提交后的私有留存失败").unwrap();
    let item = json!({"proposal_id":id,"expected_revision":1});
    let preview = call(
        &h,
        m::MEMORY_INBOX_PREVIEW,
        json!({"team":team,"items":[item]}),
    )
    .await;
    let confirm = json!({"team":team,"preview_token":preview["preview_token"]});
    let _ = rpc(&h, m::INBOX_ARCHIVE, confirm.clone()).await;
    let root = dirs.global_memory();
    let head = git::run_ok(&root, &["rev-parse", "HEAD"]).await.unwrap();
    assert_eq!(
        git::run_ok(&root, &["show", "HEAD:恢复.md"]).await.unwrap(),
        "需要核实的正文"
    );
    assert_eq!(
        call(&h, m::MEMORY_BLOCKS, json!({"team":team})).await["unresolved"],
        json!(["global"])
    );
    assert!(m.read_block(&team, "global", "恢复").await.is_err());
    assert!(
        m.history_content(&team, "global", "恢复", head.trim())
            .await
            .is_err()
    );
    assert!(m.search(&team, "需要核实的正文").await.unwrap().is_empty());
    assert_eq!(
        m.read_block(&team, "global", "旁支").await.unwrap(),
        "独立的正文"
    );
    assert!(
        rpc(
            &h,
            m::INBOX_DISCARD,
            json!({"team":team,"proposal_id":id,"expected_revision":1})
        )
        .await
        .is_err()
    );
    fs::remove_file(blocked).unwrap();
    // 分支已推进，模拟进程在写工作树、刷新暂存区两个位置退出。
    git::run_ok(
        &root,
        &[
            "restore",
            "--source=HEAD^",
            "--staged",
            "--worktree",
            "--",
            "恢复.md",
            "_index.md",
        ],
    )
    .await
    .unwrap();
    let reason =
        h.s.orchestrator
            .reconcile_memory(&team)
            .await
            .unwrap_err()
            .to_string();
    assert!(
        reason.contains(head.trim())
            && reason.contains("工作树 恢复.md")
            && reason.contains("暂存区 _index.md"),
        "{reason}"
    );
    assert!(!root.join("恢复.md").exists());
    git::run_ok(
        &root,
        &[
            "restore",
            "--source=HEAD",
            "--worktree",
            "--",
            "恢复.md",
            "_index.md",
        ],
    )
    .await
    .unwrap();
    let reason =
        h.s.orchestrator
            .reconcile_memory(&team)
            .await
            .unwrap_err()
            .to_string();
    assert!(reason.contains("暂存区 恢复.md"), "{reason}");
    assert!(
        !git::run(&root, &["diff", "--cached", "--quiet"])
            .await
            .unwrap()
            .success
    );
    git::run_ok(
        &root,
        &[
            "restore",
            "--source=HEAD",
            "--staged",
            "--",
            "恢复.md",
            "_index.md",
        ],
    )
    .await
    .unwrap();
    fs::write(root.join("恢复.md"), "未经核实").unwrap();
    let reason =
        h.s.orchestrator
            .reconcile_memory(&team)
            .await
            .unwrap_err()
            .to_string();
    assert!(reason.contains("另有改动") && !reason.contains("未经核实"));
    assert_eq!(
        fs::read_to_string(root.join("恢复.md")).unwrap(),
        "未经核实"
    );
    git::run_ok(&root, &["restore", "--", "恢复.md"])
        .await
        .unwrap();
    let result = call(&h, m::MEMORY_RECONCILE, json!({"team":team})).await;
    assert_eq!(result["unresolved"], json!([]));
    assert_eq!(result["items"][0]["commit"], head.trim());
    assert_eq!(
        m.read_block(&team, "global", "恢复").await.unwrap(),
        "需要核实的正文"
    );
    let replay = call(&h, m::INBOX_ARCHIVE, confirm).await;
    assert_eq!(replay["items"][0]["commit"], head.trim());
    assert_eq!(
        git::run_ok(&root, &["rev-parse", "HEAD"]).await.unwrap(),
        head
    );
    assert_eq!(
        call(&h, m::INBOX_READ, json!({"team":team,"proposal_id":id})).await["status"],
        "closed"
    );
    let count: i64 =
        h.s.store
            .conn()
            .query_row(
                "SELECT count(*) FROM intents WHERE kind LIKE 'memory_%'",
                [],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(count, 0);
}

#[tokio::test]
async fn failed_conversation_verification_keeps_the_only_session_until_a_manual_recheck() {
    let h = with_curator(
        json!([{"steps":[{"type":"message","text":"不要丢掉这一轮"}]}]),
        "['global']",
    )
    .await;
    let current = call(
        &h,
        m::MEMORY_CURATOR_SEND,
        json!({"team":"demo","expected_session":null,"content":text("核对档案")}),
    )
    .await;
    let s: SessionId = serde_json::from_value(current["session"].clone()).unwrap();
    let control = json!({"team":"demo","expected_session":s});
    idle(&h).await;
    let path =
        h.s.orchestrator
            .dirs
            .curator_conversation(&"demo".into(), &s);
    let data = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(data) = fs::read_to_string(&path)
                && data.contains("不要丢掉这一轮")
            {
                break data;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    fs::write(&path, "不同的档案\n").unwrap();
    assert!(
        rpc(&h, m::MEMORY_CURATOR_NEW, control.clone())
            .await
            .is_err()
    );
    let state = get(&h).await;
    assert_eq!(state["session"], current["session"]);
    assert!(state["archive_error"].is_string());
    assert_eq!(fs::read_to_string(&path).unwrap(), "不同的档案\n");
    assert!(
        json!(h.s.router.events_after(&s, 0).unwrap())
            .to_string()
            .contains("不要丢掉这一轮")
    );
    let verify = || rpc(&h, m::MEMORY_RECONCILE, json!({"team":"demo"}));
    assert!(verify().await.is_err());
    assert!(
        rpc(
            &h,
            m::MEMORY_CURATOR_SEND,
            json!({"team":"demo","expected_session":s,"content":text("不得越过核查")})
        )
        .await
        .is_err()
    );
    fs::write(&path, &data).unwrap();
    verify().await.unwrap();
    let verified = get(&h).await;
    assert!(verified["archive_error"].is_null());
    assert_eq!(verified["session"], current["session"]);
    assert_eq!(verified["last_seq"], state["last_seq"]);
    call(&h, m::MEMORY_CURATOR_CLOSE, control).await;
    assert_eq!(fs::read_to_string(&path).unwrap(), data);
    assert!(get(&h).await["session"].is_null());
}

#[tokio::test]
async fn authority_requires_an_explicit_batch_and_preserves_verified_time_when_expired() {
    let h=setup(json!([{"steps":[{"type":"wait"}]},{"steps":[{"type":"wait"}]},{"steps":[{"type":"wait"}]}]),"read").await;
    let dirs = &h.s.orchestrator.dirs;
    let root = h.repo.parent().unwrap();
    let knowledge = root.join("wiki");
    let snapshots = root.join("snapshots");
    for dir in [&knowledge, &snapshots] {
        fs::create_dir_all(dir.join("mobile")).unwrap();
    }
    fs::write(knowledge.join("mobile/PROJ-123.md"), "正式条目").unwrap();
    let team = dirs.teams_config_dir().join("demo.toml");
    fs::write(&team,format!("{}\n[memory]\nblocks=['wiki','global']\n[memory_curator]\nengine='fake'\nmemory_blocks=['wiki','global']\n",fs::read_to_string(&team).unwrap())).unwrap();
    let path = dirs.global_config();
    fs::write(
        &path,
        format!(
            "{}\n[memory.blocks.wiki]\npath={knowledge:?}\nauthority={snapshots:?}\n",
            fs::read_to_string(&path).unwrap()
        ),
    )
    .unwrap();
    assert!(h.s.config.reload().unwrap().broken_teams.is_empty());
    let locator = json!({"team":"demo","block":"wiki","key":"mobile/PROJ-123"});
    let doc = call(&h, m::MEMORY_READ, locator.clone()).await;
    let mut snapshot = json!({"key":"mobile/PROJ-123","version":"42","verified":true,"entry_version":doc["entry_version"],
        "evidence":"核实过的工单记录","candidate":"不可自动写入的字段","fields":{"status":"closed"}});
    let path = snapshots.join("mobile/PROJ-123.json");
    fs::write(&path, snapshot.to_string()).unwrap();
    let mut s = Value::Null;
    let mut verified = Value::Null;
    for n in 0..3 {
        if n == 2 {
            snapshot["expires_at"] = json!("2000-01-01T00:00:00Z");
            fs::write(&path, snapshot.to_string()).unwrap();
        }
        let p = call(
            &h,
            m::MEMORY_CURATOR_PREVIEW,
            json!({"team":"demo","expected_session":s,"action":"dreaming",
            "refs":[{"block":"wiki","key":"mobile/"}],"authority":n>0}),
        )
        .await;
        let r = call(
            &h,
            m::MEMORY_DREAMING,
            json!({"team":"demo","expected_session":s,"preview_token":p["preview_token"],
            "request_id":format!("batch{n}")}),
        )
        .await;
        s = r["session"].clone();
        let session = SessionId::from(s.as_str().unwrap());
        let read =
            h.s.tools
                .call(
                    &session,
                    "memory_read",
                    json!({"block":"wiki","key":"mobile/PROJ-123"}),
                )
                .await
                .unwrap();
        let rows = call(&h, m::MEMORY_REVIEWS, locator.clone()).await;
        if n == 0 {
            assert!(read["authority"].is_null());
            assert_eq!(rows, json!([]));
        } else if n == 1 {
            assert_eq!(read["authority"]["snapshot"]["version"], "42");
            assert_eq!(rows[0]["entry_version"], doc["entry_version"]);
            verified = rows[0]["verified"].clone();
            assert!(verified.is_string(), "{rows}");
        } else {
            assert!(read["authority"]["snapshot"].is_null());
            assert_eq!(rows[0]["verified"], verified);
            assert!(rows[0]["reason"].as_str().unwrap().contains("过期"));
        }
        assert_eq!(get(&h).await["progress"]["checked"], 0);
        assert!(
            h.s.tools
                .call(
                    &session,
                    "memory_propose",
                    create_item("wiki", "unapproved", "只读")
                )
                .await
                .is_err()
        );
        call(
            &h,
            m::MEMORY_CURATOR_STOP,
            json!({"team":"demo","expected_session":s,"request_id":r["request_id"]}),
        )
        .await;
        idle(&h).await;
    }
    call(
        &h,
        m::MEMORY_CURATOR_CLOSE,
        json!({"team":"demo","expected_session":s}),
    )
    .await;
    assert_eq!(
        call(&h, m::MEMORY_READ, locator).await["content"],
        "正式条目"
    );
    assert_eq!(
        call(&h, m::INBOX_LIST, json!({"team":"demo"})).await["total"],
        0
    );
}

#[tokio::test]
async fn removing_a_block_between_preflight_and_delivery_or_during_a_turn_revokes_access() {
    let h = with_curator(
        json!([{"steps":[{"type":"wait"}]}]),
        "['global','team:demo']",
    )
    .await;
    let block = "global";
    publish(&h, create_item(block, "敏感", "只对挂载组公开的内容")).await;
    let d = call(
        &h,
        m::MEMORY_INBOX_SAVE,
        json!({"team":"demo","candidate":create_item(block,"候选","原稿只留在本组")}),
    )
    .await;
    let p = call(
        &h,
        m::MEMORY_CURATOR_PREVIEW,
        json!({"team":"demo","expected_session":null,"action":"dreaming","refs":[{"block":block}]}),
    )
    .await;
    let confirm = json!({"team":"demo","expected_session":null,"preview_token":p["preview_token"],"request_id":"test-reload"});
    let path = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let initial = fs::read_to_string(&path).unwrap();
    let narrow = || {
        fs::write(
            &path,
            initial.replace("['global','team:demo']", "['team:demo']"),
        )
        .unwrap();
        assert!(h.s.config.reload().unwrap().broken_teams.is_empty());
    };
    narrow();
    assert!(rpc(&h, m::MEMORY_DREAMING, confirm.clone()).await.is_err());
    assert!(h.s.host.instances().is_empty());
    fs::write(&path, &initial).unwrap();
    h.s.config.reload().unwrap();
    let result = call(&h, m::MEMORY_DREAMING, confirm).await;
    let s = SessionId::from(result["session"].as_str().unwrap());
    let tool = |name, p| h.s.tools.call(&s, name, p);
    assert_eq!(
        tool("memory_draft_list", json!({})).await.unwrap()["total"],
        1
    );
    narrow();
    assert_eq!(
        tool("memory_draft_list", json!({})).await.unwrap()["total"],
        0
    );
    assert_eq!(
        tool("memory_read", json!({"block":"global","key":"敏感"}))
            .await
            .unwrap_err()
            .code(),
        -32003
    );
    assert_eq!(
        tool("memory_draft_read", json!({"proposal_id":d["proposal_id"]}))
            .await
            .unwrap_err()
            .code(),
        -32003
    );
    let status = get(&h).await;
    assert_eq!(status["progress"]["changed_skipped"], 1);
    assert!(!status.to_string().contains("敏感"));
    assert_eq!(
        call(
            &h,
            m::INBOX_READ,
            json!({"team":"demo","proposal_id":d["proposal_id"]})
        )
        .await["candidate"]["content"],
        "原稿只留在本组"
    );
    call(
        &h,
        m::MEMORY_CURATOR_STOP,
        json!({"team":"demo","expected_session":s,"request_id":"test-reload"}),
    )
    .await;
    idle(&h).await;
    call(
        &h,
        m::MEMORY_CURATOR_CLOSE,
        json!({"team":"demo","expected_session":s}),
    )
    .await;
}

#[tokio::test]
async fn template_and_task_ceilings_survive_reload_and_empty_selection_suppresses_injection() {
    let h=setup(json!([{"steps":[{"type":"tool","name":"report_task","arguments":{"status":"done","summary":"按时交付"}}]}]),"read").await;
    let team = "demo".into();
    let path = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let content = format!(
        "{}\n[[templates]]\nid='review'\ntitle='复核'\nprompt='核对 {{版本}} @memory:{{global/条目 A}}'\nmemory.blocks=['global']\nmemory.refs=[{{block='global',key='条目 A'}}]\n",
        fs::read_to_string(&path).unwrap()
    );
    fs::write(&path, &content).unwrap();
    assert!(h.s.config.reload().unwrap().broken_teams.is_empty());
    h.s.memory.ensure_repos(Some(&team)).await.unwrap();
    publish(&h, create_item("global", "条目 A", "模板的显式知识")).await;
    let mut params = json!({"team":"demo","template":"review","args":{"版本":"1.0"},"memory":{"blocks":["team:demo"]}});
    assert!(rpc(&h, m::TASKS_CREATE, params.clone()).await.is_err());
    params["memory"] = json!({"refs":[{"block":"global","key":"../不合法"}]});
    assert!(rpc(&h, m::TASKS_CREATE, params.clone()).await.is_err());
    params["memory"] = json!({"blocks":[]});
    let row = call(&h, m::TASKS_CREATE, params).await;
    let task = TaskId::from(row["id"].as_str().unwrap());
    fs::write(
        &path,
        content.replace(
            "memory.blocks=['global']",
            "memory.blocks=['global','team:demo']",
        ),
    )
    .unwrap();
    assert!(h.s.config.reload().unwrap().broken_teams.is_empty());
    assert!(
        rpc(
            &h,
            m::TASKS_SETTINGS,
            json!({"task":task,"memory":{"blocks":["team:demo"]}})
        )
        .await
        .is_err()
    );
    let blocks = call(
        &h,
        m::MEMORY_BLOCKS,
        json!({"team":"demo","task":task,"member":"dev"}),
    )
    .await;
    assert!(blocks["blocks"].as_array().unwrap().is_empty());
    let mut bad = assign(&task);
    bad.memory_refs = vec![banzi::config::MemoryRef {
        block: "global".into(),
        key: "条目 A".into(),
    }];
    assert!(h.s.orchestrator.assign(me(), bad).await.is_err());
    h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Done
    })
    .await;
    let info = tree(&h, &task).await;
    let session = info.assignments[0].session.as_ref().unwrap();
    let events = json!(h.s.router.events_after(session, 0).unwrap());
    assert!(!events.to_string().contains("memory_reference"));
    assert!(events.to_string().contains("按时交付"));
    assert!(
        h.s.orchestrator
            .dirs
            .task(&team, &task)
            .join(".banzi/task.json")
            .exists()
    );
    call(&h, m::TASKS_SETTINGS, json!({"task":task,"memory":{}})).await;
    assert_eq!(
        call(&h, m::MEMORY_BLOCKS, json!({"team":"demo","task":task})).await["blocks"][0]["block"],
        "global"
    );
}

#[tokio::test]
async fn member_proposal_remains_bound_to_its_original_cycle_after_completion_and_reopen() {
    let steps = json!([{"type":"tool","name":"memory_propose","arguments":create_item("global","新知识","需要用户确认的候选正文")},
        {"type":"tool","name":"report_task","arguments":{"status":"done","summary":"已完成核实","result":{"scope":"1.0"}}}]);
    let h = with_curator(
        json!([{"contains":"核实参考内容","steps":steps}]),
        "['global']",
    )
    .await;
    let o = &h.s.orchestrator;
    let team = "demo".into();
    publish(&h, create_item("global", "参考", "核实参考内容")).await;
    let row=call(&h,m::TASKS_CREATE,json!({"team":team,"prompt":"请复核并沉淀知识 @memory:global/参考","memory":{"refs":[{"block":"global","key":"参考"}]}})).await;
    let task = TaskId::from(row["id"].as_str().unwrap());
    let mut a = assign(&task);
    a.brief = "按用户要求提交草稿 @memory:global/参考.md".into();
    let assignment = o.assign(me(), a).await.unwrap().assignment;
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Done
    })
    .await;
    let src = call(
        &h,
        m::INBOX_LIST,
        json!({"team":team,"task":task,"member":"dev","cycle":1}),
    )
    .await;
    assert_eq!(src["total"], 1, "{src}");
    let d = &src["items"][0];
    assert_eq!(d["source"]["assignment"], json!(assignment));
    assert!(h.s.router.attention.open_items().unwrap().is_empty());
    o.finish(
        me(),
        FinishParams {
            task: Some(task.clone()),
            expected_cycle: 1,
            summary: "第一次完成".into(),
        },
    )
    .await
    .unwrap();
    let root = o.dirs.task(&team, &task);
    let ndjson = fs::read_to_string(root.join(".banzi/conversations/dev.ndjson")).unwrap();
    assert!(
        !ndjson.contains("需要用户确认的候选正文") && !ndjson.contains("仅保存在组内的投稿依据")
    );
    let refs = ndjson
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|e| e["event"]["type"] == "memory_reference" && e["event"]["key"] == "参考.md")
        .collect::<Vec<_>>();
    assert_eq!(refs.len(), 1);
    assert!(
        refs[0]["event"]["origins"]
            .as_array()
            .unwrap()
            .contains(&json!("assignment"))
    );
    assert!(
        refs[0]["event"]["origins"]
            .as_array()
            .unwrap()
            .contains(&json!("task"))
    );
    assert_eq!(refs[0]["event"]["deduplicated"], 2);
    o.reopen_task(
        me(),
        ReopenTask {
            task: task.clone(),
            expected_cycle: 1,
            reason: Some("进一步验证".into()),
        },
    )
    .await
    .unwrap();
    let materials = json!([{"kind":"report","task":task,"cycle":1,"assignment":assignment},
        {"kind":"summary","task":task,"cycle":1},
        {"kind":"draft","task":task,"cycle":1,"proposal_id":d["proposal_id"],"expected_revision":1},
        {"kind":"report","task":task,"cycle":2,"assignment":assignment}]);
    let prepared = call(
        &h,
        m::MEMORY_CURATOR_PREVIEW,
        json!({"team":team,"expected_session":null,"action":"send","materials":materials}),
    )
    .await;
    assert_eq!(
        prepared["materials"].as_array().unwrap().len(),
        3,
        "{prepared}"
    );
    assert_eq!(prepared["excluded"][0]["index"], 3);
    assert!(get(&h).await["session"].is_null());
    let preview = call(
        &h,
        m::MEMORY_INBOX_PREVIEW,
        json!({"team":team,"items":[{"proposal_id":d["proposal_id"],"expected_revision":1}]}),
    )
    .await;
    let request = json!({"team":team,"preview_token":preview["preview_token"]});
    for _ in 0..2 {
        call(&h, m::INBOX_ARCHIVE, request.clone()).await;
    }
    o.check_archive(me(), task.clone()).unwrap();
    let snapshot: Value =
        serde_json::from_slice(&fs::read(root.join(".banzi/task.json")).unwrap()).unwrap();
    assert_eq!(snapshot["cycle"], 2);
    let events = snapshot["memory_events"].as_array().unwrap();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[1]["action"], "archived");
    assert!(
        events
            .iter()
            .all(|r| r["cycle"] == 1 && r["proposal_id"] == d["proposal_id"])
    );
    assert!(!snapshot.to_string().contains("需要用户确认的候选正文"));
}

#[tokio::test]
async fn directory_registration_is_read_only_and_matching_requires_the_current_declaration() {
    use banzi::{
        event::MemoryOrigin,
        memory::{Memory, RecallInput},
    };
    let h = setup(json!([]), "read").await;
    let team = "demo".into();
    let dirs = &h.s.orchestrator.dirs;
    let path = h.repo.parent().unwrap().join("external-knowledge");
    fs::create_dir_all(path.join("工单")).unwrap();
    fs::write(path.join("工单/PROJ-3.md"), "映射条目的正文").unwrap();
    let describe = json!({"team":"demo","block":"wiki"});
    let mut form = json!({"team":"demo","source":"directory","path":path,"block":"wiki","description":"只读说明",
        "inject":"index","access":"propose","revision":Memory::file_version(&dirs.global_config()).unwrap()});
    assert!(rpc(&h, m::MEMORY_REGISTER, form.clone()).await.is_err());
    form["access"] = json!("read_only");
    call(&h, m::MEMORY_REGISTER, form).await;
    assert!(rpc(&h, m::MEMORY_DESCRIBE, describe.clone()).await.is_err());
    let team_file = dirs.teams_config_dir().join("demo.toml");
    call(&h,m::MEMORY_MOUNTS,json!({"team":"demo","blocks":["wiki"],"revision":Memory::file_version(&team_file).unwrap()})).await;
    let bare = call(&h, m::MEMORY_DESCRIBE, describe.clone()).await;
    assert_eq!(bare["missing_rules"], true);
    assert_eq!(bare["writable"], false);
    let rules = path.join("MEMORY.md");
    assert!(!rules.exists());
    let declaration =
        "---\nmatch:\n  patterns: ['[A-Z]+-[0-9]+']\n  lookup: '工单/{match}.md'\n---\n# 说明";
    fs::write(&rules, declaration).unwrap();
    let input = || RecallInput {
        automatic: true,
        texts: vec![(MemoryOrigin::UserMessage, "涉及工单PROJ-3问题".into())],
        ..Default::default()
    };
    let d = call(&h, m::MEMORY_DESCRIBE, describe.clone()).await;
    assert_eq!(d["match_enabled"], false);
    assert!(
        !h.s.memory
            .recall(&team, input())
            .await
            .unwrap()
            .text
            .contains("映射条目的正文")
    );
    let enable = |version: Value| json!({"team":"demo","block":"wiki","revision":Memory::file_version(&dirs.global_config()).unwrap(),"match_version":version});
    let result = call(&h, m::MEMORY_CONFIGURE, enable(d["match_version"].clone())).await;
    assert_eq!(result["match_enabled"], true);
    assert!(
        h.s.memory
            .recall(&team, input())
            .await
            .unwrap()
            .text
            .contains("映射条目的正文")
    );
    fs::write(&rules, declaration.replace("工单/", "其他/")).unwrap();
    assert!(
        !h.s.memory
            .recall(&team, input())
            .await
            .unwrap()
            .text
            .contains("映射条目的正文")
    );
    assert!(
        rpc(&h, m::MEMORY_CONFIGURE, enable(d["match_version"].clone()))
            .await
            .is_err()
    );
    fs::write(&rules, declaration.replace("工单/", "../")).unwrap();
    let invalid = call(&h, m::MEMORY_DESCRIBE, describe).await;
    assert!(invalid["match_error"].is_string());
    assert_eq!(
        call(
            &h,
            m::MEMORY_SEARCH,
            json!({"team":"demo","query":"映射条目"})
        )
        .await["total"],
        1
    );
    call(&h, m::MEMORY_CONFIGURE, enable(Value::Null)).await;
    assert!(
        !fs::read_to_string(dirs.global_config())
            .unwrap()
            .contains("match_version")
    );
}

#[tokio::test]
async fn task_material_cannot_expand_its_scope_but_independent_user_selection_remains_allowed() {
    let h = with_curator(
        json!([{"steps":[{"type":"tool","name":"report_task","arguments":{
            "status":"done","summary":"原任务未授权 @memory:global/证明","result":{"note":"只验证范围"}
        }}]}]),
        "['global']",
    ).await;
    let doc = publish(
        &h,
        create_item("global", "证明", "仅管理员和用户可以单独另选"),
    )
    .await;
    let t = call(
        &h,
        m::TASKS_CREATE,
        json!({"team":"demo","prompt":"按当前范围报告","memory":{"blocks":[]}}),
    )
    .await;
    let task = TaskId::from(t["id"].as_str().unwrap());
    h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Done
    })
    .await;
    let info = tree(&h, &task).await;
    let mut params = json!({"team":"demo","action":"send","expected_session":null,"materials":[{
        "kind":"report","task":task,"cycle":1,"assignment":info.assignments[0].id
    }]});
    let denied = call(&h, m::MEMORY_CURATOR_PREVIEW, params.clone()).await;
    assert!(denied["preview_token"].is_null(), "{denied}");
    assert_eq!(denied["excluded"].as_array().unwrap().len(), 1);
    assert!(!denied.to_string().contains("证明"));
    params["refs"] = json!([{"block":"global","key":"证明","entry_version":doc["entry_version"]}]);
    let mixed = call(&h, m::MEMORY_CURATOR_PREVIEW, params).await;
    assert!(mixed["preview_token"].is_string());
    assert_eq!(mixed["included"].as_array().unwrap().len(), 1);
    assert_eq!(mixed["materials"], json!([]));
    assert_eq!(mixed["excluded"][0]["source"], "materials");
    assert!(get(&h).await["session"].is_null());
}

#[tokio::test]
async fn scoped_catalog_only_exposes_the_selected_position_and_no_admin_metadata() {
    let h = with_curator(json!([]), "['global']").await;
    let team = call(&h, m::MEMORY_BLOCKS, json!({"team":"demo"})).await;
    assert!(team["mounted"].as_array().unwrap().len() > 1);
    assert_eq!(team["curator"]["engine"], "fake");
    assert!(team["curator"].get("options").is_none());
    let view = call(
        &h,
        m::MEMORY_BLOCKS,
        json!({"team":"demo","member":"memory_curator"}),
    )
    .await;
    assert_eq!(view["mounted"], json!(["global"]));
    assert_eq!(view["blocks"].as_array().unwrap().len(), 1);
    assert_eq!(view["blocks"][0]["block"], "global");
    assert_eq!(view["blocks"][0]["propose"], true);
    let leader = call(
        &h,
        m::MEMORY_DESCRIBE,
        json!({"team":"demo","member":"superagent","block":"global"}),
    )
    .await;
    assert_eq!(leader["propose"], false);
    assert!(leader.get("shared").is_none());
    for name in [
        "registry",
        "matrix",
        "drafts",
        "unresolved",
        "revision",
        "available",
        "curator",
    ] {
        assert!(view.get(name).is_none(), "{name}");
    }
    assert!(
        rpc(
            &h,
            m::MEMORY_DESCRIBE,
            json!({"team":"demo","member":"memory_curator","block":"team:demo"})
        )
        .await
        .is_err()
    );
    assert!(
        rpc(
            &h,
            m::MEMORY_BROWSE,
            json!({"team":"demo","member":"memory_curator","block":"team:demo"})
        )
        .await
        .is_err()
    );
}
