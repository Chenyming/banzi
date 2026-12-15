use super::*;

#[tokio::test]
async fn reports_return_individually_to_the_origin_and_can_trigger_new_work() {
    let generic_request = json!({"type":"tool","name":"request_delegate","arguments":{
        "summary":"独立复查","brief":"复查实际输出","done_criteria":"给出结论"
    }});
    let h = capability_harness(json!([
        {"steps":[build_request("首次构建"),build_request("另一项构建")]},
        {"contains":"能力请求 c_1 的结果","steps":[generic_request]},
    ]))
    .await;
    std::fs::write(
        h.s.orchestrator.dirs.config.join("builder.json"),
        json!({
            "version":2, "turns":[{"steps":[{"type":"tool","name":"report_task","arguments":{
                "status":"failed","request_id":"c_1","summary":"构建失败"
            }}]}]
        })
        .to_string(),
    )
    .unwrap();
    let task = create(&h, Driver::Me).await;
    h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.capability_requests.len() == 2 && t.assignments[0].state == AssignmentState::Waiting
    })
    .await;

    let original = tree(&h, &task).await;
    let lead = original.task.superagent_session.unwrap();
    h.s.orchestrator
        .dispatch_card(
            Caller::Superagent {
                task: task.clone(),
                session: lead,
            },
            serde_json::from_value(json!({"task":task,"member":"builder","request_id":"c_1"}))
                .unwrap(),
        )
        .await
        .unwrap_err();
    // 明确交还后，带队人可以接收后续卡片并直接派发。
    h.s.orchestrator
        .hand_over_task(
            me(),
            HandOverParams {
                task: task.clone(),
                driver: Driver::Superagent,
            },
        )
        .await
        .unwrap();
    let current = tree(&h, &task).await;
    let lead = current.task.superagent_session.unwrap();
    let dispatched: AssignResult = serde_json::from_value(
        h.s.tools
            .call(
                &lead,
                "assign_card",
                json!({"member":"builder","request_id":"c_1"}),
            )
            .await
            .unwrap(),
    )
    .unwrap();

    wait(&h, &task, |t| t.capability_requests.len() == 3).await;
    let current = tree(&h, &task).await;
    assert_eq!(
        current.capability_requests[0].state,
        CapabilityRequestState::Failed
    );
    assert_eq!(
        current.capability_requests[1].state,
        CapabilityRequestState::Pending
    );
    assert!(current.board.hold.is_none());
    assert_eq!(
        current.capability_requests[2].requester,
        current.assignments[0].id
    );
    assert_eq!(current.assignments[1].id, dispatched.assignment);
    assert_eq!(current.assignments[1].created_by, "superagent");
    let returned: Vec<i64> =
        h.s.store
            .conn()
            .prepare("SELECT id FROM capability_requests WHERE delivered=1 ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
    assert_eq!(returned, [1]);
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn queued_card_can_be_edited_before_its_first_delivery() {
    let h = setup(json!([{"steps": []},{"steps": []}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
    let first = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let second = h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    assert_eq!(second.state, AssignmentState::Queued);
    let revision = tree(&h, &task).await.board.revision;
    let change = || UpdateCardBrief {
        assignment: second.assignment.clone(),
        revision,
        brief: "使用已更新的分派说明".into(),
        done_criteria: Some("返回结果".into()),
    };
    h.s.orchestrator
        .update_card_brief(me(), change())
        .await
        .unwrap();
    assert!(
        h.s.orchestrator
            .update_card_brief(me(), change())
            .await
            .is_err()
    );
    h.s.orchestrator
        .cancel_assignment(
            me(),
            AssignmentRef {
                assignment: first.assignment,
            },
        )
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.assignments[1].state == AssignmentState::Running
    })
    .await;
    let current = tree(&h, &task).await;
    let a = &current.assignments[1];
    assert_eq!(a.brief, "使用已更新的分派说明");
    assert_eq!(a.done_criteria.as_deref(), Some("返回结果"));
    assert!(
        current
            .deliveries
            .iter()
            .any(|d| d.assignment_id.as_ref() == Some(&a.id)
                && d.preview.contains("使用已更新的分派说明"))
    );
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn a_delegate_can_hand_off_an_uncommitted_source_snapshot() {
    let h = capability_harness(json!([{"steps": []},{"steps": []},{"steps": []}])).await;
    let task = create(&h, Driver::Me).await;
    h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    let current = tree(&h, &task).await;
    let a = &current.assignments[0];
    let session = a.session.as_ref().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while h.s.router.turn_state(session) != banzi::router::TurnState::Idle {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let cwd = std::path::Path::new(a.cwd.as_ref().unwrap());
    std::fs::write(cwd.join("example.bb"), "SUMMARY = \"queued source\"\n").unwrap();
    let from = Caller::Member {
        task: task.clone(),
        assignment: a.id.clone(),
        session: a.session.clone().unwrap(),
    };
    let snapshot =
        h.s.orchestrator
            .create_source_snapshot(
                from.clone(),
                WorktreeSelection {
                    assignment: a.id.clone(),
                    paths: vec!["example.bb".into()],
                },
            )
            .await
            .unwrap();
    let request =
        h.s.orchestrator
            .request_delegate(
                from,
                serde_json::from_value(json!({
                    "summary":"编译 example.bb",
                    "brief":"编译交付的源码快照",
                    "done_criteria":"报告编译结果",
                    "source_snapshot":snapshot.id,
                }))
                .unwrap(),
            )
            .await
            .unwrap();

    // 模拟成员完成发出委派的轮次，让出任务内的执行名额。
    let params = SendMessageParams {
        assignment: a.id.clone(),
        content: "等待构建".into(),
        idempotency_key: None,
    };
    h.s.orchestrator.send_message(me(), params).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Waiting
    })
    .await;
    let b =
        h.s.orchestrator
            .dispatch_card(
                me(),
                serde_json::from_value(json!({
                    "task":task,"member":"builder","request_id":request.id
                }))
                .unwrap(),
            )
            .await
            .unwrap();
    wait(&h, &task, |t| {
        t.assignments[1].state == AssignmentState::Done
    })
    .await;
    let current = tree(&h, &task).await;
    let compiled = current.assignments[1].cwd.as_ref().unwrap();
    assert_ne!(compiled, a.cwd.as_ref().unwrap());
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(compiled).join("example.bb")).unwrap(),
        "SUMMARY = \"queued source\"\n"
    );
    let verified =
        h.s.orchestrator
            .worktree_snapshots(me(), task.clone())
            .unwrap();
    assert_eq!(verified[0].verified_by, [b.assignment]);
    h.s.orchestrator.cancel_task(me(), task).await.unwrap();
}

#[tokio::test]
async fn delegated_member_can_delegate_again_and_recover_the_current_instructions() {
    let h = capability_harness(json!([
        {"steps":[{"type":"tool","name":"request_delegate","arguments":{
            "summary":"检查构建","brief":"旧版执行说明","done_criteria":"旧版验收条件"
        }}]},
        {"contains":"中间成员完成","steps":[{"type":"tool","name":"report_task","arguments":{
            "status":"done","summary":"原任务完成"
        }}]}
    ]))
    .await;
    let dirs = &h.s.orchestrator.dirs;
    let team = dirs.teams_config_dir().join("demo.toml");
    let config = std::fs::read_to_string(&team).unwrap().replace(
        "requesters = [\"dev\"]",
        "requesters = [\"dev\", \"builder\"]",
    );
    std::fs::write(team, config).unwrap();
    h.s.config.reload().unwrap();
    std::fs::write(dirs.config.join("builder.json"),json!({
        "version":2,"turns":[
            {"contains":"新版执行说明","steps":[build_request("交给专员")]},
            {"contains":"构建专员完成","steps":[{"type":"tool","name":"report_task","arguments":{
                "status":"done","request_id":"c_1","summary":"中间成员完成"
            }}]}
        ]
    }).to_string()).unwrap();
    let task = create(&h, Driver::Me).await;
    let orch = &h.s.orchestrator;
    orch.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Waiting
    })
    .await;
    let mut card = assign(&task);
    card.member = "builder".into();
    card.request = Some("c_1".into());
    card.brief = "新版执行说明".into();
    card.done_criteria = Some("新版验收条件".into());
    orch.assign(me(), card).await.unwrap();
    wait(&h, &task, |t| {
        t.capability_requests.len() == 2 && t.assignments[1].state == AssignmentState::Waiting
    })
    .await;
    let current = tree(&h, &task).await;
    let session = current.assignments[1].session.as_ref().unwrap();
    let info =
        h.s.tools
            .call(session, "team_info", json!({}))
            .await
            .unwrap();
    assert_eq!(info["handoff"]["request_id"], "c_1");
    assert_eq!(info["capability_requests"], json!(["build"]));
    assert_eq!(info["brief"], "新版执行说明");
    assert_eq!(info["done_criteria"], "新版验收条件");
    assert_eq!(
        current.capability_requests[0].envelope.brief,
        "旧版执行说明"
    );
    let history = h.s.router.events_after(session, 0).unwrap();
    assert!(history.iter().any(
        |e| matches!(&e.event,banzi::event::EventPayload::UserMessage{text,..}
        if text.contains("新版执行说明") && text.contains("新版验收条件") && !text.contains("旧版"))
    ));
    std::fs::write(
        dirs.config.join("builder.json"),
        json!({
            "version":2,"turns":[{"steps":[{"type":"tool","name":"report_task","arguments":{
                "status":"done","request_id":"c_2","summary":"构建专员完成","result":{"ok":true}
            }}]}]
        })
        .to_string(),
    )
    .unwrap();
    let mut build = assign(&task);
    build.member = "backup".into();
    build.request = Some("c_2".into());
    orch.assign(me(), build).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments.len() == 3
            && t.assignments
                .iter()
                .all(|a| a.state == AssignmentState::Done)
    })
    .await;
    orch.cancel_task(me(), task).await.unwrap();
}
