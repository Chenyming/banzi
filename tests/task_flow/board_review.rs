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
    let preview = o.worktree_changes(me(), selection.clone()).await.unwrap();
    let request = CommitWorktree {
        assignment: aid,
        paths: selection.paths,
        message: "Update validated source".into(),
        preview: preview["preview"].as_str().unwrap().to_owned(),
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

#[tokio::test]
async fn worktree_commit_excludes_non_text_blobs_and_keeps_existing_binary_files() {
    let h = setup(json!([{"steps":[]}]), "worktree").await;
    let git = banzi::workspace::git::run_ok;
    let original = b"\0original";
    std::fs::write(h.repo.join("tracked.bin"), original).unwrap();
    std::fs::write(h.repo.join("obsolete.bin"), original).unwrap();
    std::fs::write(
        h.repo.join(".gitattributes"),
        "forced.txt diff\nnormalized.txt working-tree-encoding=UTF-16LE\n",
    )
    .unwrap();
    std::fs::write(h.repo.join(".gitignore"), "/ignored.txt\n").unwrap();
    git(&h.repo, &["add", "."]).await.unwrap();
    git(&h.repo, &["commit", "-m", "Add binary fixtures"])
        .await
        .unwrap();
    let task = create(&h, Driver::Me).await;
    let o = &h.s.orchestrator;
    let aid = o.assign(me(), assign(&task)).await.unwrap().assignment;
    let cwd = std::path::PathBuf::from(tree(&h, &task).await.assignments[0].cwd.as_ref().unwrap());
    let write = |path: &str, bytes: &[u8]| std::fs::write(cwd.join(path), bytes).unwrap();
    let mut late_nul = vec![b'a'; 9000];
    late_nul.push(0);
    write("forced.txt", &late_nul);
    write("artifact", b"\xff\xfe\xfd");
    write("staged.bin", b"\0staged");
    write("tracked.bin", b"\0updated");
    write("ignored.txt", b"ignored text");
    let normalized = "编码文本\n";
    let utf16: Vec<u8> = normalized
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    write("normalized.txt", &utf16);
    let source = format!("{}中文\r\n", "a".repeat(8191));
    write("source.png", source.as_bytes());
    std::fs::remove_file(cwd.join("obsolete.bin")).unwrap();
    git(&cwd, &["add", "--", "staged.bin", "tracked.bin"])
        .await
        .unwrap();
    let staged = git(&cwd, &["diff", "--cached", "--raw"]).await.unwrap();
    done(&h, &task, 0).await;
    wait(&h, &task, |t| t.board.edit_blocked.is_none()).await;

    let select = |paths: Vec<&str>| WorktreeSelection {
        assignment: aid.clone(),
        paths: paths.into_iter().map(String::from).collect(),
    };
    let view = o.worktree_changes(me(), select(vec![])).await.unwrap();
    assert_eq!(
        view["paths"],
        json!(["obsolete.bin", "normalized.txt", "source.png"])
    );
    assert_eq!(view["files"].as_array().unwrap().len(), 3);
    assert!(!view["diff"].as_str().unwrap().contains("forced.txt"));
    for path in ["artifact", "forced.txt", "staged.bin", "tracked.bin"] {
        let error = o
            .worktree_changes(me(), select(vec![path]))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("排除非文本文件"), "{error}");
    }
    let request = CommitWorktree {
        assignment: aid.clone(),
        paths: serde_json::from_value(view["paths"].clone()).unwrap(),
        message: "Update text and remove obsolete file".into(),
        preview: view["preview"].as_str().unwrap().into(),
    };
    write("source.png", b"changed to\0binary after preview");
    let error = o.commit_worktree(me(), request.clone()).await.unwrap_err();
    assert!(error.to_string().contains("排除非文本文件"), "{error}");
    write("source.png", source.as_bytes());
    o.commit_worktree(me(), request).await.unwrap();

    assert_eq!(
        git(&cwd, &["show", "HEAD:source.png"]).await.unwrap(),
        source
    );
    assert_eq!(
        git(&cwd, &["show", "HEAD:normalized.txt"]).await.unwrap(),
        normalized
    );
    assert_eq!(
        git(&cwd, &["show", "HEAD:tracked.bin"])
            .await
            .unwrap()
            .as_bytes(),
        original
    );
    assert_eq!(
        git(
            &cwd,
            &["diff-tree", "--no-commit-id", "--name-status", "-r", "HEAD"]
        )
        .await
        .unwrap(),
        "A\tnormalized.txt\nD\tobsolete.bin\nA\tsource.png\n"
    );
    assert_eq!(
        git(&cwd, &["diff", "--cached", "--raw"]).await.unwrap(),
        staged
    );
    assert_eq!(std::fs::read(cwd.join("forced.txt")).unwrap(), late_nul);
    assert_eq!(
        o.worktree_changes(me(), select(vec![])).await.unwrap()["paths"],
        json!([])
    );
    assert_eq!(
        o.preview_all(me(), TaskRef { task }).await.unwrap(),
        json!([])
    );
}

#[tokio::test]
async fn batch_commits_recheck_each_member_and_meta_excludes_memory() {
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
        .preview_all(me(), TaskRef { task: task.clone() })
        .await
        .unwrap();
    assert_eq!(preview.as_array().unwrap().len(), 2, "{preview}");
    let items=preview.as_array().unwrap().iter().map(|r|{
        assert_eq!(r["external"],false,"{r}");
        assert!(r["message"].as_str().unwrap().contains("完成"),"{r}");
        assert_eq!(r["view"]["paths"],json!(["file.txt"]),"{r}");
        json!({"assignment":r["assignment"],"paths":r["view"]["paths"],"preview":r["view"]["preview"],"message":"Update text"})
    }).collect::<Vec<_>>();
    std::fs::write(
        std::path::Path::new(rows[0].cwd.as_ref().unwrap()).join("file.txt"),
        "预览已过期",
    )
    .unwrap();
    let result = o
        .commit_all(
            me(),
            serde_json::from_value(json!({"task":task,"items":items})).unwrap(),
        )
        .await
        .unwrap();
    for r in result.as_array().unwrap() {
        if r["assignment"] == json!(rows[0].id) {
            assert!(r["error"].is_string(), "{r}")
        } else {
            assert!(r["commit"].is_string(), "{r}")
        }
    }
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
