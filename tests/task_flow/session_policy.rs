//! 分派会话的隔离、收尾与热切换。
use super::*;
use banzi::{
    event::{EventPayload, TokenUsage},
    router::{SessionStatus, TurnState},
};
use std::fs;

fn set_policy(h: &Harness, policy: &str) {
    let o = &h.s.orchestrator;
    let path = o.dirs.teams_config_dir().join("demo.toml");
    let mut team: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    team["members"][0]
        .as_table_mut()
        .unwrap()
        .insert("session_policy".into(), policy.into());
    fs::write(path, toml::to_string(&team).unwrap()).unwrap();
    let result = o.reload_config().unwrap();
    assert!(result.ok && result.broken_teams.is_empty(), "{result:?}");
}

async fn idle_assignment(h: &Harness, task: &TaskId, index: usize) -> SessionId {
    wait(h, task, |t| t.assignments[index].unreported).await;
    tree(h, task).await.assignments[index]
        .session
        .clone()
        .unwrap()
}

async fn wait_closed(h: &Harness, task: &TaskId, session: &SessionId) {
    wait(h, task, |t| {
        t.sessions.iter().any(|s| {
            &s.id == session && s.status == SessionStatus::Closed && s.turn == TurnState::Idle
        }) && !h.s.host.is_running(session)
    })
    .await;
}

async fn finish_download(h: &Harness, session: &SessionId) {
    h.s.orchestrator
        .user_prompt(me(), session.clone(), vec!["继续下载".into()])
        .await
        .unwrap();
}

async fn wait_persistent(h: &Harness, task: &TaskId, index: usize, session: &SessionId) {
    wait(h, task, |t| {
        t.assignments[index].state == AssignmentState::Done
            && t.sessions
                .iter()
                .any(|s| &s.id == session && s.turn == TurnState::Idle)
    })
    .await;
    assert!(h.s.host.is_running(session));
}

#[tokio::test]
async fn each_assignment_keeps_its_final_turn_history_usage_and_artifacts() {
    let h = setup(json!([
        {"steps":[]},
        {"contains":"继续下载","steps":[
            {"type":"tool","name":"report_task","arguments":{
                "status":"done","summary":"已下载","artifacts":["shared/download.txt"]}},
            {"type":"message","text":"收尾完成"},
            {"type":"update","event":{"type":"usage_updated","turn":{"input_tokens":5,"output_tokens":3}}},
            {"type":"end","cost_usd":0.25}
        ]}
    ]), "read").await;
    set_policy(&h, "per_assignment");
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let first = o.assign(me(), assign(&task)).await.unwrap();
    let one = idle_assignment(&h, &task, 0).await;
    let file = o.dirs.shared(&"demo".into(), &task).join("download.txt");
    fs::write(&file, "下载的文件").unwrap();
    finish_download(&h, &one).await;
    wait_closed(&h, &task, &one).await;

    let mut next = assign(&task);
    next.continue_of = Some(first.assignment.clone());
    o.assign(me(), next).await.unwrap();
    let two = idle_assignment(&h, &task, 1).await;
    assert_ne!(one, two);
    assert_eq!(fs::read_to_string(&file).unwrap(), "下载的文件");
    finish_download(&h, &two).await;
    wait_closed(&h, &task, &two).await;

    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[1].continue_of, Some(first.assignment));
    assert_eq!(t.assignments[0].cwd, t.assignments[1].cwd);
    assert_eq!(t.task.cost_usd, Some(0.5));
    assert_eq!(t.task.usage, Some(TokenUsage::new(10, 6, 0)));
    for (a, session) in t.assignments.iter().zip([one, two]) {
        assert_eq!(a.session.as_ref(), Some(&session));
        assert_eq!(a.state, AssignmentState::Done);
        assert_eq!(a.turns, 2);
        assert_eq!(
            a.report.as_ref().unwrap().artifacts,
            ["shared/download.txt"]
        );
        let events = h.s.router.events_after(&session, 0).unwrap();
        assert!(events.iter().any(|e| e.assignment.as_ref() == Some(&a.id)
            && matches!(&e.event, EventPayload::AssistantDelta { text } if text == "收尾完成")));
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e.event, EventPayload::TurnCompleted { .. }))
                .count(),
            2
        );
    }
}

#[tokio::test]
async fn command_result_wakes_the_same_assignment_before_release() {
    let h = setup(json!([
        {"steps":[{"type":"tool","name":"print","arguments":{"value":"文件已就绪"}}]},
        {"contains":"文件已就绪","steps":[
            {"type":"tool","name":"report_task","arguments":{"status":"done","summary":"已确认文件"}}
        ]}
    ]), "worktree").await;
    set_policy(&h, "per_assignment");
    let task = create(&h, Driver::Me).await;
    h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    wait_closed(&h, &task, &session).await;
    let t = tree(&h, &task).await;
    let a = &t.assignments[0];
    assert_eq!(a.state, AssignmentState::Done);
    assert_eq!(a.session.as_ref(), Some(&session));
    assert_eq!(a.turns, 2);
    assert_eq!(a.tool_requests[0].state, ToolRequestState::Done);
}

#[tokio::test]
async fn queued_card_uses_policy_at_first_binding_without_interrupting_other_tasks() {
    let h = setup(json!([
        {"steps":[]},
        {"contains":"继续下载","steps":[
            {"type":"tool","name":"report_task","arguments":{"status":"done","summary":"下载完成"}}
        ]}
    ]), "read").await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    prepare_two(&h, &task, "dev").await;
    let old = idle_assignment(&h, &task, 0).await;
    assert_eq!(
        tree(&h, &task).await.assignments[1].state,
        AssignmentState::Queued
    );
    let other = create(&h, Driver::Me).await;
    o.assign(me(), assign(&other)).await.unwrap();
    let unrelated = idle_assignment(&h, &other, 0).await;

    set_policy(&h, "per_assignment");
    let instances = o.role_instances(me(), "demo".into(), "dev".into()).unwrap();
    let rows = instances.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["needs_reload"] == false));
    // 此任务没有排队卡。已绑定的持久会话在切换后仍可用，直到下次分派。
    finish_download(&h, &unrelated).await;
    wait_persistent(&h, &other, 0, &unrelated).await;
    finish_download(&h, &old).await;
    let scoped = idle_assignment(&h, &task, 1).await;
    assert_ne!(scoped, old);
    wait_closed(&h, &task, &old).await;
    assert!(h.s.host.is_running(&unrelated));
    assert_eq!(
        tree(&h, &other).await.assignments[0].session.as_ref(),
        Some(&unrelated)
    );

    set_policy(&h, "persistent");
    finish_download(&h, &scoped).await;
    wait_closed(&h, &task, &scoped).await;
    for retired in [&old, &scoped] {
        assert!(
            o.prompt_with_context(
                me(),
                retired.clone(),
                vec!["恢复".into()],
                true,
                Some(String::new())
            )
            .await
            .is_err()
        );
    }
    o.assign(me(), assign(&task)).await.unwrap();
    let fresh = idle_assignment(&h, &task, 2).await;
    assert_ne!(fresh, old);
    assert_ne!(fresh, scoped);
    finish_download(&h, &fresh).await;
    wait_persistent(&h, &task, 2, &fresh).await;
    o.cancel_task(me(), task, 1).await.unwrap();
    o.cancel_task(me(), other, 1).await.unwrap();
}

#[tokio::test]
async fn interrupted_assignment_requires_explicit_recovery_and_closes_on_cancel() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "read").await;
    set_policy(&h, "per_assignment");
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let a = o.assign(me(), assign(&task)).await.unwrap();
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    h.s.host.stop(&session).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Interrupted && t.task.recovery_available
    })
    .await;
    assert_ne!(
        h.s.router.get_session(&session).unwrap().status,
        SessionStatus::Closed
    );
    set_policy(&h, "persistent");
    assert!(matches!(
        o.recover_task(me(), task.clone()).await,
        Err(banzi::Error::FreshSessionRequired(_))
    ));
    o.recover_task_flow(me(), task.clone(), true).await.unwrap();
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[0].id, a.assignment);
    assert_eq!(t.assignments[0].state, AssignmentState::Running);
    assert_eq!(t.assignments[0].session.as_ref(), Some(&session));
    let result = o
        .cancel_assignment(
            me(),
            AssignmentRef {
                assignment: a.assignment,
            },
        )
        .await
        .unwrap();
    assert_eq!(result.state, AssignmentState::Cancelled);
    wait_closed(&h, &task, &session).await;
}

async fn manual_message(h: &Harness, task: &TaskId, text: &str) -> SessionId {
    let session =
        h.s.orchestrator
            .prompt_member(
                me(),
                PromptMember {
                    task: task.clone(),
                    member: "dev".into(),
                    expected_cycle: 1,
                    content: vec![text.into()],
                    idempotency_key: text.into(),
                },
            )
            .await
            .unwrap()
            .session;
    wait(h, task, |t| {
        t.sessions
            .iter()
            .any(|s| s.id == session && s.turn == TurnState::Idle)
    })
    .await;
    session
}

#[tokio::test]
async fn manual_chat_reuses_context_until_a_new_assignment_even_when_it_fails() {
    let h = setup(json!([{"steps":[]},{"steps":[]}]), "read").await;
    set_policy(&h, "per_assignment");
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let chat = manual_message(&h, &task, "询问可用格式").await;
    assert_eq!(manual_message(&h, &task, "继续询问").await, chat);
    h.s.host.stop(&chat).await.unwrap();
    wait(&h, &task, |t| {
        t.sessions
            .iter()
            .any(|s| s.id == chat && s.status == SessionStatus::Dormant)
    })
    .await;

    let mut p = assign(&task);
    p.max_turns = Some(1);
    o.assign(me(), p).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Failed
    })
    .await;
    let failed = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    assert_ne!(failed, chat);
    wait_closed(&h, &task, &chat).await;
    wait_closed(&h, &task, &failed).await;
}

#[tokio::test]
async fn restart_releases_an_assignment_reported_just_before_shutdown() {
    let h = setup(
        json!([{"steps":[
            {"type":"tool","name":"report_task","arguments":{"status":"done","summary":"已下载"}},
            {"type":"wait"}
        ]}]),
        "read",
    )
    .await;
    set_policy(&h, "per_assignment");
    let task = create(&h, Driver::Me).await;
    h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Done
    })
    .await;
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    assert!(h.s.host.is_running(&session));
    h.s.router.begin_shutdown();
    for instance in h.s.host.instances() {
        h.s.host.stop(&instance.session).await.unwrap();
    }
    h.s.host.flush_events().await;
    assert_ne!(
        h.s.router.get_session(&session).unwrap().status,
        SessionStatus::Closed
    );

    set_policy(&h, "persistent");
    let dirs = h.s.orchestrator.dirs.clone();
    let restarted = banzi::daemon::build(
        dirs.clone(),
        h.s.config.clone(),
        Store::open(&dirs.sqlite()).unwrap(),
    );
    banzi::orchestrator::recovery::recover_on_start(&restarted.orchestrator)
        .await
        .unwrap();
    assert_eq!(
        restarted.router.get_session(&session).unwrap().status,
        SessionStatus::Closed
    );
    assert_eq!(restarted.host.running_count(), 0);
}
