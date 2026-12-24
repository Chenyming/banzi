//! 本地 JSON 脚本 → fake 适配器 → 统一事件与应答通道,不依赖真实模型。
use banzi::config::EngineConfig;
use banzi::engine::{EngineAdapter, EngineSession, SessionSpec, ToolSpec, fake::FakeAdapter};
use banzi::event::{
    EngineEvent, EventPayload, PermissionDecision, Prompt, Source, StopReason, ToolCallResult,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::sync::mpsc;

type Receiver = mpsc::UnboundedReceiver<EngineEvent>;
fn adapter(path: Option<&std::path::Path>) -> FakeAdapter {
    let config: EngineConfig =
        serde_json::from_value(json!({"adapter":"fake", "script":path})).unwrap();
    FakeAdapter::new(&config)
}
async fn recv(rx: &mut Receiver) -> EngineEvent {
    tokio::time::timeout(Duration::from_secs(3), rx.recv())
        .await
        .expect("事件超时")
        .expect("事件通道已关闭")
}
async fn start(adapter: &FakeAdapter) -> (Box<dyn EngineSession>, Receiver) {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let session = adapter.start(SessionSpec::default(), tx).await.unwrap();
    assert!(matches!(
        recv(&mut rx).await,
        EngineEvent::EngineSessionId(_)
    ));
    (session, rx)
}
async fn scripted(turns: Value) -> (Box<dyn EngineSession>, Receiver) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("script.json");
    std::fs::write(&path, json!({"version":2,"turns":turns}).to_string()).unwrap();
    start(&adapter(Some(&path))).await
}
async fn prompt(session: &mut Box<dyn EngineSession>, text: &str) {
    tokio::time::timeout(
        Duration::from_secs(1),
        session.prompt(Prompt::text(Source::Me, text)),
    )
    .await
    .expect("prompt 不应等脚本执行完成")
    .unwrap();
}
fn text(event: EngineEvent) -> String {
    match event {
        EngineEvent::Event(EventPayload::AssistantDelta { text: delta }) => delta,
        other => panic!("预期消息,实际 {other:?}"),
    }
}
fn ended(event: EngineEvent, reason: StopReason) {
    assert!(
        matches!(event, EngineEvent::TurnEnded { stop_reason, error: None, .. } if stop_reason == reason)
    );
}

#[tokio::test]
async fn echo_and_idle_cancel_do_not_duplicate_end() {
    let (mut session, mut rx) = start(&adapter(None)).await;
    prompt(&mut session, "你好").await;
    assert_eq!(text(recv(&mut rx).await), "fake: 你好");
    ended(recv(&mut rx).await, StopReason::EndTurn);
    session.cancel().await.unwrap();
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn documented_fixture_replays_events_and_answer_branches() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake/session.json");
    let (mut session, mut rx) = start(&adapter(Some(&path))).await;
    prompt(&mut session, "演示").await;
    let mut kinds = Vec::new();
    loop {
        match recv(&mut rx).await {
            EngineEvent::Event(update) => kinds.push(
                serde_json::to_value(update).unwrap()["type"]
                    .as_str()
                    .unwrap()
                    .to_owned(),
            ),
            EngineEvent::TurnEnded {
                cost_usd, error, ..
            } => {
                assert_eq!(cost_usd, Some(0.01));
                assert!(error.is_none());
                break;
            }
            other => panic!("非预期事件 {other:?}"),
        }
    }
    assert_eq!(
        kinds,
        [
            "thought_delta",
            "plan_updated",
            "tool_call_started",
            "tool_call_updated",
            "assistant_delta",
            "assistant_delta",
            "plan_updated",
            "usage_updated"
        ]
    );
    prompt(&mut session, "权限").await;
    let EngineEvent::Permission(request) = recv(&mut rx).await else {
        panic!("应请求权限")
    };
    assert_eq!(request.input, json!({"command":"echo demo"}));
    request
        .responder
        .send(PermissionDecision::Deny {
            message: "拒绝测试".into(),
        })
        .unwrap();
    assert_eq!(text(recv(&mut rx).await), "已拒绝。");
    ended(recv(&mut rx).await, StopReason::EndTurn);
    prompt(&mut session, "提问").await;
    let EngineEvent::Question(request) = recv(&mut rx).await else {
        panic!("应提问")
    };
    request.responder.send("蓝".into()).unwrap();
    assert_eq!(text(recv(&mut rx).await), "选择了蓝色。");
    ended(recv(&mut rx).await, StopReason::EndTurn);
    prompt(&mut session, "挂起").await;
    assert_eq!(text(recv(&mut rx).await), "等待取消。");
    session.cancel().await.unwrap();
    ended(recv(&mut rx).await, StopReason::Cancelled);
    prompt(&mut session, "崩溃").await;
    assert!(matches!(
        recv(&mut rx).await,
        EngineEvent::Exited { code: Some(17) }
    ));
    assert!(
        session
            .prompt(Prompt::text(Source::Me, "不可继续"))
            .await
            .is_err()
    );
    session.shutdown().await.unwrap();
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn allow_branch_and_question_fallback_preserve_order() {
    let (mut session,mut rx)=scripted(json!([{"steps":[
        {"type":"permission","action":{"kind":"other"},"tool_name":"fake","input":{},
         "on_allow":[{"type":"message","text":"允许"}]},
        {"type":"question","question":"自由回答","otherwise":[{"type":"message","text":"默认分支"}]},
        {"type":"message","text":"尾部"}
    ]}])).await;
    prompt(&mut session, "").await;
    let EngineEvent::Permission(req) = recv(&mut rx).await else {
        panic!()
    };
    req.responder
        .send(PermissionDecision::Allow {
            updated_input: Some(json!({"changed":true})),
        })
        .unwrap();
    assert_eq!(text(recv(&mut rx).await), "允许");
    let EngineEvent::Question(req) = recv(&mut rx).await else {
        panic!()
    };
    req.responder.send("任意".into()).unwrap();
    assert_eq!(text(recv(&mut rx).await), "默认分支");
    assert_eq!(text(recv(&mut rx).await), "尾部");
    ended(recv(&mut rx).await, StopReason::EndTurn);
}

#[tokio::test]
async fn cancel_pending_responses_closes_them_and_allows_next_turn() {
    for step in [
        json!({"type":"permission","action":{"kind":"other"},"tool_name":"fake","input":{}}),
        json!({"type":"question","question":"等待回答"}),
        json!({"type":"tool","name":"report","arguments":{}}),
    ] {
        let (mut session,mut rx)=scripted(json!([{"steps":[step,{"type":"message","text":"不应出现"}]},{"steps":[{"type":"message","text":"下一轮"}]}])).await;
        session.set_tools(vec![tool("report")]).await.unwrap();
        prompt(&mut session, "").await;
        let request = recv(&mut rx).await;
        assert!(
            session
                .prompt(Prompt::text(Source::Me, "忙时请求"))
                .await
                .is_err()
        );
        session.set_model("测试模型").await.unwrap();
        session.cancel().await.unwrap();
        ended(recv(&mut rx).await, StopReason::Cancelled);
        match request {
            EngineEvent::Permission(r) => assert!(
                r.responder
                    .send(PermissionDecision::Allow {
                        updated_input: None
                    })
                    .is_err()
            ),
            EngineEvent::Question(r) => assert!(r.responder.send("迟到".into()).is_err()),
            EngineEvent::ToolCall(r) => assert!(
                r.responder
                    .send(ToolCallResult::ok(&json!("迟到")))
                    .is_err()
            ),
            other => panic!("非请求 {other:?}"),
        }
        prompt(&mut session, "").await;
        assert_eq!(text(recv(&mut rx).await), "下一轮");
        ended(recv(&mut rx).await, StopReason::EndTurn);
        assert!(rx.try_recv().is_err());
    }
}
fn tool(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: "测试工具".into(),
        input_schema: json!({"type":"object"}),
    }
}

#[tokio::test]
async fn tool_results_branch_and_current_catalog_is_enforced() {
    for is_error in [false, true] {
        let (mut session,mut rx)=scripted(json!([{"steps":[
            {"type":"question","question":"工具表更新屏障"},
            {"type":"tool","name":"report","arguments":{"status":"done"},"echo_result":true,
             "on_success":[{"type":"message","text":"成功"}],"on_error":[{"type":"message","text":"失败"}]}
        ]}])).await;
        prompt(&mut session, "").await;
        let EngineEvent::Question(q) = recv(&mut rx).await else {
            panic!()
        };
        session.set_tools(vec![tool("report")]).await.unwrap();
        q.responder.send("继续".into()).unwrap();
        let EngineEvent::ToolCall(req) = recv(&mut rx).await else {
            panic!()
        };
        assert_eq!(req.arguments, json!({"status":"done"}));
        req.responder
            .send(ToolCallResult {
                text: "结果口令".into(),
                is_error,
            })
            .unwrap();
        assert_eq!(text(recv(&mut rx).await), "结果口令");
        assert_eq!(
            text(recv(&mut rx).await),
            if is_error { "失败" } else { "成功" }
        );
        ended(recv(&mut rx).await, StopReason::EndTurn);
    }
    let (mut session,mut rx)=scripted(json!([{"steps":[{"type":"question","question":"撤销工具"},{"type":"tool","name":"report","arguments":{}}]}])).await;
    session.set_tools(vec![tool("report")]).await.unwrap();
    prompt(&mut session, "").await;
    let EngineEvent::Question(q) = recv(&mut rx).await else {
        panic!()
    };
    session.set_tools(vec![]).await.unwrap();
    q.responder.send("继续".into()).unwrap();
    assert!(
        matches!(recv(&mut rx).await,EngineEvent::TurnEnded {error:Some(e),..} if e.contains("不在当前会话工具表"))
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn delay_and_wait_are_cancellable_and_shutdown_is_idempotent() {
    for step in [json!({"type":"delay","ms":60000}), json!({"type":"wait"})] {
        let (mut session,mut rx)=scripted(json!([{"steps":[{"type":"message","text":"开始"},step,{"type":"message","text":"不应出现"}]}])).await;
        prompt(&mut session, "").await;
        assert_eq!(text(recv(&mut rx).await), "开始");
        tokio::time::timeout(Duration::from_secs(1), session.cancel())
            .await
            .unwrap()
            .unwrap();
        ended(recv(&mut rx).await, StopReason::Cancelled);
        session.cancel().await.unwrap();
        session.shutdown().await.unwrap();
        session.shutdown().await.unwrap();
        assert!(matches!(
            recv(&mut rx).await,
            EngineEvent::Exited { code: Some(0) }
        ));
        assert!(rx.try_recv().is_err());
        assert!(session.set_mode("模式").await.is_err());
    }
}

#[tokio::test]
async fn dropped_responder_fails_turn_but_not_session() {
    let (mut session, mut rx) =
        scripted(json!([{"steps":[{"type":"question","question":"断开"}]},{"steps":[]}])).await;
    prompt(&mut session, "").await;
    drop(recv(&mut rx).await);
    assert!(
        matches!(recv(&mut rx).await,EngineEvent::TurnEnded {error:Some(e),..} if e.contains("回答通道已关闭"))
    );
    prompt(&mut session, "").await;
    ended(recv(&mut rx).await, StopReason::EndTurn);
}

#[tokio::test]
async fn shutdown_and_drop_invalidate_pending_requests() {
    for shutdown in [true, false] {
        let (mut session, mut rx) =
            scripted(json!([{"steps":[{"type":"question","question":"结束会话"}]}])).await;
        prompt(&mut session, "").await;
        let EngineEvent::Question(mut req) = recv(&mut rx).await else {
            panic!()
        };
        if shutdown {
            session.shutdown().await.unwrap();
            assert!(matches!(recv(&mut rx).await, EngineEvent::Exited { .. }));
        }
        drop(session);
        tokio::time::timeout(Duration::from_secs(1), req.responder.closed())
            .await
            .unwrap();
        assert!(rx.recv().await.is_none());
    }
}

#[tokio::test]
async fn mismatch_does_not_consume_turn_and_exhaustion_is_explicit() {
    let (mut session,mut rx)=scripted(json!([{"contains":"开始","steps":[{"type":"end","error":"模拟失败"},{"type":"message","text":"不应出现"}]}])).await;
    assert!(
        session
            .prompt(Prompt::text(Source::Me, "错误输入"))
            .await
            .is_err()
    );
    prompt(&mut session, "开始").await;
    assert!(
        matches!(recv(&mut rx).await,EngineEvent::TurnEnded {error:Some(e),..} if e == "模拟失败")
    );
    assert!(
        session
            .prompt(Prompt::text(Source::Me, "开始"))
            .await
            .unwrap_err()
            .to_string()
            .contains("耗尽")
    );
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn malformed_scripts_fail_self_check_and_start() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bad.json");
    for contents in [
        "{".into(),
        json!({"version":99,"turns":[]}).to_string(),
        json!({"version":2,"turns":[{"steps":[{"type":"delay","ms":1,"typo":true}]}]}).to_string(),
        json!({"version":2,"turns":[{"steps":[{"type":"end","cost_usd":-1}]}]}).to_string(),
    ] {
        std::fs::write(&path, contents).unwrap();
        let adapter = adapter(Some(&path));
        assert!(!adapter.self_check().await.ok);
        let (tx, _) = mpsc::unbounded_channel();
        assert!(adapter.start(SessionSpec::default(), tx).await.is_err());
    }
    std::fs::remove_file(&path).unwrap();
    assert!(!adapter(Some(&path)).self_check().await.ok);
}

#[tokio::test]
async fn sessions_have_independent_cursors_and_unique_ids() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("script.json");
    std::fs::write(
        &path,
        json!({"version":2,"turns":[{"steps":[{"type":"message","text":"首轮"}]}]}).to_string(),
    )
    .unwrap();
    let adapter = adapter(Some(&path));
    let mut ids = Vec::new();
    for _ in 0..2 {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let mut session = adapter.start(SessionSpec::default(), tx).await.unwrap();
        let EngineEvent::EngineSessionId(id) = recv(&mut rx).await else {
            panic!()
        };
        ids.push(id);
        prompt(&mut session, "").await;
        assert_eq!(text(recv(&mut rx).await), "首轮");
        ended(recv(&mut rx).await, StopReason::EndTurn);
    }
    assert_ne!(ids[0], ids[1]);
    let caps = adapter.capabilities().await.unwrap();
    assert!(!caps.resume && !caps.fork && !caps.native_skills);
}

#[tokio::test]
async fn config_to_host_runs_relative_script_without_blocking_cancel() {
    use banzi::config::{Config, watch::ConfigHandle};
    use banzi::host::{Host, LaunchRequest, SessionRole, SessionSink};
    use banzi::ids::{InstanceId, SessionId};
    use banzi::paths::Dirs;
    use std::sync::Arc;
    struct Sink(mpsc::UnboundedSender<EngineEvent>);
    impl SessionSink for Sink {
        fn on_event(&self, _session: &SessionId, _generation: i64, event: EngineEvent) {
            let _ = self.0.send(event);
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    std::fs::create_dir_all(dirs.teams_config_dir()).unwrap();
    std::fs::write(
        dirs.global_config(),
        r#"
[engines.fake]
adapter = "fake"
script = "scenario.json"
[agents.dev]
engine = "fake"
description = "测试成员"
[superagent]
agent = "dev"
"#,
    )
    .unwrap();
    std::fs::write(
        dirs.teams_config_dir().join("demo.toml"),
        r#"
name = "demo"
repo.url = "./fixture"
[roots.src]
path = "./fixture"
max_access = "read"
[[members]]
id = "dev"
agent = "dev"

"#,
    )
    .unwrap();
    std::fs::write(
        dirs.config.join("scenario.json"),
        json!({"version":2,"turns":[
            {"steps":[{"type":"question","question":"等待取消"}]},
            {"steps":[{"type":"message","text":"已恢复"}]}
        ]})
        .to_string(),
    )
    .unwrap();
    let config = Config::load(&dirs, false).unwrap();
    assert_eq!(
        config.global.engines["fake"].script.as_deref(),
        dirs.config.join("scenario.json").to_str()
    );
    let team = "demo".into();
    let cwd = dirs.direct_workspaces(&team).join("session-test");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(dirs.public(&team)).unwrap();
    let host = Host::new(dirs.clone(), ConfigHandle::fixed(dirs, config));
    let (tx, mut rx) = mpsc::unbounded_channel();
    host.set_sink(Arc::new(Sink(tx)));
    let id = SessionId::from_seq(1);
    host.launch(LaunchRequest {
        session: id.clone(),
        team: "demo".into(),
        instance: InstanceId {
            member: "dev".into(),
            index: 1,
        },
        role: SessionRole::Direct,
        task: None,
        cwd,
        add_dirs: vec![],
        system_prompt: String::new(),
        extra_deny_tools: vec![],
        mcp_servers: Default::default(),
        skills: Default::default(),
        max_turns: None,
        resume: None,
    })
    .await
    .unwrap();
    assert!(matches!(
        recv(&mut rx).await,
        EngineEvent::EngineSessionId(_)
    ));
    host.prompt(&id, Prompt::text(Source::Me, "开始"))
        .await
        .unwrap();
    let EngineEvent::Question(q) = recv(&mut rx).await else {
        panic!()
    };
    tokio::time::timeout(Duration::from_secs(1), host.cancel(&id))
        .await
        .unwrap()
        .unwrap();
    ended(recv(&mut rx).await, StopReason::Cancelled);
    assert!(q.responder.send("迟到".into()).is_err());
    host.prompt(&id, Prompt::text(Source::Me, "继续"))
        .await
        .unwrap();
    assert_eq!(text(recv(&mut rx).await), "已恢复");
    ended(recv(&mut rx).await, StopReason::EndTurn);
    host.stop(&id).await.unwrap();
    assert!(matches!(recv(&mut rx).await, EngineEvent::Exited { .. }));
    tokio::time::timeout(Duration::from_secs(1), async {
        while host.is_running(&id) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_racing_completion_emits_exactly_one_terminal_event() {
    let (mut session, mut rx) = start(&adapter(None)).await;
    for index in 0..100 {
        prompt(&mut session, "竞争测试").await;
        if index % 2 == 0 {
            tokio::task::yield_now().await;
        }
        session.cancel().await.unwrap();
        let mut terminal = 0;
        while let Ok(event) = rx.try_recv() {
            match event {
                EngineEvent::TurnEnded { error: None, .. } => terminal += 1,
                EngineEvent::Event(_) => assert_eq!(terminal, 0, "终态后不能有旧事件"),
                other => panic!("非预期事件 {other:?}"),
            }
        }
        assert_eq!(terminal, 1);
    }
}
