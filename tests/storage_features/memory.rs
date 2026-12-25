//! 用正式文件、真实 Git 索引和组内私有目录核对工作台的落盘行为。
use super::*;
use banzi::ids::TeamId;
use banzi::memory::{Browse, Candidate, Draft, DraftRef, InboxFilter, Provenance, ReviewItem};
use banzi::workspace::git;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::symlink};

async fn setup() -> (tempfile::TempDir, Memory, Dirs, TeamId) {
    let tmp = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: tmp.path().join("config"),
        data: tmp.path().join("data"),
    };
    let team = "demo".into();
    support::init_repo(&dirs.team_meta(&team));
    let memory = Memory::new(dirs.clone());
    memory.ensure_repos(Some(&team)).await.unwrap();
    (tmp, memory, dirs, team)
}
fn create(key: &str, content: &str) -> Value {
    json!({"operation":"create","block":"team:demo","key":key,"content":content,"evidence":"手工记录的非公开依据"})
}
fn candidate(value: Value) -> Candidate {
    serde_json::from_value(value).unwrap()
}
fn direct(value: Value) -> ReviewItem {
    serde_json::from_value(json!({"candidate":value})).unwrap()
}
async fn derive(m: &Memory, body: Value, edit: Option<DraftRef>, sources: Vec<DraftRef>) -> Draft {
    m.save_draft(
        &"demo".into(),
        candidate(body),
        Provenance::default(),
        edit,
        sources,
    )
    .await
    .unwrap()
}
async fn publish(m: &Memory, item: ReviewItem) -> Value {
    let team = "demo".into();
    let preview = m.inbox_preview(&team, vec![item]).await.unwrap();
    let token = preview["preview_token"]
        .as_str()
        .unwrap_or_else(|| panic!("{preview}"));
    let r = m.inbox_archive(&team, token).await.unwrap();
    assert_eq!(r["items"][0]["archived"], true, "{r}");
    assert_eq!(r, m.inbox_archive(&team, token).await.unwrap());
    r["items"][0].clone()
}
#[tokio::test]
async fn draft_edits_preserve_omissions_and_remove_explicitly_cleared_metadata() {
    let (_tmp, m, _, team) = setup().await;
    let mut initial = create(
        "计划",
        "---\nscope: 原范围\npublic_evidence: 原依据\n---\n正文",
    );
    initial["tags"] = json!(["生产"]);
    initial["scope"] = json!("移动端");
    initial["public_evidence"] = json!("token: 示例值");
    let original = derive(&m, initial, None, vec![]).await;
    assert_eq!(original.receipt()["sensitive"], true);
    let edit = json!({"block":"team:demo","operation":"create","key":"计划","evidence":"新依据"});
    let next = derive(&m, edit.clone(), Some(original.reference()), vec![]).await;
    assert_eq!(next.candidate.scope, original.candidate.scope);
    assert_eq!(
        next.candidate.public_evidence,
        original.candidate.public_evidence
    );
    assert_eq!(next.candidate.tags, original.candidate.tags);
    assert_eq!(next.candidate.content, original.candidate.content);
    let preview = m
        .inbox_preview(&team, vec![ReviewItem::Draft(next.reference())])
        .await
        .unwrap();
    let files = preview["items"][0]["publication"]["files"]
        .as_array()
        .unwrap();
    assert!(
        files
            .iter()
            .any(|f| f["path"] == "计划.md" && f["sensitive"] == true)
    );
    let mut cleared = edit;
    cleared["scope"] = json!("");
    cleared["public_evidence"] = json!("");
    let clear = derive(&m, cleared, Some(next.reference()), vec![]).await;
    assert!(!clear.sensitive);
    publish(&m, ReviewItem::Draft(clear.reference())).await;
    let text = m.read_block(&team, "team:demo", "计划").await.unwrap();
    assert!(text.contains("生产") && text.contains("正文"));
    assert!(!text.contains("scope") && !text.contains("public_evidence"));
}

#[tokio::test]
async fn discarded_filters_use_only_the_retained_decision_and_sort_by_time() {
    let (_tmp, m, dirs, team) = setup().await;
    let mut ids = Vec::new();
    for name in ["第一项", "第二项"] {
        let d = m
            .save_draft(
                &team,
                candidate(create(name, "删除时不保留的内容")),
                Provenance {
                    member: Some("dev".into()),
                    task: Some("t_16".into()),
                    ..Default::default()
                },
                None,
                vec![],
            )
            .await
            .unwrap();
        m.discard_draft(&team, &d.reference(), false).unwrap();
        let path = dirs
            .memory_decisions(&team)
            .join(format!("{}.json", d.proposal_id));
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["at"] = json!(format!("2026-01-0{}T12:00:00+00:00", ids.len() + 1));
        fs::write(path, serde_json::to_vec(&record).unwrap()).unwrap();
        ids.push(d.proposal_id);
    }
    let list = |mut p: InboxFilter| {
        p.status = Some("discarded".into());
        m.inbox_list(&team, &p)
    };
    let rows = list(InboxFilter::default()).unwrap();
    assert_eq!(rows["items"][0]["proposal_id"], ids[1]);
    assert!(!rows.to_string().contains("删除时不保留的内容"));
    let mut p = InboxFilter {
        query: Some(format!("DEV t_16 {}", ids[0])),
        ..Default::default()
    };
    assert_eq!(list(p.clone()).unwrap()["total"], 1);
    p.query = Some("不存在".into());
    assert_eq!(list(p.clone()).unwrap()["total"], 0);
    p.query = None;
    p.before = Some("2026-01-01T20:00:00+08:00".into());
    assert_eq!(list(p.clone()).unwrap()["total"], 1);
    p.after = Some("2026-01-01T12:00:00.001Z".into());
    assert_eq!(list(p.clone()).unwrap()["total"], 0);
    p.before = None;
    assert_eq!(list(p.clone()).unwrap()["total"], 1);
    p.key = Some("第一项".into());
    assert!(matches!(list(p), Err(banzi::Error::InvalidParams(_))));
}

#[tokio::test]
async fn editing_uses_the_observed_revision_and_originals_survive_partial_acceptance() {
    let (_tmp, m, dirs, team) = setup().await;
    let source = derive(&m, create("计划", "原来的投稿"), None, vec![]).await;
    let old = m
        .inbox_preview(&team, vec![ReviewItem::Draft(source.reference())])
        .await
        .unwrap();
    let d = derive(
        &m,
        create("计划", "拟拆为两步"),
        Some(source.reference()),
        vec![],
    )
    .await;
    assert_eq!(d.revision, 2);
    assert_eq!(
        m.discard_draft(&team, &source.reference(), false)
            .unwrap_err()
            .to_rpc()
            .data
            .unwrap()["reason"],
        "revision_changed"
    );
    assert!(
        m.inbox_archive(&team, old["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    let a = derive(
        &m,
        create("结论/甲", "第一步"),
        None,
        vec![d.reference(), d.reference()],
    )
    .await;
    assert_eq!(a.sources, vec![d.reference()]);
    let b = derive(
        &m,
        create("结论/乙", "第二步的私有记录"),
        None,
        vec![d.reference()],
    )
    .await;
    let item = publish(&m, ReviewItem::Draft(a.reference())).await;
    let index = m
        .inbox_list(
            &team,
            &InboxFilter {
                block: Some("team:demo".into()),
                key: Some("结论/甲".into()),
                entry_version: item["entry_version"].as_str().map(String::from),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(index["total"], 2);
    assert!(
        index["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.as_object().unwrap().len() == 2)
    );
    let partial = m.inbox_read(&team, &d.proposal_id, Some(2)).unwrap();
    assert_eq!(partial["status"], "pending");
    assert_eq!(partial["original"]["candidate"]["content"], "原来的投稿");
    assert_eq!(partial["candidate"]["content"], "拟拆为两步");
    assert_eq!(partial["accepted"][0]["commit"], item["commit"]);
    assert!(m.discard_draft(&team, &d.reference(), false).is_err());
    let left = dirs.memory_inbox(&team).join(&b.proposal_id);
    assert!(left.join("content.md").exists());
    m.discard_draft(&team, &b.reference(), false).unwrap();
    assert!(!left.exists());
    let discarded = m.inbox_read(&team, &b.proposal_id, None).unwrap();
    assert_eq!(discarded["status"], "discarded");
    assert!(
        !discarded.to_string().contains("私有记录")
            && !discarded.to_string().contains("非公开依据")
    );
    assert_eq!(
        m.inbox_list(&team, &InboxFilter::default()).unwrap()["total"],
        1
    );
    assert_eq!(
        m.discard_draft(&team, &d.reference(), true).unwrap()["status"],
        "closed"
    );
    assert_eq!(
        m.inbox_read(&team, &d.proposal_id, None).unwrap()["candidate"]["content"],
        "拟拆为两步"
    );
    assert!(m.inbox_read(&"other".into(), &d.proposal_id, None).is_err());
    assert!(
        dirs.memory_archive(&team)
            .join(&d.proposal_id)
            .join("2/content.md")
            .exists()
    );
    assert!(
        m.search(&team, "第二步的私有记录")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        m.inbox_list(&team, &InboxFilter::default()).unwrap()["total"],
        0
    );
}

#[tokio::test]
async fn combined_sources_validate_every_revision_and_discard_does_not_remove_independent_drafts() {
    let (_tmp, m, dirs, team) = setup().await;
    let mut sources = vec![];
    for n in 1..=3 {
        sources.push(
            derive(&m, create("共同主题", &format!("观点{n}")), None, vec![])
                .await
                .reference(),
        );
    }
    let draft = derive(&m, create("共同主题", "三个观点"), None, sources.clone()).await;
    let p = m
        .inbox_preview(&team, vec![ReviewItem::Draft(draft.reference())])
        .await
        .unwrap();
    let d = derive(
        &m,
        create("共同主题", "第二条的修改"),
        Some(sources[1].clone()),
        vec![],
    )
    .await;
    assert!(
        m.inbox_archive(&team, p["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    assert!(!dirs.team_memory(&team).join("共同主题.md").exists());
    m.discard_draft(&team, &draft.reference(), false).unwrap();
    sources[1] = d.reference();
    let draft = derive(&m, create("共同主题", "已整理"), None, sources.clone()).await;
    let row = publish(&m, ReviewItem::Draft(draft.reference())).await;
    for r in sources {
        let item = m
            .inbox_read(&team, &r.proposal_id, Some(r.expected_revision))
            .unwrap();
        assert_eq!(item["accepted"][0]["entry_version"], row["entry_version"]);
        assert_eq!(item["status"], "pending");
    }
    assert_eq!(
        m.inbox_list(&team, &InboxFilter::default()).unwrap()["total"],
        3
    );
}

#[tokio::test]
async fn shared_metadata_and_paths_omit_private_pointers_without_blocking_sensitive_text() {
    let (_tmp, m, dirs, team) = setup().await;
    let secret = "-----BEGIN PRIVATE KEY-----";
    let mut first = create("一般说明", secret);
    first["block"] = json!("global");
    first["evidence"] = json!("来自 t_150 的不公开依据");
    let d = derive(&m, first.clone(), None, vec![]).await;
    first["content"] = json!(format!("# 测试示例\n{secret}\n"));
    let edit = derive(&m, first.clone(), Some(d.reference()), vec![]).await;
    let item = publish(&m, ReviewItem::Draft(edit.reference())).await;
    assert_eq!(
        m.read_block(&team, "global", "一般说明").await.unwrap(),
        first["content"]
    );
    let repo = dirs.global_memory();
    let log = git::run_ok(&repo, &["log", "--format=%an %ae %cn %ce %B", "-p"])
        .await
        .unwrap();
    assert!(log.contains("banzi banzi@localhost banzi banzi@localhost Update memory entries"));
    assert!(!log.contains("t_150") && !log.contains(&d.proposal_id));
    assert_eq!(item["push_state"], "not_applicable");
    for (name, v) in [
        ("key", "t_150/body"),
        ("content", "@memory:{team:demo/私有 条目}"),
        ("content", "---\nsource: s_10\n---\n结论"),
        ("scope", "teams/demo/memory/inbox/私有"),
        ("public_evidence", "memory/conversations/s_98.ndjson"),
    ] {
        let mut bad = first.clone();
        bad["key"] = json!("不可共享");
        bad[name] = json!(v);
        let result = m.inbox_preview(&team, vec![direct(bad)]).await;
        assert!(
            matches!(result, Err(banzi::Error::Denied(_))),
            "{name} {v} {result:?}"
        );
    }
}

#[tokio::test]
async fn rename_deprecate_restore_preserve_history_and_do_not_rewrite_links() {
    use banzi::event::MemoryOrigin;
    let (_tmp, m, dirs, team) = setup().await;
    let block = "team:demo";
    let mut seed = create("蓝牙/重连", "# 调查\n结论一\n@memory:team:demo/关联\n");
    seed["tags"] = json!(["待核实", "设备"]);
    let one = publish(&m, direct(seed)).await;
    let next = |op: &str, key: &str, base: &Value| json!({"block":block,"key":key,"operation":op,"entry_version":base["entry_version"],"evidence":"复核"});
    publish(
        &m,
        direct(create(
            "关联",
            "@memory:team:demo/蓝牙/重连 和 @memory:team:demo/蓝牙/连接",
        )),
    )
    .await;
    let linked = m.document(&team, block, "蓝牙/重连").await.unwrap();
    assert_eq!(linked["entry_version"], one["entry_version"]);
    assert_eq!(linked["backlinks"].as_array().unwrap().len(), 1);
    assert_eq!(linked["links"][0]["key"], "关联.md");
    let rename = json!({"block":block,"operation":"rename","entry_version":one["entry_version"],"evidence":"复核",
        "from_key":"蓝牙/重连","to_key":"蓝牙/连接","content":"# 调查\n结论二\n@memory:team:demo/关联\n"});
    let p = m
        .inbox_preview(&team, vec![direct(rename.clone())])
        .await
        .unwrap();
    let dest = dirs.team_memory(&team).join("蓝牙/连接.md");
    fs::write(&dest, "其他作者的更改").unwrap();
    assert!(
        m.inbox_archive(&team, p["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    assert_eq!(
        m.read_block(&team, block, "蓝牙/重连").await.unwrap(),
        linked["content"]
    );
    assert_eq!(fs::read_to_string(&dest).unwrap(), "其他作者的更改");
    fs::remove_file(&dest).unwrap();
    let two = publish(&m, direct(rename)).await;
    assert!(m.read_block(&team, block, "蓝牙/重连").await.is_err());
    let history = m
        .history_content(&team, block, "蓝牙/重连", one["commit"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(history["content"], linked["content"]);
    let doc = m.document(&team, block, "蓝牙/连接").await.unwrap();
    assert_eq!(doc["metadata"]["tags"], json!(["待核实", "设备"]));
    assert!(
        m.read_block(&team, block, "关联")
            .await
            .unwrap()
            .contains("蓝牙/重连")
    );
    assert!(
        !m.read_block(&team, block, "_index")
            .await
            .unwrap()
            .contains("[[蓝牙/重连]]")
    );
    let retired = publish(&m, direct(next("deprecate", "蓝牙/连接", &two))).await;
    assert!(m.search(&team, "结论二").await.unwrap().is_empty());
    let filter = Browse {
        banzi_archived: true,
        query: "#设备 tag:待核实".into(),
        ..Default::default()
    };
    assert_eq!(
        m.browse(&team, &filter).await.unwrap()["items"][0]["key"],
        "蓝牙/连接.md"
    );
    let recall = m
        .recall(
            &team,
            RecallInput {
                texts: vec![(
                    MemoryOrigin::UserMessage,
                    "@memory:team:demo/蓝牙/连接".into(),
                )],
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!recall.text.contains("结论二"));
    assert!(
        recall
            .events
            .iter()
            .any(|e| e.reason.as_deref() == Some("archived"))
    );
    assert!(
        m.inbox_preview(&team, vec![direct(create("蓝牙/连接", "误重建"))])
            .await
            .is_err()
    );
    let mut restore = next("restore", "蓝牙/连接", &retired);
    restore["tags"] = json!([]);
    restore["content"] = json!("# 调查\n结论三\n");
    let restored = publish(&m, direct(restore)).await;
    let current = m.document(&team, block, "蓝牙/连接").await.unwrap();
    assert_eq!(current["entry_version"], restored["entry_version"]);
    assert_eq!(current["metadata"]["tags"], json!([]));
    assert_eq!(current["banzi_archived"], false);
    assert_eq!(current["backlinks"].as_array().unwrap().len(), 1);
    assert!(current["history"].as_array().unwrap().len() >= 3);
}

#[tokio::test]
async fn create_collision_has_no_merge_and_retargeting_requires_a_fresh_baseline() {
    let (_tmp, m, _dirs, team) = setup().await;
    let a = derive(&m, create("共识", "用户甲"), None, vec![]).await;
    let b = derive(&m, create("共识", "用户乙"), None, vec![]).await;
    let clash = m
        .inbox_preview(
            &team,
            vec![
                ReviewItem::Draft(a.reference()),
                ReviewItem::Draft(b.reference()),
            ],
        )
        .await
        .unwrap();
    assert!(clash.get("preview_token").is_none());
    let first = publish(&m, ReviewItem::Draft(a.reference())).await;
    let diff = m.draft_diff(&team, &b.reference()).await.unwrap();
    assert!(diff["merged"].is_null() && diff["previous"].is_null());
    assert_eq!(diff["latest"], "用户甲");
    let refresh = |version: &Value| {
        serde_json::from_value(
            json!({"proposal_id":b.proposal_id,"expected_revision":1,"operation":"revise",
        "content":"两位用户","entry_version":version}),
        )
        .unwrap()
    };
    assert!(
        m.refresh_baseline(&team, refresh(&json!("改变前")))
            .await
            .is_err()
    );
    let edit = m
        .refresh_baseline(&team, refresh(&first["entry_version"]))
        .await
        .unwrap();
    assert_eq!(edit.previous.as_deref(), Some("用户甲"));
    assert_eq!(
        m.read_block(&team, "team:demo", "共识").await.unwrap(),
        "用户甲"
    );
    let retarget = serde_json::from_value(
        json!({"proposal_id":b.proposal_id,"expected_revision":2,"operation":"create",
        "target":{"block":"global","key":"新主题"},"content":"候选乙","entry_version":null}),
    )
    .unwrap();
    let new = m.refresh_baseline(&team, retarget).await.unwrap();
    assert_eq!(new.revision, 3);
    assert!(new.previous.is_none());
    publish(&m, ReviewItem::Draft(new.reference())).await;
    assert_eq!(
        m.read_block(&team, "global", "新主题").await.unwrap(),
        "候选乙"
    );
    assert_eq!(
        m.read_block(&team, "team:demo", "共识").await.unwrap(),
        "用户甲"
    );
}

#[tokio::test]
async fn publication_survives_unrelated_staging_and_refuses_deleted_or_tampered_inputs() {
    let (_tmp, m, dirs, team) = setup().await;
    let root = dirs.team_meta(&team);
    fs::write(root.join("unrelated"), "未提交").unwrap();
    git::run_ok(&root, &["add", "unrelated"]).await.unwrap();
    let p = m
        .inbox_preview(&team, vec![direct(create("当前条目", "已选择"))])
        .await
        .unwrap();
    let lock = root.join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    let head = git::run_ok(&root, &["rev-parse", "HEAD"]).await.unwrap();
    assert!(
        m.inbox_archive(&team, p["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    assert_eq!(
        git::run_ok(&root, &["rev-parse", "HEAD"]).await.unwrap(),
        head
    );
    assert_eq!(
        m.inbox_list(&team, &InboxFilter::default()).unwrap()["total"],
        0
    );
    fs::remove_file(lock).unwrap();
    publish(&m, direct(create("当前条目", "已选择"))).await;
    assert_eq!(
        git::run_ok(&root, &["diff", "--cached", "--name-only"])
            .await
            .unwrap(),
        "unrelated\n"
    );
    assert!(
        !git::run(&root, &["show", "HEAD:unrelated"])
            .await
            .unwrap()
            .success
    );
    let d = derive(&m, create("下一条", "候选"), None, vec![]).await;
    let p = m
        .inbox_preview(&team, vec![ReviewItem::Draft(d.reference())])
        .await
        .unwrap();
    let path = dirs
        .memory_inbox(&team)
        .join(&d.proposal_id)
        .join("content.md");
    fs::write(&path, "未审阅改动").unwrap();
    assert!(
        m.inbox_archive(&team, p["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    fs::write(&path, "候选").unwrap();
    fs::remove_file(dirs.team_memory(&team).join("_index.md")).unwrap();
    assert!(m.ensure_repos(Some(&team)).await.is_err());
    assert!(
        m.inbox_archive(&team, p["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    assert!(!dirs.team_memory(&team).join("_index.md").exists());
    assert!(!dirs.team_memory(&team).join("下一条.md").exists());
}

#[tokio::test]
async fn private_roots_symlinks_and_both_size_limits_are_checked_at_use() {
    let (_tmp, m, dirs, team) = setup().await;
    let base = dirs.team_memory(&team);
    let hidden = dirs.memory_inbox(&team);
    fs::write(hidden.join("私有.md"), "不可展示").unwrap();
    symlink(&hidden, base.join("指针")).unwrap();
    symlink(hidden.join("私有.md"), base.join("别名.md")).unwrap();
    for key in [
        "../私有",
        "指针/私有",
        "别名",
        ".git/config",
        "/root",
        "文件//多段",
        "./key",
    ] {
        assert!(m.read_block(&team, "team:demo", key).await.is_err());
        assert!(
            m.inbox_preview(&team, vec![direct(create(key, "正文"))])
                .await
                .is_err(),
            "{key}"
        );
    }
    assert!(m.search(&team, "不可展示").await.unwrap().is_empty());
    let p = m
        .inbox_preview(&team, vec![direct(create("未有/子目录/内容", "正常"))])
        .await
        .unwrap();
    symlink(&hidden, base.join("未有")).unwrap();
    assert!(
        m.inbox_archive(&team, p["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    assert!(!hidden.join("子目录").exists());
    let large = "x".repeat(64 * 1024 + 1);
    let err = m
        .inbox_preview(&team, vec![direct(create("用户候选", &large))])
        .await
        .unwrap_err();
    assert_eq!(err.to_rpc().code, -32006);
    let _ = derive(&m, create("边界", &large[1..]), None, vec![]).await;
    let big = "x".repeat(256 * 1024 + 1);
    fs::write(base.join("单篇.md"), &big).unwrap();
    let err = m.agent_entry(&team, "team:demo", "单篇").await.unwrap_err();
    assert_eq!(err.to_rpc().data.unwrap()["reason"], "too_large");
    let page = m
        .browse(
            &team,
            &Browse {
                prefix: Some("单篇".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page["items"][0]["too_large"], true);
    assert!(page["items"][0]["entry_version"].is_null());
    fs::write(base.join("单篇.md"), &big[1..]).unwrap();
    assert_eq!(
        m.agent_entry(&team, "team:demo", "单篇").await.unwrap()["content"],
        big[1..]
    );
}

#[tokio::test]
async fn batch_preview_pins_private_notes_and_shares_a_single_public_patch_per_block() {
    let (_tmp, m, _, team) = setup().await;
    let notes = "本组原始调查记录";
    let first = derive(&m, json!({"block":"global","operation":"create","key":"甲","content":"第一项","evidence":notes}),None,vec![]).await;
    let second = derive(&m, json!({"block":"global","operation":"create","key":"乙","content":"第二项","evidence":notes}),None,vec![]).await;
    let p = m
        .inbox_preview(
            &team,
            vec![
                ReviewItem::Draft(first.reference()),
                ReviewItem::Draft(second.reference()),
                direct(create("丙", "本组记录")),
            ],
        )
        .await
        .unwrap();
    let rows = p["items"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter()
            .filter(|r| r.get("publication").is_some())
            .count(),
        2
    );
    for (idx, row) in rows.iter().take(2).enumerate() {
        assert_eq!(row["group"], "global");
        assert_eq!(row["retained"]["candidate"]["evidence"], notes);
        assert_eq!(row["retained"]["revision"], row["revision"]);
        assert_eq!(row.get("diff").is_some(), idx == 0);
        assert!(!row["publication"].to_string().contains(notes));
        assert!(!row["diff"].to_string().contains(notes));
    }
    let diff = rows[0]["diff"].as_str().unwrap();
    assert!(diff.contains("第一项") && diff.contains("第二项"));
    let archived = m
        .inbox_archive(&team, p["preview_token"].as_str().unwrap())
        .await
        .unwrap();
    let results = archived["items"].as_array().unwrap();
    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|r| r["archived"] == true));
    assert_eq!(results[0]["commit"], results[1]["commit"]);
    assert_ne!(results[0]["commit"], results[2]["commit"]);
}

#[tokio::test]
async fn published_titles_and_paginated_links_agree_with_the_original_draft() {
    let (_tmp, m, dirs, team) = setup().await;
    let block = "team:demo";
    let body = "---\ntitle: |\n  独立标题\n  标题第二行\naliases: [快捷入口]\n---\n# 原文标题\n\n正文摘要\n";
    let d = derive(&m, create("目录/入口.md.md", body), None, vec![]).await;
    assert_eq!(d.title, "独立标题");
    let archived = publish(&m, ReviewItem::Draft(d.reference())).await;
    publish(
        &m,
        direct(create(
            "目录/来源",
            "# 关联内容\n@memory:team:demo/目录/入口.md.md\n",
        )),
    )
    .await;
    let doc = m.document(&team, block, "目录/入口.md.md").await.unwrap();
    assert_eq!(doc["title"], d.title);
    assert_eq!(doc["entry_version"], archived["entry_version"]);
    assert_eq!(doc["backlinks"][0]["key"], "目录/来源.md");
    let nav = fs::read_to_string(dirs.team_memory(&team).join("_index.md")).unwrap();
    assert!(nav.contains("- [[目录/入口.md]]:独立标题\n") && !nav.contains("标题第二行"));
    let mut browse = Browse {
        block: Some(block.into()),
        prefix: Some("目录/".into()),
        limit: Some(1),
        query: "快捷入口".into(),
        ..Default::default()
    };
    let matched = m.browse(&team, &browse).await.unwrap();
    assert_eq!(matched["items"][0]["snippet"], "正文摘要");
    assert_eq!(matched["items"][0]["title"], d.title);
    browse.query.clear();
    let first = m.browse(&team, &browse).await.unwrap();
    assert_eq!(first["total"], 2);
    assert_eq!(first["next_cursor"], 1);
    browse.cursor = Some(1);
    let second = m.browse(&team, &browse).await.unwrap();
    assert_eq!(second["total"], 2);
    assert_ne!(first["items"][0]["key"], second["items"][0]["key"]);
    assert_eq!(second["next_cursor"], Value::Null);
    browse.cursor = Some(usize::MAX);
    assert_eq!(m.browse(&team, &browse).await.unwrap()["items"], json!([]));
}

#[tokio::test]
async fn historical_blobs_preserve_exact_utf8_and_reject_invalid_bytes() {
    let (_tmp, m, dirs, team) = setup().await;
    let root = dirs.team_memory(&team);
    let valid = "# 中文\r\n原文含有 \u{fffd}\r\n";
    fs::write(root.join("正常.md"), valid).unwrap();
    fs::write(root.join("异常.md"), [0xff, 0xfe]).unwrap();
    git::run_ok(&root, &["add", "--", "正常.md", "异常.md"])
        .await
        .unwrap();
    git::run_ok(
        &root,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "Add text fixtures",
        ],
    )
    .await
    .unwrap();
    let sha = git::run_ok(&root, &["rev-parse", "HEAD"]).await.unwrap();
    let current = m.document(&team, "team:demo", "正常").await.unwrap();
    let old = m
        .history_content(&team, "team:demo", "正常", sha.trim())
        .await
        .unwrap();
    assert_eq!(old["content"], valid);
    assert_eq!(old["entry_version"], current["entry_version"]);
    assert!(
        m.history_content(&team, "team:demo", "异常", sha.trim())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn initial_templates_never_mask_index_changes_or_historical_deletions() {
    let (_tmp, m, dirs, team) = setup().await;
    let global = dirs.global_memory();
    let rules = global.join("MEMORY.md");
    let index = global.join("_index.md");
    assert_eq!(
        git::run_ok(&global, &["rev-list", "--all"]).await.unwrap(),
        ""
    );
    // 首次使用时尚无提交。已暂存但工作树缺失的文件仍不能被默认模板替代。
    fs::write(&rules, "# 人工说明\n").unwrap();
    git::run_ok(&global, &["add", "MEMORY.md"]).await.unwrap();
    fs::remove_file(&rules).unwrap();
    fs::remove_file(&index).unwrap();
    assert!(m.ensure_repos(Some(&team)).await.is_err());
    assert!(!rules.exists() && !index.exists());
    git::run_ok(&global, &["checkout", "--", "MEMORY.md"])
        .await
        .unwrap();
    m.ensure_repos(Some(&team)).await.unwrap();
    assert_eq!(fs::read_to_string(&rules).unwrap(), "# 人工说明\n");
    assert!(index.is_file());

    let meta = dirs.team_memory(&team);
    publish(&m, direct(create("目的", "已有资料分支"))).await;
    git::run_ok(&meta, &["rm", "--", "MEMORY.md", "_index.md"])
        .await
        .unwrap();
    // 暂存删除和已提交的删除都要交给用户核对，不能只看当前索引或 HEAD 文件树。
    for after_commit in [false, true] {
        if after_commit {
            git::run_ok(
                &meta,
                &[
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "-m",
                    "Remove navigation files",
                ],
            )
            .await
            .unwrap();
        }
        assert!(m.ensure_repos(Some(&team)).await.is_err());
        assert!(!meta.join("MEMORY.md").exists() && !meta.join("_index.md").exists());
        assert_eq!(
            fs::read_to_string(meta.join("目的.md")).unwrap(),
            "已有资料分支"
        );
    }
}
