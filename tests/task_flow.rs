//! 真实接线的任务/分派/工作区闭环,模型由 fake 脚本代替。
use banzi::{
    api::dispatch::Services,
    config::{Config, watch::ConfigHandle},
    ids::*,
    orchestrator::{assignment::*, ops::*, task::*},
    paths::Dirs,
    router::attention::{Answer, AttentionKind},
    store::Store,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
struct Harness {
    _dir: tempfile::TempDir,
    s: Arc<Services>,
    repo: std::path::PathBuf,
}
fn me() -> Caller {
    Caller::Me {
        device: "test".into(),
    }
}
async fn setup(turns: Value, mode: &str) -> Harness {
    let dir = tempfile::tempdir().unwrap();
    setup_in(turns, mode, dir).await
}
async fn setup_in(turns: Value, mode: &str, dir: tempfile::TempDir) -> Harness {
    setup_in_with_hook(turns, mode, dir, None).await
}
async fn setup_in_with_hook(
    turns: Value,
    mode: &str,
    dir: tempfile::TempDir,
    hook: Option<&str>,
) -> Harness {
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "test@example.invalid"],
        vec!["config", "user.name", "测试"],
    ] {
        banzi::workspace::git::run_ok(&repo, &args).await.unwrap();
    }
    std::fs::write(repo.join("initial.txt"), "初始\n").unwrap();
    banzi::workspace::git::run_ok(&repo, &["add", "."])
        .await
        .unwrap();
    banzi::workspace::git::run_ok(&repo, &["commit", "-m", "初始"])
        .await
        .unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    std::fs::create_dir_all(dirs.teams_config_dir()).unwrap();
    std::fs::write(dirs.global_config(),"[engines.fake]\nadapter='fake'\nscript='scenario.json'\n[agents.dev]\nengine='fake'\ndescription='测试'\n[superagent]\nagent='dev'\n").unwrap();
    std::fs::write(
        dirs.config.join("scenario.json"),
        json!({"version":2,"turns":turns}).to_string(),
    )
    .unwrap();
    std::fs::write(dirs.teams_config_dir().join("demo.toml"),format!("name='demo'\n[repo]\nurl={0:?}\n[roots.src]\npath={0:?}\nmax_access='write'\n[superagent]\nmax_workers=1\n[[members]]\nid='dev'\nagent='dev'\nworkdir='src'\nmode='{mode}'\n",repo)).unwrap();
    if mode != "read" {
        let path = dirs.teams_config_dir().join("demo.toml");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text = text.replace(
            "max_access='write'",
            "max_access='write'\ndirect_write='exclusive'",
        );
        text = text.replace(
            "agent='dev'\nworkdir",
            "agent='dev'\ntools=['print','slow']\nworkdir",
        );
        text.push_str(r#"
[roots.src.commands]
print = "printf '%s\n'"
slow = "sleep 30"
[[tools]]
name = "print"
description = "输出参数"
command = "print"
args_template = "{value}"
input_schema = { type = "object", required = ["value"], properties = { value = { type = "string" } }, additionalProperties = false }
[[tools]]
name = "slow"
description = "等待"
command = "slow"
"#);
        if mode == "worktree" {
            text = text
                .replace("workdir='src'\n", "")
                .replace("[roots.src.commands]", "[repo.commands]");
        }
        std::fs::write(path, text).unwrap();
    }
    if let Some(command) = hook {
        let path = dirs.teams_config_dir().join("demo.toml");
        let text = std::fs::read_to_string(&path).unwrap().replace(
            "[roots.src]",
            &format!("setup_hook = {}\n[roots.src]", json!(command)),
        );
        std::fs::write(path, text).unwrap();
    }
    let config = Config::load_with(&dirs, false, banzi::workspace::managed::prepare).unwrap();
    config.team(&"demo".into()).unwrap();
    let repo = if mode == "worktree" {
        dirs.team_repo(&"demo".into())
    } else {
        repo
    };
    let store = Store::open(&dirs.sqlite()).unwrap();
    let s = banzi::daemon::build(dirs.clone(), ConfigHandle::fixed(dirs, config), store);
    Harness { _dir: dir, s, repo }
}
async fn create(h: &Harness, driver: Driver) -> TaskId {
    h.s.orchestrator
        .create_task(
            me(),
            serde_json::from_value(json!({"team":"demo","prompt":"开发测试","driver":driver}))
                .unwrap(),
        )
        .await
        .unwrap()
        .id
}
fn assign(task: &TaskId) -> AssignParams {
    serde_json::from_value(json!({"task":task,"member":"dev","brief":"完成工作"})).unwrap()
}
async fn tree(h: &Harness, task: &TaskId) -> TaskTree {
    h.s.orchestrator
        .status(me(), TaskRef { task: task.clone() })
        .await
        .unwrap()
}
async fn wait(h: &Harness, task: &TaskId, p: impl Fn(&TaskTree) -> bool) {
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if p(&tree(h, task).await) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    if result.is_err() {
        let t = tree(h, task).await;
        panic!(
            "任务状态超时：hold={:?} 编辑={:?} 分派={:?}",
            t.board.hold,
            t.board.edit_blocked,
            t.assignments
                .iter()
                .map(|a| (&a.id, a.state, &a.wait_reason, &a.session))
                .collect::<Vec<_>>()
        );
    }
}
#[tokio::test]
async fn member_report_ends_assignment_not_task_and_events_are_atomic() {
    let h=setup(json!([{"steps":[{"type":"tool","name":"report_task","arguments":{"status":"done","summary":"完成","result":{"answer":42}}}]}]),"read").await;
    let task = create(&h, Driver::Me).await;
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Done
    })
    .await;
    let t = tree(&h, &task).await;
    assert_eq!(t.task.state, TaskState::Running);
    assert_eq!(
        t.assignments[0].report.as_ref().unwrap().result["answer"],
        42
    );
    let n: i64 =
        h.s.store
            .conn()
            .query_row(
                "SELECT count(*) FROM events WHERE kind='assignment_reported' AND assignment_id=?",
                [banzi::store::seq_of(a.assignment.as_str())],
                |r| r.get(0),
            )
            .unwrap();
    assert_eq!(n, 1);
    let finished =
        h.s.orchestrator
            .finish(
                me(),
                FinishParams {
                    task: Some(task.clone()),
                    summary: "验收完成".into(),
                },
            )
            .await
            .unwrap();
    assert_eq!(finished.state, TaskState::Done);
    assert!(h.s.orchestrator.assign(me(), assign(&task)).await.is_err());
}
#[tokio::test]
async fn automatic_task_can_assign_without_waiting_for_a_plan() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "read").await;
    let task = create(&h, Driver::Superagent).await;
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Running);
    assert_eq!(h.s.orchestrator.assign(me(), assign(&task)).await.unwrap().state, AssignmentState::Running);
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}
#[tokio::test]
async fn worktree_commit_diff_merge_and_cross_task_authorization() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let t = tree(&h, &task).await;
    let session = t.assignments[0].session.clone().unwrap();
    let cwd: String =
        h.s.store
            .conn()
            .query_row(
                "SELECT cwd FROM sessions WHERE id=?",
                [banzi::store::seq_of(session.as_str())],
                |r| r.get(0),
            )
            .unwrap();
    std::fs::write(std::path::Path::new(&cwd).join("feature.txt"), "功能\n").unwrap();
    let caller = Caller::Member {
        task: task.clone(),
        assignment: a.assignment.clone(),
        session,
    };
    h.s.orchestrator
        .report(
            caller,
            ReportParams {
                request_id: None,
                status: ReportStatus::Done,
                summary: "实现功能".into(),
                result: Value::Null,
                artifacts: vec![],
            },
        )
        .await
        .unwrap();
    assert!(
        h.s.orchestrator
            .diff(
                me(),
                AssignmentRef {
                    assignment: a.assignment.clone()
                }
            )
            .await
            .unwrap()
            .contains("feature.txt")
    );
    h.s.router
        .cancel(
            tree(&h, &task).await.assignments[0]
                .session
                .as_ref()
                .unwrap(),
        )
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.sessions
            .iter()
            .filter(|s| s.role == banzi::host::SessionRole::Member)
            .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    commit_all(&h, &a.assignment).await;
    let other = create(&h, Driver::Me).await;
    assert!(
        h.s.orchestrator
            .merge(
                me(),
                MergeParams {
                    task: Some(other.clone()),
                    members: vec!["dev".into()]
                }
            )
            .await
            .is_err()
    );
    assert!(
        h.s.orchestrator
            .status(
                Caller::Superagent {
                    session: "s_999".into(),
                    task: other
                },
                TaskRef { task: task.clone() }
            )
            .await
            .is_err()
    );
    h.s.orchestrator
        .merge(
            me(),
            MergeParams {
                task: Some(task.clone()),
                members: vec!["dev".into()],
            },
        )
        .await
        .unwrap();
    assert!(h.repo.join("feature.txt").exists());
    assert!(tree(&h, &task).await.assignments[0].merged);
}
#[tokio::test]
async fn queued_assignment_is_visible_and_cancel_releases_slot() {
    let h = setup(
        json!([{"steps":[{"type":"wait"}]},{"steps":[{"type":"wait"}]}]),
        "read",
    )
    .await;
    let task = create(&h, Driver::Me).await;
    let [a, _] = prepare_two(&h, &task, "dev").await;
    assert_eq!(
        tree(&h, &task).await.assignments[1].state,
        AssignmentState::Queued
    );
    assert!(tree(&h, &task).await.assignments[1].wait_reason.is_some());
    h.s.orchestrator
        .cancel_assignment(me(), AssignmentRef { assignment: a })
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.assignments[1].state == AssignmentState::Running
    })
    .await;
    h.s.orchestrator
        .cancel_task(me(), task.clone())
        .await
        .unwrap();
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Cancelled);
}

#[tokio::test]
async fn command_schema_shell_quoting_queue_and_cancellation() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    let caller = Caller::Member {
        session,
        task: task.clone(),
        assignment: a.assignment.clone(),
    };
    assert!(
        h.s.orchestrator
            .call_tool(caller.clone(), "print", json!({"value":4}))
            .await
            .is_err()
    );
    let value = "hello; touch SHOULD_NOT_EXIST";
    let r =
        h.s.orchestrator
            .call_tool(caller.clone(), "print", json!({"value":value}))
            .await
            .unwrap();
    wait(&h, &task, |t| {
        t.assignments[0]
            .tool_requests
            .iter()
            .any(|q| q.id == r.request && q.state == ToolRequestState::Done)
    })
    .await;
    let t = tree(&h, &task).await;
    let log = t.assignments[0].tool_requests[0].log_path.as_ref().unwrap();
    assert_eq!(std::fs::read_to_string(log).unwrap(), format!("{value}\n"));
    h.s.orchestrator
        .call_tool(caller.clone(), "slow", json!({}))
        .await
        .unwrap();
    h.s.orchestrator
        .call_tool(caller, "print", json!({"value":"queued"}))
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].tool_requests[1].state == ToolRequestState::Running
    })
    .await;
    assert_eq!(
        tree(&h, &task).await.assignments[0].tool_requests[2].state,
        ToolRequestState::Queued
    );
    h.s.orchestrator
        .cancel_assignment(
            me(),
            AssignmentRef {
                assignment: a.assignment,
            },
        )
        .await
        .unwrap();
    assert!(
        tree(&h, &task).await.assignments[0]
            .tool_requests
            .iter()
            .all(|r| r.state.is_terminal())
    );
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_cancel_one_preserves_queue_authorization_and_terminal_events() {
    let h = setup(
        json!([{"steps":[{"type":"wait"}]},{"steps":[{"type":"wait"}]}]),
        "worktree",
    )
    .await;
    let path = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["repo"]["commands"]["slow"] =
        toml::Value::String("printf '%s\\n' \"$$\" > worker.pid; sleep 30".into());
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
    h.s.config.reload().unwrap();
    let task = h
        .s
        .orchestrator
        .create_task(
            me(),
            serde_json::from_value(json!({"team":"demo","prompt":"开发测试","driver":"collab"}))
                .unwrap(),
        )
        .await
        .unwrap()
        .id;
    let lead = tree(&h, &task).await.task.superagent_session.unwrap();
    h.s.router.cancel(&lead).await.unwrap();
    wait(&h, &task, |t| t.board.edit_blocked.is_none()).await;
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let t = tree(&h, &task).await;
    let lead = t.task.superagent_session.unwrap();
    let session = t.assignments[0].session.clone().unwrap();
    let cwd = h.s.router.get_session(&session).unwrap().cwd;
    let caller = Caller::Member {
        session,
        task: task.clone(),
        assignment: a.assignment.clone(),
    };
    let slow =
        h.s.orchestrator
            .call_tool(caller.clone(), "slow", json!({}))
            .await
            .unwrap();
    let skip =
        h.s.orchestrator
            .call_tool(caller.clone(), "print", json!({"value":"不得执行"}))
            .await
            .unwrap();
    let keep =
        h.s.orchestrator
            .call_tool(caller.clone(), "print", json!({"value":"保留"}))
            .await
            .unwrap();
    let pid: i32 = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(cwd.join("worker.pid"))
                && let Ok(pid) = text.trim().parse()
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        h.s.orchestrator
            .cancel_tool(
                caller,
                ToolRequestRef {
                    request: slow.request.clone()
                }
            )
            .await
            .is_err()
    );
    assert!(
        h.s.orchestrator
            .cancel_tool(
                Caller::Superagent {
                    session: lead.clone(),
                    task: "t_999".into()
                },
                ToolRequestRef {
                    request: slow.request.clone()
                }
            )
            .await
            .is_err()
    );
    // 带队人仅能提议，用户取消排队项后仍在执行的命令不受影响。
    assert!(
        h.s.tools
            .call(&lead, "cancel_tool", json!({"request":skip.request}))
            .await
            .is_err()
    );
    let result =
        h.s.orchestrator
            .cancel_tool(
                me(),
                ToolRequestRef {
                    request: skip.request.clone(),
                },
            )
            .await
            .unwrap();
    assert_eq!(result.state, ToolRequestState::Cancelled);
    assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
    // API 入口取消正在执行的请求,随后排队的另一项继续运行。
    let mut conn = banzi::api::dispatch::Conn::new(banzi::api::dispatch::Origin::Local);
    conn.identity = Some(banzi::api::dispatch::Identity::Me {
        device: "test".into(),
    });
    let result = banzi::api::dispatch::dispatch(
        &h.s,
        &mut conn,
        "tasks/cancel_tool",
        json!({"request":slow.request}),
    )
    .await
    .unwrap();
    assert_eq!(result["state"], "cancelled");
    tokio::time::timeout(Duration::from_secs(5), async {
        while unsafe { libc::kill(pid, 0) } == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("取消后进程仍存活");
    wait(&h, &task, |t| {
        t.assignments[0]
            .tool_requests
            .iter()
            .any(|r| r.id == keep.request && r.state == ToolRequestState::Done)
    })
    .await;
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[0].state, AssignmentState::Running);
    for r in &t.assignments[0].tool_requests {
        let n: u32 = h.s.store.conn().query_row("SELECT count(*) FROM events WHERE kind='tool_state_changed' AND json_extract(data,'$.request')=? AND json_extract(data,'$.state') IN ('done','failed','cancelled','timed_out')", [r.id.as_str()], |row| row.get(0)).unwrap();
        assert_eq!(n, 1, "请求只能有一次终态:{r:?}");
        assert!(
            h.s.orchestrator
                .cancel_tool(
                    me(),
                    ToolRequestRef {
                        request: r.id.clone()
                    }
                )
                .await
                .is_err()
        );
    }
    assert!(
        !std::path::Path::new(t.assignments[0].tool_requests[1].log_path.as_ref().unwrap())
            .exists()
    );
    assert_eq!(
        std::fs::read_to_string(t.assignments[0].tool_requests[2].log_path.as_ref().unwrap())
            .unwrap(),
        "保留\n"
    );
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn command_completion_and_cancellation_have_one_terminal_event() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    let caller = Caller::Member {
        session,
        task: task.clone(),
        assignment: a.assignment,
    };
    for n in 0..12 {
        let r =
            h.s.orchestrator
                .call_tool(caller.clone(), "print", json!({"value":"race"}))
                .await
                .unwrap();
        if n % 2 == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let result =
            h.s.orchestrator
                .cancel_tool(
                    me(),
                    ToolRequestRef {
                        request: r.request.clone(),
                    },
                )
                .await;
        let t = tree(&h, &task).await;
        let info = t.assignments[0]
            .tool_requests
            .iter()
            .find(|q| q.id == r.request)
            .unwrap();
        if result.is_ok() {
            assert_eq!(info.state, ToolRequestState::Cancelled);
        } else {
            assert_eq!(info.state, ToolRequestState::Done);
        }
        let events: u32 = h.s.store.conn().query_row("SELECT count(*) FROM events WHERE kind='tool_state_changed' AND json_extract(data,'$.request')=? AND json_extract(data,'$.state') IN ('done','failed','cancelled','timed_out')", [r.request.as_str()], |row| row.get(0)).unwrap();
        assert_eq!(events, 1);
    }
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn command_failures_wake_superagent_only_at_breaker_threshold() {
    let h = setup(json!([
        {"steps":[{"type":"end"}]},
        {"contains":"工具 print", "steps":[{"type":"message","text":"收到工具失败升级"},{"type":"wait"}]}
    ]), "worktree").await;
    let path = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["repo"]["commands"]["print"] = toml::Value::String("false".into());
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
    h.s.config.reload().unwrap();
    let task =
        h.s.orchestrator
            .create_task(
                me(),
                serde_json::from_value(
                    json!({"team":"demo","prompt":"开发测试","driver":"superagent"}),
                )
                .unwrap(),
            )
            .await
            .unwrap()
            .id;
    wait(&h, &task, |t| t.board.edit_blocked.is_none()).await;
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let t = tree(&h, &task).await;
    let lead = t.task.superagent_session.unwrap();
    let caller = Caller::Member {
        session: t.assignments[0].session.clone().unwrap(),
        task: task.clone(),
        assignment: a.assignment,
    };
    let threshold = h.s.config.current().global.breakers.tool_failures.count;
    for i in 0..threshold {
        h.s.orchestrator
            .call_tool(caller.clone(), "print", json!({"value":"fail"}))
            .await
            .unwrap();
        wait(&h, &task, |t| {
            t.assignments[0]
                .tool_requests
                .iter()
                .filter(|r| r.state == ToolRequestState::Failed)
                .count()
                == i as usize + 1
        })
        .await;
        if i + 1 < threshold {
            assert!(h.s.orchestrator.breakers().await.unwrap().is_empty());
        }
    }
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let history =
                serde_json::to_string(&h.s.router.history(&lead, None, 100).unwrap()).unwrap();
            if history.contains("收到工具失败升级") {
                let entries=h.s.router.history(&lead,None,100).unwrap().entries;
                assert_eq!(entries.iter().filter(|e|matches!(&e.event,banzi::event::EventPayload::UserMessage{text,..} if text.contains("调用工具 print"))).count(),1);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(
        h.s.orchestrator
            .call_tool(caller.clone(), "print", json!({"value":"blocked"}))
            .await
            .is_err()
    );
    let n: u32 = h.s.store.conn().query_row("SELECT count(*) FROM events WHERE kind='breaker_opened' AND json_extract(data,'$.target')='tool:demo/print'", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
    h.s.orchestrator
        .reset_breaker(me(), "tool:demo/print".into())
        .await
        .unwrap();
    let next =
        h.s.orchestrator
            .call_tool(caller, "print", json!({"value":"new-window"}))
            .await
            .unwrap();
    wait(&h, &task, |t| {
        t.assignments[0]
            .tool_requests
            .iter()
            .any(|r| r.id == next.request && r.state == ToolRequestState::Failed)
    })
    .await;
    assert!(
        h.s.orchestrator.breakers().await.unwrap().is_empty(),
        "人工重置后从零计数"
    );
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn shutdown_cancels_command_processes_and_rejects_new_workers() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let config_path = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let mut config: toml::Value =
        toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    config["repo"]["commands"]["slow"] =
        toml::Value::String("printf '%s\\n' \"$$\" > worker.pid; sleep 30".into());
    std::fs::write(config_path, toml::to_string(&config).unwrap()).unwrap();
    h.s.config.reload().unwrap();
    let task = create(&h, Driver::Me).await;
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    let cwd = h.s.router.get_session(&session).unwrap().cwd;
    let caller = Caller::Member {
        session,
        task: task.clone(),
        assignment: a.assignment,
    };
    h.s.orchestrator
        .call_tool(caller.clone(), "slow", json!({}))
        .await
        .unwrap();
    let pid: i32 = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(text) = std::fs::read_to_string(cwd.join("worker.pid"))
                && let Ok(pid) = text.trim().parse()
            {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("命令没有写出进程 ID");
    h.s.orchestrator.shutdown_commands().await.unwrap();
    assert_eq!(
        tree(&h, &task).await.assignments[0].tool_requests[0].state,
        ToolRequestState::Cancelled
    );
    assert!(
        h.s.orchestrator
            .call_tool(caller, "slow", json!({}))
            .await
            .is_err()
    );
    assert!(
        tree(&h, &task).await.assignments[0]
            .tool_requests
            .iter()
            .all(|r| r.state == ToolRequestState::Cancelled)
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while unsafe { libc::kill(pid, 0) } == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("命令进程未退出");
}

fn add_test_member(h: &Harness, name: &str, mode: &str) {
    let path = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let workdir = if mode == "worktree" {
        ""
    } else {
        "workdir='src'\n"
    };
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str(&format!(
        "\n[[members]]\nid='{name}'\nagent='dev'\n{workdir}mode='{mode}'\n"
    ));
    std::fs::write(path, text).unwrap();
    assert!(h.s.config.reload().unwrap().broken_teams.is_empty());
}

#[tokio::test]
async fn legacy_external_selection_uses_a_worktree_and_keeps_the_user_index() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "direct").await;
    let team = h.s.config.current();
    let team = team.team(&"demo".into()).unwrap();
    assert_eq!(
        team.member("dev").unwrap().external_access(team)["src"],
        banzi::config::Access::Write
    );
    std::fs::write(h.repo.join("staged.txt"), "我的暂存内容\n").unwrap();
    banzi::workspace::git::run_ok(&h.repo, &["add", "staged.txt"])
        .await
        .unwrap();
    let before = banzi::workspace::git::run_ok(&h.repo, &["diff", "--cached"])
        .await
        .unwrap();
    let task = create(&h, Driver::Me).await;
    let mut params = assign(&task);
    params.workdir = Some("src".into());
    assert!(
        h.s.orchestrator
            .assign(me(), params)
            .await
            .unwrap_err()
            .to_string()
            .contains("外部目录")
    );
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let info = tree(&h, &task).await.assignments.remove(0);
    assert_eq!(info.mode, Some(banzi::config::WriteMode::Worktree));
    assert_eq!(info.workdir.as_deref(), Some("@repo"));
    let session = info.session.unwrap();
    let cwd = h.s.router.get_session(&session).unwrap().cwd;
    assert!(cwd.ends_with("worktrees/dev"));
    assert_ne!(cwd, h.repo);
    std::fs::write(cwd.join("change.txt"), "分派改动\n").unwrap();
    h.s.orchestrator
        .report(
            Caller::Member {
                session,
                task: task.clone(),
                assignment: a.assignment.clone(),
            },
            ReportParams {
                request_id: None,
                status: ReportStatus::Done,
                summary: "完成".into(),
                result: Value::Null,
                artifacts: vec![],
            },
        )
        .await
        .unwrap();
    let diff =
        h.s.orchestrator
            .diff(
                me(),
                AssignmentRef {
                    assignment: a.assignment,
                },
            )
            .await
            .unwrap();
    assert!(diff.contains("change.txt"));
    assert!(!diff.contains("staged.txt"));
    assert_eq!(
        banzi::workspace::git::run_ok(&h.repo, &["diff", "--cached"])
            .await
            .unwrap(),
        before
    );
}

#[tokio::test]
async fn restart_interrupts_and_explicit_recovery_preserves_assignment() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    h.s.host.stop(&session).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Interrupted
    })
    .await;
    let dirs = h.s.orchestrator.dirs.clone();
    let s = banzi::daemon::build(
        dirs.clone(),
        h.s.config.clone(),
        Store::open(&dirs.sqlite()).unwrap(),
    );
    assert_eq!(
        banzi::orchestrator::recovery::recover_on_start(&s.orchestrator)
            .await
            .unwrap(),
        1
    );
    let before = s
        .orchestrator
        .status(me(), TaskRef { task: task.clone() })
        .await
        .unwrap();
    assert_eq!(before.task.state, TaskState::WaitingForMe);
    assert_eq!(s.host.running_count(), 0);
    assert!(
        s.orchestrator
            .recover_task(me(), task.clone())
            .await
            .is_err()
    );
    assert_eq!(s.host.running_count(), 0);
    s.orchestrator
        .recover_task_flow(me(), task.clone(), true)
        .await
        .unwrap();
    let after = s
        .orchestrator
        .status(me(), TaskRef { task: task.clone() })
        .await
        .unwrap();
    assert_eq!(after.assignments[0].id, a.assignment);
    assert_eq!(after.assignments[0].state, AssignmentState::Running);
    s.orchestrator.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn memory_curator_runs_on_request_and_user_archives_the_draft() {
    let h=setup(json!([{"steps":[{"type":"tool","name":"memory_propose","arguments":{"layer":"team","content":"# 检查约定\n结束前检查状态与事件。","evidence":"此任务的验收记录"}}]}]),"read").await;
    let path = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("\n[[members]]\nid='curator'\nagent='dev'\nrole='memory_curator'\n");
    std::fs::write(path, text).unwrap();
    h.s.config.reload().unwrap();
    let task = create(&h, Driver::Me).await;
    h.s.orchestrator
        .finish(
            me(),
            serde_json::from_value(json!({"task":task,"summary":"整理验收"})).unwrap(),
        )
        .await
        .unwrap();
    h.s.orchestrator.maintain().await.unwrap();
    assert_eq!(
        h.s.store
            .conn()
            .query_row(
                "SELECT count(*) FROM board_cards WHERE curation_state IS NOT NULL",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    let team = "demo".into();
    let records =
        h.s.memory
            .search_blocks(&team, "整理验收", Some("tasks:demo"), &[])
            .await
            .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].path, format!("{task}.md"));
    assert!(
        h.s.memory
            .read_block(&team, "tasks:other", &records[0].path)
            .await
            .is_err()
    );
    assert!(
        h.s.memory
            .read_block(&team, "tasks:demo", "../t_1.md")
            .await
            .is_err()
    );
    assert!(
        h.s.memory
            .read_block(&team, "tasks:demo", &records[0].path)
            .await
            .unwrap()
            .contains("整理验收")
    );
    h.s.orchestrator.extract_memory(me(), &task).unwrap();
    let queued = tree(&h, &task).await;
    assert_eq!(
        queued
            .board
            .published
            .last()
            .unwrap()
            .curation_state
            .as_deref(),
        Some("queued")
    );
    assert!(h.s.orchestrator.extract_memory(me(), &task).is_err());
    h.s.orchestrator.maintain().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !h.s.memory.proposals(None).await.unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let p = h.s.memory.proposals(None).await.unwrap().remove(0);
    assert!(
        h.s.orchestrator
            .dirs
            .global_memory()
            .join("_inbox")
            .join(&p.id)
            .join("content.md")
            .is_file()
    );
    assert!(
        h.s.memory
            .read(
                &"demo".into(),
                banzi::memory::Layer::Global,
                &format!("_inbox/{}/content.md", p.id)
            )
            .await
            .is_err()
    );
    assert_eq!(p.task, Some(task.clone()));
    wait(&h, &task, |t| {
        t.board
            .published
            .iter()
            .any(|c| c.curation_state.as_deref() == Some("done"))
    })
    .await;
    let completed = tree(&h, &task).await;
    assert_eq!(completed.task.state, TaskState::Done);
    let delivered:String=h.s.store.conn().query_row("SELECT p.state FROM session_prompts p JOIN board_cards b ON p.session_id=b.curation_session WHERE b.curation_state='done'",[],|r|r.get(0)).unwrap();
    assert_eq!(delivered, "acknowledged");
    assert!(completed.assignments.is_empty());
    assert!(
        completed
            .board
            .published
            .last()
            .unwrap()
            .curation_session
            .is_some()
    );
    assert!(
        !h.s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .any(|i| i.payload["id"] == p.id)
    );
    assert!(
        h.s.memory
            .search(&"demo".into(), "检查约定")
            .await
            .unwrap()
            .is_empty()
    );
    h.s.orchestrator
        .review_memory(
            me(),
            &p.id,
            true,
            Some(&banzi::memory::DraftEdits {
                content: "# 检查约定\n人工审核过的经验".into(),
                tags: Some(vec!["后端".into(), "登录".into()]),
                path: None,
                layer: Some(banzi::memory::Layer::Global),
            }),
        )
        .await
        .unwrap();
    assert!(
        !h.s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .any(|i| i.payload["id"] == p.id)
    );
    assert!(
        !h.s.memory
            .search(&"demo".into(), "检查约定")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        h.s.orchestrator
            .dirs
            .global_memory()
            .join(&p.path)
            .is_file()
    );
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(
            h.s.orchestrator
                .dirs
                .data
                .join("memory-decisions")
                .join(format!("{}.json", p.id)),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(
        receipt["proposal"]["diff"]
            .as_str()
            .unwrap()
            .contains("人工审核过的经验")
    );
    assert_eq!(
        h.s.memory
            .search_blocks(&"demo".into(), "", None, &["后端".into(), "登录".into()])
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(
        h.s.memory
            .search_blocks(&"demo".into(), "", None, &["无关".into()])
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn crash_breaker_reset_starts_a_new_failure_window() {
    let h = setup(json!([{"steps":[{"type":"exit","code":17}]}]), "read").await;
    for _ in 0..3 {
        let task = create(&h, Driver::Me).await;
        h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
        wait(&h, &task, |t| {
            t.assignments.len() == 1
                && t.assignments
                    .iter()
                    .all(|a| a.state == AssignmentState::Interrupted)
        })
        .await;
        h.s.orchestrator.cancel_task(me(), task).await.unwrap();
    }
    assert_eq!(h.s.orchestrator.breakers().await.unwrap().len(), 1);
    h.s.orchestrator
        .reset_breaker(me(), "member:demo/dev".into())
        .await
        .unwrap();
    assert!(
        !h.s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .any(|item| item.kind == banzi::router::attention::AttentionKind::BreakerOpened)
    );
    for _ in 0..2 {
        let task = create(&h, Driver::Me).await;
        h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
        wait(&h, &task, |t| {
            t.assignments.len() == 1
                && t.assignments
                    .iter()
                    .all(|a| a.state == AssignmentState::Interrupted)
        })
        .await;
        h.s.orchestrator.cancel_task(me(), task).await.unwrap();
        assert!(h.s.orchestrator.breakers().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn recovery_resumes_execution_and_repairs_raw_tail() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "read").await;
    let task = create(&h, Driver::Superagent).await;
    let lead = tree(&h, &task).await.task.superagent_session.unwrap();
    h.s.host.stop(&lead).await.unwrap();
    h.s.host.flush_events().await;
    let dirs = h.s.orchestrator.dirs.clone();
    let raw = dirs.raw_session_log(&"demo".into(), &task, &lead);
    std::fs::create_dir_all(raw.parent().unwrap()).unwrap();
    std::fs::write(&raw, "{\"complete\":true}\n{\"partial\"").unwrap();
    let s = banzi::daemon::build(
        dirs.clone(),
        h.s.config.clone(),
        Store::open(&dirs.sqlite()).unwrap(),
    );
    banzi::orchestrator::recovery::recover_on_start(&s.orchestrator)
        .await
        .unwrap();
    let recovered = s
        .orchestrator
        .recover_task_flow(me(), task.clone(), true)
        .await
        .unwrap();
    assert_eq!(recovered.state, TaskState::Running);
    assert!(!raw.exists());
    assert_eq!(
        zstd::stream::decode_all(std::fs::File::open(raw.with_extension("ndjson.zst")).unwrap())
            .unwrap(),
        b"{\"complete\":true}\n"
    );
    for instance in s.host.instances() {
        s.host.stop(&instance.session).await.unwrap();
    }
}

#[tokio::test]
async fn maintenance_keeps_busy_cache_and_never_purges_worktree_artifacts() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let dirs = &h.s.orchestrator.dirs;
    let path = dirs.teams_config_dir().join("demo.toml");
    let mut text = std::fs::read_to_string(&path).unwrap();
    text.push_str("\n[workspace]\ncache_disk_limit_gb=0\n");
    std::fs::write(path, text).unwrap();
    h.s.config.reload().unwrap();
    let task = create(&h, Driver::Me).await;
    h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let instance =
        h.s.host
            .instances()
            .into_iter()
            .find(|i| i.instance.member.as_str() == "dev")
            .unwrap();
    let busy = dirs.instance_cache(&"demo".into(), &instance.instance);
    std::fs::write(busy.join("keep"), "缓存").unwrap();
    let stale = dirs.team(&"demo".into()).join("cache/stale-1");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("delete"), "缓存").unwrap();
    let artifact = dirs
        .worktree(&"demo".into(), &task, &instance.instance)
        .join("important.ndjson.zst");
    std::fs::write(&artifact, "成员的文件").unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(100 * 86400);
    std::fs::File::open(&artifact)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(old))
        .unwrap();
    h.s.orchestrator.maintain().await.unwrap();
    assert!(busy.join("keep").exists());
    assert!(!stale.exists());
    assert!(artifact.exists());
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn recovery_finishes_commit_and_memory_decision_exactly_once() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let aid =
        h.s.orchestrator
            .assign(me(), assign(&task))
            .await
            .unwrap()
            .assignment;
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    let info = h.s.router.get_session(&session).unwrap();
    std::fs::write(info.cwd.join("recovered.txt"), "已完成但数据库未落盘\n").unwrap();
    let proposal =
        h.s.orchestrator
            .propose_memory(
                &session,
                banzi::memory::ProposeParams {
                    path: None,
                    layer: banzi::memory::Layer::Team,
                    content: "# 恢复经验\n先检查已完成的副作用".into(),
                    evidence: "崩溃窗口验收".into(),
                },
            )
            .await
            .unwrap();
    h.s.memory.decide(&proposal.id, true).await.unwrap(); // 模拟 Git 已完成、编排事务尚未完成。
    // 提交已成功而数据库事务尚未完成。重启只能确认既有提交。
    let before = banzi::workspace::git::run_ok(&info.cwd, &["rev-parse", "HEAD"])
        .await
        .unwrap();
    let branch = banzi::workspace::git::current_branch(&info.cwd)
        .await
        .unwrap();
    let generation =
        h.s.store
            .conn()
            .query_row(
                "SELECT generation FROM sessions WHERE 's_'||id=?",
                [session.as_str()],
                |r| r.get::<_, i64>(0),
            )
            .unwrap();
    let card = tree(&h, &task).await.board.published.remove(0);
    let message = format!(
        "banzi({task}/{aid}): 恢复提交\n\nMember: dev\nCard: {}\nCard-Version: {}\nStatus: done",
        card.card.key, card.version
    );
    banzi::workspace::git::run_ok(&info.cwd, &["add", "-A"])
        .await
        .unwrap();
    banzi::workspace::git::run_ok(&info.cwd, &["commit", "-m", &message])
        .await
        .unwrap();
    let commit = banzi::workspace::git::run_ok(&info.cwd, &["rev-parse", "HEAD"])
        .await
        .unwrap()
        .trim()
        .to_owned();
    let commit_intent = json!({"task":task,"assignment":aid,"card":card.card.key,"version":card.version,"cwd":info.cwd,"branch":branch,"session":session,"generation":generation,"before":before.trim(),"message":message,"state":"done","report":{"status":"done","summary":"恢复提交","result":{},"artifacts":[]}});
    for (kind, data) in [
        ("auto_commit", commit_intent),
        (
            "memory_decide",
            json!({"proposal":proposal.id,"accept":true}),
        ),
    ] {
        h.s.store
            .conn()
            .execute(
                "INSERT INTO intents(kind,data,created_at) VALUES(?,?,?)",
                rusqlite::params![kind, data.to_string(), chrono::Utc::now().to_rfc3339()],
            )
            .unwrap();
    }
    for instance in h.s.host.instances() {
        h.s.host.stop(&instance.session).await.unwrap();
    }
    h.s.host.flush_events().await;
    let dirs = h.s.orchestrator.dirs.clone();
    let s = banzi::daemon::build(
        dirs.clone(),
        h.s.config.clone(),
        Store::open(&dirs.sqlite()).unwrap(),
    );
    for _ in 0..2 {
        banzi::orchestrator::recovery::recover_on_start(&s.orchestrator)
            .await
            .unwrap();
    }
    let t = s.orchestrator.status(me(), TaskRef { task }).await.unwrap();
    assert_eq!(t.assignments[0].state, AssignmentState::Done);
    assert_eq!(
        t.assignments[0].report.as_ref().unwrap().summary,
        "恢复提交"
    );
    assert!(banzi::workspace::git::is_clean(&info.cwd).await.unwrap());
    assert_eq!(
        banzi::workspace::git::run_ok(&info.cwd, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .trim(),
        commit
    );
    assert!(
        !s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .any(|i| i.payload["id"] == proposal.id)
    );
    for kind in ["assignment_reported", "memory_decided"] {
        let count: i64 = s
            .store
            .conn()
            .query_row("SELECT count(*) FROM events WHERE kind=?", [kind], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(count, 1, "{kind}");
    }
    let left: i64 = s
        .store
        .conn()
        .query_row("SELECT count(*) FROM intents", [], |r| r.get(0))
        .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn recovery_reconciles_git_merge_but_never_invents_check_success() {
    for check in [Value::Null, json!("touch SHOULD_NOT_RUN")] {
        let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
        let task = create(&h, Driver::Me).await;
        let a =
            h.s.orchestrator
                .assign(me(), assign(&task))
                .await
                .unwrap()
                .assignment;
        let info = tree(&h, &task).await.assignments[0].clone();
        let session = info.session.unwrap();
        let cwd = h.s.router.get_session(&session).unwrap().cwd;
        std::fs::write(cwd.join("feature.txt"), "恢复核对\n").unwrap();
        h.s.orchestrator
            .report(
                Caller::Member {
                    task: task.clone(),
                    assignment: a.clone(),
                    session: session.clone(),
                },
                ReportParams {
                    request_id: None,
                    status: ReportStatus::Done,
                    summary: "实现功能".into(),
                    result: Value::Null,
                    artifacts: vec![],
                },
            )
            .await
            .unwrap();
        let branch = info.branch.unwrap();
        let commit = banzi::workspace::git::run_ok(&cwd, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .trim()
            .to_owned();
        h.s.store.conn().execute("INSERT INTO intents(kind,data,created_at) VALUES('merge',?,?)",rusqlite::params![json!({"task":task,"assignment":a,"repo":h.repo,"branch":branch,"branch_commit":commit,"base":"main","check":check}).to_string(),chrono::Utc::now().to_rfc3339()]).unwrap();
        banzi::workspace::git::run_ok(
            &h.repo,
            &["merge", "--no-ff", "-m", "崩溃前 Git 已合并", &branch],
        )
        .await
        .unwrap();
        for instance in h.s.host.instances() {
            h.s.host.stop(&instance.session).await.unwrap();
        }
        h.s.host.flush_events().await;
        let dirs = h.s.orchestrator.dirs.clone();
        let s = banzi::daemon::build(
            dirs.clone(),
            h.s.config.clone(),
            Store::open(&dirs.sqlite()).unwrap(),
        );
        for _ in 0..2 {
            banzi::orchestrator::recovery::recover_on_start(&s.orchestrator)
                .await
                .unwrap();
        }
        let recovered = s.orchestrator.status(me(), TaskRef { task }).await.unwrap();
        assert_eq!(recovered.assignments[0].merged, check.is_null());
        assert!(!h.repo.join("SHOULD_NOT_RUN").exists());
        let n: i64 = s
            .store
            .conn()
            .query_row(
                "SELECT count(*) FROM events WHERE kind='merge_step_done'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, if check.is_null() { 1 } else { 0 });
        if !check.is_null() {
            let data: String = s
                .store
                .conn()
                .query_row("SELECT data FROM intents WHERE kind='merge'", [], |r| {
                    r.get(0)
                })
                .unwrap();
            let data: Value = serde_json::from_str(&data).unwrap();
            assert_eq!(data["git_observation"]["included"], true);
            assert_eq!(data["git_observation"]["check_unknown"], true);
        }
    }
}

fn live_codex_version() -> String {
    std::env::var("BANZI_CODEX_LIVE_VERSION").unwrap_or_else(|_| "0.156.0".into())
}

fn configure_luna(h: &Harness) -> std::io::Result<()> {
    let version = json!(live_codex_version());
    std::fs::write(
        h.s.orchestrator.dirs.global_config(),
        format!(
            "[engines.codex]\nadapter='codex-app-server'\nversion={version}\n[agents.dev]\nengine='codex'\ndescription='开发与审查'\nmodel='gpt-5.6-luna'\nthinking='low'\nmode='workspace-write'\noptions={{project_doc_max_bytes=0}}\n[superagent]\nagent='dev'\n"
        ),
    )
}

async fn wait_for_luna_edit(h: &Harness, task: &TaskId) {
    let result = tokio::time::timeout(Duration::from_secs(90), async {
        while tree(h, task).await.board.edit_blocked.is_some() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    if result.is_err() {
        panic!("{:?}", tree(h, task).await.board.edit_blocked);
    }
}


async fn luna_parallel_harness() -> Harness {
    let h = setup(json!([]), "worktree").await;
    let dirs = &h.s.orchestrator.dirs;
    configure_luna(&h).unwrap();
    let team_path = dirs.teams_config_dir().join("demo.toml");
    let mut config: toml::Value =
        toml::from_str(&std::fs::read_to_string(&team_path).unwrap()).unwrap();
    config["superagent"]["max_workers"] = toml::Value::Integer(2);
    config["members"].as_array_mut().unwrap()[0]["tools"] =
        toml::Value::Array(vec![toml::Value::String("check".into())]);
    let mut second = config["members"].as_array().unwrap()[0].clone();
    second["id"] = toml::Value::String("dev-b".into());
    config["members"].as_array_mut().unwrap().push(second);
    config["repo"]["commands"].as_table_mut().unwrap().insert(
        "check".into(),
        toml::Value::String("PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -v".into()),
    );
    config["tools"].as_array_mut().unwrap().push(toml::Value::try_from(json!({"name":"check","description":"运行 Python unittest,异步返回,请结束当前轮次等待系统唤醒给出结果","command":"check"})).unwrap());
    config["members"].as_array_mut().unwrap().push(
        toml::Value::try_from(json!({"id":"reader","agent":"dev","mode":"read","workdir":"src"}))
            .unwrap(),
    );
    std::fs::write(team_path, toml::to_string(&config).unwrap()).unwrap();
    h.s.config.reload().unwrap();
    h
}

#[tokio::test]
#[ignore = "真实 Luna 会话控制和轮次限额验收，需要登录 Codex，显式运行"]
async fn luna_user_can_interject_during_takeover_and_receives_limit_notice() {
    use banzi::event::{PromptBlock as ContentBlock, Source};

    let h = luna_parallel_harness().await;
    let orch = &h.s.orchestrator;
    let task = orch
        .create_task(
            me(),
            serde_json::from_value(json!({
                "team":"demo", "driver":"collab",
                "prompt":"用户将执行此验收。请等待，收到系统消息时只回复收到。不要调用任何工具。"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let mut params = assign(&task.id);
    params.member = "reader".into();
    params.brief = "只回复 MEMBER_READY。不调用任何工具，不 report，等待用户另发一条消息。".into();
    params.max_turns = Some(2);
    wait_for_luna_edit(&h, &task.id).await;
    let assignment = orch.assign(me(), params).await.unwrap().assignment;
    let member = tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let current = tree(&h, &task.id).await;
            assert_eq!(current.assignments.len(), 1, "{current:?}");
            let a = &current.assignments[0];
            assert!(!a.state.is_terminal(), "{current:?}");
            if a.turns == 1 {
                break a.session.clone().unwrap();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("成员第一轮超时");
    let lead = task.superagent_session.unwrap();
    orch.take_over_session(me(), member.clone()).await.unwrap();
    let denied = orch
        .send_message(
            Caller::Superagent {
                session: lead.clone(),
                task: task.id.clone(),
            },
            SendMessageParams {
                idempotency_key: None,
                assignment,
                content: "接管期间的编排消息".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(denied, banzi::Error::Denied(_)), "{denied}");

    orch.user_prompt(
        me(),
        member.clone(),
        vec![ContentBlock::from(
            "只回复 USER_INTERJECTION，不使用任何工具。",
        )],
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let current = tree(&h, &task.id).await;
            let member_assignment = &current.assignments[0];
            if member_assignment.state.is_terminal() {
                assert_eq!(
                    member_assignment.state,
                    AssignmentState::Failed,
                    "{current:?}"
                );
                assert_eq!(member_assignment.turns, 2);
                assert_eq!(
                    member_assignment.wait_reason.as_deref(),
                    Some("轮次达到上限 2")
                );
                assert!(current.board.hold.is_none());
                if current.attention.iter().any(|item| {
                    item.kind == AttentionKind::AssignmentEnded
                        && item.title.contains("轮次达到上限 2")
                }) {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("用户未收到限额失败信息");
    let transcript = h.s.router.history(&member, None, 100).unwrap().entries;
    assert!(transcript.iter().any(|event| {
        event.source == Source::Me
            && serde_json::to_string(&event.event)
                .unwrap()
                .contains("USER_INTERJECTION")
    }));
    let answer: String = transcript
        .iter()
        .filter(|event| event.source == Source::Agent)
        .filter_map(|event| {
            serde_json::to_value(&event.event).unwrap()["text"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert!(answer.contains("USER_INTERJECTION"), "{answer}");
    orch.hand_back_session(me(), member.clone()).await.unwrap();
    assert!(!h.s.router.get_session(&member).unwrap().taken_over);
    let taken = orch.take_over_task(me(), task.id.clone()).await.unwrap();
    assert_eq!(taken.driver, Driver::Me);
    let denied = orch
        .assign(
            Caller::Superagent {
                session: lead.clone(),
                task: task.id.clone(),
            },
            assign(&task.id),
        )
        .await
        .unwrap_err();
    assert!(matches!(denied, banzi::Error::Denied(_)), "{denied}");
    let returned = orch
        .hand_over_task(
            me(),
            HandOverParams {
                task: task.id.clone(),
                driver: Driver::Collab,
            },
        )
        .await
        .unwrap();
    assert_eq!(returned.driver, Driver::Collab);
    assert_eq!(returned.superagent_session.as_ref(), Some(&lead));
    orch.cancel_task(me(), task.id).await.unwrap();
}

#[tokio::test]
#[ignore = "真实 Luna 命令熔断与升级验收，需要登录 Codex，显式运行"]
async fn luna_command_failure_opens_breaker_and_notifies_superagent() {
    use banzi::event::{EventPayload, Source};

    let h = luna_parallel_harness().await;
    let dirs = &h.s.orchestrator.dirs;
    let global = dirs.global_config();
    let contents = std::fs::read_to_string(&global).unwrap();
    std::fs::write(
        global,
        format!("{contents}\n[breakers.tool_failures]\ncount=1\nwindow_minutes=5\n"),
    )
    .unwrap();
    let team = dirs.teams_config_dir().join("demo.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&team).unwrap()).unwrap();
    config["repo"]["commands"]["check"] = toml::Value::String("false".into());
    std::fs::write(team, toml::to_string(&config).unwrap()).unwrap();
    h.s.config.reload().unwrap();
    let orch = &h.s.orchestrator;
    let task = orch
        .create_task(
            me(),
            serde_json::from_value(json!({
                "team":"demo", "driver":"collab",
                "prompt":"我会分派验收。请等待通知，不调用编排工具。"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let mut params = assign(&task.id);
    params.brief = "只调用一次 banzi 的 check 工具，然后结束本轮等待结果。失败时不重试，不改文件，不自行执行命令。".into();
    wait_for_luna_edit(&h, &task.id).await;
    orch.assign(me(), params).await.unwrap();
    let lead = task.superagent_session.unwrap();
    let notice = "调用工具 check 在当前统计窗口内失败 1 次,已熔断";
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let history = h.s.router.history(&lead, None, 100).unwrap().entries;
            let notices = history
                .iter()
                .filter(|event| {
                    event.source == Source::System
                        && matches!(&event.event, EventPayload::UserMessage { text, .. } if text.contains(notice))
                })
                .count();
            if notices > 0 {
                assert_eq!(notices, 1);
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("真实 superagent 未收到命令熔断通知");
    let current = tree(&h, &task.id).await;
    let requests = &current.assignments[0].tool_requests;
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].state, ToolRequestState::Failed);
    assert!(
        orch.breakers()
            .await
            .unwrap()
            .iter()
            .any(|breaker| breaker.target == "tool:demo/check")
    );
    orch.cancel_task(me(), task.id).await.unwrap();
}

#[tokio::test]
async fn sqlite_full_rolls_back_task_event_and_intent_and_allows_later_creation() {
    let h = setup(json!([]), "read").await;
    let original_limit: u32 = {
        let conn = h.s.store.conn();
        let limit = conn
            .pragma_query_value(None, "max_page_count", |r| r.get(0))
            .unwrap();
        let pages: u32 = conn
            .pragma_query_value(None, "page_count", |r| r.get(0))
            .unwrap();
        conn.pragma_update(None, "max_page_count", pages).unwrap();
        limit
    };
    let result =
        h.s.orchestrator
            .create_task(
                me(),
                serde_json::from_value(json!({"team":"demo","prompt":"x".repeat(2*1024*1024)}))
                    .unwrap(),
            )
            .await;
    assert!(
        matches!(result, Err(banzi::Error::Sqlite(rusqlite::Error::SqliteFailure(ref e, _))) if e.code == rusqlite::ErrorCode::DiskFull)
    );
    {
        let conn = h.s.store.conn();
        for table in ["tasks", "events", "intents"] {
            let count: u32 = conn
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 0, "SQLITE_FULL 不能留下部分事务:{table}");
        }
        conn.pragma_update(None, "max_page_count", original_limit)
            .unwrap();
    }
    let task = create(&h, Driver::Me).await;
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Running);
}

#[tokio::test]
async fn rule_file_edits_are_denied_before_worktree_auto_approval() {
    use banzi::event::{PermissionDecision, PermissionRequest, ToolAction};
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    for (path, denied) in [
        ("AGENTS.md", true),
        ("nested/CLAUDE.md", true),
        ("initial.txt", false),
    ] {
        let (tx, rx) = tokio::sync::oneshot::channel();
        h.s.orchestrator
            .authorize(
                &session,
                PermissionRequest {
                    action: ToolAction::Edit {
                        paths: vec![path.into()],
                    },
                    tool_name: "test-edit".into(),
                    input: json!({"path":path}),
                    tool_call_id: None,
                    proposed_diff: vec![],
                    responder: tx,
                },
            )
            .await
            .unwrap();
        let decision = tokio::time::timeout(Duration::from_secs(3), rx)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(matches!(decision, PermissionDecision::Deny { .. }), denied);
    }
    assert!(
        h.s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .all(|i| i.kind != banzi::router::attention::AttentionKind::Permission)
    );
    let denied: i64 = h.s.store.conn().query_row("SELECT count(*) FROM events WHERE kind='permission_decided' AND json_extract(data,'$.allow')=0", [], |r| r.get(0)).unwrap();
    assert_eq!(denied, 2);
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
#[ignore = "显式设置 BANZI_FAULT_VOLUME,只允许独立且不超过 64MiB 的测试卷"]
async fn real_enospc_rolls_back_task_and_recovers_logs_after_space_is_released() {
    use std::io::Write;
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    let volume =
        std::path::PathBuf::from(std::env::var_os("BANZI_FAULT_VOLUME").expect("需要测试卷路径"))
            .canonicalize()
            .unwrap();
    assert_ne!(
        volume.metadata().unwrap().dev(),
        volume.parent().unwrap().metadata().unwrap().dev(),
        "必须是独立挂载卷的根目录"
    );
    let name = std::ffi::CString::new(volume.as_os_str().as_bytes()).unwrap();
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    assert_eq!(
        unsafe { libc::statvfs(name.as_ptr(), stat.as_mut_ptr()) },
        0
    );
    let stat = unsafe { stat.assume_init() };
    assert!(
        u128::from(stat.f_blocks) * u128::from(stat.f_frsize) <= 64 * 1024 * 1024,
        "拒绝填充大于 64MiB 的卷"
    );
    let h = setup_in(json!([]), "read", tempfile::tempdir_in(&volume).unwrap()).await;
    let raw_path = h._dir.path().join("s_1.ndjson");
    let raw = banzi::records::raw::RawWriter::open(raw_path.clone()).unwrap();
    raw.append(banzi::event::RawDir::In, "BEFORE_FULL");
    raw.flush().await.unwrap();
    // 不通过 SQLite 页数上限模拟:确实写满独立测试卷,且填充总量有硬上限。
    let filler_path = h._dir.path().join("filler");
    let mut filler = std::fs::File::create(&filler_path).unwrap();
    let block = [0x5a; 4096];
    let mut full = false;
    for _ in 0..(64 * 1024 * 1024 / block.len()) {
        if let Err(error) = filler.write_all(&block).and_then(|_| filler.sync_data()) {
            assert_eq!(error.raw_os_error(), Some(libc::ENOSPC));
            full = true;
            break;
        }
    }
    assert!(full, "没有触发 ENOSPC");
    drop(filler);
    let result =
        h.s.orchestrator
            .create_task(
                me(),
                serde_json::from_value(json!({"team":"demo","prompt":"x".repeat(2*1024*1024)}))
                    .unwrap(),
            )
            .await;
    assert!(
        matches!(result, Err(banzi::Error::Sqlite(rusqlite::Error::SqliteFailure(ref e, _))) if e.code == rusqlite::ErrorCode::DiskFull),
        "{result:?}"
    );
    // 小于 BufWriter 容量,让错误实际发生在 flush 而不是 append 分支。
    raw.append(banzi::event::RawDir::In, &"INCOMPLETE".repeat(650));
    assert!(raw.flush().await.is_err());
    for table in ["tasks", "events", "intents"] {
        let count: i64 =
            h.s.store
                .conn()
                .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap();
        assert_eq!(count, 0, "ENOSPC 后不能留下部分事务:{table}");
    }
    std::fs::remove_file(filler_path).unwrap();
    raw.append(banzi::event::RawDir::In, "SHOULD_NOT_RESUME_FAILED_WRITER");
    assert!(
        raw.flush().await.is_err(),
        "写入失败后不能静默恢复,否则记录缺口不可见"
    );
    assert!(raw.close().await.is_err());
    assert!(raw_path.exists(), "记录失败不能删除已有原文");
    banzi::records::raw::truncate_partial_line(&raw_path).unwrap();
    let raw = banzi::records::raw::RawWriter::open(raw_path.clone()).unwrap();
    raw.append(banzi::event::RawDir::In, "AFTER_FULL");
    raw.close().await.unwrap();
    let bytes = zstd::stream::decode_all(
        std::fs::File::open(raw_path.with_extension("ndjson.zst")).unwrap(),
    )
    .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.contains("BEFORE_FULL") && text.contains("AFTER_FULL"));
    assert!(!text.contains("SHOULD_NOT_RESUME_FAILED_WRITER"));
    for line in text.lines() {
        serde_json::from_str::<Value>(line).unwrap();
    }
    let task = create(&h, Driver::Me).await;
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Running);
    let check: String =
        h.s.store
            .conn()
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap();
    assert_eq!(check, "ok");
}

#[tokio::test]
async fn command_log_open_failure_is_failed_not_cancelled_and_does_not_run_shell() {
    let h = setup(json!([
        {"steps":[{"type":"end"}]},
        {"contains":"执行失败","steps":[{"type":"message","text":"已知命令未启动"},{"type":"wait"}]}
    ]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let a = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    let parent =
        h.s.orchestrator
            .dirs
            .tool_log(&"demo".into(), &task, &"r_1".into())
            .parent()
            .unwrap()
            .to_path_buf();
    std::fs::create_dir_all(parent.parent().unwrap()).unwrap();
    if parent.is_dir() {
        std::fs::remove_dir(&parent).unwrap();
    }
    std::fs::write(&parent, "占位文件使日志目录创建失败").unwrap();
    h.s.orchestrator
        .call_tool(
            Caller::Member {
                session: session.clone(),
                task: task.clone(),
                assignment: a.assignment,
            },
            "slow",
            json!({}),
        )
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].tool_requests[0].state == ToolRequestState::Failed
    })
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if serde_json::to_string(&h.s.router.history(&session, None, 100).unwrap())
                .unwrap()
                .contains("已知命令未启动")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}

async fn capability_harness(requester_turns: Value) -> Harness {
    let mut harness = setup(requester_turns, "read").await;
    let dirs = harness.s.orchestrator.dirs.clone();
    let global = dirs.global_config();
    let mut config = std::fs::read_to_string(&global)
        .unwrap()
        .replace("[superagent]\nagent='dev'", "[superagent]\nagent='lead'");
    config.push_str(
        r#"
[engines.builder]
adapter = "fake"
script = "builder.json"
[agents.builder]
engine = "builder"
description = "构建执行成员"
[engines.lead]
adapter = "fake"
[agents.lead]
engine = "lead"
description = "superagent"
"#,
    );
    std::fs::write(global, config).unwrap();
    std::fs::write(
        dirs.config.join("builder.json"),
        json!({
            "version":2,"turns":[{"steps": (1..=3).map(|n| json!({
                "type":"tool","name":"report_task","arguments":{
                    "status":"done","request_id":format!("c_{n}"),"summary":"构建结束","result":{"ok":true}
                }
            })).collect::<Vec<_>>()}]
        })
        .to_string(),
    )
    .unwrap();
    let team = dirs.teams_config_dir().join("demo.toml");
    let mut config = std::fs::read_to_string(&team).unwrap();
    config.push_str(r#"
[[members]]
id = "builder"
agent = "builder"
workdir = "src"
mode = "read"
capabilities = ["build"]
[[members]]
id = "backup"
agent = "builder"
workdir = "src"
mode = "read"
capabilities = ["build"]
[[capabilities]]
id = "build"
description = "请求构建"
requesters = ["dev"]
input_schema = {type = "object", required = ["target"], properties = {target = {type = "string"}, note = {type = "string"}}}
result_schema = {type = "object", required = ["ok"]}
"#);
    std::fs::write(team, config).unwrap();
    let config = Config::load(&dirs, false).unwrap();
    let store = Store::open(&dirs.sqlite()).unwrap();
    harness.s = banzi::daemon::build(dirs.clone(), ConfigHandle::fixed(dirs, config), store);
    harness
}

fn build_request(note: &str) -> Value {
    json!({"type":"tool","name":"request_delegate","arguments":{"summary":"构建","brief":"执行构建","done_criteria":"返回 ok","kind":"build","args":{"target":"app","note":note}}})
}

#[tokio::test]
#[ignore = "真实 Luna 能力请求验收，需要登录 Codex，显式运行"]
async fn luna_request_build_releases_the_worker_and_receives_result() {
    let h = capability_harness(json!([])).await;
    let config = h.s.orchestrator.dirs.global_config();
    let mut global: toml::Value =
        toml::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    global["engines"].as_table_mut().unwrap().insert(
        "codex".into(),
        toml::from_str(&format!(
            "adapter='codex-app-server'\nversion={}",
            json!(live_codex_version())
        ))
        .unwrap(),
    );
    global["agents"]["dev"] = toml::from_str(
        "engine='codex'\ndescription='发起构建请求'\nmodel='gpt-5.6-luna'\nthinking='low'\nmode='read-only'\noptions={project_doc_max_bytes=0}",
    ).unwrap();
    std::fs::write(config, toml::to_string(&global).unwrap()).unwrap();
    h.s.config.reload().unwrap();
    let orch = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let mut requester = assign(&task);
    requester.brief = "调用一次 request_delegate，kind=build，args.target 必须是 app。结束本轮，等待 banzi 发回结果。收到的结果中 ok=true 后调用 report_task，status=done，result.ok=true。无需使用其它工具。".into();
    let requester = orch.assign(me(), requester).await.unwrap().assignment;
    let request = tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let current = tree(&h, &task).await;
            if let [request] = current.capability_requests.as_slice()
                && current.assignments[0].state == AssignmentState::Waiting
            {
                assert_eq!(request.requester, requester);
                assert_eq!(request.args["target"], "app");
                return request.id.clone();
            }
            assert!(!current.assignments[0].state.is_terminal(), "{current:?}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("真实成员没有发出并等待构建请求");
    dispatch_requests(&h, &task, &[(&request, "builder")]).await;
    tokio::time::timeout(Duration::from_secs(90), async {
        loop {
            let current = tree(&h, &task).await;
            let caller = &current.assignments[0];
            assert_eq!(current.capability_requests.len(), 1);
            if caller.state.is_terminal() {
                assert_eq!(caller.state, AssignmentState::Done, "{current:?}");
                assert_eq!(caller.report.as_ref().unwrap().result["ok"], true);
                assert_eq!(
                    current.capability_requests[0].state,
                    CapabilityRequestState::Done
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("真实成员没有完成构建请求后的轮次");
}

#[tokio::test]
async fn explicit_assignment_rejects_out_of_scope_member_and_invalid_request_arguments() {
    let h = capability_harness(json!([{"steps":[build_request("校验")]}])).await;
    let orch = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    orch.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| t.capability_requests.len() == 1).await;
    let t = tree(&h, &task).await;
    let mut execute = assign(&task);
    execute.request = Some(t.capability_requests[0].id.clone());
    let error = orch.assign(me(), execute).await.unwrap_err();
    assert!(matches!(error, banzi::Error::Denied(_)));
    assert!(
        h.s.tools
            .call(
                t.assignments[0].session.as_ref().unwrap(),
                "request_delegate",
                json!({"summary":"构建","brief":"执行构建","done_criteria":"返回 ok","kind":"build","args":{"target":42}})
            )
            .await
            .is_err()
    );
    assert_eq!(tree(&h, &task).await.capability_requests.len(), 1);
}

#[tokio::test]
async fn independent_checkout_is_verified_before_starting_build_in_shared_worktree() {
    let mut h = capability_harness(json!([])).await;
    let revision = banzi::workspace::git::run_ok(&h.repo, &["rev-parse", "HEAD"])
        .await
        .unwrap()
        .trim()
        .to_owned();
    let dirs = h.s.orchestrator.dirs.clone();
    std::fs::write(dirs.config.join("scenario.json"), json!({"version":2,"turns":[
        {"steps":[{"type":"tool","name":"request_delegate","arguments":{"kind":"checkout","brief":"检出","summary":"检出","done_criteria":"版本正确","args":{"revision":revision}}}]},
        {"contains":"能力请求 c_1 的结果","steps":[{"type":"tool","name":"request_delegate","arguments":{"kind":"build","brief":"构建","summary":"构建","done_criteria":"返回结果","args":{"target":"app","checkout_request":"c_1"}}}]},
        {"contains":"能力请求 c_2 的结果","steps":[]}
    ]}).to_string()).unwrap();
    std::fs::write(dirs.config.join("builder.json"), json!({"version":2,"turns":[
        {"steps":[{"type":"tool","name":"checkout","arguments":{"revision":revision}}]},
        {"steps":[{"type":"tool","name":"report_task","arguments":{"status":"done","summary":"检出完成","request_id":"c_1","result":{"workdir":"@repo","revision":revision}}}]}
    ]}).to_string()).unwrap();
    let path = dirs.teams_config_dir().join("demo.toml");
    let mut config = std::fs::read_to_string(&path)
        .unwrap()
        .replace(
            "max_access='write'",
            "max_access='write'\ndirect_write='exclusive'",
        )
        .replace(
            "mode = \"read\"\ncapabilities = [\"build\"]",
            "mode = \"direct\"\ncapabilities = [\"build\"]",
        )
        .replace(
            "note = {type = \"string\"}",
            "note = {type = \"string\"}, checkout_request = {type = \"string\"}",
        );
    config.push_str(r#"
[repo.commands]
checkout = "git switch --detach"
[[tools]]
name = "checkout"
description = "检出提交"
command = "checkout"
args_template = "{revision}"
input_schema = {type = "object", required = ["revision"], properties = {revision = {type = "string"}}}
[[members]]
id = "checkout"
agent = "builder"
capabilities = ["checkout"]
tools = ["checkout"]
[[capabilities]]
id = "checkout"
description = "请求检出"
requesters = ["dev"]
input_schema = {type = "object", required = ["revision"], properties = {revision = {type = "string"}}}
result_schema = {type = "object", required = ["revision", "workdir"]}
"#);
    std::fs::write(path, config).unwrap();
    let config = Config::load(&dirs, false).unwrap();
    h.s = banzi::daemon::build(
        dirs.clone(),
        ConfigHandle::fixed(dirs.clone(), config),
        Store::open(&dirs.sqlite()).unwrap(),
    );
    let orch = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    orch.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| t.capability_requests.len() == 1).await;
    let mut checkout = assign(&task);
    checkout.member = "checkout".into();
    checkout.request = Some(tree(&h, &task).await.capability_requests[0].id.clone());
    dispatch_requests(
        &h,
        &task,
        &[(checkout.request.as_ref().unwrap(), "checkout")],
    )
    .await;
    wait(&h, &task, |t| t.capability_requests.len() == 2).await;
    let before = tree(&h, &task).await;
    assert_eq!(
        before.capability_requests[0].state,
        CapabilityRequestState::Done
    );
    assert_eq!(
        before.capability_requests[0]
            .report
            .as_ref()
            .unwrap()
            .result["revision"],
        revision
    );
    let checkout_session = before.assignments[1].session.as_ref().unwrap();
    let checkout_cwd = h.s.router.get_session(checkout_session).unwrap().cwd;
    assert!(checkout_cwd.ends_with("worktrees/c_1"));
    std::fs::write(checkout_cwd.join("changed.txt"), "外部改动").unwrap();
    let mut build = assign(&task);
    build.member = "builder".into();
    build.request = Some(before.capability_requests[1].id.clone());
    dispatch_requests(&h, &task, &[(build.request.as_ref().unwrap(), "builder")]).await;
    let after = tree(&h, &task).await;
    assert_eq!(
        after.capability_requests[1].state,
        CapabilityRequestState::Failed
    );
    assert!(
        after.capability_requests[1]
            .reason
            .as_ref()
            .unwrap()
            .contains("工作区状态已变化")
    );
    assert!(after.assignments[2].session.is_none());
}

#[tokio::test]
async fn an_expired_capability_request_returns_to_its_origin() {
    let h = capability_harness(json!([
        {"steps":[build_request("等待超时")]},
        {"contains":"timed_out","steps":[]}
    ]))
    .await;
    let orch = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let assignment = orch.assign(me(), assign(&task)).await.unwrap().assignment;
    wait(&h, &task, |t| {
        t.capability_requests.len() == 1 && t.assignments[0].state == AssignmentState::Waiting
    })
    .await;
    // 不等待真实墙钟，直接令已受理请求达到截止时间。
    h.s.store
        .conn()
        .execute("UPDATE capability_requests SET deadline=unixepoch()-1", [])
        .unwrap();
    orch.maintain().await.unwrap();
    wait(&h, &task, |t| t.assignments[0].turns == 2).await;
    let status = tree(&h, &task).await;
    assert_eq!(status.assignments[0].id, assignment);
    assert_eq!(status.assignments.len(), 1);
    assert_eq!(
        status.capability_requests[0].state,
        CapabilityRequestState::TimedOut
    );
    let mut execute = assign(&task);
    execute.member = "builder".into();
    execute.request = Some(status.capability_requests[0].id.clone());
    assert!(matches!(
        orch.assign(me(), execute).await,
        Err(banzi::Error::InvalidState(_))
    ));
}

#[tokio::test]
async fn worktree_setup_logs_success_and_blocks_a_failed_initialization() {
    for (hook, successful) in [
        ("printf 'initialized\\n'", true),
        ("printf 'setup failed\\n'; exit 7", false),
    ] {
        let h = setup_in_with_hook(
            json!([]),
            "worktree",
            tempfile::tempdir().unwrap(),
            Some(hook),
        )
        .await;
        let task = create(&h, Driver::Me).await;
        let orch = &h.s.orchestrator;
        let ack = orch.assign(me(), assign(&task)).await.unwrap();
        wait(&h, &task, |tree| {
            let a = &tree.assignments[0];
            if successful {
                a.session.is_some()
            } else {
                a.state == AssignmentState::Failed
            }
        })
        .await;
        let tree_before = tree(&h, &task).await;
        let log = orch
            .dirs
            .task_records(&"demo".into(), &task)
            .join("tools")
            .join(format!("setup-{}.log", ack.assignment));
        let data = std::fs::read_to_string(&log).unwrap();
        if successful {
            assert_eq!(data.trim(), "initialized");
            assert!(tree_before.assignments[0].session.is_some());
        } else {
            assert_eq!(data.trim(), "setup failed");
            assert!(tree_before.assignments[0].session.is_none());
            assert_eq!(tree_before.assignments[0].state, AssignmentState::Failed);
            let config = orch.dirs.teams_config_dir().join("demo.toml");
            let edited = std::fs::read_to_string(&config)
                .unwrap()
                .lines()
                .filter(|line| !line.starts_with("setup_hook = "))
                .collect::<Vec<_>>()
                .join("\n");
            std::fs::write(config, edited).unwrap();
            h.s.config.reload().unwrap();
            orch.reset_breaker(me(), "member:demo/dev".into())
                .await
                .unwrap();
            dispatch_retry(&h, &task).await;
            let retry = tree(&h, &task).await;
            assert!(retry.assignments[1].session.is_none());
            assert!(
                retry.assignments[1]
                    .wait_reason
                    .as_deref()
                    .unwrap()
                    .contains("初始化未完成")
            );
        }
        orch.cancel_task(me(), task).await.unwrap();
    }
}

#[tokio::test]
async fn worktree_hook_does_not_block_scheduler_or_task_control_and_can_be_cancelled() {
    let hook = r#"case "$PWD" in
        */t_1/*) printf 'started %s\n' "$$"; exec sleep 60 ;;
        *) printf 'other task\n' ;;
    esac"#;
    for cancel_task in [false, true] {
        let h = setup_in_with_hook(
            json!([{"steps":[{"type":"wait"}]}]),
            "worktree",
            tempfile::tempdir().unwrap(),
            Some(hook),
        )
        .await;
        add_test_member(&h, "other-dev", "worktree");
        let orch = &h.s.orchestrator;
        let task = create(&h, Driver::Me).await;
        let ack = tokio::time::timeout(Duration::from_secs(4), orch.assign(me(), assign(&task)))
            .await
            .unwrap()
            .unwrap();
        let log = orch
            .dirs
            .task_records(&"demo".into(), &task)
            .join("tools")
            .join(format!("setup-{}.log", ack.assignment));
        let pid = tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                if let Some(pid) = std::fs::read_to_string(&log)
                    .ok()
                    .and_then(|s| s.strip_prefix("started ")?.trim().parse::<i32>().ok())
                {
                    break pid;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(ack.state, AssignmentState::Queued);
        let other = tokio::time::timeout(Duration::from_secs(4), create(&h, Driver::Me))
            .await
            .unwrap();
        let mut other_assignment = assign(&other);
        other_assignment.member = "other-dev".into();
        orch.assign(me(), other_assignment).await.unwrap();
        wait(&h, &other, |t| {
            t.assignments[0].state == AssignmentState::Running
        })
        .await;
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
        tokio::time::timeout(
            Duration::from_secs(4),
            orch.hand_over_task(
                me(),
                HandOverParams {
                    task: task.clone(),
                    driver: Driver::Collab,
                },
            ),
        )
        .await
        .unwrap()
        .unwrap();

        tokio::time::timeout(Duration::from_secs(4), async {
            if cancel_task {
                orch.cancel_task(me(), task.clone()).await.unwrap();
            } else {
                orch.cancel_assignment(
                    me(),
                    AssignmentRef {
                        assignment: ack.assignment.clone(),
                    },
                )
                .await
                .unwrap();
            }
        })
        .await
        .unwrap();
        let a = &tree(&h, &task).await.assignments[0];
        assert_eq!(a.state, AssignmentState::Cancelled);
        assert!(a.session.is_none());
        tokio::time::timeout(Duration::from_secs(4), async {
            while unsafe { libc::kill(pid, 0) } == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH)
        );
        let trace = orch.trace(task.clone()).await.unwrap();
        let value = serde_json::to_value(trace).unwrap().to_string();
        assert!(value.contains("worktree_setup_finished") && value.contains("初始化已取消"));
        if !cancel_task {
            orch.cancel_task(me(), task).await.unwrap();
        }
        orch.cancel_task(me(), other).await.unwrap();
    }
}

#[tokio::test]
async fn failed_worktree_creation_keeps_creation_intent_without_starting_hook() {
    let h = setup_in_with_hook(
        json!([]),
        "worktree",
        tempfile::tempdir().unwrap(),
        Some("printf 'initialized\\n'"),
    )
    .await;
    let orch = &h.s.orchestrator;
    use banzi::workspace::git::run_ok;
    let revision = run_ok(&h.repo, &["rev-parse", "HEAD"]).await.unwrap();
    let missing = h._dir.path().join("missing-submodule.git");
    std::fs::write(
        h.repo.join(".gitmodules"),
        format!(
            "[submodule \"fixture\"]\npath = fixture\nurl = {}\n",
            missing.display()
        ),
    )
    .unwrap();
    run_ok(&h.repo, &["add", ".gitmodules"]).await.unwrap();
    run_ok(
        &h.repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{},fixture", revision.trim()),
        ],
    )
    .await
    .unwrap();
    run_ok(&h.repo, &["commit", "-m", "回归用不可用子模块"])
        .await
        .unwrap();
    let task = create(&h, Driver::Me).await;
    let first = orch.assign(me(), assign(&task)).await.unwrap();
    assert_eq!(first.state, AssignmentState::Failed);
    let worktree = orch.dirs.task(&"demo".into(), &task).join("worktrees/dev");
    assert!(worktree.join(".git").is_file());
    let (adds,setups): (i64,i64) = h.s.store.conn().query_row(
        "SELECT count(*) FILTER (WHERE kind='worktree_add' AND json_extract(data,'$.setup_required')=1),
                count(*) FILTER (WHERE kind='worktree_setup') FROM intents",[],|r|Ok((r.get(0)?,r.get(1)?)),
    ).unwrap();
    assert_eq!((adds, setups), (1, 0));
    let logs = orch.dirs.task_records(&"demo".into(), &task).join("tools");
    assert!(
        !logs
            .join(format!("setup-{}.log", first.assignment))
            .exists()
    );
    std::fs::remove_file(worktree.join(".gitmodules")).unwrap();
    orch.reset_breaker(me(), "member:demo/dev".into())
        .await
        .unwrap();
    dispatch_retry(&h, &task).await;
    wait(&h, &task, |t| t.assignments[1].session.is_some()).await;
    let second = tree(&h, &task).await.assignments[1].clone();
    assert_eq!(
        std::fs::read_to_string(logs.join(format!("setup-{}.log", second.id))).unwrap(),
        "initialized\n"
    );
    orch.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn manual_superagent_exit_suspends_until_user_recovers() {
    let h = setup(json!([{"steps":[{"type":"exit","code":9}]}]), "read").await;
    let orch = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let lead = tree(&h, &task).await.task.superagent_session.unwrap();
    orch.user_prompt(me(), lead.clone(), vec!["模拟退出".into()])
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.task.state == TaskState::WaitingForMe
            && t.attention.iter().any(|i| {
                i.kind == AttentionKind::TaskWaiting
                    && i.options
                        .iter()
                        .map(|o| o.id.as_str())
                        .eq(["recover", "cancel"])
            })
            && !h.s.host.is_running(&lead)
    })
    .await;
    let recovered = orch
        .recover_task_flow(me(), task.clone(), true)
        .await
        .unwrap();
    assert_eq!(recovered.state, TaskState::Running);
    assert_eq!(recovered.driver, Driver::Me);
    let new = recovered.superagent_session.unwrap();
    assert_ne!(new, lead);
    assert!(h.s.host.is_running(&new));
    assert!(h.s.router.events_after(&new, 0).unwrap().is_empty());
    orch.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn handover_waits_behind_user_turn_and_resets_the_active_source() {
    let h = setup(
        json!([
            {"contains":"用户轮次","steps":[{"type":"question","question":"用户轮次结束？"}]},
            {"contains":"已开启自动派发","steps":[{"type":"question","question":"交接轮次结束？"}]}
        ]),
        "read",
    )
    .await;
    let orch = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let lead = tree(&h, &task).await.task.superagent_session.unwrap();
    let source = || {
        h.s.store
            .conn()
            .query_row(
                "SELECT turn_source FROM sessions WHERE id=?",
                [banzi::store::seq_of(lead.as_str())],
                |r| r.get::<_, Option<String>>(0),
            )
            .unwrap()
    };
    orch.user_prompt(me(), lead.clone(), vec!["用户轮次".into()])
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.attention.iter().any(|i| i.title == "用户轮次结束？")
    })
    .await;
    orch.hand_over_task(
        me(),
        HandOverParams {
            task: task.clone(),
            driver: Driver::Collab,
        },
    )
    .await
    .unwrap();
    assert_eq!(source().as_deref(), Some("me"));
    assert_eq!(
        h.s.store
            .conn()
            .query_row(
                "SELECT count(*) FROM session_prompts WHERE state IN ('queued','pending')",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    for prompt in ["用户轮次结束？", "交接轮次结束？"] {
        wait(&h, &task, |t| t.attention.iter().any(|i| i.title == prompt)).await;
        if prompt.starts_with("交接") {
            assert_eq!(source().as_deref(), Some("system"));
        }
        let item = tree(&h, &task)
            .await
            .attention
            .into_iter()
            .find(|i| i.title == prompt)
            .unwrap();
        orch.answer_attention(
            me(),
            item.id,
            Answer {
                option: None,
                text: Some("是".into()),
                updated_input: None,
            },
        )
        .await
        .unwrap();
    }
    wait(&h, &task, |_| {
        h.s.router.turn_state(&lead) == banzi::router::TurnState::Idle
    })
    .await;
    assert_eq!(source(), None);
    orch.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn skill_sync_skips_running_member_and_new_worktree_uses_task_commit() {
    let h = setup(json!([]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let orch = &h.s.orchestrator;
    let config_file = orch.dirs.teams_config_dir().join("demo.toml");
    let external = h._dir.path().join("new-reference");
    std::fs::create_dir(&external).unwrap();
    let config = std::fs::read_to_string(&config_file).unwrap();
    std::fs::write(
        &config_file,
        format!("{config}\n[roots.new]\npath={external:?}\nmax_access='read'\n"),
    )
    .unwrap();
    assert!(orch.reload_config().unwrap().broken_teams.is_empty());
    let git = |args| banzi::workspace::git::run_ok(&h.repo, args);
    git(&["commit", "--allow-empty", "-m", "later"])
        .await
        .unwrap();
    let head = git(&["rev-parse", "HEAD"])
        .await
        .unwrap()
        .trim()
        .to_string();
    orch.assign(me(), assign(&task)).await.unwrap();
    let bases: String =
        h.s.store
            .conn()
            .query_row(
                "SELECT base_branches FROM tasks WHERE id=?",
                [banzi::store::seq_of(task.as_str())],
                |r| r.get(0),
            )
            .unwrap();
    let bases: Value = serde_json::from_str(&bases).unwrap();
    assert_eq!(bases.as_object().unwrap().len(), 1);
    let cwd = orch.dirs.task(&"demo".into(), &task).join("worktrees/dev");
    let actual = banzi::workspace::git::run_ok(&cwd, &["rev-parse", "HEAD"])
        .await
        .unwrap();
    assert_eq!(bases["@repo"]["commit"], actual.trim());
    assert_ne!(actual.trim(), head);
    let rows = orch
        .sync_skills(me(), &"demo".into(), Some(MemberId::superagent()))
        .await
        .unwrap();
    assert_eq!(rows[0]["status"], "skipped");
    assert_eq!(rows[0]["active"][0]["task"], task.as_str());
}

#[tokio::test]
async fn concurrent_skill_sync_waits_for_the_same_member_only() {
    use std::os::unix::fs::PermissionsExt;
    let h = setup(json!([]), "read").await;
    let orch = &h.s.orchestrator;
    let cache = h._dir.path().join("skit");
    std::fs::create_dir(&cache).unwrap();
    for version in ["older", "newer"] {
        let path = cache.join(version);
        std::fs::create_dir(&path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            format!("---\nname: demo\n---\n{version}"),
        )
        .unwrap();
        std::fs::write(
            cache.join(format!("{version}.json")),
            json!({"path": path, "content":version, "digest":version, "commit":version})
                .to_string(),
        )
        .unwrap();
    }
    let skit = cache.join("load");
    std::fs::write(
        &skit,
        r#"#!/bin/sh
set -eu
cd "$SKIT_CACHE"
if mkdir first 2>/dev/null; then
    while [ ! -f release ]; do sleep 0.02; done
    cat older.json
else
    cat newer.json
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&skit, std::fs::Permissions::from_mode(0o700)).unwrap();
    let global_path = orch.dirs.global_config();
    let global = std::fs::read_to_string(&global_path).unwrap();
    std::fs::write(
        global_path,
        format!("{global}\n[skills]\nskit={skit:?}\ncache={cache:?}\n"),
    )
    .unwrap();
    let path = orch.dirs.teams_config_dir().join("demo.toml");
    let team_config = std::fs::read_to_string(&path)
        .unwrap()
        .replace("[superagent]", "[superagent]\nskills=['demo']");
    std::fs::write(path, team_config).unwrap();
    let reload = orch.reload_config().unwrap();
    assert!(reload.ok && reload.broken_teams.is_empty());

    let team = "demo".into();
    let sync = |member| orch.sync_skills(me(), &team, Some(member));
    let mut first = Box::pin(sync(MemberId::superagent()));
    assert!(futures_util::poll!(&mut first).is_pending());
    let limit = Duration::from_secs(5);
    tokio::time::timeout(limit, async {
        while !cache.join("first").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let other = tokio::time::timeout(limit, sync("dev".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(other[0]["status"], "synced");
    let mut second = Box::pin(sync(MemberId::superagent()));
    assert!(
        tokio::time::timeout(Duration::from_millis(150), &mut second)
            .await
            .is_err()
    );
    std::fs::write(cache.join("release"), "").unwrap();
    let older = tokio::time::timeout(limit, first).await.unwrap().unwrap();
    let newer = tokio::time::timeout(limit, second).await.unwrap().unwrap();
    assert_eq!(older[0]["changes"]["added"], json!(["demo"]));
    assert_eq!(newer[0]["changes"]["updated"], json!(["demo"]));
    let manifest = orch
        .dirs
        .member_skills(&team, &MemberId::superagent())
        .join("current/.manifest.json");
    let installed: Value = serde_json::from_slice(&std::fs::read(manifest).unwrap()).unwrap();
    assert_eq!(installed["skills"][0]["commit"], "newer");
}

#[tokio::test]
async fn skill_sync_prefers_project_then_fetches_missing_names_from_skit() {
    use std::os::unix::fs::PermissionsExt;
    let h = setup(json!([]), "worktree").await;
    let orch = &h.s.orchestrator;
    let dirs = &orch.dirs;
    let team = TeamId::from("demo");
    let meta = dirs.team_meta(&team);
    let project = meta.join("skills/one");
    let remote = h._dir.path().join("two");
    for (name, path) in [("one", &project), ("two", &remote)] {
        std::fs::create_dir_all(path).unwrap();
        std::fs::write(
            path.join("SKILL.md"),
            format!("---\nname: {name}\n---\n{name}"),
        )
        .unwrap();
    }
    let response =
        json!({"name":"two","content":"two","path":remote,"digest":"two","commit":"skit-version"});
    let skit = h._dir.path().join("mock-skit");
    std::fs::write(&skit,format!("#!/bin/sh\ncase \"$1:$2\" in\nsearch:) echo '{{\"skills\":[{{\"name\":\"one\",\"description\":\"skit 同名技能\"}},{{\"name\":\"two\"}}]}}';;\nload:two) echo '{response}';;\n*) exit 1;;\nesac\n")).unwrap();
    std::fs::set_permissions(&skit, std::fs::Permissions::from_mode(0o700)).unwrap();
    let global = dirs.global_config();
    let text = std::fs::read_to_string(&global).unwrap();
    std::fs::write(global, format!("{text}\n[skills]\nskit={skit:?}\n")).unwrap();
    let config = dirs.teams_config_dir().join("demo.toml");
    let text = std::fs::read_to_string(&config)
        .unwrap()
        .replace("id='dev'", "id='dev'\nskills=['one','two']");
    std::fs::write(config, text).unwrap();
    assert!(orch.reload_config().unwrap().broken_teams.is_empty());
    let member = MemberId::from("dev");
    let catalog = orch.skill_catalog(&team, &member).await.unwrap();
    assert_eq!(catalog["items"].as_array().unwrap().len(), 2);
    assert_eq!(catalog["items"][0]["name"], "one");
    assert_eq!(catalog["items"][0]["description"], "");
    let result = orch
        .sync_skills(me(), &team, Some(member.clone()))
        .await
        .unwrap();
    assert_eq!(result[0]["status"], "synced", "{result:?}");
    let published = dirs.member_skills(&team, &member).join("current");
    assert_eq!(
        std::fs::read(published.join("one/SKILL.md")).unwrap(),
        std::fs::read(project.join("SKILL.md")).unwrap()
    );
    assert_eq!(
        std::fs::read(published.join("two/SKILL.md")).unwrap(),
        std::fs::read(remote.join("SKILL.md")).unwrap()
    );
    assert!(!dirs.team_repo(&team).join("skills/one/SKILL.md").exists());
}

#[tokio::test]
async fn delegation_links_the_report_and_hands_off_the_declared_file() {
    let h = setup(
        json!([{"steps":[{"type":"tool","name":"request_delegate","arguments":{
        "summary":"审阅接口","brief":"检查返回格式","done_criteria":"提交报告"
    }}]}, {"steps":[]}]),
        "read",
    )
    .await;
    let dirs = &h.s.orchestrator.dirs;
    let global = std::fs::read_to_string(dirs.global_config()).unwrap();
    std::fs::write(dirs.global_config(),format!("{global}\n[engines.reviewer]\nadapter='fake'\nscript='reviewer.json'\n[agents.reviewer]\nengine='reviewer'\n")).unwrap();
    std::fs::write(
        dirs.config.join("reviewer.json"),
        json!({"version":2,"turns":[{"steps":[{"type":"wait"}]},{"steps":[]}]}).to_string(),
    )
    .unwrap();
    let team = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let conf = std::fs::read_to_string(&team)
        .unwrap()
        .replace("max_workers=1", "max_workers=3")
        + "
[[members]]
id='reviewer'
agent='reviewer'
description='独立审查'
workdir='src'
mode='read'
";
    std::fs::write(team, conf).unwrap();
    h.s.config.reload().unwrap();
    let task = create(&h, Driver::Me).await;
    let orch = &h.s.orchestrator;
    orch.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.capability_requests.len() == 1 && t.assignments[0].state == AssignmentState::Waiting
    })
    .await;
    let initial = tree(&h, &task).await;
    let request = initial.capability_requests[0].id.as_str();
    let mut worker = assign(&task);
    worker.member = "reviewer".into();
    worker.request = Some(request.into());
    worker.idempotency_key = Some("review".into());
    let assigned = orch.assign(me(), worker.clone()).await.unwrap().assignment;
    assert_eq!(
        assigned,
        orch.assign(me(), worker.clone()).await.unwrap().assignment
    );
    worker.brief = "不同的分派".into();
    assert!(orch.assign(me(), worker).await.is_err());
    let mut downstream = assign(&task);
    downstream.member = "reviewer".into();
    downstream.brief = "查阅任务产物 artifacts/result.md".into();
    let child = orch.assign(me(), downstream).await.unwrap().assignment;
    assert_eq!(
        orch.get_result(
            me(),
            AssignmentRef {
                assignment: child.clone()
            }
        )
        .await
        .unwrap()
        .state,
        AssignmentState::Queued
    );
    wait(&h, &task, |t| t.assignments[1].session.is_some()).await;
    let session = tree(&h, &task).await.assignments[1]
        .session
        .clone()
        .unwrap();
    assert!(
        h.s.tools
            .call(&session, "request_delegate", json!({}))
            .await
            .is_err()
    );
    for status in ["progress", "done"] {
        assert!(
            h.s.tools
                .call(
                    &session,
                    "report_task",
                    json!({"status":status,"summary":"缺少关联"})
                )
                .await
                .is_err()
        );
    }
    h.s.tools
        .call(
            &session,
            "report_task",
            json!({"status":"progress","summary":"已开始","request_id":request}),
        )
        .await
        .unwrap();
    let path = orch
        .dirs
        .task(&"demo".into(), &task)
        .join("artifacts")
        .join("result.md");
    std::fs::write(&path, "通过").unwrap();
    h.s.tools.call(&session,"report_task",json!({"status":"done","summary":"通过","request_id":request,"artifacts":["result.md"]})).await.unwrap();
    assert_eq!(
        tree(&h, &task).await.capability_requests[0].state,
        CapabilityRequestState::Done
    );
    h.s.router.cancel(&session).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments
            .iter()
            .any(|a| a.id == child && a.session.is_some())
    })
    .await;
    let info = orch
        .get_result(me(), AssignmentRef { assignment: child })
        .await
        .unwrap();
    let history = h.s.router.events_after(&info.session.unwrap(), 0).unwrap();
    assert!(history.iter().any(|e|matches!(&e.event,banzi::event::EventPayload::UserMessage{text,..} if text.contains("artifacts/result.md"))));
}

#[tokio::test]
async fn ambiguous_delivery_survives_recovery_until_a_user_reviews_it() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "read").await;
    let orch = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let a = orch.assign(me(), assign(&task)).await.unwrap().assignment;
    let msg = SendMessageParams {
        assignment: a.clone(),
        content: "补充说明".into(),
        idempotency_key: Some("note".into()),
    };
    let queued = orch.send_message(me(), msg.clone()).await.unwrap();
    assert_eq!(queued, orch.send_message(me(), msg.clone()).await.unwrap());
    let mut conflicting = msg.clone();
    conflicting.content = "不同消息".into();
    assert!(orch.send_message(me(), conflicting).await.is_err());
    let before = tree(&h, &task).await;
    let sent = before
        .deliveries
        .iter()
        .find(|d| d.assignment_id.as_ref() == Some(&a) && d.state == "in_flight")
        .unwrap()
        .delivery_id
        .clone();
    banzi::orchestrator::recovery::recover_on_start(orch)
        .await
        .unwrap();
    let after = tree(&h, &task).await;
    assert!(
        after
            .deliveries
            .iter()
            .any(|d| d.delivery_id == sent && d.state == "uncertain")
    );
    assert!(
        after
            .deliveries
            .iter()
            .any(|d| d.delivery_id == queued && d.state == "fenced")
    );
    orch.review_delivery(
        me(),
        ReviewDeliveryParams {
            task: task.clone(),
            delivery_id: sent.clone(),
            decision: DeliveryDecision::Delivered,
            reason: "已从执行记录核实".into(),
        },
    )
    .await
    .unwrap();
    assert!(
        tree(&h, &task)
            .await
            .deliveries
            .iter()
            .any(|d| d.delivery_id == sent && d.state == "acknowledged")
    );
    assert_eq!(queued, orch.send_message(me(), msg).await.unwrap());
}

#[tokio::test]
async fn manual_retry_preserves_the_original_delivery_and_records_the_reviewer() {
    let h = setup(
        json!([{"steps":[{"type":"wait"}]}, {"steps":[{"type":"wait"}]}]),
        "read",
    )
    .await;
    let task = create(&h, Driver::Me).await;
    let orch = &h.s.orchestrator;
    let assignment = orch.assign(me(), assign(&task)).await.unwrap().assignment;
    let first = tree(&h, &task)
        .await
        .deliveries
        .into_iter()
        .find(|d| d.assignment_id.as_ref() == Some(&assignment))
        .unwrap();
    h.s.router.cancel(&first.session_id).await.unwrap();
    wait(&h, &task, |t| {
        t.deliveries
            .iter()
            .any(|d| d.delivery_id == first.delivery_id && d.state == "uncertain")
    })
    .await;
    let review = |decision| ReviewDeliveryParams {
        task: task.clone(),
        delivery_id: first.delivery_id.clone(),
        decision,
        reason: "已核对成员记录".into(),
    };
    assert!(
        orch.review_delivery(me(), review(DeliveryDecision::Retry))
            .await
            .is_err()
    );
    orch.review_delivery(me(), review(DeliveryDecision::Undelivered))
        .await
        .unwrap();
    let retried = orch
        .review_delivery(me(), review(DeliveryDecision::Retry))
        .await
        .unwrap();
    assert_ne!(retried, first.delivery_id);
    assert!(
        orch.review_delivery(me(), review(DeliveryDecision::Retry))
            .await
            .is_err()
    );
    let deliveries = tree(&h, &task).await.deliveries;
    assert!(
        deliveries
            .iter()
            .any(|d| d.delivery_id == first.delivery_id && d.state == "fenced" && !d.retry_allowed)
    );
    assert!(
        deliveries
            .iter()
            .any(|d| d.delivery_id == retried && d.retry_of.as_ref() == Some(&first.delivery_id))
    );
    let events = banzi::records::trace::task_trace(&orch.store, &task)
        .unwrap()
        .entries;
    assert!(events.iter().any(|e| e.actor == "me"
        && e.data["delivery_id"] == first.delivery_id
        && e.data["reason"] == "已核对成员记录"));
}

#[tokio::test]
async fn member_reopen_waits_for_all_assignments_and_keeps_the_worktree() {
    use banzi::router::SessionStatus;

    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let orch = &h.s.orchestrator;
    let first = create(&h, Driver::Me).await;
    let second = create(&h, Driver::Me).await;
    let current = orch.assign(me(), assign(&first)).await.unwrap();
    let queued = orch.assign(me(), assign(&second)).await.unwrap();
    assert_ne!(current.assignment, queued.assignment);
    assert_eq!(current.state, AssignmentState::Running);
    assert_eq!(queued.state, AssignmentState::Queued);
    let info = tree(&h, &first).await.assignments[0].clone();
    let session = info.session.clone().unwrap();
    let generation = || {
        h.s.store
            .conn()
            .query_row(
                "SELECT generation FROM sessions WHERE id=?",
                [banzi::store::seq_of(session.as_str())],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
    };
    let original_generation = generation();
    let port = h.s.host.port_slot(&session).unwrap();
    assert!(h.s.router.get_session(&session).unwrap().reopen_blocked);
    assert!(
        orch.change_member_session(me(), session.clone(), true)
            .await
            .unwrap_err()
            .to_string()
            .contains("未结束的分派")
    );
    assert_eq!(generation(), original_generation);
    assert!(h.s.host.is_running(&session));

    orch.report(
        Caller::Member {
            task: first.clone(),
            session: session.clone(),
            assignment: info.id,
        },
        ReportParams {
            request_id: None,
            status: ReportStatus::Done,
            summary: "完成".into(),
            result: Value::Null,
            artifacts: vec![],
        },
    )
    .await
    .unwrap();
    // Fake 仍在本轮，另一个任务的排队分派也必须阻止重开。
    assert_eq!(
        tree(&h, &second).await.assignments[0].state,
        AssignmentState::Queued
    );
    assert!(
        orch.change_member_session(me(), session.clone(), true)
            .await
            .is_err()
    );
    orch.cancel_assignment(
        me(),
        AssignmentRef {
            assignment: queued.assignment,
        },
    )
    .await
    .unwrap();

    h.s.router.cancel(&session).await.unwrap();
    wait(&h, &first, |t| {
        t.sessions
            .iter()
            .find(|s| s.id == session)
            .is_some_and(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    let cwd = h.s.router.get_session(&session).unwrap().cwd;
    let dirty = cwd.join("draft.txt");
    let scratch = orch
        .dirs
        .task(&"demo".into(), &first)
        .join("scratch/dev/draft.md");
    std::fs::write(&scratch, "草稿").unwrap();
    std::fs::write(&dirty, "尚未提交").unwrap();
    let branch = banzi::workspace::git::current_branch(&cwd).await.unwrap();
    assert_eq!(branch, format!("banzi/demo/{first}/dev"));
    let next = orch
        .change_member_session(me(), session.clone(), true)
        .await
        .unwrap();
    assert_ne!(next.id, session);
    assert_eq!(h.s.host.port_slot(&next.id).unwrap(), port);
    assert_eq!(std::fs::read_to_string(scratch).unwrap(), "草稿");
    assert_eq!(next.cwd, cwd);
    assert_eq!(
        banzi::workspace::git::current_branch(&cwd).await.unwrap(),
        branch
    );
    assert_eq!(std::fs::read_to_string(dirty).unwrap(), "尚未提交");
    assert_eq!(generation(), original_generation + 1);
    assert_eq!(
        h.s.router.get_session(&session).unwrap().status,
        SessionStatus::Closed
    );
    assert!(
        !h.s.router
            .history(&session, None, 50)
            .unwrap()
            .entries
            .is_empty()
    );
    assert!(
        h.s.router
            .history(&next.id, None, 50)
            .unwrap()
            .entries
            .is_empty()
    );
    assert_eq!(
        h.s.host
            .instances()
            .iter()
            .filter(|i| i.instance.member.as_str() == "dev")
            .count(),
        1
    );
}

async fn prepare_two(h: &Harness, task: &TaskId, second: &str) -> [AssignmentId; 2] {
    let first = h.s.orchestrator.assign(me(), assign(task)).await.unwrap();
    let mut next = assign(task);
    next.member = second.into();
    let second = h.s.orchestrator.assign(me(), next).await.unwrap();
    [first.assignment, second.assignment]
}

async fn commit_all(h: &Harness, aid: &AssignmentId) {
    let o = &h.s.orchestrator;
    let selection = WorktreeSelection {
        assignment: aid.clone(),
        paths: vec![],
    };
    let changes = o.worktree_changes(me(), selection).await.unwrap();
    let paths: Vec<String> = changes["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().into())
        .collect();
    if paths.is_empty() {
        return;
    }
    let selected = o
        .worktree_changes(
            me(),
            WorktreeSelection {
                assignment: aid.clone(),
                paths: paths.clone(),
            },
        )
        .await
        .unwrap();
    o.commit_worktree(
        me(),
        CommitWorktree {
            assignment: aid.clone(),
            paths,
            message: "Commit test changes".into(),
            preview: selected["preview"].as_str().unwrap().into(),
            verification: None,
        },
    )
    .await
    .unwrap();
}

async fn dispatch_requests(
    h: &Harness,
    task: &TaskId,
    selected: &[(&CapabilityRequestId, &str)],
) {
    for (request, member) in selected {
        h.s.orchestrator.dispatch_card(me(), DispatchCardParams {
            task: task.clone(), member: (*member).into(), request_id: Some((*request).clone()),
            brief: None, done_criteria: None,
        }).await.unwrap();
    }
}

async fn dispatch_retry(h: &Harness, task: &TaskId) {
    h.s.orchestrator.assign(me(), assign(task)).await.unwrap();
}

#[tokio::test]
async fn member_waits_across_demands_reject_only_the_closing_edge() {
    let requesting = |brief: &str| json!([{"steps":[{"type":"tool","name":"request_delegate","arguments":{"summary":brief,"brief":brief,"done_criteria":"提交结果"}}]}]);
    let h = capability_harness(requesting("甲需要乙协助")).await;
    std::fs::write(
        h.s.orchestrator.dirs.config.join("builder.json"),
        json!({"version":2,"turns":requesting("乙需要甲协助")}).to_string(),
    )
    .unwrap();
    let task_a = create(&h, Driver::Me).await;
    let task_b = create(&h, Driver::Me).await;
    let mut pa = assign(&task_a);
    pa.member = "dev".into();
    let mut pb = assign(&task_b);
    pb.member = "backup".into();
    let a = h.s.orchestrator.assign(me(), pa).await.unwrap().assignment;
    let b = h.s.orchestrator.assign(me(), pb).await.unwrap().assignment;
    for task in [&task_a, &task_b] {
        wait(&h, task, |t| {
            t.assignments[0].state == AssignmentState::Waiting && t.capability_requests.len() == 1
        })
        .await;
    }
    let req_a = tree(&h, &task_a).await.capability_requests[0].id.clone();
    let req_b = tree(&h, &task_b).await.capability_requests[0].id.clone();
    let mut delegate = assign(&task_a);
    delegate.request = Some(req_a);
    delegate.member = "backup".into();
    h.s.orchestrator.assign(me(), delegate).await.unwrap();
    let mut delegate = assign(&task_b);
    delegate.request = Some(req_b);
    let err =
        h.s.orchestrator
            .assign(me(), delegate)
            .await
            .unwrap_err()
            .to_string();
    assert!(
        err.contains("等待闭环") && err.contains(a.as_str()) && err.contains(b.as_str()),
        "{err}"
    );
    assert_eq!(tree(&h, &task_b).await.assignments.len(), 1);
    h.s.orchestrator.cancel_task(me(), task_a).await.unwrap();
    h.s.orchestrator.cancel_task(me(), task_b).await.unwrap();
}

#[tokio::test]
async fn direct_review_then_continue_in_the_original_worktree() {
    let turn = json!({"contains":"开发测试","steps":[{"type":"tool","name":"report_task","arguments":{"status":"done","summary":"交付","result":{"ok":true}}}]});
    let h = setup(json!([turn, turn]), "worktree").await;
    add_test_member(&h, "reader", "worktree");
    let task = create(&h, Driver::Me).await;
    let mut first = assign(&task);
    first.brief = "实现".into();
    first.result_format = Some(r#"{"type":"object","required":["ok"]}"#.into());
    let first = h.s.orchestrator.assign(me(), first).await.unwrap().assignment;
    wait(&h, &task, |t| t.assignments[0].state == AssignmentState::Done).await;
    let mut review = assign(&task);
    review.member = "reader".into();
    review.review_of = Some(vec![first.clone()]);
    h.s.orchestrator.assign(me(), review).await.unwrap();
    wait(&h, &task, |t| t.assignments[1].state == AssignmentState::Done).await;
    let mut followup = assign(&task);
    followup.continue_of = Some(first);
    h.s.orchestrator.assign(me(), followup).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments.len() == 3
            && t.assignments
                .iter()
                .all(|a| a.state == AssignmentState::Done)
    })
    .await;
    let t = tree(&h, &task).await;
    let [first, review, last] = t.assignments.as_slice() else {
        panic!("应有三次执行")
    };
    assert_eq!(last.continue_of.as_ref(), Some(&first.id));
    assert_eq!(first.member, last.member);
    assert_eq!(first.branch, last.branch);
    assert_eq!(first.cwd, last.cwd);
    assert_ne!(review.cwd, first.cwd);
    h.s.orchestrator
        .merge(
            me(),
            MergeParams {
                task: Some(task.clone()),
                members: vec![],
            },
        )
        .await
        .unwrap();
    assert!(tree(&h, &task).await.assignments.iter().all(|a| a.merged));
}

#[tokio::test]
async fn invalid_result_keeps_the_assignment_open_for_correction() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let mut p = assign(&task);
    p.result_format = Some(r#"{"type":"object","required":["answer"]}"#.into());
    let assignment = h.s.orchestrator.assign(me(), p).await.unwrap().assignment;
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    let caller = Caller::Member {
        session,
        task: task.clone(),
        assignment,
    };
    let report = |value: Value| {
        serde_json::from_value(json!({"status":"done","summary":"交付","result":value})).unwrap()
    };
    let error =
        h.s.orchestrator
            .report(caller.clone(), report(json!({})))
            .await
            .unwrap_err();
    assert!(error.to_string().contains("answer"));
    assert_eq!(
        tree(&h, &task).await.assignments[0].state,
        AssignmentState::Running
    );
    h.s.orchestrator
        .report(caller, report(json!({"answer":42})))
        .await
        .unwrap();
    assert_eq!(
        tree(&h, &task).await.assignments[0].state,
        AssignmentState::Done
    );
}

#[tokio::test]
async fn memory_card_revalidates_role_and_keeps_original_task_and_history() {
    let h = setup(json!([]), "read").await;
    let path = h.s.orchestrator.dirs.teams_config_dir().join("demo.toml");
    let original = std::fs::read_to_string(&path).unwrap();
    let configured =
        format!("{original}\n[[members]]\nid='curator'\nagent='dev'\nrole='memory_curator'\ndescription='错误的分派职责'\n");
    std::fs::write(&path, &configured).unwrap();
    h.s.config.reload().unwrap();
    let prompt = h.s.orchestrator.preview_prompt(&"demo".into(), &"curator".into()).unwrap();
    assert!(prompt.contains("只读记忆管理员"));
    assert!(!prompt.contains("错误的分派职责"));
    let task = create(&h, Driver::Me).await;
    assert!(h.s.orchestrator.extract_memory(me(), &task).is_err());
    h.s.orchestrator
        .cancel_task(me(), task.clone())
        .await
        .unwrap();
    h.s.orchestrator.extract_memory(me(), &task).unwrap();
    std::fs::write(&path, &original).unwrap();
    h.s.config.reload().unwrap();
    h.s.orchestrator.maintain().await.unwrap();
    let failed = tree(&h, &task).await;
    assert_eq!(failed.task.state, TaskState::Cancelled);
    let old = failed.board.published.last().unwrap();
    assert_eq!(old.curation_state.as_deref(), Some("failed"));
    assert!(old.curation_session.is_none());
    std::fs::write(&path, configured).unwrap();
    h.s.config.reload().unwrap();
    h.s.orchestrator.extract_memory(me(), &task).unwrap();
    let again = tree(&h, &task).await;
    assert_eq!(again.board.history.last().unwrap().version, old.version);
    assert_eq!(
        again.board.published.last().unwrap().version,
        old.version + 1
    );
    assert_eq!(again.task.state, TaskState::Cancelled);
}

#[tokio::test]
async fn failed_branch() {
    let h = setup(json!([{"steps":[]},{"steps":[]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let orch = &h.s.orchestrator;

    let ids = prepare_two(&h, &task, "dev").await;
    for (index, status) in [ReportStatus::Done, ReportStatus::Failed]
        .into_iter()
        .enumerate()
    {
        let a = &ids[index];

        wait(&h, &task, |t| {
            t.assignments[index].state == AssignmentState::Running
        })
        .await;
        let t = tree(&h, &task).await;
        let info = &t.assignments[index];
        let session = info.session.clone().unwrap();
        std::fs::write(
            std::path::Path::new(info.cwd.as_ref().unwrap()).join(format!("change-{index}.txt")),
            "修改",
        )
        .unwrap();
        orch.report(
            Caller::Member {
                task: task.clone(),
                assignment: a.clone(),
                session,
            },
            ReportParams {
                request_id: None,
                status,
                summary: format!("变更 {index}"),
                result: Value::Null,
                artifacts: vec![],
            },
        )
        .await
        .unwrap();
    }
    let tree_before = tree(&h, &task).await;
    wait(&h, &task, |t| {
        t.sessions
            .iter()
            .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    commit_all(&h, &ids[1]).await;
    let path = std::path::PathBuf::from(tree_before.assignments[0].cwd.as_ref().unwrap());
    assert_eq!(
        tree_before.assignments[1].cwd,
        tree_before.assignments[0].cwd
    );
    assert!(orch.cleanup_worktrees(me(), task.clone()).await.is_err());
    orch.fail(
        me(),
        FailParams {
            task: Some(task.clone()),
            reason: "保留过程".into(),
        },
    )
    .await
    .unwrap();
    assert!(path.join("change-1.txt").is_file());
    orch.merge(
        me(),
        MergeParams {
            task: Some(task.clone()),
            members: vec![],
        },
    )
    .await
    .unwrap();
    assert!(h.repo.join("change-0.txt").exists() && h.repo.join("change-1.txt").exists());
    assert!(tree(&h, &task).await.assignments.iter().all(|a| a.merged));
    std::fs::write(path.join("keep"), "未提交").unwrap();
    assert!(orch.cleanup_worktrees(me(), task.clone()).await.is_err());
    assert!(path.join("keep").exists());
    std::fs::remove_file(path.join("keep")).unwrap();
    orch.cleanup_worktrees(me(), task.clone()).await.unwrap();
    assert!(!path.exists());
    assert_eq!(tree(&h, &task).await.assignments.len(), 2);
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn terminal_transition_races_with_assignment() {
    for action in ["finish", "fail", "cancel"] {
        let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
        let task = create(&h, Driver::Me).await;
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let s = h.s.clone();
        let other = task.clone();
        let ready = gate.clone();
        let submit = tokio::spawn(async move {
            ready.wait().await;
            s.orchestrator.assign(me(), assign(&other)).await
        });
        gate.wait().await;
        let orch = &h.s.orchestrator;
        let end = match action {
            "finish" => {
                orch.finish(
                    me(),
                    FinishParams {
                        task: Some(task.clone()),
                        summary: "结束".into(),
                    },
                )
                .await
            }
            "fail" => {
                orch.fail(
                    me(),
                    FailParams {
                        task: Some(task.clone()),
                        reason: "结束".into(),
                    },
                )
                .await
            }
            _ => orch.cancel_task(me(), task.clone()).await,
        };
        let submitted = submit.await.unwrap();
        if action == "cancel" {
            end.unwrap();
        } else if submitted.is_ok() {
            assert!(end.is_err());
            orch.cancel_task(me(), task.clone()).await.unwrap();
        } else {
            end.unwrap();
        }
        let t = tree(&h, &task).await;
        assert!(t.task.state.is_terminal());
        assert!(t.assignments.iter().all(|a| a.state.is_terminal()));
        assert!(orch.assign(me(), assign(&task)).await.is_err());
    }
}

#[tokio::test]
async fn restart_holds_new_tasks_even_with_auto_resume() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let dirs = h.s.orchestrator.dirs.clone();
    let global = dirs.global_config();
    let team = dirs.teams_config_dir().join("demo.toml");
    let config = std::fs::read_to_string(&global).unwrap();
    std::fs::write(global, format!("{config}\n[recovery]\nauto_resume=true\n")).unwrap();
    let config = std::fs::read_to_string(&team)
        .unwrap()
        .replace("max_workers=1", "max_workers=1\nmax_concurrent_tasks=1");
    std::fs::write(team, config).unwrap();
    h.s.config.reload().unwrap();
    let first = create(&h, Driver::Me).await;
    let second = create(&h, Driver::Me).await;
    assert_eq!(tree(&h, &second).await.task.state, TaskState::New);
    let s = banzi::daemon::build(
        dirs.clone(),
        h.s.config.clone(),
        Store::open(&dirs.sqlite()).unwrap(),
    );
    let orch = &s.orchestrator;
    assert_eq!(
        banzi::orchestrator::recovery::recover_on_start(orch)
            .await
            .unwrap(),
        2
    );
    orch.schedule().await.unwrap();
    for task in [first.clone(), second.clone()] {
        assert_eq!(
            orch.status(me(), TaskRef { task })
                .await
                .unwrap()
                .task
                .state,
            TaskState::WaitingForMe
        );
    }
    assert_eq!(s.host.running_count(), 0);
    orch.cancel_task(me(), first).await.unwrap();
    assert_eq!(s.host.running_count(), 0);
    assert_eq!(
        orch.recover_task(me(), second.clone()).await.unwrap().state,
        TaskState::Running
    );
    orch.cancel_task(me(), second).await.unwrap();
}

#[tokio::test]
async fn terminal_merge_stops_at_failed_check_without_reopening_task() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    add_test_member(&h, "peer", "worktree");
    let orch = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let ids = prepare_two(&h, &task, "peer").await;
    for (member, aid) in ["dev", "peer"].into_iter().zip(ids.iter()) {
        wait(&h, &task, |t| {
            t.assignments
                .iter()
                .any(|row| &row.id == aid && row.state == AssignmentState::Running)
        })
        .await;
        let t = tree(&h, &task).await;
        let row = t.assignments.iter().find(|row| &row.id == aid).unwrap();
        std::fs::write(
            std::path::Path::new(row.cwd.as_ref().unwrap()).join(member),
            "修改",
        )
        .unwrap();
        orch.report(
            Caller::Member {
                task: task.clone(),
                assignment: aid.clone(),
                session: row.session.clone().unwrap(),
            },
            ReportParams {
                request_id: None,
                status: ReportStatus::Done,
                summary: member.into(),
                result: Value::Null,
                artifacts: vec![],
            },
        )
        .await
        .unwrap();
    }
    wait(&h, &task, |t| {
        t.sessions
            .iter()
            .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    for aid in &ids {
        commit_all(&h, aid).await;
    }
    orch.finish(
        me(),
        FinishParams {
            task: Some(task.clone()),
            summary: "结束后合并".into(),
        },
    )
    .await
    .unwrap();
    let path = orch.dirs.teams_config_dir().join("demo.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let set_check = |config: &mut toml::Value, command: &str| {
        config["repo"]["commands"]
            .as_table_mut()
            .unwrap()
            .insert("check".into(), toml::Value::String(command.into()));
        std::fs::write(&path, toml::to_string(config).unwrap()).unwrap();
        assert!(h.s.config.reload().unwrap().broken_teams.is_empty());
    };
    let request = MergeParams {
        task: Some(task.clone()),
        members: vec!["peer".into(), "peer".into(), "dev".into()],
    };
    set_check(&mut config, "false");
    for _ in 0..2 {
        assert!(
            orch.merge(me(), request.clone())
                .await
                .unwrap_err()
                .to_string()
                .contains("CheckFailed")
        );
        assert!(h.repo.join("peer").exists());
        assert!(!h.repo.join("dev").exists());
        let t = tree(&h, &task).await;
        assert_eq!(t.task.state, TaskState::Done);
        assert!(t.assignments.iter().all(|a| !a.merged));
    }
    set_check(&mut config, "true");
    orch.merge(me(), request).await.unwrap();
    assert!(tree(&h, &task).await.assignments.iter().all(|a| a.merged));
    assert!(h.repo.join("dev").exists());
}

async fn restart_services(h: &Harness) -> Arc<Services> {
    let dirs = h.s.orchestrator.dirs.clone();
    let s = banzi::daemon::build(
        dirs.clone(),
        h.s.config.clone(),
        Store::open(&dirs.sqlite()).unwrap(),
    );
    banzi::orchestrator::recovery::recover_on_start(&s.orchestrator)
        .await
        .unwrap();
    s
}
async fn stop_requester(h: &Harness, task: &TaskId) {
    let t = tree(h, task).await;
    h.s.host
        .stop(t.assignments[0].session.as_ref().unwrap())
        .await
        .unwrap();
    wait(h, task, |t| {
        t.assignments[0].state == AssignmentState::Interrupted
    })
    .await;
}
#[tokio::test]
async fn revision_question_after_restart() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Superagent).await;
    let o = &h.s.orchestrator;
    h.s.router
        .cancel(
            tree(&h, &task)
                .await
                .task
                .superagent_session
                .as_ref()
                .unwrap(),
        )
        .await
        .unwrap();
    wait(&h, &task, |t| t.board.edit_blocked.is_none()).await;
    prepare_two(&h, &task, "dev").await;
    let lead = tree(&h, &task).await.task.superagent_session.unwrap();
    let q = o
        .ask_me(
            Caller::Superagent {
                task: task.clone(),
                session: lead,
            },
            AskMeParams {
                task: Some(task.clone()),
                question: "方向".into(),
                context: None,
            },
        )
        .await
        .unwrap();
    let s = restart_services(&h).await;
    let o = &s.orchestrator;
    let r = o
        .answer_attention(
            me(),
            q,
            Answer {
                option: None,
                text: Some("向前".into()),
                updated_input: None,
            },
        )
        .await;
    r.unwrap();
    o.schedule().await.unwrap();
    let t = o
        .status(me(), TaskRef { task: task.clone() })
        .await
        .unwrap();
    assert!(t.task.recovery_pending);
    assert_eq!(t.task.state, TaskState::WaitingForMe);
    assert_eq!(t.assignments[0].state, AssignmentState::Interrupted);
    assert_eq!(t.assignments[1].state, AssignmentState::Queued);
    let new = o.assign(me(), assign(&task)).await.unwrap();
    assert_eq!(new.state, AssignmentState::Queued);
    assert_eq!(s.host.running_count(), 0);
    o.recover_task_flow(me(), task.clone(), true).await.unwrap();
    assert!(
        !o.status(me(), TaskRef { task })
            .await
            .unwrap()
            .task
            .recovery_pending
    );
    assert_eq!(
        s.store
            .conn()
            .query_row(
                "SELECT count(*) FROM session_prompts WHERE prompt LIKE '%向前%'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
}
async fn interrupted_with_running_helper() -> (Harness, TaskId) {
    let h = capability_harness(json!([{"steps":[build_request("B")]}])).await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Waiting
    })
    .await;
    let t = tree(&h, &task).await;
    let mut p = assign(&task);
    p.request = Some(t.capability_requests[0].id.clone());
    p.member = "builder".into();
    std::fs::write(
        o.dirs.config.join("builder.json"),
        json!({"version":2,"turns":[{"steps":[{"type":"wait"}]}]}).to_string(),
    )
    .unwrap();
    dispatch_requests(&h, &task, &[(p.request.as_ref().unwrap(), "builder")]).await;
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[1].state, AssignmentState::Running);
    stop_requester(&h, &task).await;
    o.schedule().await.unwrap();
    (h, task)
}

#[tokio::test]
async fn revision_interrupted_requester() {
    let (h, task) = interrupted_with_running_helper().await;
    let o = &h.s.orchestrator;
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[0].state, AssignmentState::Interrupted);
    assert_eq!(t.assignments[1].state, AssignmentState::Running);
    assert_eq!(
        t.capability_requests[0].state,
        CapabilityRequestState::Assigned
    );
    o.report(Caller::Member{task:task.clone(),assignment:t.assignments[1].id.clone(),session:t.assignments[1].session.clone().unwrap()},serde_json::from_value(json!({"status":"done","summary":"构建结束","request_id":t.capability_requests[0].id,"result":{"ok":true}})).unwrap()).await.unwrap();
    o.schedule().await.unwrap();
    assert!(
        !h.s.store
            .conn()
            .query_row("SELECT delivered FROM capability_requests", [], |r| r
                .get::<_, bool>(0))
            .unwrap()
    );
    o.recover_task_flow(me(), task.clone(), true).await.unwrap();
    let t = tree(&h, &task).await;
    assert_eq!(
        t.assignments[0].state,
        AssignmentState::Waiting,
        "{:?}",
        t.assignments[0].wait_reason
    );
    o.schedule().await.unwrap();
    assert!(
        h.s.store
            .conn()
            .query_row("SELECT delivered FROM capability_requests", [], |r| r
                .get::<_, bool>(0))
            .unwrap()
    );
}
#[tokio::test]
async fn revision_taskwaiting_early_resolve() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let _task = create(&h, Driver::Me).await;
    let s = restart_services(&h).await;
    let o = &s.orchestrator;
    let item = s
        .router
        .attention
        .open_items()
        .unwrap()
        .into_iter()
        .find(|i| i.kind == AttentionKind::TaskWaiting)
        .unwrap();
    let r = o
        .answer_attention(
            me(),
            item.id.clone(),
            Answer {
                option: Some("recover".into()),
                text: None,
                updated_input: None,
            },
        )
        .await;
    assert!(r.is_err());
    let updated = s.router.attention.get(&item.id).unwrap();
    assert!(updated.resolution.is_none());
    assert!(updated.options.iter().any(|o| o.id == "recover_fresh"));
    assert_eq!(updated.payload["processing"], false);
    let answer = Answer {
        option: Some("recover_fresh".into()),
        text: None,
        updated_input: None,
    };
    let (a, b) = tokio::join!(
        o.answer_attention(me(), item.id.clone(), answer.clone()),
        o.answer_attention(me(), item.id.clone(), answer)
    );
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    assert!(
        s.router
            .attention
            .get(&item.id)
            .unwrap()
            .resolution
            .is_some()
    );
}
#[tokio::test]
async fn revision_ignored_files() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let a = o.assign(me(), assign(&task)).await.unwrap();
    let t = tree(&h, &task).await;
    let cwd = std::path::PathBuf::from(t.assignments[0].cwd.as_ref().unwrap());
    std::fs::write(cwd.join(".gitignore"), "local-note.txt\n").unwrap();
    std::fs::write(cwd.join("local-note.txt"), "样例").unwrap();
    o.report(
        Caller::Member {
            task: task.clone(),
            assignment: a.assignment,
            session: t.assignments[0].session.clone().unwrap(),
        },
        serde_json::from_value(json!({"status":"done","summary":"结果"})).unwrap(),
    )
    .await
    .unwrap();
    h.s.router
        .cancel(
            tree(&h, &task).await.assignments[0]
                .session
                .as_ref()
                .unwrap(),
        )
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.sessions
            .iter()
            .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    let id = tree(&h, &task).await.assignments[0].id.clone();
    commit_all(&h, &id).await;
    o.finish(
        me(),
        FinishParams {
            task: Some(task.clone()),
            summary: "可以结束".into(),
        },
    )
    .await
    .unwrap();
    let existed = cwd.join("local-note.txt").exists();
    let r = o.cleanup_worktrees(me(), task).await;
    assert!(existed);
    r.unwrap();
    assert!(!cwd.exists());
}
#[tokio::test]
async fn revision_memory_replay_edited_draft() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let p =
        h.s.memory
            .propose(
                &"demo".into(),
                None,
                None,
                banzi::memory::ProposeParams {
                    path: None,
                    layer: banzi::memory::Layer::Global,
                    content: "# 原稿一".into(),
                    evidence: "恢复审阅测试".into(),
                },
            )
            .await
            .unwrap();
    h.s.store
        .conn()
        .execute(
            "INSERT INTO intents(kind,data,created_at) VALUES('memory_decide',?,?)",
            rusqlite::params![
                json!({"proposal":p.id,"accept":true}).to_string(),
                chrono::Utc::now().to_rfc3339()
            ],
        )
        .unwrap();
    let root = h.s.orchestrator.dirs.global_memory();
    let draft = root.join("_inbox").join(&p.id).join("content.md");
    let content = std::fs::read_to_string(&draft)
        .unwrap()
        .replace("原稿一", "未审核二");
    std::fs::write(draft, content).unwrap();
    let s = restart_services(&h).await;
    assert_eq!(s.memory.decision(&p.id).unwrap(), None);
    assert!(!root.join(&p.path).exists());
    assert!(
        s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .any(|i| i.kind == AttentionKind::MemoryProposal
                && i.payload["id"] == p.id
                && i.payload["diff"].as_str().unwrap().contains("未审核二"))
    );
}

#[tokio::test]
async fn revision_memory_partial_commit_and_conflict() {
    use banzi::workspace::git::run_ok;
    for mode in ["staged", "committed", "conflict"] {
        let h = setup(json!([]), "worktree").await;
        let p =
            h.s.memory
                .propose(
                    &"demo".into(),
                    None,
                    None,
                    banzi::memory::ProposeParams {
                        path: None,
                        layer: banzi::memory::Layer::Global,
                        content: "# 测试归档".into(),
                        evidence: "故障恢复".into(),
                    },
                )
                .await
                .unwrap();
        h.s.store
            .conn()
            .execute(
                "INSERT INTO intents(kind,data,created_at) VALUES('memory_decide',?,?)",
                rusqlite::params![
                    json!({"proposal":p.id,"accept":true}).to_string(),
                    chrono::Utc::now().to_rfc3339()
                ],
            )
            .unwrap();
        let root = h.s.orchestrator.dirs.global_memory();
        let target = root.join(&p.path);
        std::fs::copy(root.join("_inbox").join(&p.id).join("content.md"), &target).unwrap();
        run_ok(&root, &["add", "--", &p.path]).await.unwrap();
        if mode == "committed" {
            run_ok(
                &root,
                &[
                    "-c",
                    "user.name=banzi",
                    "-c",
                    "user.email=banzi@localhost",
                    "commit",
                    "-m",
                    &format!("记忆:{};来源:直接提议", p.id),
                ],
            )
            .await
            .unwrap();
        } else if mode == "conflict" {
            std::fs::write(&target, "外部改动").unwrap();
            std::fs::write(
                root.join("_index.md"),
                format!(
                    "# 保留其他内容\n- [[{}]]:测试归档\n",
                    p.path.trim_end_matches(".md")
                ),
            )
            .unwrap();
        }
        let s = restart_services(&h).await;
        if mode == "committed" {
            assert_eq!(s.memory.decision(&p.id).unwrap(), Some(true));
            assert_eq!(
                run_ok(&root, &["rev-list", "--count", "HEAD"])
                    .await
                    .unwrap()
                    .trim(),
                "1"
            );
        } else {
            assert_eq!(s.memory.decision(&p.id).unwrap(), None);
            assert!(
                s.router
                    .attention
                    .open_items()
                    .unwrap()
                    .iter()
                    .any(|i| i.payload["id"] == p.id)
            );
            if mode == "conflict" {
                assert_eq!(std::fs::read_to_string(&target).unwrap(), "外部改动");
                let prompt = s.memory.injection(&"demo".into()).await.unwrap();
                assert!(prompt.contains("保留其他内容") && !prompt.contains("测试归档"));
                assert!(
                    s.memory
                        .read(&"demo".into(), banzi::memory::Layer::Global, &p.path)
                        .await
                        .is_err()
                );
                assert!(
                    s.memory
                        .search(&"demo".into(), "外部改动")
                        .await
                        .unwrap()
                        .is_empty()
                );
                assert!(
                    s.orchestrator
                        .decide_memory(me(), &p.id, false)
                        .await
                        .is_err()
                );
                assert_eq!(s.memory.decision(&p.id).unwrap(), None);
            } else {
                assert!(!target.exists());
                assert!(
                    run_ok(&root, &["diff", "--cached", "--name-only"])
                        .await
                        .unwrap()
                        .is_empty()
                );
            }
        }
    }
}
fn legacy_merge_notice(
    h: &Harness,
    task: &TaskId,
    a: &AssignmentId,
) -> banzi::router::attention::AttentionItem {
    use banzi::router::attention::NewAttention;
    h.s.store
        .conn()
        .execute(
            "UPDATE tasks SET state='waiting_for_me',wait_reason='等待合并确认' WHERE 't_'||id=?",
            [task.as_str()],
        )
        .unwrap();
    h.s.router
        .attention
        .add(NewAttention {
            kind: AttentionKind::MergeConfirm,
            team: Some("demo".into()),
            task: Some(task.clone()),
            assignment: None,
            session: None,
            title: "确认旧版合并提议".into(),
            payload: json!({"members":["dev"],"assignments":[a],"current_assignments":[a]}),
            options: serde_json::from_value(
                json!([{"id":"merge","label":"合并"},{"id":"reject","label":"拒绝"}]),
            )
            .unwrap(),
        })
        .unwrap()
}
#[tokio::test]
async fn revision_merge_notice_survives_failed_check() {
    let h = setup(
        json!([{"steps":[{"type":"wait"}]},{"steps":[]},{"steps":[]},{"steps":[]}]),
        "worktree",
    )
    .await;
    let task = create(&h, Driver::Superagent).await;
    let o = &h.s.orchestrator;
    let lead = tree(&h, &task).await.task.superagent_session.unwrap();
    h.s.router.cancel(&lead).await.unwrap();
    wait(&h, &task, |t| t.board.edit_blocked.is_none()).await;
    let a = o.assign(me(), assign(&task)).await.unwrap();
    let t = tree(&h, &task).await;
    let row = &t.assignments[0];
    std::fs::write(
        std::path::Path::new(row.cwd.as_ref().unwrap()).join("new"),
        "变更",
    )
    .unwrap();
    o.report(
        Caller::Member {
            task: task.clone(),
            assignment: a.assignment.clone(),
            session: row.session.clone().unwrap(),
        },
        serde_json::from_value(json!({"status":"done","summary":"完成"})).unwrap(),
    )
    .await
    .unwrap();
    let path = o.dirs.teams_config_dir().join("demo.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["repo"]["commands"]
        .as_table_mut()
        .unwrap()
        .insert("check".into(), toml::Value::String("false".into()));
    std::fs::write(&path, toml::to_string(&config).unwrap()).unwrap();
    assert!(h.s.config.reload().unwrap().broken_teams.is_empty());
    h.s.router
        .cancel(row.session.as_ref().unwrap())
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.sessions
            .iter()
            .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    commit_all(&h, &a.assignment).await;
    let item = legacy_merge_notice(&h, &task, &a.assignment);
    let answer = |option: &str| Answer {
        option: Some(option.into()),
        text: None,
        updated_input: None,
    };
    let error = o
        .answer_attention(me(), item.id.clone(), answer("merge"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("CheckFailed"), "{error}");
    let pending = h.s.router.attention.get(&item.id).unwrap();
    assert!(pending.resolution.is_none());
    assert_eq!(pending.payload["processing"], false);
    assert_eq!(tree(&h, &task).await.task.state, TaskState::WaitingForMe);
    o.answer_attention(me(), item.id, answer("reject"))
        .await
        .unwrap();
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Running);
}

#[path = "task_flow/recheck.rs"]
mod recheck;

#[path = "task_flow/board_review.rs"]
mod board_review;

#[path = "task_flow/kanban.rs"]
mod kanban;
