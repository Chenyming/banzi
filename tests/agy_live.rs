//! agy-headless 适配器集成测试与真实引擎 live 冒烟(默认 #[ignore])。

use banzi::config::{AdapterKind, EngineConfig};
use banzi::engine::{HomeSpec, SessionSpec, ToolDelivery, build_adapter};
use banzi::event::{EngineEvent, Prompt, Source};
use serde_json::json;
use tokio::sync::mpsc;

#[tokio::test]
async fn agy_adapter_capabilities_and_home_preparation() {
    let adapter = build_adapter(&EngineConfig {
        adapter: AdapterKind::AgyHeadless,
        command: Some("agy".into()),
        args: vec![],
        version: Some("1.5.x".into()),
        script: None,
    });
    assert_eq!(adapter.kind(), AdapterKind::AgyHeadless);
    let caps = adapter.capabilities().await.unwrap();
    assert!(!caps.permission_requests);
    assert!(!caps.questions);
    assert!(!caps.cancel);
    assert!(!caps.set_model);
    assert!(!caps.set_mode);
    assert!(!caps.set_thinking);
    assert!(caps.resume);
    assert!(!caps.fork);
    assert!(caps.external_mcp);
    assert!(caps.native_skills);
    assert_eq!(caps.banzi_tools, ToolDelivery::Relay);
    assert!(!caps.live_tool_update);
    assert!(!caps.reports_cost);

    let tmp = tempfile::tempdir().unwrap();
    let skill_src = tmp.path().join("my-skill");
    std::fs::create_dir_all(&skill_src).unwrap();
    std::fs::write(skill_src.join("SKILL.md"), "---\nname: my-skill\n---\n").unwrap();

    let home = tmp.path().join("member-home");
    adapter
        .prepare_home(&HomeSpec {
            home: home.clone(),
            auth_home: std::path::PathBuf::new(),
            isolate_native_memory: true,
            skill_dirs: vec![skill_src],
        })
        .unwrap();
    assert!(
        home.join("runtime")
            .join(".agents")
            .join("skills")
            .join("my-skill")
            .exists()
    );
}

/// 真实 agy 进程冒烟测试;需要本机已安装 agy 且已配置认证(例如 GEMINI_API_KEY)。
#[tokio::test]
#[ignore]
async fn agy_live_single_turn_smoke() {
    let command = std::env::var("BANZI_AGY_BIN").unwrap_or_else(|_| "agy".into());
    let model = std::env::var("BANZI_AGY_MODEL").unwrap_or_else(|_| "gemini-3.6-flash-low".into());
    let adapter = build_adapter(&EngineConfig {
        adapter: AdapterKind::AgyHeadless,
        command: Some(command),
        args: vec![],
        version: Some("1.5.x".into()),
        script: None,
    });
    let health = adapter.self_check().await;
    assert!(health.ok, "agy self_check 失败: {:?}", health.problems);

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let ws = tmp.path().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    adapter
        .prepare_home(&HomeSpec {
            home: home.clone(),
            auth_home: std::path::PathBuf::new(),
            isolate_native_memory: true,
            skill_dirs: vec![],
        })
        .unwrap();

    let mut spec = SessionSpec {
        cwd: ws,
        home,
        model: Some(model),
        ..Default::default()
    };
    if std::env::var("GEMINI_API_KEY").is_ok() {
        spec.options
            .insert("modelProvider".into(), json!("gemini"));
    }

    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut session = adapter.start(spec, tx).await.unwrap();
    session
        .prompt(Prompt::text(
            Source::Me,
            "Do not call any tools. Reply with exactly: OK",
        ))
        .await
        .unwrap();

    let mut saw_session_id = false;
    let mut saw_end = false;
    while let Some(ev) = rx.recv().await {
        match ev {
            EngineEvent::EngineSessionId(id) => {
                assert!(!id.is_empty());
                saw_session_id = true;
            }
            EngineEvent::TurnEnded { .. } => {
                saw_end = true;
                break;
            }
            _ => {}
        }
    }
    session.shutdown().await.unwrap();
    assert!(saw_session_id);
    assert!(saw_end);
}
