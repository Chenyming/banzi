use super::*;
use banzi::workspace::{git::run_ok, programs::WriteTool};
use std::{fs, os::unix::fs::symlink};

fn write(v: Value) -> WriteTool {
    serde_json::from_value(v).unwrap()
}
async fn install(h: &Harness, name: &str, text: &str) {
    h.s.orchestrator
        .team_tool_write(
            me(),
            write(json!({"team":"demo","path":name,"previous":"","text":text,"executable":true})),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn project_tools_keep_other_changes_and_require_matching_previews() {
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    let id: TeamId = "demo".into();
    let repo = &h.repo;
    let tools = repo.join("tools");
    assert_eq!(
        o.team_tools(me(), id.clone()).await.unwrap()["files"],
        json!([])
    );
    fs::write(repo.join("public/a"), "unrelated").unwrap();
    run_ok(repo, &["add", "public/a"]).await.unwrap();
    install(&h, "printf", "#!/bin/sh\necho fixture\n").await;
    o.team_tool_write(
        me(),
        write(json!({"team":id,"path":"helpers/blue","previous":"","base64":"AP8="})),
    )
    .await
    .unwrap();
    let listing = o.team_tools(me(), id.clone()).await.unwrap();
    assert_eq!(listing["files"][1]["shadows"], true);
    let binary = o
        .team_tool_read(me(), id.clone(), "helpers/blue".into())
        .await
        .unwrap();
    assert!(binary.get("text").is_none());
    assert_eq!(fs::read(tools.join("helpers/blue")).unwrap(), [0, 255]);
    let r = o
        .team_tool_read(me(), id.clone(), "printf".into())
        .await
        .unwrap();
    assert!(r["executable"].as_bool().unwrap());
    assert!(
        o.team_tool_write(
            me(),
            write(json!({"team":id,"path":"printf","previous":"","text":"unwanted"}))
        )
        .await
        .is_err()
    );
    let changes = || {
        o.tool_changes(
            me(),
            MetaSelection {
                team: id.clone(),
                paths: vec!["tools/printf".into()],
            },
        )
    };
    let commit = |v: &Value| {
        o.commit_tools(
            me(),
            CommitMeta {
                team: id.clone(),
                paths: vec!["tools/printf".into()],
                message: "Add project program".into(),
                preview: v["preview"].as_str().unwrap().into(),
            },
        )
    };
    let first = changes().await.unwrap();
    assert_eq!(first["files"].as_array().unwrap().len(), 2);
    assert!(
        o.tool_changes(
            me(),
            MetaSelection {
                team: id.clone(),
                paths: vec!["public/a".into()]
            }
        )
        .await
        .is_err()
    );
    o.team_tool_write(
        me(),
        write(json!({"team":id,"path":"printf","previous":r["revision"],"executable":false})),
    )
    .await
    .unwrap();
    assert!(
        o.team_tool_write(
            me(),
            write(json!({"team":id,"path":"printf","previous":r["revision"],"remove":true}))
        )
        .await
        .is_err()
    );
    assert!(commit(&first).await.is_err());
    let second = changes().await.unwrap();
    let r = o
        .team_tool_read(me(), id.clone(), "printf".into())
        .await
        .unwrap();
    o.team_tool_write(me(),write(json!({"team":id,"path":"printf","previous":r["revision"],"text":"#!/bin/sh\necho changed\n","executable":true}))).await.unwrap();
    assert!(commit(&second).await.is_err());
    let last = changes().await.unwrap();
    let done = commit(&last).await.unwrap();
    assert_eq!(commit(&last).await.unwrap(), done);
    assert_eq!(
        run_ok(repo, &["show", "--format=", "--name-only", "HEAD"])
            .await
            .unwrap()
            .trim(),
        "tools/printf"
    );
    assert_eq!(
        run_ok(repo, &["diff", "--cached", "--name-only"])
            .await
            .unwrap()
            .trim(),
        "public/a"
    );
    assert!(
        run_ok(repo, &["ls-tree", "HEAD", "tools/printf"])
            .await
            .unwrap()
            .starts_with("100755")
    );
    let main = &o.team_worktrees(me(), id.clone(), 10, None).await.unwrap()["items"][0];
    assert_eq!(main["changed"], 1);
    assert_eq!(main["tools_changed"], 1);
    o.team_tool_write(
        me(),
        write(json!({"team":id,"path":"helpers/blue","previous":binary["revision"],"remove":true})),
    )
    .await
    .unwrap();
    assert!(!tools.join("helpers/blue").exists());
    // 工作树的 Git 配置忽略权限变化时，工具预览仍须捕获可执行位。
    run_ok(repo, &["config", "--local", "core.fileMode", "false"])
        .await
        .unwrap();
    let current = o
        .team_tool_read(me(), id.clone(), "printf".into())
        .await
        .unwrap();
    o.team_tool_write(
        me(),
        write(json!({"team":id,"path":"printf","previous":current["revision"],"executable":false})),
    )
    .await
    .unwrap();
    let mode_only = changes().await.unwrap();
    assert!(mode_only["diff"].as_str().unwrap().contains("100644"));
    commit(&mode_only).await.unwrap();
    assert!(
        run_ok(repo, &["ls-tree", "HEAD", "tools/printf"])
            .await
            .unwrap()
            .starts_with("100644")
    );
}

#[tokio::test]
async fn project_tools_reject_links_and_never_fall_back_on_invalid_entries() {
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    let id: TeamId = "demo".into();
    let root = o.dirs.tools(&id);
    let resolve = || {
        banzi::workspace::programs::resolve(
            &o.dirs,
            o.config.current().team(&id).unwrap(),
            "printf",
        )
    };
    assert!(!resolve().unwrap().path.starts_with(&root));
    for path in ["../public/a", "/x", "a/.git/config", "a/./b", "x//b"] {
        assert!(
            o.team_tool_write(
                me(),
                write(json!({"team":id,"path":path,"previous":"","text":"x"}))
            )
            .await
            .is_err()
        );
    }
    assert!(
        o.team_tools(
            Caller::Superagent {
                session: "s_1".into(),
                task: "t_1".into()
            },
            id.clone()
        )
        .await
        .is_err()
    );
    fs::write(root.join("printf"), "test").unwrap();
    assert!(resolve().is_err());
    let outside = h.repo.join("initial.txt");
    fs::hard_link(&outside, root.join("nested")).unwrap();
    assert!(
        o.team_tool_read(me(), id.clone(), "nested".into())
            .await
            .is_err()
    );
    fs::remove_file(root.join("nested")).unwrap();
    symlink(&outside, root.join("nested")).unwrap();
    assert!(o.team_tools(me(), id.clone()).await.is_err());
    assert!(
        o.tool_changes(
            me(),
            MetaSelection {
                team: id.clone(),
                paths: vec![]
            }
        )
        .await
        .is_err()
    );
    fs::remove_file(root.join("nested")).unwrap();
    fs::rename(&root, h.repo.join("external")).unwrap();
    symlink(h.repo.join("external"), &root).unwrap();
    assert!(o.team_tools(me(), id.clone()).await.is_err());
    assert!(resolve().is_err());
    assert!(
        o.team_worktrees(me(), id, 10, None).await.unwrap()["items"][0]["tools_error"].is_string()
    );
}

fn configure(h: &Harness, f: impl FnOnce(&mut toml::Value)) {
    let o = &h.s.orchestrator;
    let path = o.dirs.teams_config_dir().join("demo.toml");
    let mut cfg = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    f(&mut cfg);
    fs::write(path, toml::to_string(&cfg).unwrap()).unwrap();
    let reload = o.reload_config().unwrap();
    assert!(reload.ok && reload.broken_teams.is_empty(), "{reload:?}");
}
fn member(task: &TaskId, a: &AssignmentInfo) -> Caller {
    Caller::Member {
        session: a.session.clone().unwrap(),
        task: task.clone(),
        assignment: a.id.clone(),
    }
}

#[tokio::test]
async fn tool_arguments_environment_output_and_entry_are_scoped_to_request() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    install(&h,"present",r#"#!/bin/sh
set -eu
test "$1" = "$INPUT"
test "$2" = "$BANZI_REQUEST_ID"
test "$3" = "$BANZI_SESSION_ID:$BANZI_MEMBER"
test "$ROLE" = dev
test "$LABEL" = overridden
test "$HOST_VALUE" = "$HOME"
test "$PWD" = "$BANZI_HOME"
test "$(command -v present)" = "$BANZI_TOOLS/present"
printf %s "$1" > "$BANZI_SHARED/out.txt"
printf '{"message":"%s","artifacts":["shared/out.txt"],"data":{"card":"%s"}}' "$BANZI_REQUEST_ID" "$BANZI_ASSIGNMENT_ID"
echo Note >&2
"#).await;
    configure(&h, |cfg| {
        cfg["members"][0].as_table_mut().unwrap().insert("env".into(),toml::Value::try_from(json!({"ROLE":"{ctx.member}","LABEL":"secret-config-value","HOST_VALUE":"{env.HOME}"})).unwrap());
        let t = &mut cfg["tools"][0];
        t["program"] = "present".into();
        t["args"] = toml::Value::try_from([
            "{args.value}",
            "{ctx.request_id}",
            "{ctx.session_id}:{ctx.member}",
        ])
        .unwrap();
        t.as_table_mut().unwrap().insert(
            "env".into(),
            toml::Value::try_from(json!({"LABEL":"overridden","INPUT":"{args.value}"})).unwrap(),
        );
        t.as_table_mut()
            .unwrap()
            .insert("output_format".into(), "json".into());
    });
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    let a = tree(&h, &task).await.assignments.remove(0);
    let value = "中文 引号' \"\n{ctx.home}";
    let r = o
        .call_tool(member(&task, &a), "print", json!({"value":value}))
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].tool_requests[0].state.is_terminal()
    })
    .await;
    let row = &tree(&h, &task).await.assignments[0].tool_requests[0];
    assert_eq!(row.state, ToolRequestState::Done, "{row:?}");
    assert_eq!(row.result.as_ref().unwrap()["message"], r.request.as_str());
    assert_eq!(row.result.as_ref().unwrap()["data"]["card"], a.id.as_str());
    assert!(row.program.as_ref().unwrap().ends_with("/tools/present"));
    assert_eq!(row.program_sha256.as_ref().unwrap().len(), 64);
    assert_eq!(
        fs::read_to_string(o.dirs.shared(&"demo".into(), &task).join("out.txt")).unwrap(),
        value
    );
    let stored: String =
        h.s.store
            .conn()
            .query_row("SELECT execution||command FROM tool_requests", [], |r| {
                r.get(0)
            })
            .unwrap();
    assert!(
        !stored.contains("secret-config-value")
            && !stored.contains("HOST_VALUE")
            && !stored.contains(value)
    );
    let slow = o
        .call_tool(member(&task, &a), "slow", json!({}))
        .await
        .unwrap();
    o.call_tool(member(&task, &a), "print", json!({"value":"not executed"}))
        .await
        .unwrap();
    fs::write(
        h.repo.join("tools/present"),
        "#!/bin/sh\necho replaced > replaced",
    )
    .unwrap();
    o.cancel_request(
        me(),
        ToolRequestRef {
            request: slow.request,
        },
    )
    .await
    .unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].tool_requests[2].state.is_terminal()
    })
    .await;
    let t = tree(&h, &task).await;
    assert_eq!(
        t.assignments[0].tool_requests[2].state,
        ToolRequestState::Failed
    );
    assert!(
        !o.dirs
            .task_home(&"demo".into(), &task, &a.member)
            .join("replaced")
            .exists()
    );
    o.cancel_task(me(), task, 1).await.unwrap();
}

fn hooks(h: &Harness, defs: Value) {
    configure(h, |cfg| {
        let names = defs
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        cfg["members"][0]
            .as_table_mut()
            .unwrap()
            .insert("hooks".into(), toml::Value::try_from(names).unwrap());
        cfg.as_table_mut()
            .unwrap()
            .insert("hooks".into(), toml::Value::try_from(defs).unwrap());
    });
}
fn hook(name: &str, trigger: &str, script: &str) -> Value {
    json!({"name":name,"trigger":trigger,"program":"/bin/sh","workdir":"shared","args":["-c",script],"timeout_seconds":10})
}
fn report(status: &str) -> ReportParams {
    serde_json::from_value(json!({"status":status,"summary":"交付"})).unwrap()
}
const START: &str = "before_assignment_start";
const VERIFY: &str = "before_assignment_done";
const DONE: &str = "after_assignment_done";
const FAILED: &str = "after_assignment_failed";
const CANCEL: &str = "after_assignment_cancelled";

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn download_rejects_empty_delivery_merges_artifacts_and_runs_ordered_post_hooks() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let script = include_str!("../../docs/ops/configuration.md")
        .split("#!/usr/bin/env python3\n")
        .nth(1)
        .unwrap()
        .split("\n\x60\x60\x60")
        .next()
        .unwrap();
    install(
        &h,
        "verify-downloads",
        &format!("#!/usr/bin/env python3\n{script}\n"),
    )
    .await;
    hooks(
        &h,
        json!([
            {"name":"prepare","trigger":START,"program":"mkdir","workdir":"shared","args":["-p","downloads/{ctx.assignment_id}"]},
            {"name":"verify","trigger":VERIFY,"program":"verify-downloads","env":{"OUTPUT_DIR":"{ctx.shared}/downloads/{ctx.assignment_id}"},"workdir":"shared","output_format":"json"},
            hook("extra",VERIFY,"echo checked >> stages"),
            hook("first",DONE,"echo first >> stages; exit 4"),
            hook("second",DONE,"echo second >> stages")
        ]),
    );
    let task = create(&h, Driver::Me).await;
    let card = o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Running
    })
    .await;
    let row = &tree(&h, &task).await.assignments[0];
    let shared = o.dirs.shared(&"demo".into(), &task);
    let folder = shared.join("downloads").join(card.assignment.as_str());
    assert!(folder.is_dir());
    let caller = member(&task, row);
    let rejection = o.report(caller.clone(), report("done")).await.unwrap_err();
    assert!(
        rejection.to_string().contains("缺少有效的 PDF"),
        "{rejection}"
    );
    let t = tree(&h, &task).await;
    let a = &t.assignments[0];
    assert_eq!(a.state, AssignmentState::Running);
    assert_eq!(a.tool_requests[2].state, ToolRequestState::Cancelled);
    assert!(!shared.join("stages").exists());
    fs::write(folder.join("甲.pdf"), b"%PDF").unwrap();
    fs::write(folder.join("b.pdf"), b"%PDF").unwrap();
    let mut done = report("done");
    let first = format!("shared/downloads/{}/甲.pdf", a.id);
    let second = format!("shared/downloads/{}/b.pdf", a.id);
    done.artifacts = vec![first.clone()];
    let receipt = o.report(caller, done).await.unwrap();
    assert_eq!(receipt.artifacts, [first, second]);
    wait(&h, &task, |t| {
        t.assignments[0]
            .tool_requests
            .iter()
            .all(|r| r.state.is_terminal())
    })
    .await;
    let t = tree(&h, &task).await;
    let a = &t.assignments[0];
    assert_eq!(a.state, AssignmentState::Done);
    assert_eq!(a.report.as_ref().unwrap().artifacts, receipt.artifacts);
    assert_eq!(a.tool_requests.len(), 7);
    assert_eq!(a.tool_requests[5].state, ToolRequestState::Failed);
    assert_eq!(a.tool_requests[6].state, ToolRequestState::Done);
    assert_eq!(
        fs::read_to_string(shared.join("stages")).unwrap(),
        "checked\nfirst\nsecond\n"
    );
    assert_eq!(o.trace(task.clone()).await.unwrap().tool_calls, 0);
    o.finish(
        me(),
        FinishParams {
            task: Some(task),
            expected_cycle: 1,
            summary: "完毕".into(),
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn preparation_failure_never_launches_member_and_runs_failure_hook() {
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    hooks(
        &h,
        json!([
            hook("setup", START, "exit 3"),
            hook("skip", START, "touch unexpected"),
            hook("failure", FAILED, "echo failed > failed")
        ]),
    );
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Failed
            && t.assignments[0]
                .tool_requests
                .iter()
                .all(|r| r.state.is_terminal())
    })
    .await;
    let a = &tree(&h, &task).await.assignments[0];
    assert_eq!(a.tool_requests.len(), 3);
    assert_eq!(a.tool_requests[0].exit_code, Some(3));
    assert_eq!(a.tool_requests[1].state, ToolRequestState::Cancelled);
    assert_eq!(a.tool_requests[2].state, ToolRequestState::Done, "{a:?}");
    assert!(
        !o.dirs
            .shared(&"demo".into(), &task)
            .join("unexpected")
            .exists()
    );
    assert_eq!(
        h.s.store
            .conn()
            .query_row(
                "SELECT generation FROM sessions WHERE id=?",
                [banzi::store::seq_of(a.session.as_ref().unwrap().as_str())],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn concurrent_completion_cannot_bypass_checks_and_cancellation_stops_the_process() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    hooks(
        &h,
        json!([
            hook("pending", VERIFY, "echo $$ > running; sleep 30"),
            hook("cancelled", CANCEL, "echo cancelled > cancelled")
        ]),
    );
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    let a = tree(&h, &task).await.assignments.remove(0);
    let caller = member(&task, &a);
    let check = tokio::spawn({
        let o = o.clone();
        let caller = caller.clone();
        async move { o.report(caller, report("done")).await }
    });
    let shared = o.dirs.shared(&"demo".into(), &task);
    wait(&h, &task, |_| shared.join("running").exists()).await;
    let req = tree(&h, &task).await.assignments[0].tool_requests[0]
        .id
        .clone();
    assert!(
        o.cancel_request(me(), ToolRequestRef { request: req })
            .await
            .is_err()
    );
    assert!(
        o.call_tool(caller.clone(), "print", json!({"value":"x"}))
            .await
            .is_err()
    );
    assert!(o.report(caller.clone(), report("done")).await.is_err());
    assert!(o.report(caller, report("failed")).await.is_err());
    o.cancel_assignment(me(), AssignmentRef { assignment: a.id })
        .await
        .unwrap();
    assert!(check.await.unwrap().is_err());
    wait(&h, &task, |t| {
        t.assignments[0]
            .tool_requests
            .iter()
            .all(|r| r.state.is_terminal())
    })
    .await;
    let a = &tree(&h, &task).await.assignments[0];
    assert_eq!(a.state, AssignmentState::Cancelled);
    assert_eq!(a.tool_requests.len(), 2);
    assert_eq!(a.tool_requests[0].state, ToolRequestState::Cancelled);
    assert_eq!(a.tool_requests[1].state, ToolRequestState::Done);
    let pid = fs::read_to_string(shared.join("running"))
        .unwrap()
        .trim()
        .parse::<i32>()
        .unwrap();
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    assert!(shared.join("cancelled").exists());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_whole_task_stops_startup_and_skips_unbound_cards() {
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    hooks(
        &h,
        json!([
            hook("hold", START, "touch pending; sleep 30"),
            hook("end", CANCEL, "echo $BANZI_ASSIGNMENT_ID >> end")
        ]),
    );
    let task = create(&h, Driver::Me).await;
    let card = o.assign(me(), assign(&task)).await.unwrap();
    let shared = o.dirs.shared(&"demo".into(), &task);
    wait(&h, &task, |_| shared.join("pending").exists()).await;
    o.assign(me(), assign(&task)).await.unwrap();
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[0].state, AssignmentState::Queued);
    assert!(t.assignments[1].session.is_none());
    o.cancel_task(me(), task.clone(), 1).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0]
            .tool_requests
            .iter()
            .all(|r| r.state.is_terminal())
    })
    .await;
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[0].tool_requests.len(), 2);
    assert!(t.assignments[1].tool_requests.is_empty());
    assert_eq!(
        fs::read_to_string(shared.join("end")).unwrap().trim(),
        card.assignment.as_str()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cleanup_blocks_only_its_member_and_each_reused_assignment_prepares_once() {
    let h = setup(json!([{"steps":[]},{"steps":[]}]), "worktree").await;
    let o = &h.s.orchestrator;
    hooks(
        &h,
        json!([
            hook(
                "start",
                START,
                "test -d \"$BANZI_CACHE\" && echo $BANZI_ASSIGNMENT_ID >> starts"
            ),
            hook(
                "closing",
                DONE,
                "touch closing; while ! test -e release; do sleep 0.05; done"
            )
        ]),
    );
    let task = create(&h, Driver::Me).await;
    let shared = o.dirs.shared(&"demo".into(), &task);
    let first = o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| t.assignments[0].unreported).await;
    let a = tree(&h, &task).await.assignments.remove(0);
    o.report(member(&task, &a), report("done")).await.unwrap();
    wait(&h, &task, |_| shared.join("closing").exists()).await;
    assert!(
        o.finish(
            me(),
            FinishParams {
                expected_cycle: 1,
                task: Some(task.clone()),
                summary: "完成".into()
            }
        )
        .await
        .is_err()
    );
    assert!(
        o.user_prompt(me(), a.session.clone().unwrap(), vec!["过早输入".into()])
            .await
            .is_err()
    );
    let second = o.assign(me(), assign(&task)).await.unwrap();
    assert_eq!(second.state, AssignmentState::Queued);
    let other = create(&h, Driver::Me).await;
    o.assign(me(), assign(&other)).await.unwrap();
    wait(&h, &other, |t| {
        t.assignments[0].state == AssignmentState::Running
    })
    .await;
    assert_eq!(
        tree(&h, &task).await.assignments[1].state,
        AssignmentState::Queued
    );
    fs::write(shared.join("release"), "").unwrap();
    wait(&h, &task, |t| {
        t.assignments[1].state == AssignmentState::Running
    })
    .await;
    let t = tree(&h, &task).await;
    assert_eq!(a.session, t.assignments[1].session);
    assert_eq!(
        fs::read_to_string(shared.join("starts")).unwrap(),
        format!("{}\n{}\n", first.assignment, second.assignment)
    );
    o.cancel_task(me(), task, 1).await.unwrap();
    o.cancel_task(me(), other, 1).await.unwrap();
}

#[tokio::test]
async fn timeout_and_invalid_delivery_fail_without_accepting_done() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let mut slow = hook("hold", VERIFY, "sleep 30");
    slow["timeout_seconds"] = json!(1);
    hooks(&h, json!([slow]));
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    let caller = member(&task, &tree(&h, &task).await.assignments[0]);
    assert!(
        o.report(caller.clone(), report("done"))
            .await
            .unwrap_err()
            .to_string()
            .contains("超时")
    );
    let t = tree(&h, &task).await;
    assert_eq!(
        t.assignments[0].tool_requests[0].state,
        ToolRequestState::TimedOut
    );
    let mut bad = hook(
        "verify",
        VERIFY,
        r#"echo '{{"artifacts":["../other.txt"]}}'"#,
    );
    bad["output_format"] = json!("json");
    hooks(
        &h,
        json!([bad, hook("failed", FAILED, "echo reason > failure")]),
    );
    assert!(
        o.report(caller.clone(), report("done"))
            .await
            .unwrap_err()
            .to_string()
            .contains("交付")
    );
    let t = tree(&h, &task).await;
    assert!(t.assignments[0].report.is_none());
    assert_eq!(t.assignments[0].tool_requests[1].exit_code, Some(0));
    assert_eq!(
        t.assignments[0].tool_requests[1].state,
        ToolRequestState::Failed
    );
    o.report(caller, report("failed")).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].tool_requests[2].state.is_terminal()
    })
    .await;
    assert!(
        o.dirs
            .shared(&"demo".into(), &task)
            .join("failure")
            .exists()
    );
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn changed_checks_are_not_substituted_while_waiting_and_cannot_approve_old_input() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let hold = hook(
        "hold",
        VERIFY,
        "touch checking; while ! test -e release; do sleep 0.05; done",
    );
    hooks(&h, json!([hold, hook("changed", VERIFY, "touch old")]));
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    let caller = member(&task, &tree(&h, &task).await.assignments[0]);
    let worker = tokio::spawn({
        let o = o.clone();
        let caller = caller.clone();
        async move { o.report(caller, report("done")).await }
    });
    let shared = o.dirs.shared(&"demo".into(), &task);
    wait(&h, &task, |_| shared.join("checking").exists()).await;
    hooks(&h, json!([hold, hook("changed", VERIFY, "touch new")]));
    fs::write(shared.join("release"), "").unwrap();
    assert!(worker.await.unwrap().is_err());
    assert!(!shared.join("old").exists() && !shared.join("new").exists());
    o.report(caller, report("done")).await.unwrap();
    assert!(shared.join("new").exists());
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn recovering_a_running_assignment_does_not_trigger_start_or_failure_again() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    hooks(
        &h,
        json!([
            hook("init", START, "echo init >> starts"),
            hook("failed", FAILED, "touch failed")
        ]),
    );
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Running
    })
    .await;
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    o.host.stop(&session).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Interrupted && t.task.recovery_available
    })
    .await;
    o.recover_task_flow(me(), task.clone(), true).await.unwrap();
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[0].state, AssignmentState::Running);
    assert_eq!(t.assignments[0].tool_requests.len(), 1);
    assert_eq!(
        fs::read_to_string(o.dirs.shared(&"demo".into(), &task).join("starts")).unwrap(),
        "init\n"
    );
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn restart_never_replays_or_accepts_an_unknown_prepare_result() {
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    hooks(
        &h,
        json!([
            hook("prepare", START, "echo started >> runs; sleep 30"),
            hook("late", START, "touch late")
        ]),
    );
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    let shared = o.dirs.shared(&"demo".into(), &task);
    wait(&h, &task, |_| shared.join("runs").exists()).await;
    o.shutdown_commands().await.unwrap();
    // 恢复一次模拟异常关停时的持久状态。一条已开始、另一条尚未运行，均不能重放。
    h.s.store.conn().execute("UPDATE tool_requests SET state=CASE WHEN tool='prepare' THEN 'running' ELSE 'queued' END, ended_at=NULL,error=NULL",[]).unwrap();
    let dirs = o.dirs.clone();
    let s = banzi::daemon::build(
        dirs.clone(),
        h.s.config.clone(),
        Store::open(&dirs.sqlite()).unwrap(),
    );
    banzi::orchestrator::recovery::recover_on_start(&s.orchestrator)
        .await
        .unwrap();
    let check = || s.orchestrator.status(me(), TaskRef { task: task.clone() });
    let before = check().await.unwrap();
    assert!(
        before.assignments[0]
            .tool_requests
            .iter()
            .all(|r| r.state == ToolRequestState::Interrupted)
    );
    s.orchestrator
        .recover_task_flow(me(), task.clone(), true)
        .await
        .unwrap();
    let after = check().await.unwrap();
    assert_eq!(
        after.assignments[0].state,
        AssignmentState::Failed,
        "{:?}",
        after.assignments[0]
    );
    // 允许恢复带队人，不能为检查结果未知的分派启动成员。
    let member = after.assignments[0].session.as_ref().unwrap();
    assert!(!s.host.is_running(member));
    assert_eq!(
        s.store
            .conn()
            .query_row(
                "SELECT generation FROM sessions WHERE id=?",
                [banzi::store::seq_of(member.as_str())],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    assert_eq!(
        fs::read_to_string(shared.join("runs")).unwrap(),
        "started\n"
    );
    assert!(!shared.join("late").exists());
    s.orchestrator.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn turn_limit_runs_the_failure_chain_only_once() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let o = &h.s.orchestrator;
    hooks(
        &h,
        json!([
            hook("failed", FAILED, "echo $BANZI_TRIGGER >> failed"),
            hook("not_completed", DONE, "touch done")
        ]),
    );
    let task = create(&h, Driver::Me).await;
    let mut params = assign(&task);
    params.max_turns = Some(1);
    o.assign(me(), params).await.unwrap();
    wait(&h, &task, |t| {
        let a = &t.assignments[0];
        a.state == AssignmentState::Failed
            && a.tool_requests
                .first()
                .is_some_and(|r| r.state.is_terminal())
    })
    .await;
    o.schedule().await.unwrap();
    let a = &tree(&h, &task).await.assignments[0];
    assert_eq!(a.tool_requests.len(), 1);
    assert_eq!(a.tool_requests[0].state, ToolRequestState::Done);
    let shared = o.dirs.shared(&"demo".into(), &task);
    assert_eq!(
        fs::read_to_string(shared.join("failed")).unwrap(),
        "after_assignment_failed\n"
    );
    assert!(!shared.join("done").exists());
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn failures_of_a_removed_hook_do_not_trip_a_new_tool_with_the_same_name() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    hooks(&h, json!([hook("check", VERIFY, "exit 1")]));
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    let caller = member(&task, &tree(&h, &task).await.assignments[0]);
    let threshold = h.s.config.current().global.breakers.tool_failures.count;
    assert!(threshold > 1);
    for _ in 1..threshold {
        let error = o.report(caller.clone(), report("done")).await.unwrap_err();
        assert!(error.to_string().contains("check"), "{error}");
    }
    o.cancel_task(me(), task, 1).await.unwrap();

    configure(&h, |cfg| {
        cfg.as_table_mut().unwrap().remove("hooks");
        cfg["members"][0].as_table_mut().unwrap().remove("hooks");
        cfg["tools"][1]["name"] = "check".into();
        cfg["tools"][1]["program"] = "false".into();
        cfg["members"][0]["tools"][1] = "check".into();
    });
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    let caller = member(&task, &tree(&h, &task).await.assignments[0]);
    o.call_tool(caller.clone(), "check", json!({}))
        .await
        .unwrap();
    // 同会话的下一条命令跑完时，前一条已完成熔断计数。
    o.call_tool(caller, "print", json!({"value":"ok"}))
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].tool_requests[1].state.is_terminal()
    })
    .await;
    let requests = &tree(&h, &task).await.assignments[0].tool_requests;
    assert_eq!(requests[0].state, ToolRequestState::Failed);
    assert_eq!(requests[1].state, ToolRequestState::Done);
    assert!(o.breakers().await.unwrap().is_empty());
    o.cancel_task(me(), task, 1).await.unwrap();
}
