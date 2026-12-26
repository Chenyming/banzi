use super::*;
use banzi::{router::SessionStatus, workspace::git};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn root(h: &Harness, task: &TaskId) -> PathBuf {
    h.s.orchestrator.dirs.task(&"demo".into(), task)
}
fn finish(task: &TaskId, cycle: u32) -> FinishParams {
    FinishParams {
        task: Some(task.clone()),
        expected_cycle: cycle,
        summary: format!("第 {cycle} 次验收通过"),
    }
}
fn reopen(task: &TaskId, cycle: u32) -> ReopenTask {
    ReopenTask {
        task: task.clone(),
        expected_cycle: cycle,
        reason: Some("重开原因只供记录".into()),
    }
}
fn message(task: &TaskId, cycle: u32, member: &str) -> PromptMember {
    PromptMember {
        task: task.clone(),
        member: member.into(),
        expected_cycle: cycle,
        content: vec!["请检查新文件".into()],
        idempotency_key: format!("input-{member}-{cycle}"),
    }
}
fn rows(path: &Path) -> Vec<Value> {
    let raw = fs::read_to_string(path).unwrap();
    assert!(raw.is_empty() || raw.ends_with('\n'));
    raw.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cycles_preserve_index_files_history_and_reject_stale_requests() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let root = root(&h, &task);
    let home = root.join("homes/dev");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join(".gitignore"), "ignored").unwrap();
    fs::write(home.join("ignored"), "本地").unwrap();
    fs::write(home.join("notes"), "已暂存").unwrap();
    git::run_ok(&root, &["add", "homes/dev/notes"])
        .await
        .unwrap();
    fs::write(home.join("notes"), "尚未暂存").unwrap();
    fs::write(root.join("shared/report"), [1, 0, 255]).unwrap();
    let before = git::run_ok(&root, &["ls-files", "--stage"]).await.unwrap();
    let original = tree(&h, &task).await;
    o.finish(me(), finish(&task, 1)).await.unwrap();
    let done = tree(&h, &task).await;
    assert_eq!(done.completion_history.len(), 1);
    assert!(
        done.reopen_preview.unwrap().blocked.is_none(),
        "{:?}",
        done.task
    );
    let old = original.task.superagent_session.clone().unwrap();
    assert!(
        o.reopen_task(
            Caller::Superagent {
                session: old.clone(),
                task: task.clone()
            },
            reopen(&task, 1)
        )
        .await
        .is_err()
    );
    let (a, b) = tokio::join!(
        o.reopen_task(me(), reopen(&task, 1)),
        o.reopen_task(me(), reopen(&task, 1))
    );
    assert_ne!(a.is_ok(), b.is_ok(), "{a:?} {b:?}");
    let current = tree(&h, &task).await;
    assert_eq!(current.task.cycle, 2);
    assert_eq!(current.task.created_at, original.task.created_at);
    assert!(
        current.task.ended_at.is_none()
            && current.task.summary.is_none()
            && current.task.superagent_session.is_none()
    );
    assert!(current.board.revision > done.board.revision);
    assert!(o.finish(me(), finish(&task, 1)).await.is_err());
    assert!(o.cancel_task(me(), task.clone(), 1).await.is_err());
    assert!(
        o.user_prompt(me(), old, vec!["旧消息".into()])
            .await
            .is_err()
    );
    assert!(
        o.prompt_member(me(), message(&task, 1, "dev"))
            .await
            .is_err()
    );
    assert!(
        o.assign_card(
            me(),
            serde_json::from_value(
                json!({"task":task,"expected_cycle":1,"member":"dev","brief":"旧卡"})
            )
            .unwrap()
        )
        .await
        .is_err()
    );
    o.finish(me(), finish(&task, 2)).await.unwrap();
    assert!(o.reopen_task(me(), reopen(&task, 1)).await.is_err());
    o.reopen_task(me(), reopen(&task, 2)).await.unwrap();
    let last = tree(&h, &task).await;
    assert_eq!(last.task.cycle, 3);
    assert_eq!(last.completion_history.len(), 2);
    let events = rows(&root.join(".banzi/events.ndjson"));
    for record in last.completion_history {
        let event = events
            .iter()
            .find(|e| e["seq"] == record.event_seq.unwrap())
            .unwrap();
        assert_eq!(event["data"]["state"], "done");
        assert_eq!(event["cycle"], record.cycle);
        assert_eq!(record.summary.unwrap(), finish(&task, record.cycle).summary);
        assert!(record.ended_at.is_some());
    }
    assert_eq!(
        events
            .iter()
            .filter(|e| e["data"]["action"] == "reopen")
            .map(|e| (e["cycle"].clone(), e["data"]["cycle"].clone()))
            .collect::<Vec<_>>(),
        vec![(json!(2), json!(2)), (json!(3), json!(3))]
    );
    assert_eq!(
        git::run_ok(&root, &["ls-files", "--stage"]).await.unwrap(),
        before
    );
    assert!(git::run_ok(&root, &["rev-parse", "HEAD"]).await.is_err());
    assert_eq!(fs::read_to_string(home.join("ignored")).unwrap(), "本地");
    assert_eq!(fs::read_to_string(home.join("notes")).unwrap(), "尚未暂存");
    assert_eq!(fs::read(root.join("shared/report")).unwrap(), [1, 0, 255]);
}

#[tokio::test]
async fn all_drivers_wait_for_user_then_create_fresh_sessions_and_append_once() {
    for driver in [Driver::Me, Driver::Collab, Driver::Superagent] {
        let h = setup(
            json!([{"steps":[{"type":"message","text":"测试回答"}]}]),
            "worktree",
        )
        .await;
        let o = &h.s.orchestrator;
        let task = create(&h, driver).await;
        wait(&h, &task, |t| {
            t.sessions
                .iter()
                .all(|s| s.turn == banzi::router::TurnState::Idle)
        })
        .await;
        let mut p = message(&task, 1, "dev");
        p.content = vec!["上一轮保密讨论".into()];
        let first = o.prompt_member(me(), p).await.unwrap();
        wait(&h, &task, |t| {
            t.sessions
                .iter()
                .all(|s| s.turn == banzi::router::TurnState::Idle)
        })
        .await;
        let home = h.s.router.get_session(&first.session).unwrap().cwd;
        fs::write(home.join("draft"), "保留的草稿").unwrap();
        o.finish(me(), finish(&task, 1)).await.unwrap();
        let closed = tree(&h, &task).await;
        let log = root(&h, &task).join(".banzi/conversations/dev.ndjson");
        let prefix = fs::read(&log).unwrap();
        assert!(!prefix.is_empty());
        o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
        o.add_requirement(
            me(),
            AddRequirement {
                task: task.clone(),
                expected_cycle: 2,
                text: "补测移动端".into(),
                done_criteria: Some("覆盖两组设备".into()),
            },
        )
        .unwrap();
        o.schedule().await.unwrap();
        let before = tree(&h, &task).await;
        assert_eq!(before.task.driver, driver);
        assert_eq!(before.sessions.len(), closed.sessions.len());
        assert!(
            before
                .sessions
                .iter()
                .all(|s| s.status == SessionStatus::Closed)
        );
        assert_eq!(before.deliveries.len(), closed.deliveries.len());
        assert!(before.assignments.is_empty());
        assert!(h.s.host.instances().is_empty());
        assert_eq!(fs::read(&log).unwrap(), prefix);
        let entry = fs::read_to_string(root(&h, &task).join("AGENTS.md")).unwrap();
        assert!(
            entry.contains("补测移动端") && entry.contains("验收通过"),
            "{entry}"
        );
        for member in ["dev", "superagent"] {
            let p = message(&task, 2, member);
            let (a, b) = tokio::join!(
                o.prompt_member(me(), p.clone()),
                o.prompt_member(me(), p.clone())
            );
            let (a, b) = (a.unwrap(), b.unwrap());
            assert_eq!(a.session, b.session);
            assert_eq!(a.delivery_id, b.delivery_id);
            let info = h.s.router.get_session(&a.session).unwrap();
            if info.role == banzi::host::SessionRole::Member {
                let context =
                    h.s.tools
                        .call(&a.session, "team_info", json!({}))
                        .await
                        .unwrap();
                assert_eq!(context["cycle"], 2);
                assert_eq!(context["assignment"], Value::Null);
                assert_eq!(context["allow_delegate"], false);
                assert_eq!(context["cwd"], info.cwd.to_string_lossy().as_ref());
                assert!(context["overview"].as_str().unwrap().contains("上次结论"));
            }
            assert_eq!(info.cycle, Some(2));
            assert!(!closed.sessions.iter().any(|s| s.id == a.session));
            if member == "dev" {
                assert_eq!(info.cwd, home);
                assert_eq!(
                    fs::read_to_string(home.join("draft")).unwrap(),
                    "保留的草稿"
                );
            }
            let mut conflict = p.clone();
            conflict.content = vec!["不能重复".into()];
            assert!(o.prompt_member(me(), conflict).await.is_err());
            let sent = tree(&h, &task)
                .await
                .deliveries
                .into_iter()
                .filter(|d| d.session_id == a.session)
                .collect::<Vec<_>>();
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].delivery_id, a.delivery_id);
            assert!(sent[0].assignment_id.is_none());
            let events =
                serde_json::to_string(&h.s.router.events_after(&a.session, 0).unwrap()).unwrap();
            assert!(!events.contains("上一轮保密讨论") && !events.contains("重开原因只供记录"));
        }
        wait(&h, &task, |t| {
            t.sessions
                .iter()
                .all(|s| s.turn == banzi::router::TurnState::Idle)
        })
        .await;
        o.finish(me(), finish(&task, 2)).await.unwrap();
        assert!(fs::read(&log).unwrap().starts_with(&prefix));
        let events = rows(&log);
        let keys = events
            .iter()
            .map(|e| {
                (
                    e["session_id"].as_str().unwrap(),
                    e["seq"].as_i64().unwrap(),
                )
            })
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(events.len(), keys.len());
        assert_eq!(keys.iter().filter(|(_, seq)| *seq == 1).count(), 2);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn first_prompt_races_assignment_without_duplicate_sessions_or_turn_authority() {
    let h = setup(
        json!([{"steps":[{"type":"wait"}]},{"steps":[{"type":"wait"}]}]),
        "worktree",
    )
    .await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.finish(me(), finish(&task, 1)).await.unwrap();
    o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    let pending = message(&task, 2, "dev");
    let card = serde_json::from_value(
        json!({"task":task,"expected_cycle":2,"member":"dev","brief":"第二轮分派"}),
    )
    .unwrap();
    let (prompt, assignment) = tokio::join!(
        o.prompt_member(me(), pending.clone()),
        o.assign_card(me(), card)
    );
    let first = prompt.unwrap();
    let aid = assignment.unwrap().assignment;
    let info = h.s.router.get_session(&first.session).unwrap();
    if info.assignment.is_none() {
        assert!(
            h.s.tools
                .call(&first.session, "print", json!({"value":"未派卡"}))
                .await
                .is_err()
        );
        h.s.router.cancel(&first.session).await.unwrap();
    }
    wait(&h, &task, |t| {
        t.assignments
            .iter()
            .any(|a| a.id == aid && a.state == AssignmentState::Running)
    })
    .await;
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[0].session.as_ref(), Some(&first.session));
    assert_eq!(t.assignments[0].cycle, 2);
    assert_eq!(
        t.sessions
            .iter()
            .filter(|s| s.cycle == Some(2) && s.member.as_str() == "dev")
            .count(),
        1
    );
    assert_eq!(
        o.prompt_member(me(), pending).await.unwrap().delivery_id,
        first.delivery_id
    );
    assert!(t.assignments[0].tool_requests.is_empty());
    o.cancel_task(me(), task.clone(), 2).await.unwrap();
    assert!(o.reopen_task(me(), reopen(&task, 2)).await.is_err());
}

#[tokio::test]
async fn closed_deliveries_remain_auditable_without_replay_or_conversation_edits() {
    for review_first in [true, false] {
        let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
        let o = &h.s.orchestrator;
        let task = create(&h, Driver::Me).await;
        let msg = o
            .prompt_member(me(), message(&task, 1, "dev"))
            .await
            .unwrap();
        h.s.router.cancel(&msg.session).await.unwrap();
        wait(&h, &task, |t| {
            t.deliveries
                .iter()
                .any(|d| d.delivery_id == msg.delivery_id && d.state == "uncertain")
        })
        .await;
        let review = |decision| ReviewDeliveryParams {
            task: task.clone(),
            delivery_id: msg.delivery_id.clone(),
            decision,
            reason: "核查历史送达结果".into(),
        };
        if review_first {
            o.review_delivery(me(), review(DeliveryDecision::Undelivered))
                .await
                .unwrap();
            assert!(tree(&h, &task).await.deliveries[0].retry_allowed);
        }
        o.finish(me(), finish(&task, 1)).await.unwrap();
        let closed = tree(&h, &task).await;
        assert_eq!(
            closed.reopen_preview.unwrap().uncertain,
            u32::from(!review_first)
        );
        assert!(!closed.deliveries[0].retry_allowed);
        let path = root(&h, &task).join(".banzi/conversations/dev.ndjson");
        let before = fs::read(&path).unwrap();
        o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
        if !review_first {
            o.review_delivery(me(), review(DeliveryDecision::Undelivered))
                .await
                .unwrap();
        }
        assert!(
            o.review_delivery(me(), review(DeliveryDecision::Retry))
                .await
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), before);
        let t = tree(&h, &task).await;
        assert_eq!(t.deliveries.len(), 1);
        assert_eq!(t.deliveries[0].state, "fenced");
        assert!(!t.deliveries[0].retry_allowed);
        let events = rows(&root(&h, &task).join(".banzi/events.ndjson"));
        assert!(
            events
                .iter()
                .any(|e| e["cycle"] == 1 && e.to_string().contains("核查历史送达结果"))
        );
        assert!(h.s.host.instances().is_empty());
    }
}

#[tokio::test]
async fn recheck_detects_wrong_worktrees_incomplete_files_and_recovers_only_valid_prefix() {
    let h = setup(json!([]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.finish(me(), finish(&task, 1)).await.unwrap();
    let root = root(&h, &task);
    let moved = root.with_file_name("saved");
    fs::rename(&root, &moved).unwrap();
    assert!(o.reopen_task(me(), reopen(&task, 1)).await.is_err());
    assert!(!root.exists());
    fs::rename(&moved, &root).unwrap();
    git::run_ok(&root, &["symbolic-ref", "HEAD", "refs/heads/task/other"])
        .await
        .unwrap();
    assert!(o.reopen_task(me(), reopen(&task, 1)).await.is_err());
    git::run_ok(
        &root,
        &["symbolic-ref", "HEAD", &format!("refs/heads/task/{task}")],
    )
    .await
    .unwrap();
    let events = root.join(".banzi/events.ndjson");
    let original = fs::read(&events).unwrap();
    let incomplete = &original[..original.len() - 1];
    fs::write(&events, incomplete).unwrap();
    assert!(o.reopen_task(me(), reopen(&task, 1)).await.is_err());
    assert!(o.check_archive(me(), task.clone()).is_err());
    assert_eq!(fs::read(&events).unwrap(), incomplete);
    assert_eq!(tree(&h, &task).await.task.cycle, 1);
    let cut = original.iter().position(|c| *c == b'\n').unwrap() + 1;
    fs::write(&events, &original[..cut]).unwrap();
    o.check_archive(me(), task.clone()).unwrap();
    assert_eq!(fs::read(&events).unwrap(), original);
    let snapshot = root.join(".banzi/task.json");
    let saved = fs::read(&snapshot).unwrap();
    fs::write(&snapshot, "手工修改").unwrap();
    assert!(o.check_archive(me(), task.clone()).is_err());
    assert_eq!(fs::read_to_string(&snapshot).unwrap(), "手工修改");
    fs::write(&snapshot, saved).unwrap();
    o.check_archive(me(), task.clone()).unwrap();
    o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    assert!(fs::read(events).unwrap().starts_with(&original));
}

#[tokio::test]
async fn lead_can_only_read_designated_material_within_own_task() {
    let h = setup(json!([]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let other = create(&h, Driver::Me).await;
    let own = root(&h, &task);
    let lead = tree(&h, &task).await.task.superagent_session.unwrap();
    let public = h.s.orchestrator.dirs.public(&"demo".into());
    let tools = &h.s.tools;
    fs::create_dir(own.join("homes/dev")).unwrap();
    fs::write(own.join("homes/dev/private"), "待审材料").unwrap();
    fs::write(public.join("readme"), "公开资料").unwrap();
    fs::write(own.join("unknown"), "不在范围内").unwrap();
    use std::os::unix::fs::symlink;
    symlink("../.banzi", own.join("shared/hidden")).unwrap();
    symlink(root(&h, &other), own.join("homes/other")).unwrap();
    symlink("../.git", public.join("alias")).unwrap();
    symlink("readme", public.join("reference")).unwrap();
    let top = tools
        .call(&lead, "workspace_list", json!({"scope":"task"}))
        .await
        .unwrap();
    assert_eq!(
        top["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["AGENTS.md", "homes", "shared"]
    );
    let public_top = tools
        .call(&lead, "workspace_list", json!({"scope":"public"}))
        .await
        .unwrap();
    for (scope, expected) in [("task", &top), ("public", &public_top)] {
        for path in ["", "."] {
            let result = tools
                .call(&lead, "workspace_list", json!({"scope":scope, "path":path}))
                .await
                .unwrap();
            assert_eq!(&result, expected);
        }
    }
    let entries = public_top["entries"].as_array().unwrap();
    assert!(
        entries
            .iter()
            .any(|e| e["name"] == "reference" && e["symlink"] == true)
    );
    assert!(
        entries
            .iter()
            .any(|e| e["name"] == "readme" && e["symlink"] == false)
    );
    assert!(!entries.iter().any(|e| e["name"] == "alias"));
    for (scope, path, content) in [
        ("public", "readme", "公开资料"),
        ("task", "AGENTS.md", "任务信息"),
        ("task", "homes/dev/private", "待审材料"),
    ] {
        let result = tools
            .call(&lead, "workspace_read", json!({"scope":scope,"path":path}))
            .await
            .unwrap();
        assert!(result["content"].as_str().unwrap().contains(content));
    }
    for (scope, path) in [
        ("task", ".git"),
        ("task", ".banzi/task.json"),
        ("task", "shared/hidden/task.json"),
        ("task", "homes/other/AGENTS.md"),
        ("task", "unknown"),
        ("public", "../.git/HEAD"),
        ("public", "alias/HEAD"),
        ("task", "/etc/passwd"),
    ] {
        assert!(
            tools
                .call(&lead, "workspace_read", json!({"scope":scope,"path":path}))
                .await
                .is_err(),
            "{scope}/{path}"
        );
    }
}

#[tokio::test]
async fn interrupted_projection_requires_explicit_recheck_without_starting_a_lead() {
    let h = setup(json!([]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.finish(me(), finish(&task, 1)).await.unwrap();
    // 模拟重开事务已提交、文件尚未写完时进程退出。
    let file = root(&h, &task).join(".banzi/events.ndjson");
    let prefix = fs::read(&file).unwrap();
    o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    fs::write(&file, &prefix).unwrap();
    h.s.store
        .conn()
        .execute(
            "UPDATE task_archives SET writing=1,planned=manifest,saved=saved-1",
            [],
        )
        .unwrap();
    let dirs = o.dirs.clone();
    let s = banzi::daemon::build(
        dirs.clone(),
        h.s.config.clone(),
        Store::open(&dirs.sqlite()).unwrap(),
    );
    let recovered = &s.orchestrator;
    assert_eq!(
        banzi::orchestrator::recovery::recover_on_start(recovered)
            .await
            .unwrap(),
        1
    );
    recovered.maintain().await.unwrap();
    assert_eq!(fs::read(&file).unwrap(), prefix);
    let after = recovered
        .status(me(), TaskRef { task: task.clone() })
        .await
        .unwrap();
    assert_eq!(after.task.cycle, 2);
    assert!(after.task.archive.pending && after.task.archive.error.is_some());
    assert_eq!(after.completion_history.len(), 1);
    assert!(recovered.reopen_task(me(), reopen(&task, 1)).await.is_err());
    recovered.check_archive(me(), task.clone()).unwrap();
    assert_eq!(
        rows(&file)
            .iter()
            .filter(|e| e["data"]["action"] == "reopen")
            .count(),
        1
    );
    let active = recovered
        .recover_task_flow(me(), task.clone(), false)
        .await
        .unwrap();
    assert_eq!(active.cycle, 2);
    assert_eq!(active.state, TaskState::Running);
    assert!(active.superagent_session.is_none());
    assert!(s.host.instances().is_empty());
    recovered.finish(me(), finish(&task, 2)).await.unwrap();
    assert_eq!(
        rows(&file)
            .iter()
            .filter(|e| e["data"]["state"] == "done")
            .count(),
        2
    );
}

#[tokio::test]
async fn terminal_log_is_checked_before_it_is_archived_and_missing_file_can_be_rebuilt() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let a = o.assign(me(), assign(&task)).await.unwrap().assignment;
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    let caller = Caller::Member {
        session,
        task: task.clone(),
        assignment: a,
    };
    let id = o
        .call_tool(caller, "print", json!({"value":"sk-proj-archivefixture"}))
        .await
        .unwrap()
        .request;
    wait(&h, &task, |t| {
        t.assignments[0].tool_requests[0].state == ToolRequestState::Done
    })
    .await;
    let log = root(&h, &task).join(format!(".banzi/tools/{id}.log"));
    wait(&h, &task, |_| log.exists()).await;
    let bytes = fs::read_to_string(&log).unwrap();
    assert!(bytes.starts_with("[已脱敏]"));
    for path in [".banzi/task.json", ".banzi/events.ndjson", "AGENTS.md"] {
        assert!(
            !fs::read_to_string(root(&h, &task).join(path))
                .unwrap()
                .contains("archivefixture")
        );
    }
    o.cancel_task(me(), task.clone(), 1).await.unwrap();
    fs::write(&log, "手工修改").unwrap();
    assert!(o.check_archive(me(), task.clone()).is_err());
    assert_eq!(fs::read_to_string(&log).unwrap(), "手工修改");
    fs::remove_file(&log).unwrap();
    o.check_archive(me(), task).unwrap();
    assert_eq!(fs::read_to_string(log).unwrap(), bytes);
}

fn configure_tools(h: &Harness, grant: bool, limit: u32) {
    let o = &h.s.orchestrator;
    let repo = h._dir.path().join("repo");
    let project = o.dirs.teams_config_dir().join("demo.toml");
    let access = if grant { "write" } else { "read" };
    let external = if grant { ",'outside'" } else { "" };
    fs::write(
        &project,
        format!(
            r#"
name="demo"
repo.url={repo:?}
superagent.engine="fake"
repo.commands.whereami="pwd"
repo.commands.slow="printf starting > ready; sleep 30"
repo.commands.external="pwd; printf ran > ran"
roots.src.path={repo:?}
roots.src.max_access="write"
[[members]]
id="dev"
engine="fake"
description="测试"
tools=['inside','sharing','slow'{external}]
add_dirs.src="{access}"
[[members]]
id="tester"
engine="fake"
description="测试"
tools=['inside']
[[tools]]
name="inside"
description="成员目录"
command="whereami"
max_calls_per_task={limit}
[[tools]]
name="sharing"
description="共享目录"
command="whereami"
workdir="shared"
[[tools]]
name="outside"
description="外部代码目录"
command="external"
workdir="root:src"
[[tools]]
name="slow"
description="排队等待"
command="slow"
"#
        ),
    )
    .unwrap();
    let result = o.reload_config().unwrap();
    assert!(result.ok && result.broken_teams.is_empty(), "{result:?}");
}

async fn worker(h: &Harness, task: &TaskId, member: &str, cycle: u32) -> Caller {
    let o = &h.s.orchestrator;
    let card: DirectCard = serde_json::from_value(json!({
        "task":task,"member":member,"brief":"检查实际工作目录","expected_cycle":cycle}))
    .unwrap();
    let a = o.assign_card(me(), card).await.unwrap().assignment;
    let session = tree(h, task)
        .await
        .assignments
        .into_iter()
        .find(|entry| entry.id == a)
        .unwrap()
        .session
        .unwrap();
    Caller::Member {
        session,
        task: task.clone(),
        assignment: a,
    }
}
async fn command_path(h: &Harness, who: &Caller, tool: &str) -> PathBuf {
    let Caller::Member { task, .. } = who else {
        panic!()
    };
    let request =
        h.s.orchestrator
            .call_tool(who.clone(), tool, json!({}))
            .await
            .unwrap()
            .request;
    let log = root(h, task).join(format!(".banzi/tools/{request}.log"));
    wait(h, task, |t| {
        log.is_file()
            && t.assignments
                .iter()
                .flat_map(|a| a.tool_requests.iter())
                .any(|r| r.id == request && r.state == ToolRequestState::Done)
    })
    .await;
    PathBuf::from(fs::read_to_string(log).unwrap().trim())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn command_workdir_follows_actual_member_and_rechecks_access_after_queue() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    configure_tools(&h, true, 10);
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let dev = worker(&h, &task, "dev", 1).await;
    let tester = worker(&h, &task, "tester", 1).await;
    let root = root(&h, &task);
    let home = root.join("homes/dev");
    let other = root.join("homes/tester");
    assert_eq!(command_path(&h, &dev, "inside").await, home);
    assert_eq!(command_path(&h, &tester, "inside").await, other);
    fs::write(home.join("notes"), "甲").unwrap();
    fs::write(other.join("notes"), "乙").unwrap();
    assert_eq!(fs::read_to_string(home.join("notes")).unwrap(), "甲");
    assert_eq!(command_path(&h, &dev, "sharing").await, root.join("shared"));
    let external = h._dir.path().join("repo");
    assert_eq!(command_path(&h, &dev, "outside").await, external);
    assert!(o.call_tool(tester, "outside", json!({})).await.is_err());
    let Caller::Member { session, .. } = &dev else {
        panic!()
    };
    assert_eq!(h.s.router.get_session(session).unwrap().cwd, home);
    fs::remove_file(external.join("ran")).unwrap();
    let slow = o.call_tool(dev.clone(), "slow", json!({})).await.unwrap();
    wait(&h, &task, |_| home.join("ready").is_file()).await;
    let later = o
        .call_tool(dev.clone(), "outside", json!({}))
        .await
        .unwrap();
    configure_tools(&h, false, 10);
    o.cancel_tool(
        me(),
        ToolRequestRef {
            request: slow.request,
        },
    )
    .await
    .unwrap();
    wait(&h, &task, |t| {
        t.assignments
            .iter()
            .flat_map(|a| a.tool_requests.iter())
            .any(|r| r.id == later.request && r.state == ToolRequestState::Failed)
    })
    .await;
    assert!(!external.join("ran").exists());
    assert!(o.call_tool(dev, "outside", json!({})).await.is_err());
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn shared_commands_check_the_tree_at_enqueue_and_again_before_launch() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    configure_tools(&h, true, 10);
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let dev = worker(&h, &task, "dev", 1).await;
    let root = root(&h, &task);
    let shared = root.join("shared");
    let home = root.join("homes/dev");

    // 会话启动之后目录仍可能变化。未通过入队检查的请求不占额度。
    let link = shared.join("link");
    std::os::unix::fs::symlink(&home, &link).unwrap();
    assert!(
        o.call_tool(dev.clone(), "sharing", json!({}))
            .await
            .is_err()
    );
    fs::remove_file(&link).unwrap();
    fs::write(home.join("note"), "临时记录").unwrap();
    fs::hard_link(home.join("note"), &link).unwrap();
    assert!(
        o.call_tool(dev.clone(), "sharing", json!({}))
            .await
            .is_err()
    );
    fs::remove_file(&link).unwrap();
    assert!(
        tree(&h, &task).await.assignments[0]
            .tool_requests
            .is_empty()
    );

    // 前一个命令占住队列，使共享目录在入队后、正式启动前发生变化。
    let slow = o.call_tool(dev.clone(), "slow", json!({})).await.unwrap();
    wait(&h, &task, |_| home.join("ready").is_file()).await;
    let queued = o
        .call_tool(dev.clone(), "sharing", json!({}))
        .await
        .unwrap();
    fs::create_dir_all(shared.join("draft/.git")).unwrap();
    o.cancel_tool(
        me(),
        ToolRequestRef {
            request: slow.request,
        },
    )
    .await
    .unwrap();
    wait(&h, &task, |tree| {
        tree.assignments[0]
            .tool_requests
            .iter()
            .any(|r| r.id == queued.request && r.state.is_terminal())
    })
    .await;
    let current = tree(&h, &task).await;
    let rejected = current.assignments[0]
        .tool_requests
        .iter()
        .find(|r| r.id == queued.request)
        .unwrap();
    assert_eq!(rejected.state, ToolRequestState::Failed);
    assert_eq!(rejected.exit_code, None);
    fs::remove_dir(shared.join("draft/.git")).unwrap();
    assert_eq!(command_path(&h, &dev, "sharing").await, shared);
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn cumulative_card_and_tool_quotas_survive_reopen_and_independent_changes() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    configure_tools(&h, true, 2);
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let limit = |n| {
        o.set_task_settings(
            me(),
            serde_json::from_value(json!({"task":task,"max_cards":n})).unwrap(),
        )
    };
    limit(1).unwrap();
    let dev = worker(&h, &task, "dev", 1).await;
    command_path(&h, &dev, "inside").await;
    command_path(&h, &dev, "inside").await;
    let Caller::Member { assignment, .. } = dev else {
        panic!()
    };
    o.cancel_assignment(me(), AssignmentRef { assignment })
        .await
        .unwrap();
    o.finish(me(), finish(&task, 1)).await.unwrap();
    configure_tools(&h, true, 1);
    let preview = tree(&h, &task).await.reopen_preview.unwrap();
    assert_eq!(
        (
            preview.cards.used,
            preview.cards.limit,
            preview.cards.remaining
        ),
        (1, 1, 0)
    );
    let q = &preview.tools["inside"];
    assert_eq!((q.used, q.limit, q.remaining), (2, 1, 0));
    assert!(preview.blocked.is_none(), "{:?}", preview.blocked);
    o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    assert!(
        o.assign_card(
            me(),
            serde_json::from_value(
                json!({"task":task,"expected_cycle":2,"member":"dev","brief":"另开新卡"})
            )
            .unwrap()
        )
        .await
        .is_err()
    );
    limit(2).unwrap();
    assert!(h.s.host.instances().is_empty());
    let now = worker(&h, &task, "dev", 2).await;
    assert!(o.call_tool(now.clone(), "inside", json!({})).await.is_err());
    configure_tools(&h, true, 3);
    let current = tree(&h, &task).await;
    assert_eq!(current.task.card_count, 2);
    assert_eq!(
        current
            .assignments
            .iter()
            .flat_map(|a| a.tool_requests.iter())
            .count(),
        2
    );
    command_path(&h, &now, "inside").await;
    assert!(o.call_tool(now, "inside", json!({})).await.is_err());
    assert!(
        serde_json::from_value::<TaskSettings>(json!({"task":task,"max_calls_per_task":8}))
            .is_err()
    );
    o.cancel_task(me(), task, 2).await.unwrap();
}

#[tokio::test]
async fn continuation_across_cycles_links_cards_without_replaying_session_or_report() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let config_file = o.dirs.teams_config_dir().join("demo.toml");
    let url = o
        .config
        .current()
        .team(&"demo".into())
        .unwrap()
        .repo
        .url
        .clone();
    fs::write(
        config_file,
        format!("name='demo'\nrepo.url={url:?}\nsuperagent.engine='fake'\n[[members]]\nid='dev'\nengine='fake'\ndescription='测试'\n"),
    )
    .unwrap();
    assert!(o.reload_config().unwrap().broken_teams.is_empty());
    let task = create(&h, Driver::Me).await;
    let first = worker(&h, &task, "dev", 1).await;
    let Caller::Member {
        session: old,
        assignment: previous,
        ..
    } = first.clone()
    else {
        panic!()
    };
    let home = h.s.router.get_session(&old).unwrap().cwd;
    fs::write(home.join("notes"), "保留文件").unwrap();
    fs::write(root(&h, &task).join("shared/old"), "共享").unwrap();
    o.report(first,serde_json::from_value(json!({"status":"done","summary":"上个周期未授权自动转发的报告","artifacts":["shared/old"]})).unwrap()).await.unwrap();
    wait(&h, &task, |t| {
        t.sessions
            .iter()
            .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    o.finish(me(), finish(&task, 1)).await.unwrap();
    o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    let resumed = o.assign_card(me(),serde_json::from_value(json!({
        "task":task,"member":"dev","brief":"从文件继续","expected_cycle":2,"continue_of":previous
    })).unwrap()).await.unwrap();
    let t = tree(&h, &task).await;
    let row = t
        .assignments
        .iter()
        .find(|a| a.id == resumed.assignment)
        .unwrap();
    assert_eq!(row.continue_of.as_ref(), Some(&previous));
    assert_eq!(t.assignments[0].state, AssignmentState::Done);
    assert_eq!(t.completion_history[0].deliverables, vec!["shared/old"]);
    let new = row.session.as_ref().unwrap();
    assert_ne!(new, &old);
    assert_eq!(h.s.router.get_session(new).unwrap().cwd, home);
    assert_eq!(fs::read_to_string(home.join("notes")).unwrap(), "保留文件");
    let events = serde_json::to_string(&h.s.router.events_after(new, 0).unwrap()).unwrap();
    assert!(!events.contains("上个周期未授权自动转发的报告"));
    assert!(events.contains("从文件继续"));
    o.cancel_task(me(), task, 2).await.unwrap();
}

#[tokio::test]
async fn launch_failure_preserves_input_until_the_user_retries_the_same_request() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.finish(me(), finish(&task, 1)).await.unwrap();
    o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    let public = o.dirs.public(&"demo".into());
    let backup = public.with_file_name("parked-public");
    let home = root(&h, &task).join("homes/dev");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("draft"), "不能覆盖").unwrap();
    fs::rename(&public, &backup).unwrap();
    let p = message(&task, 2, "dev");
    assert!(o.prompt_member(me(), p.clone()).await.is_err());
    let pending = || {
        h.s.store
            .conn()
            .query_row(
                "SELECT count(*) FROM member_inputs WHERE cycle=2 AND key=? AND params=?",
                rusqlite::params![
                    p.idempotency_key,
                    serde_json::to_value(&p).unwrap().to_string()
                ],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
    };
    assert_eq!(pending(), 1);
    fs::rename(backup, &public).unwrap();
    o.maintain().await.unwrap();
    let before = tree(&h, &task).await;
    assert!(before.deliveries.is_empty());
    assert!(h.s.host.instances().is_empty());
    assert!(
        before
            .sessions
            .iter()
            .all(|s| s.status == SessionStatus::Closed)
    );
    let mut conflict = p.clone();
    conflict.content = vec!["另一条输入".into()];
    assert!(o.prompt_member(me(), conflict).await.is_err());
    assert_eq!(pending(), 1);
    let accepted = o.prompt_member(me(), p.clone()).await.unwrap();
    assert_eq!(pending(), 0);
    assert_eq!(
        o.prompt_member(me(), p.clone()).await.unwrap().delivery_id,
        accepted.delivery_id
    );
    let current = tree(&h, &task).await;
    assert_eq!(current.deliveries.len(), 1);
    assert_eq!(fs::read_to_string(home.join("draft")).unwrap(), "不能覆盖");
    o.cancel_task(me(), task, 2).await.unwrap();
}

#[tokio::test]
async fn member_changes_update_active_entries_without_rewriting_past_roles() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let r = root(&h, &task);
    let doc = || fs::read_to_string(r.join("AGENTS.md")).unwrap();
    let events = || rows(&r.join(".banzi/events.ndjson"));
    let cfg = o.dirs.teams_config_dir().join("demo.toml");
    let original = fs::read_to_string(&cfg).unwrap();
    let reload = || assert!(o.reload_config().unwrap().broken_teams.is_empty());
    let n = events().len();
    reload();
    assert_eq!(events().len(), n);
    fs::write(
        &cfg,
        format!("{original}\n[[members]]\nid='qa'\nengine='fake'\ndescription='核查交付内容'\n"),
    )
    .unwrap();
    reload();
    assert!(doc().contains("核查交付内容"));
    assert_eq!(events().len(), n + 1);
    let record = events().last().unwrap().clone();
    assert_eq!(record["kind"], "config_changed");
    assert_eq!(record["cycle"], 1);
    reload();
    assert_eq!(events().len(), n + 1);
    o.finish(me(), finish(&task, 1)).await.unwrap();
    let closed = fs::read(r.join(".banzi/task.json")).unwrap();
    fs::write(&cfg, original).unwrap();
    reload();
    o.check_archive(me(), task.clone()).unwrap();
    assert_eq!(fs::read(r.join(".banzi/task.json")).unwrap(), closed);
    assert!(doc().contains("核查交付内容"));
    o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    assert!(!doc().contains("核查交付内容"));
    assert!(events().contains(&record));
    assert!(
        o.prompt_member(me(), message(&task, 2, "qa"))
            .await
            .is_err()
    );
    o.finish(me(), finish(&task, 2)).await.unwrap();
}

#[tokio::test]
async fn reopen_preserves_board_pause_and_rejects_a_stale_resume() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let control = |action, revision| ControlCard {
        task: task.clone(),
        revision,
        action,
        card: None,
        member: None,
        brief: None,
        done_criteria: None,
    };
    let initial = tree(&h, &task).await;
    o.control_card(me(), control(BoardAction::Pause, initial.board.revision))
        .await
        .unwrap();
    o.finish(me(), finish(&task, 1)).await.unwrap();
    let old = tree(&h, &task).await;
    assert!(old.board.paused);
    o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    assert!(
        o.control_card(me(), control(BoardAction::Resume, old.board.revision))
            .await
            .is_err()
    );
    let card = serde_json::from_value(json!({
        "task":task,"expected_cycle":2,"member":"dev","brief":"等待明确恢复"
    }))
    .unwrap();
    o.assign_card(me(), card).await.unwrap();
    let paused = tree(&h, &task).await;
    assert!(paused.board.paused);
    assert!(paused.assignments[0].session.is_none());
    assert_eq!(paused.assignments[0].state, AssignmentState::Queued);
    assert!(h.s.host.instances().is_empty());
    o.control_card(me(), control(BoardAction::Resume, paused.board.revision))
        .await
        .unwrap();
    let active = tree(&h, &task).await;
    assert!(!active.board.paused);
    assert_eq!(active.assignments[0].cycle, 2);
    assert!(active.assignments[0].session.is_some());
    o.cancel_task(me(), task, 2).await.unwrap();
}

#[tokio::test]
async fn reopen_is_atomic_before_commit_and_does_not_repeat_on_failed_archive_write() {
    let h = setup(json!([]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.finish(me(), finish(&task, 1)).await.unwrap();
    let file = root(&h, &task).join(".banzi/events.ndjson");
    let before = fs::read(&file).unwrap();
    let old = tree(&h, &task).await;
    // 同一事务中拦下业务事件，已做的任务与看板变更必须一并回滚。
    h.s.store
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER refuse_event BEFORE INSERT ON events
        WHEN json_extract(NEW.data,'$.action')='reopen'
        BEGIN SELECT RAISE(ABORT,'before commit'); END;",
        )
        .unwrap();
    let error = o.reopen_task(me(), reopen(&task, 1)).await.unwrap_err();
    assert!(error.to_string().contains("before commit"), "{error}");
    let after = tree(&h, &task).await;
    assert_eq!(after.task.cycle, 1);
    assert_eq!(after.task.state, TaskState::Done);
    assert_eq!(after.board.revision, old.board.revision);
    assert_eq!(after.task.summary, old.task.summary);
    assert_eq!(fs::read(&file).unwrap(), before);
    // 模拟已提交后，首个档案文件落盘前失败。
    h.s.store
        .conn()
        .execute_batch(
            "DROP TRIGGER refuse_event;
        CREATE TEMP TRIGGER refuse_write BEFORE UPDATE OF writing ON task_archives
        WHEN NEW.writing BEGIN SELECT RAISE(ABORT,'after commit'); END;",
        )
        .unwrap();
    let reopened = o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    assert_eq!(reopened.state, TaskState::Running);
    assert_eq!(reopened.cycle, 2);
    assert!(reopened.archive.pending);
    assert!(
        reopened
            .archive
            .error
            .as_deref()
            .is_some_and(|e| e.contains("after commit"))
    );
    h.s.store
        .conn()
        .execute_batch("DROP TRIGGER refuse_write")
        .unwrap();
    o.maintain().await.unwrap();
    assert!(o.reopen_task(me(), reopen(&task, 1)).await.is_err());
    assert_eq!(fs::read(&file).unwrap(), before);
    for _ in 0..2 {
        let checked = o.check_archive(me(), task.clone()).unwrap();
        assert!(!checked.archive.pending && checked.archive.error.is_none());
        assert_eq!(checked.cycle, 2);
        assert!(checked.superagent_session.is_none());
    }
    assert_eq!(
        rows(&file)
            .iter()
            .filter(|e| e["data"]["action"] == "reopen")
            .count(),
        1
    );
    assert_eq!(tree(&h, &task).await.completion_history.len(), 1);
    o.finish(me(), finish(&task, 2)).await.unwrap();
}

#[tokio::test]
async fn legacy_root_grants_do_not_authorize_maintenance_to_edit_external_git_refs() {
    let h = setup(json!([]), "direct").await;
    let reference = "refs/banzi/checkpoints/1-original";
    git::run_ok(&h.repo, &["update-ref", reference, "HEAD"])
        .await
        .unwrap();
    let before = git::run_ok(&h.repo, &["show-ref"]).await.unwrap();
    h.s.orchestrator.maintain().await.unwrap();
    let after = git::run_ok(&h.repo, &["show-ref"]).await.unwrap();
    assert_eq!(after, before);
}

#[tokio::test]
async fn independent_archives_keep_each_cycle_and_export_checks_the_actual_files() {
    use flate2::read::GzDecoder;
    use std::collections::BTreeMap;
    use std::io::Read;
    fn unpack(path: &Path) -> BTreeMap<String, Vec<u8>> {
        let mut entries = BTreeMap::new();
        let mut tar = tar::Archive::new(GzDecoder::new(fs::File::open(path).unwrap()));
        for item in tar.entries().unwrap() {
            let mut item = item.unwrap();
            let name = item.path().unwrap().into_owned();
            assert!(!name.is_absolute() && !name.iter().any(|p| p == ".git"));
            let mut data = Vec::new();
            item.read_to_end(&mut data).unwrap();
            entries.insert(name.to_string_lossy().into_owned(), data);
        }
        entries
    }
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let root = root(&h, &task);
    let shared = root.join("shared");
    fs::create_dir(shared.join("empty")).unwrap();
    fs::write(shared.join(".gitignore"), "*.cache").unwrap();
    fs::write(shared.join("local.cache"), [0, 1, 2, 0xff]).unwrap();
    fs::write(shared.join("报告 #1.md"), "第一版").unwrap();
    o.finish(me(), finish(&task, 1)).await.unwrap();
    let copy = o.archive_task(me(), task.clone(), false).await.unwrap();
    let first = Path::new(copy["path"].as_str().unwrap());
    let old_bytes = fs::read(first).unwrap();
    let old = unpack(first);
    assert_eq!(
        old[&format!("{task}/shared/报告 #1.md")],
        "第一版".as_bytes()
    );
    assert_eq!(old[&format!("{task}/shared/local.cache")], [0, 1, 2, 0xff]);
    assert!(
        old.keys()
            .any(|k| k.trim_end_matches('/').ends_with("/shared/empty"))
    );
    let key = format!("{task}/.banzi/task.json");
    assert_eq!(
        serde_json::from_slice::<Value>(&old[&key]).unwrap()["cycle"],
        1
    );
    o.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    fs::write(shared.join("报告 #1.md"), "第二版").unwrap();
    o.finish(me(), finish(&task, 2)).await.unwrap();
    fs::write(shared.join("example"), "password=fixture").unwrap();
    assert!(o.archive_task(me(), task.clone(), true).await.is_err());
    fs::remove_file(shared.join("example")).unwrap();
    std::os::unix::fs::symlink("local.cache", shared.join("alias")).unwrap();
    assert!(o.archive_task(me(), task.clone(), false).await.is_err());
    fs::remove_file(shared.join("alias")).unwrap();
    let second = o.archive_task(me(), task.clone(), false).await.unwrap();
    let export = o.archive_task(me(), task.clone(), true).await.unwrap();
    assert_ne!(copy, second);
    assert_ne!(second, export);
    for item in [second, export] {
        let new = unpack(Path::new(item["path"].as_str().unwrap()));
        assert_eq!(
            new[&format!("{task}/shared/报告 #1.md")],
            "第二版".as_bytes()
        );
        let snapshot: Value = serde_json::from_slice(&new[&key]).unwrap();
        assert_eq!(snapshot["completion_history"].as_array().unwrap().len(), 2);
        assert_eq!(snapshot["cycle"], 2);
    }
    assert_eq!(fs::read(first).unwrap(), old_bytes);
    assert_eq!(
        fs::read(shared.join("local.cache")).unwrap(),
        [0, 1, 2, 0xff]
    );
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Done);
}

#[tokio::test]
async fn publication_conflicts_use_the_same_target_across_tasks_and_legacy_intents() {
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    let a = create(&h, Driver::Me).await;
    let b = create(&h, Driver::Me).await;
    let target = "reports/结果 #1.md";
    let alias = "reports//./结果 #1.md";
    let request = |task: &TaskId, name: &str, preview| PublishOutcome {
        task: task.clone(),
        expected_cycle: 1,
        source: "shared/note".into(),
        target: name.into(),
        preview,
    };
    fs::write(root(&h, &a).join("shared/note"), "甲").unwrap();
    fs::write(root(&h, &b).join("shared/note"), "乙").unwrap();
    let mut intent = o
        .publish_outcome(me(), request(&a, target, None), false)
        .await
        .unwrap();
    for key in ["content", "preview", "truncated"] {
        intent.as_object_mut().unwrap().remove(key);
    }
    let preview = o
        .publish_outcome(me(), request(&b, target, None), false)
        .await
        .unwrap();
    let token = preview["preview"].as_str().unwrap().to_string();
    // 已经发出的预览也必须在确认时检查其他任务后来留下的发布意图。
    for pending in [target, alias] {
        intent["target"] = json!(pending);
        h.s.store
            .conn()
            .execute(
                "INSERT INTO intents(kind,data,created_at) VALUES('publish',?,datetime('now'))",
                [intent.to_string()],
            )
            .unwrap();
        for name in [target, "reports//结果 #1.md", "reports/./结果 #1.md"] {
            for confirm in [false, true] {
                let error = o
                    .publish_outcome(
                        me(),
                        request(&b, name, confirm.then(|| token.clone())),
                        confirm,
                    )
                    .await
                    .unwrap_err();
                assert!(
                    error.to_string().contains(&format!("任务 {a} 中断")),
                    "{error}"
                );
            }
        }
        assert!(
            o.publish_outcome(me(), request(&a, "other.md", None), false)
                .await
                .is_err()
        );
        o.publish_outcome(me(), request(&b, "other.md", None), false)
            .await
            .unwrap();
        assert!(!h.repo.join("public/reports").exists());
        if pending == alias {
            fs::create_dir(h.repo.join("public/reports")).unwrap();
            fs::write(h.repo.join("public").join(target), "甲").unwrap();
        }
        o.check_archive(me(), a.clone()).unwrap();
    }
    let published = rows(&root(&h, &a).join(".banzi/events.ndjson"));
    let event = published
        .iter()
        .find(|e| e["kind"] == "outcome_published")
        .unwrap();
    assert_eq!(event["data"]["target"], target);

    let preview = o
        .publish_outcome(me(), request(&b, alias, None), false)
        .await
        .unwrap();
    assert_eq!(preview["target"], target);
    assert_eq!(preview["overwrite"], true);
    let token = preview["preview"].as_str().unwrap().to_owned();
    let result = o
        .publish_outcome(me(), request(&b, target, Some(token)), true)
        .await
        .unwrap();
    assert_eq!(result["target"], target);
    assert_eq!(
        fs::read_to_string(h.repo.join("public").join(target)).unwrap(),
        "乙"
    );
}

#[tokio::test]
async fn failed_publication_only_removes_empty_directories_it_created() {
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let source = root(&h, &task).join("shared/report");
    fs::write(&source, "已确认").unwrap();
    let base = h.repo.join("public/existing");
    fs::create_dir(&base).unwrap();
    let request = |preview| PublishOutcome {
        task: task.clone(),
        expected_cycle: 1,
        source: "shared/report".into(),
        target: "existing/new/nested/report.md".into(),
        preview,
    };
    let preview = o.publish_outcome(me(), request(None), false).await.unwrap();
    assert!(!base.join("new").exists());
    // 文件替换前的最后一个数据库写入失败，临时文件及空目录均须撤回。
    h.s.store
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER refuse_intent BEFORE INSERT ON intents WHEN NEW.kind='publish'
         BEGIN SELECT RAISE(ABORT,'before publication'); END;",
        )
        .unwrap();
    let token = preview["preview"].as_str().unwrap().to_string();
    let error = o
        .publish_outcome(me(), request(Some(token.clone())), true)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("before publication"), "{error}");
    assert!(base.is_dir());
    assert!(!base.join("new").exists());
    h.s.store
        .conn()
        .execute_batch("DROP TRIGGER refuse_intent")
        .unwrap();
    o.publish_outcome(me(), request(Some(token)), true)
        .await
        .unwrap();
    assert_eq!(
        fs::read_to_string(base.join("new/nested/report.md")).unwrap(),
        "已确认"
    );
}

#[tokio::test]
async fn interrupted_publication_never_rewrites_public_files_and_only_records_verified_outcomes() {
    let h = setup(json!([]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let root = root(&h, &task);
    let source = root.join("shared/approved");
    let target = h.repo.join("public/review.md");
    fs::write(&source, "核准版本").unwrap();
    fs::write(&target, "原版本").unwrap();
    o.finish(me(), finish(&task, 1)).await.unwrap();
    let request = |preview| PublishOutcome {
        task: task.clone(),
        expected_cycle: 1,
        source: "shared/approved".into(),
        target: "review.md".into(),
        preview,
    };
    let preview = o.publish_outcome(me(), request(None), false).await.unwrap();
    let token = preview["preview"].as_str().unwrap().to_owned();
    // 模拟有确认记录但尚未落盘即断电。核对不得补发。
    let mut intent = preview.clone();
    for key in ["content", "preview", "truncated"] {
        intent.as_object_mut().unwrap().remove(key);
    }
    let reserved = target.with_file_name(".banzi-publish-reserved");
    intent["swap_file"] = json!(reserved.file_name().unwrap().to_str().unwrap());
    fs::write(&reserved, "未核实版本").unwrap();
    h.s.store
        .conn()
        .execute(
            "INSERT INTO intents(kind,data,created_at) VALUES('publish',?,datetime('now'))",
            [intent.to_string()],
        )
        .unwrap();
    assert!(o.reopen_task(me(), reopen(&task, 1)).await.is_err());
    assert!(o.publish_outcome(me(), request(None), false).await.is_err());
    // 即使公共文件仍是旧版本，也要先核对交换位置，不能静默清掉外部写入的内容。
    assert!(o.check_archive(me(), task.clone()).is_err());
    assert_eq!(fs::read_to_string(&reserved).unwrap(), "未核实版本");
    assert_eq!(fs::read_to_string(&target).unwrap(), "原版本");
    fs::remove_file(reserved).unwrap();
    o.check_archive(me(), task.clone()).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "原版本");
    let events = root.join(".banzi/events.ndjson");
    let publications = || {
        rows(&events)
            .into_iter()
            .filter(|e| e["kind"] == "outcome_published")
            .count()
    };
    assert_eq!(publications(), 0);
    // 在原子替换文件后拦下发布事件，留下真实的待核对发布记录。
    h.s.store
        .conn()
        .execute_batch(
            "CREATE TEMP TRIGGER refuse_publication BEFORE INSERT ON events
        WHEN NEW.kind='outcome_published'
        BEGIN SELECT RAISE(ABORT,'after rename'); END;",
        )
        .unwrap();
    let error = o
        .publish_outcome(me(), request(Some(token)), true)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("发布记录待核对"), "{error}");
    assert_eq!(fs::read_to_string(&target).unwrap(), "核准版本");
    assert!(tree(&h, &task).await.task.archive.error.is_some());
    assert_eq!(publications(), 0);
    h.s.store
        .conn()
        .execute_batch("DROP TRIGGER refuse_publication; UPDATE task_archives SET error=NULL")
        .unwrap();
    let services = restart_services(&h).await;
    let recovered = &services.orchestrator;
    let after = recovered
        .status(me(), TaskRef { task: task.clone() })
        .await
        .unwrap();
    assert!(
        after
            .task
            .archive
            .error
            .as_deref()
            .is_some_and(|e| e.contains("发布中断"))
    );
    assert_eq!(publications(), 0);
    fs::write(&target, "第三方修改").unwrap();
    assert!(recovered.check_archive(me(), task.clone()).is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "第三方修改");
    assert_eq!(publications(), 0);
    assert!(recovered.reopen_task(me(), reopen(&task, 1)).await.is_err());
    fs::write(&target, "核准版本").unwrap();
    fs::write(&source, "尚未发布的新内容").unwrap();
    for _ in 0..2 {
        let info = recovered.check_archive(me(), task.clone()).unwrap();
        assert!(info.archive.error.is_none());
        assert_eq!(info.state, TaskState::Done);
        assert_eq!(fs::read_to_string(&target).unwrap(), "核准版本");
        assert_eq!(publications(), 1);
    }
    assert!(!fs::read_to_string(&events).unwrap().contains("swap_file"));
    recovered.reopen_task(me(), reopen(&task, 1)).await.unwrap();
    recovered.finish(me(), finish(&task, 2)).await.unwrap();
    assert_eq!(publications(), 1);
}

#[tokio::test]
async fn shared_handoff_and_pending_card_follow_the_task_and_keep_private_files_separate() {
    let h = delegation_harness(json!([{"steps":[]}])).await;
    let o = &h.s.orchestrator;
    fs::write(
        o.dirs.config.join("builder.json"),
        json!({"version":2,"turns":[{"steps":[]}]}).to_string(),
    )
    .unwrap();
    let task = create(&h, Driver::Me).await;
    let other = create(&h, Driver::Me).await;
    let dev = worker(&h, &task, "dev", 1).await;
    let parallel = worker(&h, &other, "dev", 1).await;
    let first = root(&h, &task);
    let second = root(&h, &other);
    let public = o.dirs.public(&"demo".into());
    fs::write(public.join("guide"), "统一指引").unwrap();
    let report = first.join("shared/report.md");
    fs::write(&report, "第一版").unwrap();
    let request = |path| {
        serde_json::from_value(json!({
            "summary":"审核材料","brief":"检查交付文件","target_hint":"builder","refs":[path]
        }))
        .unwrap()
    };
    wait(&h, &task, |tree| tree.assignments[0].unreported).await;
    assert!(
        o.request_delegate(dev.clone(), request("../../shared/report.md"))
            .await
            .is_err()
    );
    let pending = o
        .request_delegate(dev.clone(), request("shared/report.md"))
        .await
        .unwrap();
    assert_eq!(pending.state, DelegationState::Pending);
    let entry = || fs::read_to_string(first.join("AGENTS.md")).unwrap();
    let board = entry();
    assert!(
        board.contains("c_1") && board.contains("待分派") && board.contains("shared/report.md"),
        "{board}"
    );
    let assigned = o
        .assign_card(
            me(),
            serde_json::from_value(json!({
                "task":task, "member":"builder", "expected_cycle":1, "request_id":pending.id,
                "brief":"检查交付文件"
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    wait(&h, &task, |tree| tree.assignments[1].unreported).await;
    let current = tree(&h, &task).await;
    let builder = &current.assignments[1];
    assert_eq!(builder.id, assigned.assignment);
    let board = entry();
    assert!(
        !board.contains("待分派") && board.contains("c_1") && board.contains("shared/report.md"),
        "{board}"
    );
    let Caller::Member { session: dev, .. } = dev else {
        panic!()
    };
    let Caller::Member {
        session: parallel, ..
    } = parallel
    else {
        panic!()
    };
    fs::write(&report, "当前版本").unwrap();
    for (session, dir, member, note) in [
        (&dev, &first, "dev", "起草"),
        (builder.session.as_ref().unwrap(), &first, "builder", "复核"),
        (&parallel, &second, "dev", "其他任务"),
    ] {
        let info =
            h.s.tools
                .call(session, "team_info", json!({}))
                .await
                .unwrap();
        let cwd = Path::new(info["cwd"].as_str().unwrap());
        assert_eq!(cwd, dir.join("homes").join(member));
        assert_eq!(Path::new(info["public"].as_str().unwrap()), public);
        assert_eq!(
            Path::new(info["shared"].as_str().unwrap()),
            dir.join("shared")
        );
        assert_eq!(
            fs::read_to_string(cwd.join("../../../../main/public/guide")).unwrap(),
            "统一指引"
        );
        assert!(!dir.join("public").exists());
        fs::write(cwd.join("notes.md"), note).unwrap();
        if member == "builder" {
            assert_eq!(info["handoff"]["refs"], json!(["shared/report.md"]));
            assert_eq!(
                fs::read_to_string(cwd.join("../../shared/report.md")).unwrap(),
                "当前版本"
            );
        }
    }
    for (base, expected) in [(&first, "起草"), (&second, "其他任务")] {
        assert_eq!(
            fs::read_to_string(base.join("homes/dev/notes.md")).unwrap(),
            expected
        );
    }
    assert_eq!(
        fs::read_to_string(first.join("homes/builder/notes.md")).unwrap(),
        "复核"
    );
    assert!(!second.join("shared/report.md").exists());
    assert_ne!(
        git::current_branch(&first).await.unwrap(),
        git::current_branch(&second).await.unwrap()
    );
    o.cancel_task(me(), task, 1).await.unwrap();
    o.cancel_task(me(), other, 1).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn project_worktrees_page_by_task_and_keep_independent_errors() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let team = TeamId::from("demo");
    let first = create(&h, Driver::Me).await;
    o.finish(me(), finish(&first, 1)).await.unwrap();
    let second = create(&h, Driver::Me).await;
    let main = o.dirs.team_repo(&team);
    let meta = o.dirs.team_meta(&team);
    let public = o.dirs.public(&team);
    fs::write(main.join("unrelated"), "不统计").unwrap();
    fs::write(public.join("notice"), "统计").unwrap();
    fs::write(meta.join("rules.md"), "统计").unwrap();
    fs::create_dir_all(meta.join("memory")).unwrap();
    fs::write(meta.join("memory/note"), "不统计").unwrap();
    let page = o.team_worktrees(me(), team.clone(), 1, None).await.unwrap();
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 3);
    for (i, kind) in ["main", "meta"].iter().enumerate() {
        assert_eq!(items[i]["kind"], *kind);
        assert_eq!(items[i]["changed"], 1, "{page}");
        assert_eq!(items[i]["unborn"], false);
        assert!(
            chrono::DateTime::parse_from_rfc3339(items[i]["committed_at"].as_str().unwrap())
                .is_ok()
        );
    }
    assert_eq!(items[2]["task"], second.as_str());
    assert_eq!(items[2]["unborn"], true);
    assert_eq!(items[2]["head"], "");
    assert!(items[2].get("committed_at").is_none());
    assert_eq!(page["next_before"], second.as_str());
    let next = o
        .team_worktrees(me(), team.clone(), 1, Some(2))
        .await
        .unwrap();
    assert!(next.get("next_before").is_none());
    assert_eq!(next["items"].as_array().unwrap().len(), 1);
    let last = &next["items"][0];
    assert_eq!(last["task"], first.as_str());
    assert_eq!(last["status"], "done");
    assert_eq!(
        last["changed"],
        o.worktree_status(me(), first.clone()).await.unwrap()["changed"]
    );
    assert!(last["changed"].as_u64().unwrap() > 0);
    fs::rename(&public, main.join("missing")).unwrap();
    fs::rename(root(&h, &first), root(&h, &first).with_extension("moved")).unwrap();
    git::run_ok(
        &root(&h, &second),
        &["symbolic-ref", "HEAD", "refs/heads/other"],
    )
    .await
    .unwrap();
    let page = o
        .team_worktrees(me(), team.clone(), 10, None)
        .await
        .unwrap();
    for (i, code) in [
        (0, "public_missing"),
        (2, "worktree_mismatch"),
        (3, "worktree_missing"),
    ] {
        assert_eq!(page["items"][i]["error"]["code"], code, "{page}");
        assert!(page["items"][i].get("changed").is_none());
    }
    assert!(page["items"][0]["head"].is_string());
    assert_eq!(page["items"][1]["changed"], 1);
    assert!(!public.exists());
    assert!(
        o.team_worktrees(me(), team.clone(), 501, None)
            .await
            .is_err()
    );
    assert!(o.team_worktrees(me(), team, 10, Some(0)).await.is_err());
}
