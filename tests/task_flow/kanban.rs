use super::*;

#[tokio::test]
async fn reports_return_individually_to_the_origin_and_can_trigger_new_work() {
    let generic_request = json!({"type":"tool","name":"request_delegate","arguments":{
        "summary":"独立复查","brief":"复查实际输出","done_criteria":"给出结论"
    }});
    let h = delegation_harness(json!([
        {"steps":[build_request("首次构建"),build_request("另一项构建")]},
        {"contains":"委派 c_1 的结果","steps":[generic_request]},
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
        t.delegations.len() == 2 && t.assignments[0].state == AssignmentState::Waiting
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

    wait(&h, &task, |t| t.delegations.len() == 3).await;
    let current = tree(&h, &task).await;
    assert_eq!(current.delegations[0].state, DelegationState::Failed);
    assert_eq!(current.delegations[1].state, DelegationState::Pending);
    assert!(current.board.hold.is_none());
    assert_eq!(current.delegations[2].requester, current.assignments[0].id);
    assert_eq!(current.assignments[1].id, dispatched.assignment);
    assert_eq!(current.assignments[1].created_by, "superagent");
    let returned: Vec<i64> =
        h.s.store
            .conn()
            .prepare("SELECT id FROM delegations WHERE delivered=1 ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
    assert_eq!(returned, [1]);
    h.s.orchestrator.cancel_task(me(), task, 1).await.unwrap();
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
    h.s.orchestrator.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn delegated_member_can_delegate_again_and_recover_the_current_instructions() {
    let h = delegation_harness(json!([
        {"steps":[{"type":"tool","name":"request_delegate","arguments":{
            "summary":"检查构建","brief":"旧版执行说明","done_criteria":"旧版验收条件"
        }}]},
        {"contains":"中间成员完成","steps":[{"type":"tool","name":"report_task","arguments":{
            "status":"done","summary":"原任务完成"
        }}]}
    ]))
    .await;
    let dirs = &h.s.orchestrator.dirs;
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
        t.delegations.len() == 2 && t.assignments[1].state == AssignmentState::Waiting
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
    assert_eq!(info["allow_delegate"], true);
    assert_eq!(info["brief"], "新版执行说明");
    assert_eq!(info["done_criteria"], "新版验收条件");
    assert_eq!(current.delegations[0].envelope.brief, "旧版执行说明");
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
    orch.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn disabling_delegation_hides_tool_and_denies_even_direct_calls() {
    let h = delegation_harness(json!([])).await;
    let o = &h.s.orchestrator;
    let file = o.dirs.teams_config_dir().join("demo.toml");
    let original = std::fs::read_to_string(&file).unwrap();
    std::fs::write(
        &file,
        original.replace(
            "id = \"builder\"",
            "id = \"builder\"\nallow_delegate = false",
        ),
    )
    .unwrap();
    std::fs::write(
        o.dirs.config.join("builder.json"),
        json!({"version":2,"turns":[{"steps":[]}]}).to_string(),
    )
    .unwrap();
    h.s.config.reload().unwrap();
    let view = o
        .preview_prompt(
            me(),
            serde_json::from_value(json!({"team":"demo","member":"builder","scenario":"member"}))
                .unwrap(),
            banzi::tools::catalog::tools_for,
        )
        .unwrap();
    let prompt = view["system_prompt"].as_str().unwrap();
    assert!(!prompt.contains("request_delegate"));
    assert!(!prompt.contains(".bb"));
    let task = create(&h, Driver::Me).await;
    let mut p = assign(&task);
    p.member = "builder".into();
    o.assign(me(), p).await.unwrap();
    wait(&h, &task, |t| t.assignments[0].unreported).await;
    let a = tree(&h, &task).await.assignments[0].clone();
    let session = a.session.as_ref().unwrap();
    let tools = h.s.tools.tools(session).unwrap();
    assert!(!tools.iter().any(|t| t.name == "request_delegate"));
    assert!(tools.iter().any(|t| t.name == "report_task"));
    for mode in ["assist", "handoff"] {
        let error =
            h.s.tools
                .call(
                    session,
                    "request_delegate",
                    json!({"summary":"转交","brief":"处理材料","mode":mode}),
                )
                .await
                .unwrap_err();
        assert!(matches!(error, banzi::Error::Denied(_)));
    }
    assert!(tree(&h, &task).await.delegations.is_empty());
    let info =
        h.s.tools
            .call(session, "team_info", json!({}))
            .await
            .unwrap();
    let outbox = std::path::Path::new(info["shared"].as_str().unwrap());
    assert!(outbox.ends_with("shared"));
    std::fs::write(outbox.join("build.log"), "构建日志").unwrap();
    let receipt = h.s.tools
        .call(
            session,
            "report_task",
            json!({"status":"done","summary":"业务执行失败","result":{"exit_code":1},"artifacts":["shared/build.log"]}),
        )
        .await
        .unwrap();
    assert_eq!(
        tree(&h, &task).await.assignments[0].state,
        AssignmentState::Done
    );
    let path = receipt["artifacts"][0].as_str().unwrap();
    assert_eq!(path, "shared/build.log");
    let archived = std::path::Path::new(info["task_dir"].as_str().unwrap()).join(path);
    assert_eq!(std::fs::read_to_string(archived).unwrap(), "构建日志");
}

#[tokio::test]
async fn independent_handoff_survives_completion_and_does_not_wake_another_card() {
    let h=delegation_harness(json!([{"steps":[
        {"type":"tool","name":"request_delegate","arguments":{"mode":"handoff","summary":"整理说明","brief":"更新说明"}},
        {"type":"tool","name":"report_task","arguments":{"status":"done","summary":"移交完毕"}}
    ]},{"steps":[]}])).await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Done && t.delegations.len() == 1
    })
    .await;
    let card = tree(&h, &task).await.delegations[0].clone();
    assert_eq!(card.state, DelegationState::Pending);
    dispatch_requests(&h, &task, &[(&card.id, "builder")]).await;
    wait(&h, &task, |t| {
        t.delegations[0].state == DelegationState::Done
    })
    .await;
    let mut other = assign(&task);
    other.brief = "另一项工作".into();
    o.assign(me(), other).await.unwrap();
    wait(&h, &task, |t| t.assignments[2].unreported).await;
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[0].session, t.assignments[2].session);
    assert_eq!(t.delegations[0].requester, t.assignments[0].id);
    assert_eq!(
        t.delegations[0].report.as_ref().unwrap().summary,
        "构建结束"
    );
    let events =
        h.s.router
            .events_after(t.assignments[0].session.as_ref().unwrap(), 0)
            .unwrap();
    assert!(!events.iter().any(|e|matches!(&e.event,banzi::event::EventPayload::UserMessage{text,..} if text.contains("委派 c_1 的结果"))));
}

#[tokio::test]
async fn long_wait_does_not_expire_a_delegation_or_its_source() {
    let h = delegation_harness(json!([{"steps":[build_request("等待")]}])).await;
    let task = create(&h, Driver::Me).await;
    h.s.orchestrator.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Waiting
    })
    .await;
    h.s.store
        .conn()
        .execute(
            "UPDATE assignments SET started_at='2001-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    h.s.orchestrator.maintain().await.unwrap();
    let t = tree(&h, &task).await;
    assert_eq!(t.assignments[0].state, AssignmentState::Waiting);
    assert_eq!(t.delegations[0].state, DelegationState::Pending);
}

#[tokio::test]
async fn hint_dispatch_is_opt_in_and_requests_count_once_even_when_pending() {
    let h = delegation_harness(json!([{"steps":[]}])).await;
    let o = &h.s.orchestrator;
    std::fs::write(
        o.dirs.config.join("builder.json"),
        json!({"version":2,"turns":[{"steps":[]}]}).to_string(),
    )
    .unwrap();
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| t.assignments[0].unreported).await;
    let a = tree(&h, &task).await.assignments[0].clone();
    let caller = Caller::Member {
        task: task.clone(),
        assignment: a.id,
        session: a.session.unwrap(),
    };
    let envelope = |hint: &str| {
        serde_json::from_value(json!({"summary":"复核","brief":"核对清单","target_hint":hint}))
            .unwrap()
    };
    let first = o
        .request_delegate(caller.clone(), envelope("builder"))
        .await
        .unwrap();
    assert!(first.assignment.is_none());
    let update = |max| {
        o.set_task_settings(
            me(),
            serde_json::from_value(json!({"task":task,"hint_dispatch":true,"max_cards":max}))
                .unwrap(),
        )
        .unwrap()
    };
    assert_eq!(update(4).card_count, 2);
    let auto = o
        .request_delegate(caller.clone(), envelope("builder"))
        .await
        .unwrap();
    assert!(auto.assignment.is_some());
    let invalid = o
        .request_delegate(caller.clone(), envelope("missing"))
        .await
        .unwrap();
    assert!(invalid.assignment.is_none() && invalid.reason.unwrap().contains("missing"));
    assert!(
        o.request_delegate(caller.clone(), envelope("backup"))
            .await
            .unwrap_err()
            .to_string()
            .contains("上限")
    );
    let mut dispatch = assign(&task);
    dispatch.request = Some(first.id);
    dispatch.member = "backup".into();
    o.assign(me(), dispatch).await.unwrap();
    let after = tree(&h, &task).await;
    assert_eq!(after.task.card_count, 4);
    assert_eq!(after.assignments[1].dispatch_method, "target_hint");
    assert_eq!(after.assignments[1].member.as_str(), "builder");
    assert_eq!(after.assignments[2].dispatch_method, "explicit");
    update(5);
    let cycle = o.request_delegate(caller, envelope("dev")).await.unwrap();
    assert!(cycle.assignment.is_none() && cycle.reason.is_some());
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn template_settings_are_captured_and_collab_notifies_idle_lead() {
    let h = delegation_harness(json!([{"steps":[]}])).await;
    let o = &h.s.orchestrator;
    let file = o.dirs.teams_config_dir().join("demo.toml");
    let original = std::fs::read_to_string(&file).unwrap();
    let config = format!(
        "{original}\n[[templates]]\nid='review'\ntitle='复核'\nprompt='复核清单'\ndriver='collab'\nmax_cards=6\nmax_turns=8\nhint_dispatch=true\nmembers=['dev','builder']\n"
    );
    std::fs::write(&file, &config).unwrap();
    std::fs::write(
        o.dirs.config.join("builder.json"),
        json!({"version":2,"turns":[{"steps":[]}]}).to_string(),
    )
    .unwrap();
    h.s.config.reload().unwrap();
    let task = o
        .create_task(
            me(),
            serde_json::from_value(json!({"team":"demo","template":"review","max_cards":4}))
                .unwrap(),
        )
        .await
        .unwrap();
    let lead = task.superagent_session.unwrap();
    let task = task.id;
    std::fs::write(
        file,
        config
            .replace("hint_dispatch=true", "hint_dispatch=false")
            .replace("max_turns=8", "max_turns=2"),
    )
    .unwrap();
    h.s.config.reload().unwrap();
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].unreported
            && h.s.router.turn_state(&lead) == banzi::router::TurnState::Idle
    })
    .await;
    let t = tree(&h, &task).await;
    assert!(t.task.hint_dispatch);
    assert_eq!((t.task.max_cards, t.task.max_turns), (4, 8));
    let a = &t.assignments[0];
    let caller = Caller::Member {
        task: task.clone(),
        assignment: a.id.clone(),
        session: a.session.clone().unwrap(),
    };
    let req = |hint: &str| {
        serde_json::from_value(json!({"summary":"再次核对","brief":"核对清单","target_hint":hint}))
            .unwrap()
    };
    let auto = o
        .request_delegate(caller.clone(), req("builder"))
        .await
        .unwrap();
    assert!(auto.assignment.is_some());
    wait(&h,&task,|_|h.s.router.events_after(&lead,0).unwrap().iter().any(|e|matches!(&e.event,banzi::event::EventPayload::UserMessage{text,..} if text.contains("已自动派给 builder") && text.contains("再次核对")))).await;
    let outside = o.request_delegate(caller, req("backup")).await.unwrap();
    assert!(outside.assignment.is_none() && outside.reason.unwrap().contains("模板范围"));
    o.cancel_task(me(), task, 1).await.unwrap();
}

async fn control(h: &Harness, task: &TaskId, mut change: Value) -> banzi::error::Result<()> {
    change["task"] = json!(task);
    if change.get("revision").is_none() {
        change["revision"] = json!(tree(h, task).await.board.revision);
    }
    h.s.orchestrator
        .control_card(me(), serde_json::from_value(change).unwrap())
        .await
}

#[tokio::test]
async fn desk_pause_reassign_release_and_revision() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    add_test_member(&h, "other", "worktree");
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    control(&h, &task, json!({"action":"pause"})).await.unwrap();
    let a = o.assign(me(), assign(&task)).await.unwrap().assignment;
    let b = o.assign(me(), assign(&task)).await.unwrap().assignment;
    let before = tree(&h, &task).await;
    assert!(before.board.paused && before.assignments.iter().all(|a| a.session.is_none()));
    control(
        &h,
        &task,
        json!({"card":a,"action":"edit_paused","member":"other","brief":"修改后的输入"}),
    )
    .await
    .unwrap();
    assert!(
        control(
            &h,
            &task,
            json!({"action":"resume","revision":before.board.revision})
        )
        .await
        .is_err()
    );
    control(&h, &task, json!({"card":b,"action":"resume"}))
        .await
        .unwrap();
    let released = tree(&h, &task).await;
    assert!(released.board.paused);
    assert_eq!(released.assignments[0].member.as_str(), "other");
    assert!(released.assignments[0].session.is_none());
    assert!(released.assignments[1].session.is_some());
    assert!(
        control(&h, &task, json!({"card":b,"action":"pause"}))
            .await
            .is_err()
    );
    control(&h, &task, json!({"action":"resume"}))
        .await
        .unwrap();
    let resumed = tree(&h, &task).await;
    assert!(!resumed.board.paused && resumed.board.controls.iter().all(|c| !c.released));
    assert!(resumed.assignments[0].session.is_none());
    control(&h, &task, json!({"card":a,"action":"resume"}))
        .await
        .unwrap();
    let end = tree(&h, &task).await;
    assert_eq!(end.task.card_count, 2);
    assert_eq!(end.assignments[0].brief, "修改后的输入");
    assert!(
        end.board
            .phases
            .iter()
            .any(|p| p.card == a.as_str() && p.state == "paused")
    );
    assert!(
        end.board
            .phases
            .iter()
            .any(|p| p.card == a.as_str() && p.state == "running")
    );
    o.cancel_task(me(), task, 1).await.unwrap();
}

fn chat_message() -> Vec<banzi::event::PromptBlock> {
    vec![banzi::event::PromptBlock::Text {
        text: "继续检查".into(),
    }]
}

async fn sleep_member(h: &Harness, session: &SessionId) {
    h.s.store
        .conn()
        .execute(
            "UPDATE sessions SET updated_at='2020-01-01T00:00:00Z' WHERE id=?",
            [banzi::store::seq_of(session.as_str())],
        )
        .unwrap();
    h.s.orchestrator.maintain().await.unwrap();
    assert_eq!(
        h.s.router.get_session(session).unwrap().status,
        banzi::router::SessionStatus::Dormant
    );
}

#[tokio::test]
async fn desk_member_chat_has_no_old_assignment_and_gates_new_cards() {
    let h=setup(json!([
        {"steps":[{"type":"tool","name":"report_task","arguments":{"status":"done","summary":"完成"}}]},
        {"contains":"继续检查","steps":[{"type":"delay","ms":250},{"type":"end","cost_usd":1.25}]},
        {"steps":[{"type":"wait"}]}
    ]),"worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Done
            && t.sessions
                .iter()
                .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    let before = tree(&h, &task).await;
    let session = before.assignments[0].session.clone().unwrap();
    control(&h, &task, json!({"action":"pause"})).await.unwrap();
    o.user_prompt(me(), session.clone(), chat_message())
        .await
        .unwrap();
    assert!(
        h.s.router
            .get_session(&session)
            .unwrap()
            .assignment
            .is_none()
    );
    for name in ["report_task", "request_delegate"] {
        assert!(matches!(
            h.s.tools.call(&session, name, json!({})).await,
            Err(banzi::Error::Denied(_))
        ));
    }
    o.assign(me(), assign(&task)).await.unwrap();
    control(&h, &task, json!({"action":"resume"}))
        .await
        .unwrap();
    assert!(tree(&h, &task).await.assignments[1].session.is_none());
    wait(&h, &task, |t| t.assignments[1].session.is_some()).await;
    let after = tree(&h, &task).await;
    assert_eq!(after.assignments[0].turns, before.assignments[0].turns);
    assert_eq!(before.task.cost_usd, None);
    assert_eq!(after.task.cost_usd, Some(1.25));
    assert!(
        after
            .deliveries
            .iter()
            .any(|d| d.session_id == session && d.assignment_id.is_none())
    );
    assert!(h.s.router.events_after(&session,0).unwrap().iter().any(|e|e.assignment.is_none() && matches!(&e.event,banzi::event::EventPayload::UserMessage{text,..} if text=="继续检查")));
    o.cancel_task(me(), task, 1).await.unwrap();
    assert!(o.user_prompt(me(), session, chat_message()).await.is_err());
}

#[tokio::test]
async fn reported_cost_is_settled_once_per_turn_and_never_copied_from_totals() {
    use banzi::event::EventPayload;
    let usage = |cost: f64| {
        json!({"type":"update","event":{"type":"usage_updated",
        "turn":{"input_tokens":5,"output_tokens":3,"cost_usd":cost}}})
    };
    let total = json!({"type":"update","event":{"type":"usage_updated",
        "total":{"input_tokens":150,"output_tokens":30,"cost_usd":12.0}}});
    let h = setup(json!([
        {"steps":[usage(0.0), {"type":"tool","name":"report_task","arguments":{"status":"done","summary":"完成"}}]},
        {"steps":[usage(0.0625), usage(0.125), total.clone()]},
        {"steps":[usage(0.125), {"type":"end","cost_usd":0.25}]},
        {"steps":[total]},
        {"steps":[{"type":"end","cost_usd":0.5}]},
        {"steps":[{"type":"update","event":{"type":"usage_updated","turn":{
            "input_tokens":1500000,"input_includes_cache_read":true,"cache_read_tokens":500000,
            "output_tokens":200000,"reasoning_tokens":10000,"reference_cost_usd":999
        }}}]}
    ]),"worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    assert_eq!(tree(&h, &task).await.task.cost_usd, None);
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Done
            && t.sessions
                .iter()
                .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    let before = tree(&h, &task).await;
    assert_eq!(before.task.cost_usd, Some(0.0));
    assert_eq!(before.task.usage.unwrap().reference_cost_usd, 0.00002);
    let session = before.assignments[0].session.clone().unwrap();
    for (cost, sum, expected) in [
        (Some(0.125), 0.125, 0.00004),
        (Some(0.25), 0.375, 0.00006),
        (None, 0.375, 0.00006),
        (Some(0.5), 0.875, 0.00006),
        (None, 0.875, 2.05006),
    ] {
        o.user_prompt(me(), session.clone(), chat_message())
            .await
            .unwrap();
        wait(&h, &task, |t| {
            t.sessions
                .iter()
                .all(|s| s.turn == banzi::router::TurnState::Idle)
        })
        .await;
        let info = tree(&h, &task).await.task;
        assert_eq!(info.cost_usd, Some(sum));
        assert_eq!(info.usage.unwrap().reference_cost_usd, expected);
        let trace = banzi::records::trace::task_trace(&h.s.store, &task).unwrap();
        assert_eq!(trace.cost_usd, Some(sum));
        assert_eq!(trace.usage, info.usage);
        let history = h.s.router.history(&session, None, 10).unwrap();
        let completed = history.entries.iter().rev().find_map(|e| match &e.event {
            EventPayload::TurnCompleted {
                cost_usd,
                session_cost_usd,
                session_usage,
                ..
            } => Some((*cost_usd, *session_cost_usd, *session_usage)),
            _ => None,
        });
        assert_eq!(completed, Some((cost, Some(sum), info.usage)));
    }
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn desk_dormant_member_requires_explicit_fresh_context() {
    let h=setup(json!([{"steps":[{"type":"tool","name":"report_task","arguments":{"status":"done","summary":"完成"}}]}]),"worktree").await;
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments[0].state == AssignmentState::Done
            && t.sessions
                .iter()
                .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    let t = tree(&h, &task).await;
    let s = t.assignments[0].session.clone().unwrap();
    let cwd = h.s.router.get_session(&s).unwrap().cwd;
    std::fs::write(cwd.join("pending.txt"), "保留").unwrap();
    sleep_member(&h, &s).await;
    assert!(matches!(
        o.user_prompt(me(), s.clone(), chat_message()).await,
        Err(banzi::Error::FreshSessionRequired(_))
    ));
    assert_eq!(tree(&h, &task).await.deliveries.len(), t.deliveries.len());
    std::fs::write(o.dirs.config.join("scenario.json"),json!({"version":2,"turns":[{"contains":"继续检查","steps":[{"type":"message","text":"继续"}]}]}).to_string()).unwrap();
    o.prompt_with_context(me(), s.clone(), chat_message(), true, Some(String::new()))
        .await
        .unwrap();
    wait(&h, &task, |t| {
        t.sessions
            .iter()
            .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(cwd.join("pending.txt")).unwrap(),
        "保留"
    );
    assert_eq!(tree(&h, &task).await.task.card_count, 1);
    assert!(h.s.router.get_session(&s).unwrap().assignment.is_none());
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn desk_external_adapter_restores_native_session_once() {
    let h = setup(json!([]), "worktree").await;
    let o = &h.s.orchestrator;
    std::fs::write(o.dirs.global_config(),format!("[engines.fake]\nadapter='external'\ncommand={:?}\nargs=['fake-agent']\nversion='0.x'\n",env!("CARGO_BIN_EXE_banzi"))).unwrap();
    h.s.config.reload().unwrap();
    let task = create(&h, Driver::Me).await;
    let a = o.assign(me(), assign(&task)).await.unwrap().assignment;
    wait(&h, &task, |t| t.assignments[0].unreported).await;
    let session = tree(&h, &task).await.assignments[0]
        .session
        .clone()
        .unwrap();
    o.report(
        Caller::Member {
            session: session.clone(),
            assignment: a,
            task: task.clone(),
        },
        serde_json::from_value(json!({"status":"done","summary":"完成"})).unwrap(),
    )
    .await
    .unwrap();
    let identity = || {
        h.s.store
            .conn()
            .query_row(
                "SELECT engine_session_id,generation FROM sessions WHERE id=?",
                [banzi::store::seq_of(session.as_str())],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap()
    };
    let (native, generation) = identity();
    sleep_member(&h, &session).await;
    let send = || o.user_prompt(me(), session.clone(), chat_message());
    let (first, second) = tokio::join!(send(), send());
    first.unwrap();
    second.unwrap();
    wait(&h, &task, |t| {
        t.deliveries
            .iter()
            .filter(|d| d.session_id == session && d.assignment_id.is_none())
            .count()
            == 2
            && t.sessions
                .iter()
                .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    assert_eq!(identity(), (native, generation + 1));
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn desk_edit_pending_card_keeps_its_origin_and_returns_the_report() {
    let h = delegation_harness(json!([
        {"steps":[build_request("原始请求")]},
        {"contains":"委派 c_1 的结果","steps":[]}
    ]))
    .await;
    std::fs::write(
        h.s.orchestrator.dirs.config.join("builder.json"),
        json!({"version":2,"turns":[{"contains":"只执行修订输入","steps":[
            {"type":"tool","name":"report_task","arguments":{
                "status":"done","request_id":"c_1","summary":"修订输入已执行"
            }}
        ]}]})
        .to_string(),
    )
    .unwrap();
    let task = create(&h, Driver::Me).await;
    let origin =
        h.s.orchestrator
            .assign(me(), assign(&task))
            .await
            .unwrap()
            .assignment;
    wait(&h, &task, |t| {
        t.delegations.len() == 1 && t.assignments[0].state == AssignmentState::Waiting
    })
    .await;
    control(&h, &task, json!({"action":"pause"})).await.unwrap();
    control(
        &h,
        &task,
        json!({"action":"edit_paused","card":"c_1","brief":"只执行修订输入","member":"builder"}),
    )
    .await
    .unwrap();
    let paused = tree(&h, &task).await;
    assert_eq!(paused.task.card_count, 2);
    assert_eq!(paused.delegations[0].envelope.brief, "原始请求");
    assert_eq!(paused.assignments[1].brief, "只执行修订输入");
    assert!(paused.assignments[1].session.is_none());
    control(&h, &task, json!({"action":"resume","card":"c_1"}))
        .await
        .unwrap();
    wait(&h, &task, |t| t.delegations[0].delivered).await;
    let after = tree(&h, &task).await;
    assert!(after.board.paused);
    assert_eq!(after.task.card_count, 2);
    assert_eq!(after.delegations[0].requester, origin);
    assert_eq!(after.delegations[0].state, DelegationState::Done);
}
