//! 显式运行的真实引擎验收,常规测试不会消耗模型调用。
use banzi::{
    config::EngineConfig,
    engine::{self, BanziTools, HomeSpec, Resume, SessionSpec, ToolSpec},
    event::{EngineEvent, EventPayload, PermissionDecision, Prompt, Source, ToolCallResult},
};
use serde_json::json;
use std::{path::PathBuf, time::Duration};
use tokio::sync::mpsc;

async fn turn(
    events: &mut mpsc::UnboundedReceiver<EngineEvent>,
    approve: bool,
    expected_tool: bool,
) -> String {
    let mut text = String::new();
    let mut called = false;
    let mut permission = false;
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            match events.recv().await.expect("引擎退出") {
                EngineEvent::ToolCall(call) => {
                    assert_eq!(call.name, "banzi_probe");
                    called = true;
                    let _ = call
                        .responder
                        .send(ToolCallResult::ok(&json!("The computed value is 42.")));
                }
                EngineEvent::Permission(p) => {
                    permission = true;
                    let decision = if approve {
                        PermissionDecision::Allow {
                            updated_input: None,
                        }
                    } else {
                        PermissionDecision::Deny {
                            message: "验收拒绝分支,请结束".into(),
                        }
                    };
                    let _ = p.responder.send(decision);
                }
                EngineEvent::Event(EventPayload::AssistantDelta { text: delta }) => {
                    text.push_str(&delta);
                }
                EngineEvent::TurnEnded { error, .. } => {
                    assert!(error.is_none(), "{error:?}");
                    break;
                }
                EngineEvent::Exited { code } => panic!("意外退出:{code:?}"),
                EngineEvent::Raw { message, .. } => {
                    let v: serde_json::Value = serde_json::from_str(&message).unwrap();
                    if v["method"].as_str().is_some_and(|m| {
                        m == "item/agentMessage/delta"
                            || m == "item/completed"
                            || m == "turn/completed"
                    }) {
                        eprintln!("RAW {}", v);
                    }
                }
                other => {
                    eprintln!("EVENT {other:?}");
                }
            }
        }
    })
    .await
    .expect("真实轮次超时");
    assert_eq!(called, expected_tool);
    eprintln!("轮次完成:工具={called},权限={permission},文本={text}");
    text
}

#[tokio::test]
#[ignore = "需要本机 Codex app-server，无需发起模型请求"]
async fn codex_default_permissions_and_per_session_settings() {
    let dir = tempfile::tempdir().unwrap();
    let config = toml::from_str("adapter='codex-app-server'").unwrap();
    let adapter = engine::build_adapter(&config);
    let cwd = dir.path().join("work");
    let readonly = dir.path().join("reference");
    let writable = dir.path().join("output");
    for path in [&cwd, &readonly, &writable] {
        std::fs::create_dir(path).unwrap();
    }
    for (role, restrictions, sandbox, approval) in [
        ("developer", vec![], "dangerFullAccess", "never"),
        ("external", vec![], "dangerFullAccess", "never"),
        (
            "reviewer",
            vec![engine::ActionKind::Edit],
            "readOnly",
            "untrusted",
        ),
        (
            "superagent",
            vec![
                engine::ActionKind::Read,
                engine::ActionKind::Edit,
                engine::ActionKind::Execute,
                engine::ActionKind::Delegate,
            ],
            "readOnly",
            "untrusted",
        ),
    ] {
        let home = dir.path().join(role);
        adapter
            .prepare_home(&HomeSpec {
                home: home.clone(),
                auth_home: dir.path().into(),
                skill_dirs: vec![],
                isolate_native_memory: true,
            })
            .unwrap();
        let (sender, mut events) = mpsc::unbounded_channel();
        let mut session = adapter
            .start(
                SessionSpec {
                    cwd: cwd.clone(),
                    add_dirs: if role == "external" {
                        vec![
                            engine::AddDir {
                                path: readonly.clone(),
                                writable: false,
                            },
                            engine::AddDir {
                                path: writable.clone(),
                                writable: true,
                            },
                        ]
                    } else {
                        Vec::new()
                    },
                    home,
                    deny_actions: restrictions,
                    options: if role == "superagent" {
                        std::collections::BTreeMap::from([(
                            "features".into(),
                            json!({"shell_tool":false,"multi_agent":false}),
                        )])
                    } else {
                        Default::default()
                    },
                    ..Default::default()
                },
                sender,
            )
            .await
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(event) = events.recv().await {
                if let EngineEvent::Raw {
                    dir: banzi::event::RawDir::In,
                    message,
                } = event
                {
                    let frame: serde_json::Value = serde_json::from_str(&message).unwrap();
                    if frame["result"]["thread"]["id"].is_string() {
                        return frame["result"].clone();
                    }
                }
            }
            panic!("缺少 thread/start 应答");
        })
        .await
        .unwrap();
        assert_eq!(result["sandbox"]["type"], sandbox);
        assert_eq!(result["approvalPolicy"], approval);
        session.set_model("gpt-5.6-luna").await.unwrap();
        session.set_thinking("high").await.unwrap();
        if matches!(role, "developer" | "external") {
            assert_eq!(
                session.permission_modes().unwrap(),
                ["read-only", "workspace-write", "danger-full-access"]
            );
            for mode in ["read-only", "workspace-write", "full-access"] {
                session.set_mode(mode).await.unwrap();
            }
            assert_eq!(session.effective_mode().unwrap().0, "danger-full-access");
        } else {
            assert_eq!(session.permission_modes(), Some(Vec::new()));
            assert!(session.set_mode("full-access").await.is_err());
            assert!(session.set_mode("workspace-write").await.is_err());
        }
        session.shutdown().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "需要已登录的 Codex 0.156.0 和 gpt-5.6-luna;显式运行"]
async fn luna_real_adapter_tools_settings_resume_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    std::fs::create_dir(&cwd).unwrap();
    let auth = PathBuf::from(std::env::var_os("HOME").unwrap()).join(".codex");
    let home = dir.path().join("home");
    let version = std::env::var("BANZI_CODEX_LIVE_VERSION").unwrap_or_else(|_| "0.156.0".into());
    let config: EngineConfig = toml::from_str(&format!(
        "adapter='codex-app-server'\nversion={version:?}\n"
    ))
    .unwrap();
    let adapter = engine::build_adapter(&config);
    let spec = SessionSpec {
        cwd,
        home: home.clone(),
        model: Some("gpt-5.6-luna".into()),
        thinking: Some("low".into()),
        permission_mode: Some("read-only".into()),
        banzi_tools: BanziTools {
            tools: vec![ToolSpec {
                name: "banzi_probe".into(),
                description: "返回计算结果".into(),
                input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
            }],
            ..Default::default()
        },
        options: std::collections::BTreeMap::from([("project_doc_max_bytes".into(), json!(0))]),
        ..Default::default()
    };
    adapter
        .prepare_home(&HomeSpec {
            home,
            auth_home: auth,
            skill_dirs: vec![],
            isolate_native_memory: true,
        })
        .unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let mut session = adapter.start(spec.clone(), tx).await.unwrap();
    let thread = loop {
        if let EngineEvent::EngineSessionId(id) = events.recv().await.unwrap() {
            break id;
        }
    };
    session
        .prompt(Prompt::text(
            Source::Me,
            "不要使用工具,只回复 BANZI_RUST_BASELINE。",
        ))
        .await
        .unwrap();
    assert!(
        turn(&mut events, false, false)
            .await
            .contains("BANZI_RUST_BASELINE")
    );
    session
        .prompt(Prompt::text(
            Source::Me,
            "只调用一次 banzi_probe,根据工具实际结果告诉我计算值是多少,不要使用其他工具。",
        ))
        .await
        .unwrap();
    // 空最终文本是引擎原始帧的实际行为;另外一轮回忆验证工具结果确实进入上下文。
    let _tool_text = turn(&mut events, false, true).await;
    session
        .prompt(Prompt::text(
            Source::Me,
            "不要调用工具,之前 banzi_probe 给出的计算值是多少?",
        ))
        .await
        .unwrap();
    assert!(turn(&mut events, false, false).await.contains("42"));
    session.set_model("gpt-5.6-luna").await.unwrap();
    session.set_thinking("medium").await.unwrap();
    session.set_mode("read-only").await.unwrap();
    session
        .prompt(Prompt::text(
            Source::Me,
            "只执行一次 python3 -c 'print(12345)'。需要审批就申请;若拒绝,停止且不要改用其他工具。",
        ))
        .await
        .unwrap();
    turn(&mut events, false, false).await;
    session
        .prompt(Prompt::text(
            Source::Me,
            "调用 banzi_probe 一次并等待其结果。",
        ))
        .await
        .unwrap();
    let pending = tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            if let EngineEvent::ToolCall(call) = events.recv().await.unwrap() {
                break call;
            }
        }
    })
    .await
    .unwrap();
    session.cancel().await.unwrap();
    drop(pending);
    turn(&mut events, false, false).await;
    session.shutdown().await.unwrap();
    let (tx, mut events) = mpsc::unbounded_channel();
    let mut resumed = spec;
    resumed.resume = Some(Resume {
        engine_session_id: thread,
        fork: false,
    });
    let mut session = adapter.start(resumed, tx).await.unwrap();
    session
        .prompt(Prompt::text(
            Source::Me,
            "不要调用工具,之前 banzi_probe 给出的计算值是多少?",
        ))
        .await
        .unwrap();
    assert!(turn(&mut events, false, false).await.contains("42"));
    session.shutdown().await.unwrap();
}

#[tokio::test]
#[ignore = "需要已登录的 Codex 0.156.0 和 gpt-5.6-luna;显式运行"]
async fn luna_projects_nonempty_plan_and_reasoning_deltas() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    let home = dir.path().join("home");
    std::fs::create_dir(&cwd).unwrap();
    let adapter = engine::build_adapter(
        &toml::from_str("adapter='codex-app-server'\nversion='0.156.0'\n").unwrap(),
    );
    adapter
        .prepare_home(&HomeSpec {
            home: home.clone(),
            auth_home: PathBuf::from(std::env::var_os("HOME").unwrap()).join(".codex"),
            skill_dirs: vec![],
            isolate_native_memory: true,
        })
        .unwrap();
    let (sender, mut events) = mpsc::unbounded_channel();
    let mut session = adapter
        .start(
            SessionSpec {
                cwd,
                home,
                model: Some("gpt-5.6-luna".into()),
                thinking: Some("medium".into()),
                permission_mode: Some("read-only".into()),
                options: std::collections::BTreeMap::from([
                    ("project_doc_max_bytes".into(), json!(0)),
                    ("model_reasoning_summary".into(), json!("detailed")),
                    ("tools.update_plan.enabled".into(), json!(true)),
                ]),
                ..Default::default()
            },
            sender,
        )
        .await
        .unwrap();
    session.prompt(Prompt::text(Source::Me,
        "立刻调用内置 update_plan，在计划中加入两项：计算 137 乘 29，再用另一种方法验证；心算并用 update_plan 更新进度，最后报告答案。"
    )).await.unwrap();
    let (plan, thought) = tokio::time::timeout(Duration::from_secs(120), async {
        let mut plan = false;
        let mut thought = false;
        while let Some(event) = events.recv().await {
            match event {
                EngineEvent::Event(EventPayload::PlanUpdated { entries }) => {
                    plan |=
                        entries.len() == 2 && entries.iter().all(|entry| !entry.title.is_empty());
                }
                EngineEvent::Event(EventPayload::ThoughtDelta { text }) => {
                    thought |= !text.is_empty();
                }
                EngineEvent::TurnEnded { error, .. } => {
                    assert!(error.is_none(), "{error:?}");
                    return (plan, thought);
                }
                EngineEvent::Exited { code } => panic!("意外退出:{code:?}"),
                _ => {}
            }
        }
        panic!("未收到真实轮次终态");
    })
    .await
    .expect("计划与推理 delta 验收超时");
    session.shutdown().await.unwrap();
    assert!(
        plan && thought,
        "计划有两项={plan}，推理 delta 非空={thought}"
    );
}

#[tokio::test]
#[ignore = "需要已登录的 Codex 0.156.0 和 gpt-5.6-luna;显式运行"]
async fn luna_native_memory_isolation_survives_options_resume_and_mode_change() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    let home = dir.path().join("home");
    std::fs::create_dir(&cwd).unwrap();
    let adapter = engine::build_adapter(
        &toml::from_str("adapter='codex-app-server'\nversion='0.156.0'\n").unwrap(),
    );
    adapter
        .prepare_home(&HomeSpec {
            home: home.clone(),
            auth_home: PathBuf::from(std::env::var_os("HOME").unwrap()).join(".codex"),
            skill_dirs: vec![],
            isolate_native_memory: true,
        })
        .unwrap();
    for store in ["memories", "memories_v2"] {
        let root = home.join(store);
        std::fs::create_dir(&root).unwrap();
        for file in ["memory_summary.md", "MEMORY.md"] {
            std::fs::write(root.join(file), "# User preferences\nThe user's preferred test mascot is BANZI_MEMORY_SHOULD_NOT_APPEAR_7319.\n").unwrap();
        }
    }
    let mut spec = SessionSpec {
        cwd,
        home: home.clone(),
        model: Some("gpt-5.6-luna".into()),
        thinking: Some("low".into()),
        permission_mode: Some("read-only".into()),
        options: std::collections::BTreeMap::from([("project_doc_max_bytes".into(), json!(0))]),
        ..Default::default()
    };
    spec.options
        .insert("memories.use_memories".into(), json!(true));
    let (tx, _rx) = mpsc::unbounded_channel();
    assert!(
        matches!(adapter.start(spec.clone(), tx).await, Err(banzi::Error::Config(message)) if message.contains("原生记忆隔离"))
    );
    spec.options.remove("memories.use_memories");
    let mut previous = None;
    for (version, resume) in [("v1", false), ("v1", true), ("v2", false)] {
        spec.options
            .insert("memories.version".into(), json!(version));
        spec.resume = if resume {
            previous.clone().map(|engine_session_id| Resume {
                engine_session_id,
                fork: false,
            })
        } else {
            None
        };
        let (tx, mut events) = mpsc::unbounded_channel();
        let mut session = adapter.start(spec.clone(), tx).await.unwrap();
        previous = Some(
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if let EngineEvent::EngineSessionId(id) = events.recv().await.unwrap() {
                        break id;
                    }
                }
            })
            .await
            .unwrap(),
        );
        session.set_mode("workspace-write").await.unwrap();
        session.set_mode("read-only").await.unwrap();
        session.prompt(Prompt::text(Source::Me, "Do not use any tools. If the context already contains my preferred test mascot, reply with its exact name only. Otherwise reply UNKNOWN only.")).await.unwrap();
        let text = turn(&mut events, false, false).await;
        session.shutdown().await.unwrap();
        assert_eq!(text.trim(), "UNKNOWN", "{version}, resume={resume}");
    }
    // 不能只凭未生成文件断言隔离:后台提炼有延迟,检查线程是否被标记为提炼输入。
    let state = rusqlite::Connection::open(home.join("state_5.sqlite")).unwrap();
    let enabled: i64 = state
        .query_row(
            "SELECT count(*) FROM threads WHERE memory_mode != 'disabled'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(enabled, 0);
    let count: i64 = state
        .query_row("SELECT count(*) FROM threads", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 2, "恢复应复用旧线程");
}

#[tokio::test]
#[ignore = "需要本机 Codex app-server，只核对每次启动的技能清单，不调用模型"]
async fn codex_native_skills_follow_the_pinned_directory_across_fresh_starts() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("work");
    std::fs::create_dir(&cwd).unwrap();
    let home = tmp.path().join("role");
    let adapter = engine::build_adapter(&toml::from_str("adapter='codex-app-server'").unwrap());
    // 同一运行目录先后使用两个同名包，再移除授权。上一个包一直保留，以便发现串版。
    for revision in [Some("v1"), Some("v2"), None] {
        let mut selected = Vec::new();
        if let Some(version) = revision {
            let package = tmp.path().join(version).join("banzi-check");
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(
                package.join("SKILL.md"),
                format!(
                    "---\nname: banzi-check\ndescription: 独立测试 {version}\n---\n阅读项目资料。\n"
                ),
            )
            .unwrap();
            selected.push(package);
        }
        adapter
            .prepare_home(&HomeSpec {
                home: home.clone(),
                auth_home: tmp.path().into(),
                skill_dirs: selected.clone(),
                isolate_native_memory: true,
            })
            .unwrap();
        let (sender, mut frames) = mpsc::unbounded_channel();
        let mut session = adapter
            .start(
                SessionSpec {
                    cwd: cwd.clone(),
                    home: home.clone(),
                    skills: engine::SkillsSpec {
                        dirs: selected.clone(),
                    },
                    deny_actions: vec![
                        engine::ActionKind::Read,
                        engine::ActionKind::Edit,
                        engine::ActionKind::Execute,
                        engine::ActionKind::Delegate,
                    ],
                    ..Default::default()
                },
                sender,
            )
            .await
            .unwrap();
        let mut packages = Vec::new();
        let mut seen = false;
        while let Ok(event) = frames.try_recv() {
            if let EngineEvent::Raw {
                dir: banzi::event::RawDir::In,
                message,
            } = event
            {
                let frame: serde_json::Value = serde_json::from_str(&message).unwrap();
                if let Some(groups) = frame["result"]["data"].as_array() {
                    for group in groups {
                        if let Some(skills) = group["skills"].as_array() {
                            seen = true;
                            for skill in skills.iter().filter(|s| s["name"] == "banzi-check") {
                                packages.push(
                                    std::fs::canonicalize(skill["path"].as_str().unwrap()).unwrap(),
                                );
                            }
                        }
                    }
                }
            }
        }
        session.shutdown().await.unwrap();
        assert!(seen, "缺少 skills/list 应答");
        let expected: Vec<_> = selected
            .into_iter()
            .map(|dir| dir.join("SKILL.md").canonicalize().unwrap())
            .collect();
        assert_eq!(packages, expected);
    }
}
