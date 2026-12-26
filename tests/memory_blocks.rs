//! 以本地裸仓库验证来源隔离和首次推送，不连接外部服务。
use banzi::{
    config::{Config, watch::ConfigHandle},
    ids::TeamId,
    memory::{Candidate, Draft, InboxFilter, Memory, Provenance, ReviewItem},
    paths::Dirs,
    workspace::git,
};
use serde_json::{Value, json};
use std::fs;

async fn setup() -> (tempfile::TempDir, Memory, Dirs) {
    let temp = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: temp.path().join("config"),
        data: temp.path().join("data"),
    };
    fs::create_dir_all(dirs.teams_config_dir()).unwrap();
    let repo = temp.path().join("knowledge.git");
    fs::create_dir_all(&repo).unwrap();
    git::run_ok(&repo, &["init", "--bare"]).await.unwrap();
    let mut config = "[engines.fake]\nadapter='fake'\n".to_owned();
    for (id, branch, access) in [
        ("jira", "jira", "propose"),
        ("release", "release/2.x", "propose"),
        ("missing", "missing", "read_only"),
    ] {
        config.push_str(&format!("[memory.blocks.{id}]\nsource='git'\nurl={repo:?}\nbranch='{branch}'\naccess='{access}'\n"));
    }
    fs::write(dirs.global_config(), config).unwrap();
    for name in ["demo", "other"] {
        fs::write(dirs.teams_config_dir().join(format!("{name}.toml")),format!("name='{name}'\nsuperagent.engine='fake'\n[repo]\nurl={repo:?}\n[memory]\nblocks=['jira','release','missing']\n[[members]]\nid='dev'\nengine='fake'\ndescription='测试'\nmemory_blocks=['release']\n")).unwrap();
    }
    let config = Config::load(&dirs, false).unwrap();
    config.team(&"demo".into()).unwrap();
    let handle = ConfigHandle::fixed(dirs.clone(), config);
    (temp, Memory::configured(dirs.clone(), handle), dirs)
}
fn me() -> banzi::orchestrator::ops::Caller {
    banzi::orchestrator::ops::Caller::Me {
        device: "test".into(),
    }
}
#[tokio::test]
async fn registration_mounts_and_policy_use_file_revisions() {
    use serde_json::json;
    let (root, _, dirs) = setup().await;
    let team = "demo".into();
    let path = dirs.teams_config_dir().join("demo.toml");
    let initial = fs::read_to_string(dirs.global_config()).unwrap();
    fs::write(
        dirs.global_config(),
        initial.split("[memory.blocks").next().unwrap(),
    )
    .unwrap();
    let repo = root.path().join("business");
    fs::create_dir(&repo).unwrap();
    git::run_ok(&repo, &["init", "-b", "main"]).await.unwrap();
    git::run_ok(
        &repo,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@localhost",
            "commit",
            "--allow-empty",
            "-m",
            "Initial",
        ],
    )
    .await
    .unwrap();
    for name in ["demo", "other"] {
        fs::write(
            dirs.teams_config_dir().join(format!("{name}.toml")),
            format!("name='{name}'\nsuperagent.engine='fake'\n[repo]\nurl={repo:?}\n[[members]]\nid='dev'\nengine='fake'\ndescription='测试'\n"),
        )
        .unwrap();
    }
    let config = ConfigHandle::fixed(dirs.clone(), Config::load(&dirs, false).unwrap());
    let services = banzi::daemon::build(
        dirs.clone(),
        config,
        banzi::store::Store::open_in_memory().unwrap(),
    );
    let o = &services.orchestrator;
    let register = json!({"team":"demo","revision":Memory::file_version(&dirs.global_config()).unwrap(),"url":root.path().join("knowledge.git"),
        "branch":"topic","block":"topic","description":"测试登记","access":"propose"});
    o.memory_register(me(), serde_json::from_value(register.clone()).unwrap())
        .await
        .unwrap();
    assert!(
        o.memory_register(me(), serde_json::from_value(register).unwrap())
            .await
            .is_err()
    );
    let mounts = json!({"team":"demo","revision":Memory::file_version(&path).unwrap(),"blocks":["topic","tasks:demo"]});
    o.memory_mounts(me(), serde_json::from_value(mounts).unwrap())
        .await
        .unwrap();
    let info = services
        .memory
        .list_blocks(&team, Some("topic"), true)
        .await
        .unwrap();
    assert_eq!(info[0]["readable"], false);
    initialize(&services.memory, &team, "topic").await;
    fs::create_dir_all(root.path().join("evidence")).unwrap();
    let policy = json!({"team":"demo","revision":Memory::file_version(&dirs.global_config()).unwrap(),"block":"topic","authority":root.path().join("evidence")});
    o.memory_configure(me(), serde_json::from_value(policy).unwrap())
        .await
        .unwrap();
    let info = services
        .memory
        .list_blocks(&team, Some("topic"), true)
        .await
        .unwrap();
    assert_eq!(info[0]["authority"], json!(root.path().join("evidence")));
    assert_eq!(info[0]["shared"], json!(["demo"]));
}

async fn initialize(m: &Memory, team: &TeamId, block: &str) {
    let p = m.initialize_preview(team, block).await.unwrap();
    assert_eq!(p["path"], "MEMORY.md");
    let state = m
        .initialize_branch(team, block, p["preview_token"].as_str().unwrap())
        .await
        .unwrap();
    assert!(state.remote.is_none());
    assert_eq!(state.sync_state, "ahead");
}

fn candidate(block: &str, key: &str, content: &str) -> Candidate {
    serde_json::from_value(json!({"block":block,"key":key,"operation":"create","content":content,"evidence":"保留在本组的依据"})).unwrap()
}
async fn create(m: &Memory, team: &TeamId, block: &str, body: &str) -> Draft {
    m.save_draft(
        team,
        candidate(block, "topic/检查.md", body),
        Provenance::default(),
        None,
        vec![],
    )
    .await
    .unwrap()
}
async fn archive(m: &Memory, d: &Draft) -> Value {
    let preview = m
        .inbox_preview(&d.team, vec![ReviewItem::Draft(d.reference())])
        .await
        .unwrap();
    let token = preview["preview_token"]
        .as_str()
        .unwrap_or_else(|| panic!("{preview}"));
    let receipt = m.inbox_archive(&d.team, token).await.unwrap();
    assert_eq!(receipt["items"][0]["archived"], true, "{receipt}");
    assert_eq!(m.inbox_archive(&d.team, token).await.unwrap(), receipt);
    receipt["items"][0].clone()
}
async fn push(m: &Memory, team: &TeamId, block: &str) -> Value {
    let preview = m.push_preview(team, block).await.unwrap();
    assert!(!preview["commits"].as_array().unwrap().is_empty());
    assert!(!preview.to_string().contains("保留在本组的依据"));
    let r = m
        .push(team, block, preview["preview_token"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(r["push_state"], "pushed", "{r}");
    preview
}

#[tokio::test]
async fn push_warns_about_an_intermediate_version_without_blocking() {
    let (_dir, m, _) = setup().await;
    let team = "demo".into();
    initialize(&m, &team, "jira").await;
    let first = create(&m, &team, "jira", "# 说明\npassword: 测试用占位文本").await;
    let old = archive(&m, &first).await;
    let mut revised = candidate("jira", "topic/检查.md", "# 说明\n已移除示例");
    revised.operation = banzi::memory::Operation::Revise;
    revised.entry_version = old["entry_version"].as_str().map(String::from);
    let d = m
        .save_draft(&team, revised, Provenance::default(), None, vec![])
        .await
        .unwrap();
    archive(&m, &d).await;
    let preview = push(&m, &team, "jira").await;
    assert!(!preview["diff"].as_str().unwrap().contains("password:"));
    assert_eq!(preview["sensitive"], true);
}

#[tokio::test]
async fn isolated_git_blocks() {
    let (dir, m, _) = setup().await;
    let team = "demo".into();
    let other = "other".into();
    assert!(m.sync_block(&team, "jira", false).await.is_err());
    assert!(m.initialize_preview(&team, "missing").await.is_err());
    initialize(&m, &team, "jira").await;
    initialize(&m, &team, "release").await;
    let key = "topic/检查.md";
    let draft = create(&m, &team, "jira", "# 发布检查\n结论").await;
    assert!(m.inbox_read(&other, &draft.proposal_id, None).is_err());
    assert!(m.read_block(&team, "jira", key).await.is_err());
    let result = archive(&m, &draft).await;
    assert_eq!(result["push_state"], "pending");
    assert!(m.read_block(&team, "release", key).await.is_err());
    assert!(
        m.scoped(&team, Some(&"dev".into()), None)
            .unwrap()
            .read_block(&team, "jira", key)
            .await
            .is_err()
    );
    let doc = m.document(&other, "jira", key).await.unwrap();
    assert_eq!(doc["entry_version"], result["entry_version"]);
    let filter = InboxFilter {
        block: Some("jira".into()),
        key: Some(key.into()),
        entry_version: doc["entry_version"].as_str().map(String::from),
        ..Default::default()
    };
    assert_eq!(m.inbox_list(&other, &filter).unwrap()["total"], 0);
    assert_eq!(m.inbox_list(&team, &filter).unwrap()["total"], 1);
    let remote = dir.path().join("knowledge.git");
    assert!(
        git::run_ok(&remote, &["branch", "--list"])
            .await
            .unwrap()
            .is_empty()
    );
    let preview = push(&m, &team, "jira").await;
    assert_eq!(preview["sensitive"], false);
    assert!(preview["remote"].is_null());
    assert_eq!(preview["commits"].as_array().unwrap().len(), 2);
    let remote_doc = git::run_ok(&remote, &["show", "jira:topic/检查.md"])
        .await
        .unwrap();
    assert_eq!(doc["content"], remote_doc);
    assert!(
        !git::run_ok(&remote, &["log", "jira", "--format=%B"])
            .await
            .unwrap()
            .contains(&draft.proposal_id)
    );
    assert!(m.push_preview(&team, "jira").await.is_err());
    assert_eq!(
        m.sync_block(&team, "jira", false).await.unwrap().sync_state,
        "up_to_date"
    );
}
#[tokio::test]
async fn deleted_remote_does_not_recreate_branch_or_redirect_draft() {
    let (dir, m, _) = setup().await;
    let team = "demo".into();
    initialize(&m, &team, "jira").await;
    push(&m, &team, "jira").await;
    let draft = create(&m, &team, "jira", "离线稿").await;
    let preview = m
        .inbox_preview(&team, vec![ReviewItem::Draft(draft.reference())])
        .await
        .unwrap();
    let remote = dir.path().join("knowledge.git");
    git::run_ok(&remote, &["branch", "-D", "jira"])
        .await
        .unwrap();
    assert!(m.sync_block(&team, "jira", false).await.is_err());
    assert!(m.initialize_preview(&team, "jira").await.is_err());
    assert!(
        m.inbox_archive(&team, preview["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    assert_eq!(
        m.inbox_read(&team, &draft.proposal_id, None).unwrap()["status"],
        "pending"
    );
    assert!(m.read_block(&team, "jira", "MEMORY.md").await.is_ok());
    assert!(m.push_preview(&team, "jira").await.is_err());
}
#[tokio::test]
async fn shared_revision_conflicts_and_entry_versions_are_isolated() {
    let (_dir, m, _) = setup().await;
    let team = "demo".into();
    initialize(&m, &team, "jira").await;
    let first = archive(
        &m,
        &create(&m, &team, "jira", "初始\n\n共识\n\n旧结论\n").await,
    )
    .await;
    let revise = |text| {
        serde_json::from_value(
            json!({"block":"jira","key":first["key"],"entry_version":first["entry_version"],
        "operation":"revise","content":text,"evidence":"本组"}),
        )
        .unwrap()
    };
    let other = "other".into();
    let a = m
        .save_draft(
            &team,
            revise("新标题\n\n共识\n\n旧结论\n"),
            Provenance::default(),
            None,
            vec![],
        )
        .await
        .unwrap();
    let b = m
        .save_draft(
            &other,
            revise("初始\n\n共识\n\n新结论\n"),
            Provenance::default(),
            None,
            vec![],
        )
        .await
        .unwrap();
    let preview = m
        .inbox_preview(&other, vec![ReviewItem::Draft(b.reference())])
        .await
        .unwrap();
    let next = archive(&m, &a).await;
    assert!(
        m.inbox_archive(&other, preview["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    let diff = m.draft_diff(&other, &b.reference()).await.unwrap();
    assert_eq!(diff["entry_version"], next["entry_version"]);
    assert_eq!(diff["merged"], "新标题\n\n共识\n\n新结论\n");
    assert_eq!(
        m.inbox_read(&other, &b.proposal_id, None).unwrap()["entry_version"],
        first["entry_version"]
    );
    let refreshed=m.refresh_baseline(&other,serde_json::from_value(json!({"proposal_id":b.proposal_id,"expected_revision":1,"content":diff["merged"],"entry_version":diff["entry_version"]})).unwrap()).await.unwrap();
    assert_eq!(refreshed.revision, 2);
    let end = archive(&m, &refreshed).await;
    assert_ne!(end["entry_version"], next["entry_version"]);
}

async fn update_remote(
    repo: &std::path::Path,
    dir: &std::path::Path,
    path: &str,
    text: &str,
) -> String {
    let checkout = dir.join("writer");
    if !checkout.exists() {
        git::run_ok(
            dir,
            &[
                "clone",
                "--branch",
                "jira",
                "--single-branch",
                "--",
                repo.to_str().unwrap(),
                "writer",
            ],
        )
        .await
        .unwrap();
    }
    fs::write(checkout.join(path), text).unwrap();
    git::run_ok(&checkout, &["add", "--", path]).await.unwrap();
    git::run_ok(
        &checkout,
        &[
            "-c",
            "user.name=external",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "External change",
        ],
    )
    .await
    .unwrap();
    git::run_ok(&checkout, &["push", "origin", "jira"])
        .await
        .unwrap();
    git::run_ok(repo, &["rev-parse", "jira"])
        .await
        .unwrap()
        .trim()
        .to_owned()
}

#[tokio::test]
async fn divergence_requires_a_fresh_preview_and_a_two_parent_merge() {
    let (root, m, _) = setup().await;
    let team = "demo".into();
    let block = "jira";
    let repo = root.path().join("knowledge.git");
    initialize(&m, &team, block).await;
    let base = archive(&m, &create(&m, &team, block, "# 初稿\n").await).await;
    push(&m, &team, block).await;
    let key = "topic/检查.md";
    let sha = update_remote(&repo, root.path(), "remote.md", "外部知识").await;
    let state = m.sync_block(&team, block, false).await.unwrap();
    assert_eq!(state.local, Some(sha));
    assert_eq!(state.sync_state, "up_to_date");
    assert_eq!(
        m.document(&team, block, key).await.unwrap()["entry_version"],
        base["entry_version"]
    );
    let d = m
        .save_draft(
            &team,
            serde_json::from_value(
                json!({"block":block,"operation":"revise","key":key,"content":"# 本机修改\n",
        "entry_version":base["entry_version"],"evidence":"本机证据"}),
            )
            .unwrap(),
            Provenance::default(),
            None,
            vec![],
        )
        .await
        .unwrap();
    let local = archive(&m, &d).await;
    let details = m.list_blocks(&team, Some(block), true).await.unwrap();
    assert_eq!(details[0]["sync"]["sync_state"], "ahead");
    assert_eq!(details[0]["sync"]["local"], local["commit"]);
    let old = m.push_preview(&team, block).await.unwrap();
    let other = update_remote(&repo, root.path(), key, "# 远端修改\n").await;
    assert!(
        m.push(&team, block, old["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    let state = m.sync_block(&team, block, false).await.unwrap();
    assert_eq!(state.sync_state, "diverged");
    assert_eq!(state.remote.as_deref(), Some(other.as_str()));
    let ours = local["commit"].as_str().unwrap();
    let preview = m
        .merge_preview(&team, block, ours, &other, &[])
        .await
        .unwrap();
    assert!(preview.get("preview_token").is_none());
    assert_eq!(preview["conflicts"][0]["path"], key);
    assert_eq!(preview["conflicts"][0]["base"], "# 初稿\n");
    assert_eq!(
        m.read_block(&team, block, key).await.unwrap(),
        "# 本机修改\n"
    );
    let resolved = banzi::memory::Resolution {
        path: key.into(),
        content: "# 共同修订\n".into(),
    };
    let p = m
        .merge_preview(&team, block, ours, &other, std::slice::from_ref(&resolved))
        .await
        .unwrap();
    assert!(p["diff"].as_str().unwrap().contains("共同修订"));
    let latest = update_remote(&repo, root.path(), "remote.md", "另一处外部变化").await;
    assert!(
        m.merge(&team, block, p["preview_token"].as_str().unwrap())
            .await
            .is_err()
    );
    m.sync_block(&team, block, false).await.unwrap();
    let p = m
        .merge_preview(&team, block, ours, &latest, &[resolved])
        .await
        .unwrap();
    let ok = m
        .merge(&team, block, p["preview_token"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(ok["push_state"], "pending");
    assert_eq!(
        git::run_ok(&repo, &["rev-parse", "jira"])
            .await
            .unwrap()
            .trim(),
        latest
    );
    assert_eq!(
        m.read_block(&team, block, key).await.unwrap(),
        "# 共同修订\n"
    );
    assert_eq!(
        m.read_block(&team, block, "remote").await.unwrap(),
        "另一处外部变化"
    );
    let pending = push(&m, &team, block).await;
    assert_eq!(pending["commit"], ok["commit"]);
    assert_eq!(pending["commits"].as_array().unwrap().len(), 2);
    assert_eq!(
        git::run_ok(
            &repo,
            &["log", "-1", "--format=%P%n%an <%ae>%n%cn <%ce>%n%s", "jira"]
        )
        .await
        .unwrap(),
        format!(
            "{ours} {latest}\nbanzi <banzi@localhost>\nbanzi <banzi@localhost>\nMerge memory changes\n"
        )
    );
}

#[tokio::test]
async fn failed_push_keeps_archived_receipt_and_verified_history_clears_pending() {
    use std::os::unix::fs::PermissionsExt;
    let (root, m, _) = setup().await;
    let team = "demo".into();
    let repo = root.path().join("knowledge.git");
    initialize(&m, &team, "jira").await;
    let d = create(&m, &team, "jira", "# 首次发布\n").await;
    let preview = m
        .inbox_preview(&team, vec![ReviewItem::Draft(d.reference())])
        .await
        .unwrap();
    let token = preview["preview_token"].as_str().unwrap();
    let row = m.inbox_archive(&team, token).await.unwrap();
    let original = &row["items"][0];
    // 远端主动拒绝普通推送。测试仓库和 hook 全在临时目录中。
    let hook = repo.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let pending = m.push_preview(&team, "jira").await.unwrap();
    let result = m
        .push(&team, "jira", pending["preview_token"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(result["push_state"], "failed");
    let again = m.inbox_archive(&team, token).await.unwrap();
    assert_eq!(again["items"][0]["commit"], original["commit"]);
    assert_eq!(again["items"][0]["archived"], true);
    assert_eq!(again["items"][0]["push_state"], "failed");
    assert_eq!(
        m.inbox_list(&team, &InboxFilter::default()).unwrap()["total"],
        0
    );
    let details = m.list_blocks(&team, Some("jira"), true).await.unwrap();
    assert_eq!(details[0]["pending"].as_array().unwrap().len(), 2);
    fs::remove_file(&hook).unwrap();
    m.sync_block(&team, "jira", false).await.unwrap();
    push(&m, &team, "jira").await;
    let again = m.inbox_archive(&team, token).await.unwrap();
    assert_eq!(again["items"][0]["push_state"], "pushed");
    assert_eq!(again["items"][0]["commit"], original["commit"]);
    let offline = root.path().join("offline.git");
    fs::rename(&repo, &offline).unwrap();
    assert!(m.sync_block(&team, "jira", false).await.is_err());
    assert_eq!(
        m.read_block(&team, "jira", "topic/检查").await.unwrap(),
        "# 首次发布\n"
    );
    fs::rename(&offline, &repo).unwrap();
    assert_eq!(
        m.sync_block(&team, "jira", false).await.unwrap().sync_state,
        "up_to_date"
    );
}
