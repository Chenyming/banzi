use super::*;

async fn done(h: &Harness, task: &TaskId, index: usize) {
    let a = tree(h, task).await.assignments[index].clone();
    h.s.orchestrator
        .report(
            Caller::Member {
                task: task.clone(),
                assignment: a.id,
                session: a.session.unwrap(),
            },
            serde_json::from_value(json!({"status":"done","summary":"完成"})).unwrap(),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn task_policy_controls_new_execution_threads() {
    for policy in [ExecutionSessionPolicy::Reuse, ExecutionSessionPolicy::New] {
        let h = setup(json!([{"steps":[]},{"steps":[]}]), "worktree").await;
        let task = create(&h, Driver::Me).await;
        let _ =
            h.s.orchestrator
                .set_session_policy(
                    me(),
                    SetSessionPolicy {
                        task: task.clone(),
                        revision: 0,
                        policy,
                    },
                )
                .await
                .unwrap();
        prepare_two(&h, &task, "dev").await;
        let first = tree(&h, &task).await.assignments[0]
            .session
            .clone()
            .unwrap();
        assert!(
            h.s.orchestrator
                .change_member_session(me(), first.clone(), true)
                .await
                .is_err()
        );
        done(&h, &task, 0).await;
        wait(&h, &task, |t| {
            t.assignments[1].state == AssignmentState::Running
        })
        .await;
        let t = tree(&h, &task).await;
        assert_eq!(
            t.assignments[1].session.as_ref() == Some(&first),
            policy == ExecutionSessionPolicy::Reuse
        );
        assert_eq!(t.assignments[0].cwd, t.assignments[1].cwd);
        done(&h, &task, 1).await;
        wait(&h, &task, |t| t.board.edit_blocked.is_none()).await;
        let last = t.assignments[1].session.clone().unwrap();
        let opened =
            h.s.orchestrator
                .change_member_session(me(), last.clone(), true)
                .await;
        if policy == ExecutionSessionPolicy::Reuse {
            let opened = opened.unwrap();
            assert_ne!(opened.id, last);
            assert_eq!(
                opened.cwd.to_string_lossy(),
                t.assignments[1].cwd.as_ref().unwrap().as_str()
            );
        } else {
            assert!(opened.unwrap_err().to_string().contains("默认新开"));
        }
    }
}

#[tokio::test]
async fn selected_worktree_changes_require_fresh_verified_tree_and_keep_other_index_entries() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    add_test_member(&h, "builder", "worktree");
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let aid = o.assign(me(), assign(&task)).await.unwrap().assignment;
    let cwd = std::path::PathBuf::from(tree(&h, &task).await.assignments[0].cwd.as_ref().unwrap());
    let git = banzi::workspace::git::run_ok;
    let old = git(&cwd, &["rev-parse", "HEAD"]).await.unwrap();
    std::fs::write(
        cwd.join("initial.txt"),
        "int validated(void) { return 0; }\n",
    )
    .unwrap();
    std::fs::write(cwd.join("other.txt"), "保留索引\n").unwrap();
    git(&cwd, &["add", "other.txt"]).await.unwrap();
    done(&h, &task, 0).await;
    assert_eq!(git(&cwd, &["rev-parse", "HEAD"]).await.unwrap(), old);
    wait(&h, &task, |t| t.board.edit_blocked.is_none()).await;
    let selection = WorktreeSelection {
        assignment: aid.clone(),
        paths: vec!["initial.txt".into()],
    };
    let snap = o
        .create_source_snapshot(me(), selection.clone())
        .await
        .unwrap();
    let mut verify = assign(&task);
    verify.member = "builder".into();
    verify.source_snapshot = Some(snap.id);
    o.assign(me(), verify).await.unwrap();
    wait(&h, &task, |t| {
        t.assignments
            .get(1)
            .is_some_and(|a| a.state == AssignmentState::Running)
    })
    .await;
    let b = tree(&h, &task).await.assignments[1].clone();
    let check_dir = std::path::PathBuf::from(b.cwd.as_ref().unwrap());
    assert_ne!(cwd, check_dir);
    assert_eq!(
        std::fs::read_to_string(check_dir.join("initial.txt")).unwrap(),
        "int validated(void) { return 0; }\n"
    );
    assert!(!check_dir.join("other.txt").exists());
    // 在实际校验目录中编译语法，核对验证读取的是已交接的源码。
    let build = std::process::Command::new("cc")
        .current_dir(&check_dir)
        .args(["-x", "c", "-fsyntax-only", "initial.txt"])
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );

    done(&h, &task, 1).await;
    let preview = o.worktree_changes(me(), selection.clone()).await.unwrap();
    let request = CommitWorktree {
        assignment: aid,
        paths: selection.paths,
        message: "Update validated source".into(),
        preview: preview["preview"].as_str().unwrap().to_owned(),
        verification: Some(b.id),
    };
    std::fs::write(cwd.join("initial.txt"), "版本已修改\n").unwrap();
    assert!(o.commit_worktree(me(), request.clone()).await.is_err());
    std::fs::write(
        cwd.join("initial.txt"),
        "int validated(void) { return 0; }\n",
    )
    .unwrap();
    let committed = o.commit_worktree(me(), request.clone()).await.unwrap();
    assert_eq!(o.commit_worktree(me(), request).await.unwrap(), committed);
    assert_eq!(
        git(&cwd, &["diff", "--cached", "--name-only"])
            .await
            .unwrap()
            .trim(),
        "other.txt"
    );
    assert_eq!(
        git(&cwd, &["show", "HEAD:initial.txt"]).await.unwrap(),
        "int validated(void) { return 0; }\n"
    );
}

