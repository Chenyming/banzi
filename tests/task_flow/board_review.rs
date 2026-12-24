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
async fn same_member_reuses_one_task_session() {
    let h = setup(json!([{"steps":[]},{"steps":[]}]), "worktree").await;
    let task = create(&h, Driver::Me).await;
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
    assert_eq!(t.assignments[1].session.as_ref(), Some(&first));
    assert_eq!(t.assignments[0].cwd, t.assignments[1].cwd);
    done(&h, &task, 1).await;
    wait(&h, &task, |t| t.board.edit_blocked.is_none()).await;
    let last = t.assignments[1].session.clone().unwrap();
    let opened =
        h.s.orchestrator
            .change_member_session(me(), last.clone(), true)
            .await;
    assert!(opened.is_err());
    assert!(
        h.s.orchestrator
            .change_member_session(me(), last, false)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn selected_worktree_changes_require_fresh_preview_and_keep_other_index_entries() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    add_test_member(&h, "builder", "worktree");
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.assign(me(), assign(&task)).await.unwrap();
    let cwd = std::path::PathBuf::from(tree(&h, &task).await.assignments[0].cwd.as_ref().unwrap());
    let git = banzi::workspace::git::run_ok;
    assert!(git(&cwd, &["rev-parse", "HEAD"]).await.is_err());
    std::fs::write(
        cwd.join("initial.txt"),
        "int validated(void) { return 0; }\n",
    )
    .unwrap();
    std::fs::write(cwd.join("other.txt"), "保留索引\n").unwrap();
    git(&cwd, &["add", "other.txt"]).await.unwrap();
    done(&h, &task, 0).await;
    assert!(git(&cwd, &["rev-parse", "HEAD"]).await.is_err());
    wait(&h, &task, |t| t.board.edit_blocked.is_none()).await;
    let selection = WorktreeSelection {
        task: task.clone(),
        paths: vec!["homes/dev/initial.txt".into()],
    };
    let preview = o.worktree_changes(me(), selection.clone()).await.unwrap();
    let request = CommitWorktree {
        task: task.clone(),
        expected_cycle: 1,
        paths: selection.paths,
        message: "Update validated source".into(),
        preview: preview["preview"].as_str().unwrap().to_owned(),
    };
    std::fs::write(cwd.join("initial.txt"), "版本已修改\n").unwrap();
    let changed = git(&cwd, &["hash-object", "initial.txt"]).await.unwrap();
    assert!(o.commit_worktree(me(), request.clone()).await.is_err());
    assert!(
        git(&cwd, &["cat-file", "-e", changed.trim()])
            .await
            .is_err()
    );
    assert!(
        git(&cwd, &["cat-file", "-e", preview["tree"].as_str().unwrap()])
            .await
            .is_err()
    );
    std::fs::write(
        cwd.join("initial.txt"),
        "int validated(void) { return 0; }\n",
    )
    .unwrap();
    // 模拟用户在另一个终端暂存，系统不能先更新 HEAD 再报告索引冲突。
    let git_dir = git(&cwd, &["rev-parse", "--absolute-git-dir"])
        .await
        .unwrap();
    let lock = std::path::Path::new(git_dir.trim()).join("index.lock");
    std::fs::write(&lock, "另一条 Git 命令").unwrap();
    let error = o.commit_worktree(me(), request.clone()).await.unwrap_err();
    assert!(error.to_string().contains("锁定"), "{error}");
    assert!(git(&cwd, &["rev-parse", "HEAD"]).await.is_err());
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), "另一条 Git 命令");
    std::fs::remove_file(lock).unwrap();
    let committed = o.commit_worktree(me(), request.clone()).await.unwrap();
    assert_eq!(o.commit_worktree(me(), request).await.unwrap(), committed);
    assert_eq!(
        git(&cwd, &["diff", "--cached", "--name-only"])
            .await
            .unwrap()
            .trim(),
        "homes/dev/other.txt"
    );
    assert_eq!(
        git(&cwd, &["show", "HEAD:homes/dev/initial.txt"])
            .await
            .unwrap(),
        "int validated(void) { return 0; }\n"
    );
    git(&cwd, &["rm", "--cached", "initial.txt"]).await.unwrap();
    std::fs::write(cwd.join("initial.txt"), "同名新文件").unwrap();
    let all = o
        .worktree_changes(
            me(),
            WorktreeSelection {
                task: task.clone(),
                paths: vec![],
            },
        )
        .await
        .unwrap();
    assert!(
        all["blocked"]
            .as_str()
            .is_some_and(|s| s.contains("initial.txt")),
        "{all}"
    );
    assert_eq!(
        all["paths"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| *p == "homes/dev/initial.txt")
            .count(),
        1
    );
    let other = o
        .worktree_changes(
            me(),
            WorktreeSelection {
                task: task.clone(),
                paths: vec!["homes/dev/other.txt".into()],
            },
        )
        .await
        .unwrap();
    assert_ne!(other["preview"], "");
    assert_eq!(
        std::fs::read_to_string(cwd.join("initial.txt")).unwrap(),
        "同名新文件"
    );
    assert!(
        git(&cwd, &["ls-files", "--", "initial.txt"])
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn task_commit_includes_binary_files_checks_secrets_and_preserves_unselected_files() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    let root = std::path::PathBuf::from(tree(&h, &task).await.task.task_dir);
    let binary = root.join("shared/result.bin");
    std::fs::write(&binary, [0, 1, 2, 255]).unwrap();
    let select = |paths: Vec<String>| WorktreeSelection {
        task: task.clone(),
        paths,
    };
    let changes = o.worktree_changes(me(), select(vec![])).await.unwrap();
    assert!(
        changes["paths"]
            .as_array()
            .unwrap()
            .contains(&json!("shared/result.bin"))
    );
    let params = |value: &Value| CommitWorktree {
        task: task.clone(),
        expected_cycle: 1,
        paths: serde_json::from_value(value["paths"].clone()).unwrap(),
        message: "Save binary".into(),
        preview: value["preview"].as_str().unwrap().into(),
    };
    std::fs::write(&binary, b"\0api_key=private").unwrap();
    assert!(o.commit_worktree(me(), params(&changes)).await.is_err());
    let risky = o.worktree_changes(me(), select(vec![])).await.unwrap();
    assert!(risky["blocked"].is_string());
    assert!(!risky.to_string().contains("api_key=private"));
    std::fs::write(&binary, [0, 1, 2, 255]).unwrap();
    o.commit_worktree(me(), params(&changes)).await.unwrap();
    let git = banzi::workspace::git::run_ok;
    let before = git(&root, &["rev-parse", "HEAD:shared/result.bin"])
        .await
        .unwrap();
    std::fs::write(&binary, b"changed\0").unwrap();
    std::fs::write(root.join("shared/说明"), "交付说明").unwrap();
    let next = o
        .worktree_changes(me(), select(vec!["shared/说明".into()]))
        .await
        .unwrap();
    o.commit_worktree(me(), params(&next)).await.unwrap();
    assert_eq!(
        git(&root, &["rev-parse", "HEAD:shared/result.bin"])
            .await
            .unwrap(),
        before
    );
    assert_eq!(std::fs::read(&binary).unwrap(), b"changed\0");
    std::fs::remove_file(root.join("shared/说明")).unwrap();
    let deletion = o
        .worktree_changes(me(), select(vec!["shared/说明".into()]))
        .await
        .unwrap();
    assert!(deletion["diff"].as_str().unwrap().contains("deleted file"));
    o.commit_worktree(me(), params(&deletion)).await.unwrap();
    assert!(
        git(&root, &["cat-file", "-e", "HEAD:shared/说明"])
            .await
            .is_err()
    );
    assert_eq!(
        git(&root, &["diff", "--cached", "--name-only"])
            .await
            .unwrap(),
        ""
    );
    assert_eq!(
        git(&root, &["diff", "--name-only"]).await.unwrap().trim(),
        "shared/result.bin"
    );
}

#[tokio::test]
async fn one_task_preview_covers_both_members_and_meta_excludes_memory() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    add_test_member(&h, "peer", "worktree");
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    prepare_two(&h, &task, "peer").await;
    let rows = tree(&h, &task).await.assignments;
    for (i, a) in rows.iter().enumerate() {
        let cwd = std::path::Path::new(a.cwd.as_ref().unwrap());
        std::fs::write(cwd.join("file.txt"), "提交内容").unwrap();
        std::fs::write(cwd.join("artifact"), b"\0binary").unwrap();
        done(&h, &task, i).await;
    }
    wait(&h, &task, |t| {
        t.sessions
            .iter()
            .all(|s| s.turn == banzi::router::TurnState::Idle)
    })
    .await;
    let preview = o
        .worktree_changes(
            me(),
            WorktreeSelection {
                task: task.clone(),
                paths: vec![],
            },
        )
        .await
        .unwrap();
    for member in ["dev", "peer"] {
        for name in ["file.txt", "artifact"] {
            assert!(
                preview["paths"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(format!("homes/{member}/{name}"))),
                "{preview}"
            );
        }
    }
    std::fs::write(
        std::path::Path::new(rows[0].cwd.as_ref().unwrap()).join("file.txt"),
        "预览已过期",
    )
    .unwrap();
    let request = CommitWorktree {
        task: task.clone(),
        expected_cycle: 1,
        paths: serde_json::from_value(preview["paths"].clone()).unwrap(),
        message: "Update both".into(),
        preview: preview["preview"].as_str().unwrap().into(),
    };
    assert!(o.commit_worktree(me(), request).await.is_err());
    let meta = o.dirs.team_meta(&"demo".into());
    std::fs::create_dir_all(meta.join("memory")).unwrap();
    std::fs::write(meta.join("memory/note.md"), "另行审核").unwrap();
    std::fs::write(meta.join("rules.md"), "规则").unwrap();
    std::fs::write(meta.join("resource.bin"), b"\0resource").unwrap();
    let select =
        |paths: Vec<&str>| serde_json::from_value(json!({"team":"demo","paths":paths})).unwrap();
    assert!(
        o.meta_changes(me(), select(vec!["memory/note.md"]))
            .await
            .is_err()
    );
    let view = o.meta_changes(me(), select(vec![])).await.unwrap();
    assert!(!view["diff"].as_str().unwrap().contains("另行审核"));
    assert!(
        view["paths"]
            .as_array()
            .unwrap()
            .contains(&json!("resource.bin"))
    );
    let payload = json!({"team":"demo","paths":view["paths"],"preview":view["preview"],"message":"Update rules"});
    let result = o
        .commit_meta(me(), serde_json::from_value(payload.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(
        result,
        o.commit_meta(me(), serde_json::from_value(payload).unwrap())
            .await
            .unwrap()
    );
    assert!(
        banzi::workspace::git::run_ok(&meta, &["status", "--porcelain", "-uall"])
            .await
            .unwrap()
            .contains("memory/note.md")
    );
}

#[tokio::test]
async fn inherited_git_excludes_do_not_hide_task_entry_or_archive() {
    let h = setup(json!([]), "worktree").await;
    std::fs::write(
        h.repo.join(".git/info/exclude"),
        "/AGENTS.md\n/.banzi/\n*.cache\n",
    )
    .unwrap();
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    o.finish(
        me(),
        FinishParams {
            task: Some(task.clone()),
            expected_cycle: 1,
            summary: "保留记录".into(),
        },
    )
    .await
    .unwrap();
    let root = o.dirs.task(&"demo".into(), &task);
    std::fs::write(root.join("shared/user.cache"), "保留本地缓存").unwrap();
    let view = o
        .worktree_changes(
            me(),
            WorktreeSelection {
                task: task.clone(),
                paths: vec![],
            },
        )
        .await
        .unwrap();
    let paths: Vec<String> = serde_json::from_value(view["paths"].clone()).unwrap();
    for expected in ["AGENTS.md", ".banzi/events.ndjson", ".banzi/task.json"] {
        assert!(paths.contains(&expected.to_string()), "{view}");
    }
    assert_eq!(view["ignored"], json!(["shared/user.cache"]));
    o.commit_worktree(
        me(),
        CommitWorktree {
            task: task.clone(),
            expected_cycle: 1,
            paths,
            preview: view["preview"].as_str().unwrap().into(),
            message: "Archive task".into(),
        },
    )
    .await
    .unwrap();
    let git = banzi::workspace::git::run_ok;
    assert!(
        git(&root, &["show", "HEAD:.banzi/task.json"])
            .await
            .unwrap()
            .contains("保留记录")
    );
    assert_eq!(
        o.worktree_status(me(), task).await.unwrap(),
        json!({"changed":0,"ignored":1,"cycle":1})
    );
}
