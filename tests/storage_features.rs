mod support;
use banzi::{
    event::RawDir,
    memory::{Layer, Memory, ProposeParams},
    paths::Dirs,
    records::{raw::RawWriter, trace},
};
#[tokio::test]
async fn memory_requires_review_and_rejects_secret_and_escape() {
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    support::init_repo(&dirs.team_meta(&"demo".into()));
    let memory = Memory::new(dirs.clone());
    let team = "demo".into();
    let p = memory
        .propose(
            &team,
            None,
            None,
            ProposeParams {
                path: None,
                layer: Layer::Team,
                content: "# 事务原则\n状态和事件在同一事务保存。".into(),
                evidence: "恢复测试验证".into(),
            },
        )
        .await
        .unwrap();
    assert!(memory.search(&team, "事务").await.unwrap().is_empty());
    assert!(!dirs.team_memory(&team).join(&p.path).exists());
    memory.decide(&p.id, true).await.unwrap();
    assert!(
        memory
            .search(&team, "事务")
            .await
            .unwrap()
            .iter()
            .any(|hit| hit.path == p.path)
    );
    assert!(
        memory
            .read(&team, Layer::Team, &p.path)
            .await
            .unwrap()
            .contains("恢复测试验证")
    );
    assert!(memory.proposals(None).await.unwrap().is_empty());
    assert!(
        memory
            .read(&team, Layer::Team, "../state.sqlite")
            .await
            .is_err()
    );
    assert!(
        memory
            .propose(
                &team,
                None,
                None,
                ProposeParams {
                    path: None,
                    layer: Layer::Global,
                    content: "sk-proj-THIS_IS_A_TEST_CREDENTIAL".into(),
                    evidence: "测试".into()
                }
            )
            .await
            .is_err()
    );
    let history =
        banzi::workspace::git::run_ok(&dirs.team_memory(&team), &["log", "-1", "--format=%s"])
            .await
            .unwrap();
    assert!(history.contains(&p.id));
    let p = memory
        .propose(
            &team,
            None,
            None,
            ProposeParams {
                path: None,
                layer: Layer::Global,
                content: "# 拒绝的记忆".into(),
                evidence: "待验证".into(),
            },
        )
        .await
        .unwrap();
    memory.decide(&p.id, false).await.unwrap();
    assert!(!dirs.global_memory().join(&p.path).exists());
}
#[tokio::test]
async fn memory_updates_require_review_detect_conflicts_and_preserve_index() {
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    support::init_repo(&dirs.team_meta(&"demo".into()));
    let memory = Memory::new(dirs.clone());
    let team = "demo".into();
    memory.ensure_repos(Some(&team)).await.unwrap();
    assert!(memory.search(&team, "").await.unwrap().is_empty());
    let propose = |path, content: &str| ProposeParams {
        layer: Layer::Team,
        path,
        content: content.into(),
        evidence: "更新验收".into(),
    };
    let first = memory
        .propose(&team, None, None, propose(None, "# 原条目\n原内容"))
        .await
        .unwrap();
    memory.decide(&first.id, true).await.unwrap();
    let before = memory.read(&team, Layer::Team, &first.path).await.unwrap();
    let second = memory
        .propose(
            &team,
            None,
            None,
            propose(Some(first.path.clone()), "# 新条目\n新内容"),
        )
        .await
        .unwrap();
    let stale = memory
        .propose(
            &team,
            None,
            None,
            propose(Some(first.path.clone()), "# 旧提议\n不应覆盖"),
        )
        .await
        .unwrap();
    assert_eq!(
        memory.read(&team, Layer::Team, &first.path).await.unwrap(),
        before
    );
    assert!(second.diff.contains("-原内容") && second.diff.contains("+新内容"));
    memory.decide(&second.id, true).await.unwrap();
    assert!(memory.decide(&stale.id, true).await.is_err());
    assert!(
        memory
            .read(&team, Layer::Team, &first.path)
            .await
            .unwrap()
            .contains("新内容")
    );
    memory.decide(&stale.id, false).await.unwrap();
    let index = memory
        .propose(
            &team,
            None,
            None,
            propose(
                Some("_index.md".into()),
                &format!("# 整理后的索引\n[[{}]]", first.path.trim_end_matches(".md")),
            ),
        )
        .await
        .unwrap();
    memory.decide(&index.id, true).await.unwrap();
    assert!(
        !memory
            .read(&team, Layer::Team, "_index.md")
            .await
            .unwrap()
            .contains("[[_index]]")
    );
    for path in ["../escape.md", ".git/config", "missing.md"] {
        assert!(
            memory
                .propose(&team, None, None, propose(Some(path.into()), "# 错误"))
                .await
                .is_err()
        );
    }
    std::os::unix::fs::symlink(
        dirs.team_memory(&team).join(&first.path),
        dirs.team_memory(&team).join("link.md"),
    )
    .unwrap();
    assert!(
        memory
            .propose(&team, None, None, propose(Some("link.md".into()), "# 链接"))
            .await
            .is_err()
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(dirs.team_memory(&team).join(&first.path))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
}

#[tokio::test]
async fn memory_archive_prepares_new_files_and_preserves_deleted_versioned_files() {
    use banzi::workspace::git;
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    let team = "demo".into();
    support::init_repo(&dirs.team_meta(&team));
    let root = dirs.team_memory(&team);
    let memory = Memory::new(dirs.clone());
    let propose = || {
        memory.propose(
            &team,
            None,
            None,
            ProposeParams {
                layer: Layer::Team,
                path: None,
                content: "记忆正文".into(),
                evidence: "归档测试".into(),
            },
        )
    };
    let first = propose().await.unwrap();
    std::fs::remove_dir_all(&root).unwrap();
    memory.decide(&first.id, true).await.unwrap();
    let index = root.join("_index.md");
    let second = propose().await.unwrap();
    let before = std::fs::read(&index).unwrap();
    std::fs::remove_file(&index).unwrap();
    assert!(
        memory
            .decide(&second.id, true)
            .await
            .unwrap_err()
            .to_string()
            .contains("从 Git 恢复")
    );
    assert!(!index.exists() && !root.join(&second.path).exists());
    git::run_ok(&root, &["restore", "_index.md"]).await.unwrap();
    git::run_ok(&root, &["rm", ".gitignore"]).await.unwrap();
    assert!(memory.decide(&second.id, true).await.is_err());
    assert!(!root.join(&second.path).exists());
    assert_eq!(std::fs::read(&index).unwrap(), before);
    git::run_ok(&root, &["restore", "--staged", "--worktree", ".gitignore"])
        .await
        .unwrap();
    git::run_ok(&root, &["rm", "_index.md"]).await.unwrap();
    git::run_ok(
        &root,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "Remove index",
        ],
    )
    .await
    .unwrap();
    assert!(memory.decide(&second.id, true).await.is_err());
    assert!(!root.join(&second.path).exists());
    git::run_ok(
        &root,
        &[
            "restore",
            "--source=HEAD^",
            "--staged",
            "--worktree",
            "_index.md",
        ],
    )
    .await
    .unwrap();
    std::fs::write(root.join("unrelated"), "用户暂存").unwrap();
    git::run_ok(&root, &["add", "unrelated"]).await.unwrap();
    memory.decide(&second.id, true).await.unwrap();
    let updated = std::fs::read(&index).unwrap();
    let updated = String::from_utf8(updated).unwrap();
    let before = String::from_utf8(before).unwrap();
    let new_link = format!("[[{}]]", second.path.trim_end_matches(".md"));
    let old_link = format!("[[{}]]", first.path.trim_end_matches(".md"));
    assert!(updated.contains(before.lines().next().unwrap()));
    assert!(updated.find(&new_link).unwrap() < updated.find(&old_link).unwrap());
    assert_eq!(
        git::run_ok(&root, &["diff", "--cached", "--name-only", "--relative"])
            .await
            .unwrap()
            .trim(),
        "unrelated"
    );
}

#[tokio::test]
async fn raw_log_flush_compress_and_partial_tail_repair() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("s_1.ndjson");
    let writer = RawWriter::open(path.clone()).unwrap();
    writer.append(RawDir::Out, r#"{"id":1,"method":"test"}"#);
    writer.append(RawDir::In, "原始非 JSON 文本");
    writer.flush().await.unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2);
    writer.close().await.unwrap();
    assert!(!path.exists());
    let data =
        zstd::stream::decode_all(std::fs::File::open(path.with_extension("ndjson.zst")).unwrap())
            .unwrap();
    assert!(
        String::from_utf8(data)
            .unwrap()
            .contains("原始非 JSON 文本")
    );
    let writer = RawWriter::open(path.clone()).unwrap();
    writer.append(RawDir::In, "恢复后追加");
    writer.close().await.unwrap();
    let restored =
        zstd::stream::decode_all(std::fs::File::open(path.with_extension("ndjson.zst")).unwrap())
            .unwrap();
    let restored = String::from_utf8(restored).unwrap();
    assert_eq!(restored.lines().count(), 3);
    assert!(restored.contains("原始非 JSON 文本") && restored.contains("恢复后追加"));
    std::fs::write(&path, b"{\"complete\":true}\n{\"partial\"").unwrap();
    banzi::records::raw::truncate_partial_line(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"complete\":true}\n");
}
#[test]
fn credentials_detected_without_flagging_commit_hash() {
    assert!(!trace::scan_secrets("-----BEGIN PRIVATE KEY-----").is_empty());
    assert!(trace::scan_secrets("05ef8ab52f9d327ca88e0eddb73c9d7b916c2571").is_empty());
}

#[tokio::test]
async fn memory_revisions_preserve_metadata_and_batch_reads_obey_mounts() {
    use banzi::memory::{DraftEdits, ReadItem};
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    let team = "demo".into();
    support::init_repo(&dirs.team_meta(&team));
    let memory = Memory::new(dirs.clone());
    let root = dirs.team_memory(&team);
    let path = "auth/login.md";
    let propose = |path: Option<String>| ProposeParams {
        layer: Layer::Team,
        path,
        content: "# 登录\n验证".into(),
        evidence: "复查".into(),
    };
    let create = memory
        .propose(&team, None, None, propose(None))
        .await
        .unwrap();
    let mut edits = DraftEdits {
        layer: None,
        path: Some("../a.md".into()),
        tags: Some(vec!["登录".into()]),
        content: "# 登录\n原文".into(),
    };
    assert!(memory.edit_draft(&create.id, &edits).await.is_err());
    std::os::unix::fs::symlink(dir.path(), root.join("alias")).unwrap();
    edits.path = Some("alias/login.md".into());
    assert!(memory.edit_draft(&create.id, &edits).await.is_err());
    edits.path = Some(path.into());
    memory.edit_draft(&create.id, &edits).await.unwrap();
    memory.decide(&create.id, true).await.unwrap();
    std::fs::write(
        root.join(path),
        "---\ntags: [登录]\ntask: t_2\nowner: user\ncustom: {a: 42}\n---\n# 登录\n原文",
    )
    .unwrap();
    let revise = memory
        .propose(&team, Some(&"t_9".into()), None, propose(Some(path.into())))
        .await
        .unwrap();
    let (_, body, tags) = memory.draft(&revise.id).await.unwrap();
    assert_eq!(tags, ["登录"]);
    memory
        .edit_draft(
            &revise.id,
            &DraftEdits {
                content: body,
                tags: None,
                layer: None,
                path: None,
            },
        )
        .await
        .unwrap();
    memory.decide(&revise.id, true).await.unwrap();
    let item = |p: &str| ReadItem {
        block: "team:demo".into(),
        path: p.into(),
    };
    let files = memory
        .read_many(&team, &[item(path), item("_index.md")])
        .await
        .unwrap();
    let meta: serde_json::Value =
        serde_yaml_ng::from_str(files[0].split("---").nth(1).unwrap()).unwrap();
    assert_eq!(meta["task"], "t_2");
    assert_eq!(meta["owner"], "user");
    assert_eq!(meta["custom"]["a"], 42);
    assert_eq!(meta["tags"][0], "登录");
    assert_eq!(meta["last_revision"]["task"], "t_9");
    assert!(files[1].contains("[[auth/login]]"));
    assert!(memory.read_many(&team, &[]).await.is_err());
    assert!(
        memory
            .read_many(
                &team,
                &[
                    item(path),
                    ReadItem {
                        block: "team:other".into(),
                        path: path.into()
                    }
                ]
            )
            .await
            .is_err()
    );
    std::fs::write(root.join("_pinned.md"), "置顶要点".repeat(5000)).unwrap();
    let context = memory.injection(&team).await.unwrap();
    assert!(context.contains("置顶要点") && context.contains("[[auth/login]]"));
    assert!(context.chars().count() <= 12000);
}

#[tokio::test]
async fn memory_task_block_projects_existing_tasks_only_for_their_team() {
    let dir = tempfile::tempdir().unwrap();
    let store = banzi::store::Store::open_in_memory().unwrap();
    store.conn().execute_batch("INSERT INTO tasks(id,team,title,prompt,driver,state,summary,created_at,updated_at) VALUES
        (7,'demo','历史验收','私有的任务输入','me','done','上线完成','before','before'),
        (8,'demo','本次进行中','目标','me','running',NULL,'today','today'),
        (9,'other','其他项目','目标','me','done','其他结论','today','today');").unwrap();
    let memory = Memory::new(Dirs {
        data: dir.path().join("data"),
        config: dir.path().join("config"),
    })
    .with_task_records(store);
    let team = "demo".into();
    let hits = memory
        .search_blocks(&team, "", Some("tasks:demo"), &[])
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].path, "t_8.md");
    let old = memory
        .read_block(&team, "tasks:demo", "t_7.md")
        .await
        .unwrap();
    assert!(old.contains("上线完成") && !old.contains("私有的任务输入"));
    assert!(
        memory
            .read_block(&team, "tasks:demo", "t_9.md")
            .await
            .is_err()
    );
    assert!(
        memory
            .read_block(&team, "tasks:other", "t_9.md")
            .await
            .is_err()
    );
    assert!(
        memory
            .search_blocks(&team, "", Some("tasks:demo"), &["标签".into()])
            .await
            .unwrap()
            .is_empty()
    );
    let context = memory.injection(&team).await.unwrap();
    assert!(context.contains("tasks:demo") && !context.contains("上线完成"));
}
