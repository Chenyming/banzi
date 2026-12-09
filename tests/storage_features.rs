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
    assert!(updated.starts_with(&before));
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
