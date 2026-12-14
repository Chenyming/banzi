use super::*;
async fn audit_answer(
    h: &Harness,
    q: AttentionId,
) -> banzi::error::Result<banzi::router::attention::AttentionItem> {
    h.s.orchestrator
        .answer_attention(
            me(),
            q,
            Answer {
                option: None,
                text: Some("答复".into()),
                updated_input: None,
            },
        )
        .await
}
async fn audit_ask(h: &Harness, task: &TaskId) -> AttentionId {
    let lead = tree(h, task).await.task.superagent_session.unwrap();
    h.s.orchestrator
        .ask_me(
            Caller::Superagent {
                task: task.clone(),
                session: lead,
            },
            AskMeParams {
                task: Some(task.clone()),
                question: "是否暂停?".into(),
                context: None,
            },
        )
        .await
        .unwrap()
}
#[tokio::test]
async fn audit_cancel_question() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Superagent).await;
    let q = audit_ask(&h, &task).await;
    h.s.orchestrator
        .cancel_task(me(), task.clone())
        .await
        .unwrap();
    let before =
        h.s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .any(|n| n.id == q);
    let err = audit_answer(&h, q.clone()).await.err();
    let after =
        h.s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .any(|n| n.id == q);
    assert!(!before && !after && err.is_some());
    assert_eq!(
        h.s.router
            .attention
            .get(&q)
            .unwrap()
            .resolution
            .unwrap()
            .reason,
        banzi::router::attention::CloseReason::TaskEnded
    );
}
#[tokio::test]
async fn audit_recover_question() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Superagent).await;
    let o = &h.s.orchestrator;
    let q = audit_ask(&h, &task).await;
    let paused = tree(&h, &task).await.task;
    let recover = o.recover_task_flow(me(), task.clone(), false).await;
    let new = o.assign(me(), assign(&task)).await;
    assert_eq!(paused.wait_reason.as_deref(), Some("等待回答"));
    assert!(recover.is_err() && new.is_err());
    assert!(h.s.router.attention.get(&q).unwrap().resolution.is_none());
    let second = audit_ask(&h, &task).await;
    audit_answer(&h, q).await.unwrap();
    assert_eq!(tree(&h, &task).await.task.state, TaskState::WaitingForMe);
    audit_answer(&h, second).await.unwrap();
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Running);
}
#[tokio::test]
async fn audit_merge_recover() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let first = o.assign(me(), assign(&task)).await.unwrap();
    let dir = std::path::PathBuf::from(tree(&h, &task).await.assignments[0].cwd.as_ref().unwrap());
    std::fs::write(dir.join("before-interrupt"), "第一轮").unwrap();
    banzi::workspace::git::run_ok(&dir, &["add", "before-interrupt"])
        .await
        .unwrap();
    banzi::workspace::git::run_ok(&dir, &["commit", "-m", "Before interruption"])
        .await
        .unwrap();
    stop_requester(&h, &task).await;
    let merge = || {
        o.merge(
            me(),
            MergeParams {
                task: Some(task.clone()),
                members: vec![],
            },
        )
    };
    let r1 = merge().await;
    assert!(h.repo.join("before-interrupt").exists());
    let t = tree(&h, &task).await;
    r1.unwrap();
    assert!(t.assignments[0].merged);
    let rr = o.recover_task_flow(me(), task.clone(), true).await;
    let t = tree(&h, &task).await;
    let a = &t.assignments[0];
    rr.unwrap();
    assert_eq!(a.state, AssignmentState::Running);
    let cwd = std::path::PathBuf::from(a.cwd.as_ref().unwrap());
    std::fs::write(cwd.join("recovered-file"), "第二轮").unwrap();
    o.report(
        Caller::Member {
            task: task.clone(),
            assignment: first.assignment,
            session: a.session.clone().unwrap(),
        },
        serde_json::from_value(json!({"status":"done","summary":"完成"})).unwrap(),
    )
    .await
    .unwrap();
    let r2 = merge().await;
    let t = tree(&h, &task).await;
    r2.unwrap();
    assert!(t.assignments[0].merged && h.repo.join("recovered-file").exists());
    assert!(merge().await.is_err());
    let log = banzi::workspace::git::run_ok(&cwd, &["log", "-1", "--format=%B"])
        .await
        .unwrap();
    assert!(
        log.contains(&format!("banzi({task}/{}): 完成", a.id))
            && log.contains("Member: dev")
            && log.contains("Card-Version: ")
            && log.contains("Status: done")
    );
    let log = banzi::workspace::git::run_ok(&h.repo, &["log", "-1", "--format=%B"])
        .await
        .unwrap();
    assert!(log.contains(&format!("merge({task}/dev)")) && log.contains("Source-Commit: "));
    // fake 的 wait 不会自行结束轮次。关闭已完成的实例，续接应复用原目录。
    h.s.host.stop(a.session.as_ref().unwrap()).await.unwrap();
    h.s.host.flush_session(a.session.as_ref().unwrap()).await;
    let mut next = assign(&task);
    next.continue_of = Some(a.id.clone());
    o.assign(me(), next).await.unwrap();
    let t = tree(&h, &task).await;
    let next = &t.assignments[1];
    assert_eq!(next.cwd, a.cwd);
    assert_eq!(next.branch, a.branch);
    std::fs::write(cwd.join("continued"), "续接").unwrap();
    o.report(
        Caller::Member {
            task: task.clone(),
            assignment: next.id.clone(),
            session: next.session.clone().unwrap(),
        },
        serde_json::from_value(json!({"status":"failed","summary":"完成"})).unwrap(),
    )
    .await
    .unwrap();
    let log = banzi::workspace::git::run_ok(&cwd, &["log", "-1", "--format=%B"])
        .await
        .unwrap();
    assert!(
        log.contains(&format!("banzi({task}/{}): 完成", next.id)) && log.contains("Status: failed")
    );
    assert!(!tree(&h, &task).await.assignments[1].merged);
    merge().await.unwrap();
    assert!(h.repo.join("continued").exists());
    assert!(merge().await.is_err());
}
#[tokio::test]
async fn audit_memory_commit_error() {
    use banzi::memory::*;
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let p =
        h.s.memory
            .propose(
                &"demo".into(),
                None,
                None,
                ProposeParams {
                    path: None,
                    layer: Layer::Global,
                    content: "# 仅为审核的备忘 target2026".into(),
                    evidence: "回退测试".into(),
                },
            )
            .await
            .unwrap();
    let root = o.dirs.global_memory();
    std::fs::write(root.join(".git/index.lock"), "busy").unwrap();
    let approve = o.decide_memory(me(), &p.id, true).await;
    std::fs::remove_file(root.join(".git/index.lock")).unwrap();
    let reject = o.decide_memory(me(), &p.id, false).await;
    let visible =
        h.s.memory
            .read(&"demo".into(), Layer::Global, &p.path)
            .await
            .is_ok();
    let indexed =
        h.s.memory
            .injection(&"demo".into())
            .await
            .unwrap()
            .contains("target2026");
    let receipt = h.s.memory.decision(&p.id).unwrap();
    let s = restart_services(&h).await;
    assert!(approve.is_err());
    reject.unwrap();
    assert_eq!(receipt, Some(false));
    assert!(!visible && !indexed && !root.join(&p.path).exists());
    assert_eq!(
        s.store
            .conn()
            .query_row(
                "select count(*) from intents where kind='memory_decide'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}
#[tokio::test]
async fn audit_drain_crash() {
    for restart in [false, true] {
        drain_after_exit(restart).await;
    }
}
async fn drain_after_exit(restart: bool) {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    add_test_member(&h, "reader", "worktree");
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let first = o.assign(me(), assign(&task)).await.unwrap();
    let mut b = assign(&task);
    b.member = "reader".into();
    b.after.push(first.assignment.clone());
    o.assign(me(), b).await.unwrap();
    let p = board_edit(
        &h,
        &task,
        tree(&h, &task).await.board.revision,
        "pause",
        Value::Null,
    )
    .await
    .unwrap();
    stop_requester(&h, &task).await;
    let interrupted = tree(&h, &task).await.board;
    let s = if restart {
        restart_services(&h).await
    } else {
        h.s.clone()
    };
    let o = &s.orchestrator;
    o.recover_task_flow(me(), task.clone(), true).await.unwrap();
    let t = tree(&h, &task).await;
    o.report(
        Caller::Member {
            task: task.clone(),
            assignment: first.assignment,
            session: t.assignments[0].session.clone().unwrap(),
        },
        serde_json::from_value(json!({"status":"done","summary":"已收尾"})).unwrap(),
    )
    .await
    .unwrap();
    o.schedule().await.unwrap();
    let end = tree(&h, &task).await;
    assert_eq!(p.hold.as_deref(), Some("drain"));
    assert_eq!(interrupted.hold.as_deref(), Some("interrupted"));
    assert_eq!(t.board.hold.as_deref(), Some("drain"));
    assert_eq!(p.drain, end.board.drain);
    assert_eq!(end.assignments[1].state, AssignmentState::Queued);
}
#[tokio::test]
async fn audit_cancel_help_during_interrupt() {
    for resume_first in [true, false] {
        cancel_help_in_order(resume_first).await;
    }
}
async fn cancel_help_in_order(resume_first: bool) {
    let (h, task) = interrupted_with_running_helper().await;
    let o = &h.s.orchestrator;
    let t = tree(&h, &task).await;
    o.cancel_assignment(
        me(),
        AssignmentRef {
            assignment: t.assignments[1].id.clone(),
        },
    )
    .await
    .unwrap();
    let t = tree(&h, &task).await;
    let hold = t.board.hold;
    if resume_first {
        o.recover_task_flow(me(), task.clone(), true).await.unwrap();
        o.schedule().await.unwrap();
        assert!(
            !h.s.store
                .conn()
                .query_row(
                    "SELECT delivered OR failure_reviewed FROM capability_requests",
                    [],
                    |r| r.get::<_, bool>(0)
                )
                .unwrap()
        );
    }
    let t = tree(&h, &task).await;
    let p = board_edit(&h, &task, t.board.revision, "publish", Value::Null)
        .await
        .unwrap();
    if !resume_first {
        o.recover_task_flow(me(), task.clone(), true).await.unwrap();
    }
    for _ in 0..4 {
        o.schedule().await.unwrap();
    }
    let t = tree(&h, &task).await;
    let again = board_edit(&h, &task, t.board.revision, "publish", Value::Null).await;
    for _ in 0..4 {
        o.schedule().await.unwrap();
    }
    let t = tree(&h, &task).await;
    assert_eq!(hold.as_deref(), Some("failed"));
    assert_eq!(p.hold.as_deref(), (!resume_first).then_some("interrupted"));
    again.unwrap();
    assert_eq!(
        t.capability_requests[0].state,
        CapabilityRequestState::Cancelled
    );
    assert_eq!(
        h.s.store
            .conn()
            .query_row(
                "select delivered,failure_reviewed from capability_requests",
                [],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?))
            )
            .unwrap(),
        (true, true)
    );
}
#[tokio::test]
async fn audit_unanswered_after_restart() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Superagent).await;
    let q = audit_ask(&h, &task).await;
    let s = restart_services(&h).await;
    let o = &s.orchestrator;
    let new = o.assign(me(), assign(&task)).await.unwrap();
    let res = o.recover_task_flow(me(), task.clone(), true).await;
    let t = o.status(me(), TaskRef { task }).await.unwrap();
    assert_eq!(new.state, AssignmentState::Queued);
    assert_eq!(res.unwrap().state, TaskState::WaitingForMe);
    assert_eq!(t.assignments[0].state, AssignmentState::Queued);
    assert!(s.router.attention.get(&q).unwrap().resolution.is_none());
    o.answer_attention(
        me(),
        q,
        Answer {
            option: None,
            text: Some("继续".into()),
            updated_input: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(
        o.status(me(), TaskRef { task: t.task.id })
            .await
            .unwrap()
            .assignments[0]
            .state,
        AssignmentState::Running
    );
}
#[tokio::test]
async fn audit_old_commit_after_redo() {
    let (h, task, cwd) = failed_commit().await;
    let git = |args| banzi::workspace::git::run_ok(&cwd, args);
    let mut p = tree(&h, &task).await.board;
    p.draft[0].brief = "A2 重新执行".into();
    let p = board_edit(&h, &task, p.revision, "save", json!(p.draft))
        .await
        .unwrap();
    board_edit(&h, &task, p.revision, "publish", Value::Null)
        .await
        .unwrap();
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[1].state, AssignmentState::Running);
    std::fs::write(cwd.join("out.txt"), "A2 改了一半").unwrap();
    drop(restart_services(&h).await);
    let s = restart_services(&h).await;
    let end = s.orchestrator.status(me(), TaskRef { task }).await.unwrap();
    assert_eq!(end.assignments[0].state, AssignmentState::Interrupted);
    assert_eq!(end.assignments[1].state, AssignmentState::Interrupted);
    assert!(git(&["show", "HEAD:out.txt"]).await.is_err());
    assert_eq!(
        std::fs::read_to_string(cwd.join("out.txt")).unwrap(),
        "A2 改了一半"
    );
}
#[tokio::test]
async fn audit_cancel_merge() {
    let (h, task, q) = pending_merge().await;
    let o = &h.s.orchestrator;
    o.cancel_task(me(), task.clone()).await.unwrap();
    let before =
        h.s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .any(|n| n.id == q);
    let err = o
        .answer_attention(
            me(),
            q.clone(),
            Answer {
                option: Some("reject".into()),
                text: None,
                updated_input: None,
            },
        )
        .await
        .err();
    let after =
        h.s.router
            .attention
            .open_items()
            .unwrap()
            .iter()
            .any(|n| n.id == q);
    assert!(!before && !after && err.is_some());
    assert_eq!(
        h.s.router
            .attention
            .get(&q)
            .unwrap()
            .resolution
            .unwrap()
            .reason,
        banzi::router::attention::CloseReason::TaskEnded
    );
}

async fn failed_commit() -> (Harness, TaskId, std::path::PathBuf) {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let first = o.assign(me(), assign(&task)).await.unwrap();
    let a = tree(&h, &task).await.assignments.remove(0);
    let cwd = std::path::PathBuf::from(a.cwd.as_ref().unwrap());
    let git = |args| banzi::workspace::git::run_ok(&cwd, args);
    let dotgit = git(&["rev-parse", "--absolute-git-dir"]).await.unwrap();
    let lock = std::path::PathBuf::from(dotgit.trim()).join("index.lock");
    std::fs::write(cwd.join("out.txt"), "A1 已完成").unwrap();
    std::fs::write(&lock, "busy").unwrap();
    let r = o
        .report(
            Caller::Member {
                task: task.clone(),
                assignment: first.assignment,
                session: a.session.unwrap(),
            },
            serde_json::from_value(json!({"status":"done","summary":"A1 第一次上报"})).unwrap(),
        )
        .await;
    assert!(r.is_err());
    std::fs::remove_file(&lock).unwrap();
    assert_eq!(
        tree(&h, &task).await.assignments[0].state,
        AssignmentState::Interrupted
    );

    (h, task, cwd)
}
#[tokio::test]
async fn audit_confirm_after_two_restarts() {
    let (h, task, cwd) = failed_commit().await;
    let first = restart_services(&h).await;
    drop(first);
    let s = restart_services(&h).await;
    let pending = s
        .router
        .attention
        .open_items()
        .unwrap()
        .into_iter()
        .filter(|i| i.payload["commit_intent"].is_number())
        .collect::<Vec<_>>();
    assert_eq!(pending.len(), 1);
    assert!(
        banzi::workspace::git::run_ok(&cwd, &["show", "HEAD:out.txt"])
            .await
            .is_err()
    );
    let confirm = || {
        s.orchestrator.answer_attention(
            me(),
            pending[0].id.clone(),
            Answer {
                option: Some("confirm_commit".into()),
                text: None,
                updated_input: None,
            },
        )
    };
    assert!(confirm().await.is_err());
    banzi::workspace::worktree::auto_commit(&cwd, "人工核对")
        .await
        .unwrap();
    confirm().await.unwrap();
    assert!(confirm().await.is_err());
    let t = s.orchestrator.status(me(), TaskRef { task }).await.unwrap();
    assert_eq!(t.assignments[0].state, AssignmentState::Done);
    assert!(t.task.recovery_pending);
    assert_eq!(t.board.hold, None);
}
#[tokio::test]
async fn audit_limit_recovery() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    h.s.store
        .conn()
        .execute("UPDATE tasks SET wakeups=100000", [])
        .unwrap();
    o.maintain().await.unwrap();
    assert!(o.recover_task_flow(me(), task.clone(), true).await.is_err());
    assert_eq!(tree(&h, &task).await.task.state, TaskState::WaitingForMe);
    h.s.store
        .conn()
        .execute("UPDATE tasks SET wakeups=0", [])
        .unwrap();
    assert_eq!(
        o.recover_task_flow(me(), task, true).await.unwrap().state,
        TaskState::Running
    );
}
#[tokio::test]
async fn audit_exit_while_question_open() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Superagent).await;
    let q = audit_ask(&h, &task).await;
    let t = tree(&h, &task).await;
    assert!(!t.task.recovery_available);
    let session = t.task.superagent_session.unwrap();
    h.s.host.stop(&session).await.unwrap();
    h.s.host.flush_session(&session).await;
    wait(&h, &task, |t| t.task.recovery_available).await;
    audit_answer(&h, q).await.unwrap();
    assert_eq!(tree(&h, &task).await.task.state, TaskState::WaitingForMe);
    assert_eq!(
        h.s.orchestrator
            .recover_task_flow(me(), task, true)
            .await
            .unwrap()
            .state,
        TaskState::Running
    );
}
#[tokio::test]
async fn audit_superseded_question() {
    let (h, task, q) = blocked_question().await;
    stop_requester(&h, &task).await;
    let p = board_edit(
        &h,
        &task,
        tree(&h, &task).await.board.revision,
        "save",
        json!([]),
    )
    .await
    .unwrap();
    assert!(h.s.router.attention.get(&q).unwrap().resolution.is_none());
    board_edit(&h, &task, p.revision, "publish", Value::Null)
        .await
        .unwrap();
    let s = restart_services(&h).await;
    assert_eq!(
        s.router
            .attention
            .get(&q)
            .unwrap()
            .resolution
            .unwrap()
            .reason,
        banzi::router::attention::CloseReason::Superseded
    );
}
#[tokio::test]
async fn audit_concurrent_cancel_answer() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Superagent).await;
    let q = audit_ask(&h, &task).await;
    let (_, cancel) = tokio::join!(
        audit_answer(&h, q.clone()),
        h.s.orchestrator.cancel_task(me(), task.clone())
    );
    cancel.unwrap();
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Cancelled);
    assert!(h.s.router.attention.get(&q).unwrap().resolution.is_some());
}

async fn pending_merge() -> (Harness, TaskId, AttentionId) {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Superagent).await;
    let o = &h.s.orchestrator;
    let a = o.assign(me(), assign(&task)).await.unwrap();
    let t = tree(&h, &task).await;
    o.report(
        Caller::Member {
            task: task.clone(),
            assignment: a.assignment,
            session: t.assignments[0].session.clone().unwrap(),
        },
        serde_json::from_value(json!({"status":"done","summary":"完成"})).unwrap(),
    )
    .await
    .unwrap();
    o.merge(
        Caller::Superagent {
            task: task.clone(),
            session: t.task.superagent_session.unwrap(),
        },
        MergeParams {
            task: Some(task.clone()),
            members: vec![],
        },
    )
    .await
    .unwrap();
    let q = tree(&h, &task)
        .await
        .attention
        .into_iter()
        .find(|n| n.kind == AttentionKind::MergeConfirm)
        .unwrap()
        .id;

    (h, task, q)
}
#[tokio::test]
async fn audit_question_and_merge() {
    let (h, task, merge) = pending_merge().await;
    let q = audit_ask(&h, &task).await;
    let o = &h.s.orchestrator;
    assert!(o.recover_task_flow(me(), task.clone(), true).await.is_err());
    o.answer_attention(
        me(),
        merge,
        Answer {
            option: Some("merge".into()),
            text: None,
            updated_input: None,
        },
    )
    .await
    .unwrap();
    let t = tree(&h, &task).await;
    assert!(t.assignments[0].merged);
    assert_eq!(t.task.wait_reason.as_deref(), Some("等待回答"));
    assert!(!t.task.recovery_available);
    audit_answer(&h, q).await.unwrap();
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Running);
}
#[tokio::test]
async fn audit_publish_only_exit() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.assign(me(), assign(&task)).await.unwrap();
    let p = tree(&h, &task).await.board;
    let p = board_edit(&h, &task, p.revision, "publish_only", Value::Null)
        .await
        .unwrap();
    assert_eq!(p.hold.as_deref(), Some("paused"));
    stop_requester(&h, &task).await;
    o.recover_task_flow(me(), task.clone(), true).await.unwrap();
    let t = tree(&h, &task).await;
    assert_eq!(t.board.hold.as_deref(), Some("paused"));
    assert_eq!(t.assignments[0].state, AssignmentState::Queued);
    board_edit(&h, &task, t.board.revision, "publish", Value::Null)
        .await
        .unwrap();
    assert_eq!(
        tree(&h, &task).await.assignments[0].state,
        AssignmentState::Running
    );
}
#[tokio::test]
async fn audit_memory_revision() {
    use banzi::memory::{Layer, ProposeParams};
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    let team = "demo".into();
    let propose = |path, content: &str| {
        h.s.memory.propose(
            &team,
            None,
            None,
            ProposeParams {
                layer: Layer::Global,
                path,
                content: content.into(),
                evidence: "修订".into(),
            },
        )
    };
    let old = propose(None, "# 原文内容").await.unwrap();
    o.decide_memory(me(), &old.id, true).await.unwrap();
    let root = o.dirs.global_memory();
    let index = std::fs::read(root.join("_index.md")).unwrap();
    for path in [&old.path[..], "_index.md"] {
        let revision = propose(Some(path.into()), "# 未审核修订").await.unwrap();
        let lock = root.join(".git/index.lock");
        std::fs::write(&lock, "busy").unwrap();
        assert!(o.decide_memory(me(), &revision.id, true).await.is_err());
        std::fs::remove_file(lock).unwrap();
        o.decide_memory(me(), &revision.id, false).await.unwrap();
        assert_eq!(std::fs::read(root.join("_index.md")).unwrap(), index);
        let s = restart_services(&h).await;
        assert!(
            s.memory
                .search(&team, "未审核修订")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            s.memory
                .read(&team, Layer::Global, &old.path)
                .await
                .unwrap()
                .contains("原文内容")
        );
    }
}

async fn blocked_question() -> (Harness, TaskId, AttentionId) {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let a = o.assign(me(), assign(&task)).await.unwrap();
    let t = tree(&h, &task).await;
    o.report(
        Caller::Member {
            task: task.clone(),
            assignment: a.assignment,
            session: t.assignments[0].session.clone().unwrap(),
        },
        serde_json::from_value(
            json!({"status":"blocked","summary":"是否继续？","result":{"question":"是否继续？"}}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    let q = tree(&h, &task)
        .await
        .attention
        .into_iter()
        .find(|i| i.kind == AttentionKind::Question)
        .unwrap()
        .id;

    (h, task, q)
}

#[tokio::test]
async fn audit_cancel_blocked_assignment() {
    let (h, task, q) = blocked_question().await;
    let id = tree(&h, &task).await.assignments[0].id.clone();
    h.s.orchestrator
        .cancel_assignment(me(), AssignmentRef { assignment: id })
        .await
        .unwrap();
    assert_eq!(
        h.s.router
            .attention
            .get(&q)
            .unwrap()
            .resolution
            .unwrap()
            .reason,
        banzi::router::attention::CloseReason::Superseded
    );
    assert_eq!(tree(&h, &task).await.task.state, TaskState::Running);
}

#[tokio::test]
async fn audit_legacy_discard() {
    use banzi::memory::{Layer, ProposeParams};
    let h = setup(json!([]), "worktree").await;
    let team = "demo".into();
    let p =
        h.s.memory
            .propose(
                &team,
                None,
                None,
                ProposeParams {
                    layer: Layer::Global,
                    path: None,
                    content: "# 旧版误入库".into(),
                    evidence: "遗留脏写".into(),
                },
            )
            .await
            .unwrap();
    let root = h.s.orchestrator.dirs.global_memory();
    let before = std::fs::read(root.join("_index.md")).unwrap();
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
    std::fs::write(root.join(&p.path), "# 旧版误入库").unwrap();
    std::fs::write(
        root.join("_index.md"),
        format!("- [[{}]]:旧版误入库", p.path.trim_end_matches(".md")),
    )
    .unwrap();
    h.s.memory.decide(&p.id, false).await.unwrap();
    let s = restart_services(&h).await;
    assert!(s.memory.read(&team, Layer::Global, &p.path).await.is_err());
    assert!(
        s.memory
            .search(&team, "旧版误入库")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !s.memory
            .injection(&team)
            .await
            .unwrap()
            .contains("旧版误入库")
    );
    assert!(root.join(&p.path).exists());
    std::fs::remove_file(root.join(&p.path)).unwrap();
    std::fs::write(root.join("_index.md"), before).unwrap();
    let s = restart_services(&h).await;
    assert_eq!(
        s.store
            .conn()
            .query_row(
                "select count(*) from intents where kind='memory_decide'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
}
