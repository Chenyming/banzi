//! 外置适配器的集成测试:`engine::external` 对着 `banzi fake-agent` 走完适配器协议的各条路径
//! (`docs/adapter/protocol.md`)。这里不经过 daemon,只测适配器这一层。

use banzi::config::EngineConfig;
use banzi::engine::{self, EngineAdapter, EngineSession, SessionSpec, ToolDelivery, ToolSpec};
use banzi::event::{
    EngineEvent, EventPayload, PermissionDecision, Prompt, Source, StopReason, ToolAction,
    ToolCallResult,
};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

type Events = mpsc::UnboundedReceiver<EngineEvent>;

fn adapter() -> Arc<dyn EngineAdapter> {
    let config: EngineConfig = toml::from_str(&format!(
        "adapter = \"external\"\ncommand = {:?}\nargs = [\"fake-agent\"]\nversion = \"0.x\"\n",
        env!("CARGO_BIN_EXE_banzi")
    ))
    .unwrap();
    engine::build_adapter(&config)
}

async fn start(spec: SessionSpec) -> (Box<dyn EngineSession>, Events) {
    let (sender, events) = mpsc::unbounded_channel();
    let session = adapter().start(spec, sender).await.unwrap();
    (session, events)
}

/// 下一个事件,跳过原始消息。五秒没有事件算失败,免得测试挂住。
async fn next(events: &mut Events) -> EngineEvent {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("等事件超时")
            .expect("事件通道已关闭");
        if !matches!(event, EngineEvent::Raw { .. }) {
            return event;
        }
    }
}

/// 下一个事件必须是 agent 说的一句话。
async fn said(events: &mut Events) -> String {
    match next(events).await {
        EngineEvent::Event(EventPayload::AssistantDelta { text: delta }) => delta,
        other => panic!("应当是一条 agent 消息,实际是 {other:?}"),
    }
}

async fn turn_ends(events: &mut Events, expected: StopReason) {
    match next(events).await {
        EngineEvent::TurnEnded {
            stop_reason,
            cost_usd,
            error: None,
        } => {
            assert_eq!(stop_reason, expected);
            assert_eq!(cost_usd, Some(0.01));
        }
        other => panic!("应当是轮次结束,实际是 {other:?}"),
    }
}

async fn prompt(session: &mut Box<dyn EngineSession>, text: &str) {
    session
        .prompt(Prompt::text(Source::Me, text))
        .await
        .unwrap();
}

#[tokio::test]
async fn capabilities_come_from_the_handshake() {
    let adapter = adapter();
    let capabilities = adapter.capabilities().await.unwrap();
    assert!(capabilities.permission_requests && capabilities.set_thinking);
    assert_eq!(capabilities.banzi_tools, ToolDelivery::InBand);
    assert!(!capabilities.external_mcp);

    let health = adapter.self_check().await;
    assert!(health.ok, "{:?}", health.problems);
    assert_eq!(health.version.as_deref(), Some(env!("CARGO_PKG_VERSION")));
}

#[tokio::test]
async fn missing_program_is_a_readable_error() {
    let config: EngineConfig =
        toml::from_str("adapter = \"external\"\ncommand = \"/nonexistent/agent\"\n").unwrap();
    let health = engine::build_adapter(&config).self_check().await;
    assert!(!health.ok);
    assert!(health.problems[0].contains("/nonexistent/agent"));
}

#[tokio::test]
async fn usage_preserves_native_counts_and_is_independent_of_prompt_cost() {
    let (mut session, mut events) = start(SessionSpec::default()).await;
    next(&mut events).await;
    prompt(&mut session, "/usage").await;
    let EngineEvent::Event(EventPayload::UsageUpdated {
        turn: Some(stats), ..
    }) = next(&mut events).await
    else {
        panic!("缺少外置适配器的本轮用量")
    };
    assert_eq!(stats.input_tokens, 1_500_000);
    assert_eq!(stats.tokens().reference_cost_usd, 2.05);
    turn_ends(&mut events, StopReason::EndTurn).await;
    session.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_plain_turn_streams_and_ends() {
    let (mut session, mut events) = start(SessionSpec::default()).await;
    assert!(
        matches!(next(&mut events).await, EngineEvent::EngineSessionId(id) if id.starts_with("fake-"))
    );

    prompt(&mut session, "你好").await;
    assert_eq!(said(&mut events).await, "fake-agent: 你好");
    turn_ends(&mut events, StopReason::EndTurn).await;

    // 同一个会话可以接着下一轮。
    prompt(&mut session, "再来").await;
    assert_eq!(said(&mut events).await, "fake-agent: 再来");
    turn_ends(&mut events, StopReason::EndTurn).await;

    session.shutdown().await.unwrap();
    assert!(matches!(
        next(&mut events).await,
        EngineEvent::Exited { code: Some(0) }
    ));
}

#[tokio::test]
async fn permission_requests_wait_for_the_decision() {
    let (mut session, mut events) = start(SessionSpec::default()).await;
    next(&mut events).await;

    prompt(&mut session, "/permission cargo test").await;
    let EngineEvent::Permission(request) = next(&mut events).await else {
        panic!("应当是权限请求")
    };
    assert_eq!(
        request.action,
        ToolAction::Execute {
            command: "cargo test".into()
        }
    );
    assert_eq!(request.tool_name, "shell");
    assert_eq!(request.input, json!({ "command": "cargo test" }));
    // 允许,并改了输入:agent 用修改后的输入执行。
    request
        .responder
        .send(PermissionDecision::Allow {
            updated_input: Some(json!({ "command": "cargo test -p config" })),
        })
        .unwrap();
    assert_eq!(said(&mut events).await, "已允许:cargo test -p config");
    turn_ends(&mut events, StopReason::EndTurn).await;

    prompt(&mut session, "/permission git push").await;
    let EngineEvent::Permission(request) = next(&mut events).await else {
        panic!("应当是权限请求")
    };
    request
        .responder
        .send(PermissionDecision::Deny {
            message: "不能推送".into(),
        })
        .unwrap();
    assert_eq!(said(&mut events).await, "被拒绝:不能推送");
    turn_ends(&mut events, StopReason::EndTurn).await;
}

#[tokio::test]
async fn banzi_tools_are_called_in_band() {
    let mut spec = SessionSpec::default();
    spec.banzi_tools.tools.push(ToolSpec {
        name: "report".into(),
        description: "上报".into(),
        input_schema: json!({ "type": "object" }),
    });
    let (mut session, mut events) = start(spec).await;
    next(&mut events).await;

    prompt(&mut session, "/tools").await;
    assert_eq!(said(&mut events).await, "工具:report");
    turn_ends(&mut events, StopReason::EndTurn).await;

    prompt(&mut session, r#"/tool report {"status":"done"}"#).await;
    let EngineEvent::ToolCall(call) = next(&mut events).await else {
        panic!("应当是工具调用")
    };
    assert_eq!(call.name, "report");
    assert_eq!(call.arguments, json!({ "status": "done" }));
    call.responder
        .send(ToolCallResult::ok(&json!({ "state": "done" })))
        .unwrap();
    assert_eq!(said(&mut events).await, r#"工具结果:{"state":"done"}"#);
    turn_ends(&mut events, StopReason::EndTurn).await;

    // 工具出错不是协议错误:原因交给 agent。
    prompt(&mut session, "/tool assign {}").await;
    let EngineEvent::ToolCall(call) = next(&mut events).await else {
        panic!("应当是工具调用")
    };
    call.responder
        .send(ToolCallResult::error("计划还没有批准"))
        .unwrap();
    assert_eq!(said(&mut events).await, "工具出错:计划还没有批准");
    turn_ends(&mut events, StopReason::EndTurn).await;

    // 工具表中途更新。
    session.set_tools(Vec::new()).await.unwrap();
    prompt(&mut session, "/tools").await;
    assert_eq!(said(&mut events).await, "工具:");
    turn_ends(&mut events, StopReason::EndTurn).await;
}

#[tokio::test]
async fn questions_are_answered() {
    let (mut session, mut events) = start(SessionSpec::default()).await;
    next(&mut events).await;
    prompt(&mut session, "/question 保留旧配置还是退出?").await;
    let EngineEvent::Question(question) = next(&mut events).await else {
        panic!("应当是提问")
    };
    assert_eq!(question.question, "保留旧配置还是退出?");
    question.responder.send("保留旧配置".into()).unwrap();
    assert_eq!(said(&mut events).await, "回答:保留旧配置");
    turn_ends(&mut events, StopReason::EndTurn).await;
}

#[tokio::test]
async fn model_mode_and_thinking_reach_the_agent() {
    let mut spec = SessionSpec {
        model: Some("large".into()),
        thinking: Some("high".into()),
        permission_mode: Some("default".into()),
        ..Default::default()
    };
    spec.options.insert("verbosity".into(), json!("low"));
    let (mut session, mut events) = start(spec).await;
    next(&mut events).await;
    assert_eq!(
        serde_json::to_value(session.initial_settings()).unwrap(),
        json!({"model": "large", "mode": "default", "thinking": "high"})
    );

    prompt(&mut session, "/config").await;
    let config: serde_json::Value = serde_json::from_str(&said(&mut events).await).unwrap();
    assert_eq!(
        config,
        json!({ "model": "large", "mode": "default", "thinking": "high", "options": { "verbosity": "low" } })
    );
    turn_ends(&mut events, StopReason::EndTurn).await;

    session.set_thinking("low").await.unwrap();
    let confirmed = session.set_model("small").await.unwrap();
    assert_eq!(confirmed.model.as_deref(), Some("small"));
    assert_eq!(confirmed.thinking.flatten().as_deref(), Some("low"));
    assert_eq!(
        session.permission_modes().unwrap(),
        ["default", "strict", "plan"]
    );
    session.set_mode("plan").await.unwrap();
    prompt(&mut session, "/config").await;
    let config: serde_json::Value = serde_json::from_str(&said(&mut events).await).unwrap();
    assert_eq!(config["thinking"], "low");
    assert_eq!(config["model"], "small");
    assert_eq!(config["mode"], "plan");
    turn_ends(&mut events, StopReason::EndTurn).await;
    let plain = session.set_model("fake-plain").await.unwrap();
    assert_eq!(plain.thinking, Some(None));
}

#[tokio::test]
async fn cancel_ends_the_turn_and_voids_pending_requests() {
    let (mut session, mut events) = start(SessionSpec::default()).await;
    next(&mut events).await;

    prompt(&mut session, "/slow").await;
    session.cancel().await.unwrap();
    turn_ends(&mut events, StopReason::Cancelled).await;

    // 权限请求还没回答就取消:这一轮同样以 cancelled 结束,会话还能继续用。
    prompt(&mut session, "/permission rm -rf target").await;
    let EngineEvent::Permission(_unanswered) = next(&mut events).await else {
        panic!("应当是权限请求")
    };
    session.cancel().await.unwrap();
    turn_ends(&mut events, StopReason::Cancelled).await;

    prompt(&mut session, "还在吗").await;
    assert_eq!(said(&mut events).await, "fake-agent: 还在吗");
    turn_ends(&mut events, StopReason::EndTurn).await;
}

#[tokio::test]
async fn a_failed_turn_keeps_the_session() {
    let (mut session, mut events) = start(SessionSpec::default()).await;
    next(&mut events).await;

    prompt(&mut session, "/fail 模型接口限流").await;
    assert!(matches!(
        next(&mut events).await,
        EngineEvent::TurnEnded { error: Some(message), .. } if message == "模型接口限流"
    ));

    prompt(&mut session, "继续").await;
    assert_eq!(said(&mut events).await, "fake-agent: 继续");
    turn_ends(&mut events, StopReason::EndTurn).await;
}

#[tokio::test]
async fn a_crash_is_reported_as_exit_not_as_turn_end() {
    let (mut session, mut events) = start(SessionSpec::default()).await;
    next(&mut events).await;
    prompt(&mut session, "/crash").await;
    assert!(matches!(
        next(&mut events).await,
        EngineEvent::Exited { code: Some(3) }
    ));
    // 进程没了之后的操作得到可读的错误,而不是挂住。
    let error = session.set_model("small").await.unwrap_err();
    assert!(error.to_string().contains("已经退出"), "{error}");
}

#[tokio::test]
async fn resume_reuses_the_agent_session_id() {
    let spec = SessionSpec {
        resume: Some(engine::Resume {
            engine_session_id: "7f3c".into(),
            fork: false,
        }),
        ..Default::default()
    };
    let (_session, mut events) = start(spec).await;
    assert!(matches!(next(&mut events).await, EngineEvent::EngineSessionId(id) if id == "7f3c"));
}

#[tokio::test]
async fn raw_lines_are_recorded_in_both_directions() {
    let (sender, mut events) = mpsc::unbounded_channel();
    let _session = adapter()
        .start(SessionSpec::default(), sender)
        .await
        .unwrap();
    let mut directions = Vec::new();
    while directions.len() < 4 {
        if let EngineEvent::Raw { dir, message } = events.recv().await.unwrap() {
            assert!(message.contains("jsonrpc"));
            directions.push(dir);
        }
    }
    use banzi::event::RawDir::{In, Out};
    // initialize 请求和应答、session/start 请求和应答。
    assert_eq!(directions, [Out, In, Out, In]);
}

#[tokio::test]
async fn adapter_check_reports_observed_capabilities_and_rejects_missing_trigger() {
    let scratch = tempfile::tempdir().unwrap();
    let binary = env!("CARGO_BIN_EXE_banzi");
    let output = tokio::process::Command::new(binary)
        .current_dir(scratch.path())
        .args([
            "adapter-check",
            "--permission-prompt",
            "/permission printf probe",
            "--tool-prompt",
            "/tool probe {}",
            "--question-prompt",
            "/question color",
            "--cancel-prompt",
            "/slow",
            "--",
            binary,
            "fake-agent",
        ])
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["checks"].as_array().unwrap().len(), 8);
    assert!(
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["status"] == "passed")
    );
    let output = tokio::process::Command::new(binary)
        .current_dir(scratch.path())
        .args([
            "adapter-check",
            "--permission-prompt",
            "ordinary text",
            "--",
            binary,
            "fake-agent",
        ])
        .output()
        .await
        .unwrap();
    assert!(!output.status.success());
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "permission_allow" && c["status"] == "failed")
    );
}

#[tokio::test]
async fn oversized_unterminated_output_kills_adapter_and_fails_pending_start() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("oversize.sh");
    std::fs::write(
        &script,
        format!(
            "printf '%s\\n' \"$$\" > worker.pid\nhead -c {} /dev/zero | tr '\\000' x\nsleep 30\n",
            banzi::wire::MAX_FRAME_BYTES + 1
        ),
    )
    .unwrap();
    let config: EngineConfig = toml::from_str(&format!(
        "adapter='external'\ncommand='sh'\nargs=[{script:?}]\n"
    ))
    .unwrap();
    let adapter = engine::build_adapter(&config);
    let (sender, _events) = mpsc::unbounded_channel();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        adapter.start(
            SessionSpec {
                cwd: dir.path().into(),
                home: dir.path().join("home"),
                ..Default::default()
            },
            sender,
        ),
    )
    .await
    .expect("无换行的超大输出不能让握手一直等待");
    assert!(result.is_err());
    let pid: i32 = std::fs::read_to_string(dir.path().join("worker.pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while unsafe { libc::kill(pid, 0) } == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("协议超限后适配器仍存活");
}

#[tokio::test]
async fn bundled_pi_stops_with_daemon_while_waiting_for_install_lock() {
    use std::{fs, process::Stdio};
    use tokio::io::{AsyncBufReadExt, BufReader};

    for signal in [libc::SIGTERM, libc::SIGINT] {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("cfg");
        let data = dir.path().join("data");
        let cache = data.join("runtime/pi");
        let socket = dir.path().join("s");
        fs::create_dir_all(cfg.join("teams")).unwrap();
        fs::create_dir_all(cache.join(".installing")).unwrap();
        fs::write(cache.join(".installing/owner"), b"other").unwrap();
        fs::write(
            cfg.join("config.toml"),
            format!(
                r#"[gateway]
listen = "127.0.0.1:0"
socket = {socket:?}
[engines.pi]
adapter = "pi"
version = "0.76.0"
"#
            ),
        )
        .unwrap();
        let lock = fs::File::create(cache.join("install.lock")).unwrap();
        lock.lock().unwrap();
        let mut daemon = tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"))
            .arg("--config-dir")
            .arg(cfg)
            .arg("--data-dir")
            .arg(data)
            .arg("serve")
            .env("BANZI_LOG", "info")
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = daemon.id().unwrap() as i32;
        let mut log = BufReader::new(daemon.stderr.take().unwrap()).lines();
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(line) = log.next_line().await.unwrap() {
                if line.contains("正在等待其他进程完成内置 Pi 安装") {
                    return;
                }
            }
            panic!("安装进程未报告等锁状态");
        })
        .await
        .expect("应在安装结束前收到等锁日志");
        assert!(!socket.exists());
        // 只通知 daemon。独立进程组内的安装者应随自检取消退出。
        assert_eq!(unsafe { libc::kill(pid, signal) }, 0);
        tokio::time::timeout(Duration::from_secs(5), async {
            assert!(daemon.wait().await.unwrap().success());
            while unsafe { libc::kill(-pid, 0) } == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("中止 daemon 后仍有安装进程");
        assert_eq!(fs::read(cache.join(".installing/owner")).unwrap(), b"other");
        assert!(!socket.exists());
    }
}

#[tokio::test]
async fn bundled_pi_rejects_incomplete_published_cache() {
    let data = tempfile::tempdir().unwrap();
    let root = data
        .path()
        .join("runtime/pi")
        .join(include_str!(concat!(env!("OUT_DIR"), "/pi.sha256")));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("keep"), b"original").unwrap();
    for args in [&["pi", "--prepare"][..], &["pi"][..]] {
        let output = tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"))
                .arg("--data-dir")
                .arg(data.path())
                .args(args)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        let message = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            message.contains("bin/node")
                && message.contains("移走")
                && message.contains(&*root.to_string_lossy()),
            "{message}"
        );
        assert_eq!(std::fs::read(root.join("keep")).unwrap(), b"original");
    }
}

#[tokio::test]
async fn bundled_pi_processes_share_a_cold_cache_without_node_on_path() {
    use std::{path::Path, process::Stdio};
    use tokio::io::AsyncWriteExt;

    async fn initialize(data: &Path, no_permissions: bool) {
        let mut cmd = tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"));
        cmd.current_dir(data)
            .arg("--data-dir")
            .arg(data)
            .arg("pi")
            .env("PATH", data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if no_permissions {
            cmd.arg("--no-permissions");
        }
        let mut child = cmd.spawn().unwrap();
        let frame = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocol_version":engine::ADAPTER_PROTOCOL_VERSION
        }});
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
        let output = tokio::time::timeout(Duration::from_secs(120), child.wait_with_output())
            .await
            .expect("内置 Pi 安装或握手超时")
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let reply: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["result"]["agent"]["name"], "banzi-pi");
        assert_eq!(
            reply["result"]["capabilities"]["permission_requests"],
            !no_permissions
        );
    }

    let data = tempfile::tempdir().unwrap();
    let cache = data.path().join("runtime/pi");
    let partial = cache.join(".installing");
    let previous = cache.join("0".repeat(64));
    std::fs::create_dir_all(&previous).unwrap();
    std::fs::write(previous.join("previous"), b"old runtime").unwrap();
    let mut installer = tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"));
    let mut installer = installer
        .arg("--data-dir")
        .arg(data.path())
        .args(["pi", "--prepare"])
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), async {
        while !partial.is_dir() {
            assert!(installer.try_wait().unwrap().is_none());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("内置 Pi 安装进程没有建立临时目录");
    installer.kill().await.unwrap();
    assert!(partial.is_dir());
    std::fs::write(partial.join("interrupted"), b"incomplete").unwrap();
    tokio::join!(
        initialize(data.path(), false),
        initialize(data.path(), true)
    );
    let installed: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir() && path != &previous)
        .collect();
    assert_eq!(installed.len(), 1);
    assert!(installed[0].join("bin/node").is_file());
    assert!(!installed[0].join("interrupted").exists());
    assert!(installed[0].join("LICENSE-node").is_file());
    assert!(installed[0].join("tools/rg").is_file());
    assert!(installed[0].join("tools/fd").is_file());
    assert_eq!(
        std::fs::read(previous.join("previous")).unwrap(),
        b"old runtime"
    );

    // 同摘要复用缓存，即使另一个版本正在持锁安装也能完成握手。
    let lock = std::fs::File::options()
        .write(true)
        .open(cache.join("install.lock"))
        .unwrap();
    lock.lock().unwrap();
    tokio::time::timeout(Duration::from_secs(30), initialize(data.path(), false))
        .await
        .expect("复用 Pi 运行包时握手超时");
}

#[tokio::test]
async fn lists_models_via_adapter_protocol() {
    let models = adapter()
        .list_models(&engine::ModelQuery::default())
        .await
        .unwrap();
    assert_eq!(
        json!(models),
        json!([
            {"id":"fake-small","label":"Fake Small","thinking_levels":["low","medium"]},
            {"id":"fake-large","label":"Fake Large","thinking_levels":["low","medium","high"]},
            {"id":"fake-plain","thinking_levels":[]},
            {"id":"fake-unknown"}
        ])
    );
}

#[tokio::test]
async fn role_env_is_delivered_to_the_process_and_omitted_from_protocol_frames() {
    use banzi::{host::instance_context, ids::InstanceId, paths::Dirs};
    let tmp = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: tmp.path().join("config"),
        data: tmp.path().join("data"),
    };
    let cwd = tmp.path().to_path_buf();
    let log = cwd.join("fixture.jsonl");
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake/roles.py");
    let config: EngineConfig = serde_json::from_value(
        json!({"adapter":"external","command":"python3","args":[script,log,"in_band","off"]}),
    )
    .unwrap();
    let adapter = engine::build_adapter(&config);
    for id in ["s_1", "s_2"] {
        let instance = InstanceId {
            member: "dev".into(),
            index: 1,
        };
        let ctx = instance_context(&dirs, &"demo".into(), None, &instance, &id.into(), &cwd);
        let env = ctx
            .env(
                &std::collections::BTreeMap::from([(
                    "FIXTURE_ROLE".into(),
                    "{ctx.team}/{ctx.member}/{ctx.session_id}".into(),
                )]),
                None,
                &json!({}),
            )
            .unwrap();
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut session = adapter
            .start(
                SessionSpec {
                    cwd: cwd.clone(),
                    env,
                    ..Default::default()
                },
                tx,
            )
            .await
            .unwrap();
        session.shutdown().await.unwrap();
    }
    let input = std::fs::read_to_string(&log).unwrap();
    let starts = input
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|entry| entry["method"] == "session/start")
        .collect::<Vec<_>>();
    assert_eq!(starts.len(), 2);
    for (entry, id) in starts.iter().zip(["s_1", "s_2"]) {
        assert_eq!(entry["role"], format!("demo/dev/{id}"));
        assert_eq!(entry["env_sent_in_request"], false);
        assert_eq!(entry["home_matches"], true);
        assert_eq!(entry["project_tools_in_path"], false);
    }
}
