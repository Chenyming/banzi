//! 以本地裸仓库验证来源隔离和首次推送，不连接外部服务。
use banzi::{
    config::{Config, watch::ConfigHandle},
    ids::TeamId,
    memory::{Binding, Destination, Layer, Memory, ProposeParams},
    paths::Dirs,
    workspace::git,
};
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
    let mut config="[engines.fake]\nadapter='fake'\n[agents.dev]\nengine='fake'\ndescription='测试'\n[superagent]\nagent='dev'\n".to_owned();
    for (id, branch, access) in [
        ("jira", "jira", "propose"),
        ("release", "release/2.x", "propose"),
        ("missing", "missing", "read_only"),
    ] {
        config.push_str(&format!("[memory.blocks.{id}]\nsource='git'\nurl={repo:?}\nbranch='{branch}'\naccess='{access}'\n"));
    }
    fs::write(dirs.global_config(), config).unwrap();
    for name in ["demo", "other"] {
        fs::write(dirs.teams_config_dir().join(format!("{name}.toml")),format!("name='{name}'\n[repo]\nurl={repo:?}\n[memory]\nblocks=['jira','release','missing']\n[[members]]\nid='dev'\nagent='dev'\nmemory_blocks=['release']\n")).unwrap();
    }
    let config = Config::load(&dirs, false).unwrap();
    config.team(&"demo".into()).unwrap();
    let handle = ConfigHandle::fixed(dirs.clone(), config);
    (temp, Memory::configured(dirs.clone(), handle), dirs)
}
async fn create(m: &Memory, team: &TeamId, block: &str, body: &str) -> String {
    let p = m
        .propose_from(
            team,
            None,
            None,
            None,
            ProposeParams {
                layer: Layer::Team,
                path: None,
                content: body.into(),
                evidence: "本地测试".into(),
            },
            Destination {
                block: Some(block.into()),
                key: Some("PROJ-1234".into()),
                create: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    p.id
}
#[tokio::test]
async fn isolated_git_blocks() {
    let (_dir, m, _) = setup().await;
    let team = "demo".into();
    assert!(m.sync_block(&team, "missing", true).await.is_err());
    for b in ["jira", "release"] {
        m.sync_block(&team, b, true).await.unwrap();
        m.sync_block(&team, b, true).await.unwrap();
        let info = m.list_blocks(&team, Some(b), true).await.unwrap().remove(0);
        assert_eq!(info["pending"].as_array().unwrap().len(), 1);
        assert!(info["rules"].as_str().unwrap().contains(b));
        let draft = create(&m, &team, b, &format!("# {b}")).await;
        assert!(
            m.search_blocks(&team, "PROJ-1234", Some(b), &[])
                .await
                .unwrap()
                .is_empty()
        );
        m.decide(&draft, true).await.unwrap();
        let info = m.list_blocks(&team, Some(b), true).await.unwrap().remove(0);
        let source: Binding = serde_json::from_value(info["binding"].clone()).unwrap();
        assert_eq!(info["pending"].as_array().unwrap().len(), 2);
        m.push_block(&team, b, info["commit"].as_str().unwrap(), &source, None)
            .await
            .unwrap();
        assert!(
            m.sync_block(&team, b, false)
                .await
                .unwrap()
                .remote
                .is_some()
        );
    }
    let hits = m.search(&team, "PROJ-1234").await.unwrap();
    assert_eq!(hits.len(), 2);
    assert_ne!(hits[0].branch, hits[1].branch);
    let scope = m.scoped(&team, Some(&"dev".into()), None).unwrap();
    assert!(scope.read_block(&team, "jira", "PROJ-1234").await.is_err());
    assert_eq!(scope.search(&team, "PROJ-1234").await.unwrap().len(), 1);
    assert_eq!(
        m.document(&"other".into(), "jira", "PROJ-1234")
            .await
            .unwrap()["content"],
        "# jira"
    );
}

fn me() -> banzi::orchestrator::ops::Caller {
    banzi::orchestrator::ops::Caller::Me {
        device: "test".into(),
    }
}
fn location() -> banzi::orchestrator::memory_desk::Location {
    serde_json::from_value(serde_json::json!({"team":"demo","block":"jira","key":"PROJ-1234"}))
        .unwrap()
}

#[tokio::test]
async fn source_review_updates_only_authorized_fields() {
    use serde_json::json;
    let (root, _, dirs) = setup().await;
    let authority = root.path().join("facts");
    fs::create_dir(&authority).unwrap();
    let facts = authority.join("PROJ-1234.json");
    let config = fs::read_to_string(dirs.global_config()).unwrap().replace(
        "[memory.blocks.jira]",
        &format!("[memory.blocks.jira]\nauthority={authority:?}\nsync_fields=['status']"),
    );
    fs::write(dirs.global_config(), config).unwrap();
    let config = ConfigHandle::fixed(dirs.clone(), Config::load(&dirs, false).unwrap());
    let services =
        banzi::daemon::build(dirs, config, banzi::store::Store::open_in_memory().unwrap());
    let m = &services.memory;
    let o = &services.orchestrator;
    let team = "demo".into();
    m.sync_block(&team, "jira", true).await.unwrap();
    let id = create(m, &team, "jira", "# 技术结论").await;
    let decision = o.decide_memory(me(), &id, true).await.unwrap();
    assert!(decision.decided && decision.archived && decision.pushed);
    let run = || o.run_memory_review(me(), location());
    assert_eq!(run().await.unwrap()[0]["status"], "待核实");
    let mut data = json!({"key":"PROJ-1234","version":"4","fields":{"status":"已关闭","fix_version":"v1"},"evidence":"工单快照"});
    fs::write(&facts, data.to_string()).unwrap();
    let row = run().await.unwrap().remove(0);
    assert_eq!(row["status"], "自动同步", "{row}");
    let doc = m.document(&team, "jira", "PROJ-1234").await.unwrap();
    assert_eq!(doc["metadata"]["authority"], json!({"status":"已关闭"}));
    assert_eq!(doc["content"], "# 技术结论");
    assert_eq!(run().await.unwrap()[0]["status"], "跳过");
    data["candidate"] = json!("新的结论");
    fs::write(&facts, data.to_string()).unwrap();
    assert_eq!(run().await.unwrap()[0]["status"], "待审修订");
    assert_eq!(run().await.unwrap()[0]["status"], "跳过");
    let proposal = m.inbox(&team).await.unwrap().pop().unwrap();
    fs::remove_file(facts).unwrap();
    assert_eq!(run().await.unwrap()[0]["verified"], row["verified"]);
    assert_eq!(o.memory_reviews(location()).unwrap()[0]["status"], "待核实");
    assert_eq!(
        m.document(&team, "jira", "PROJ-1234").await.unwrap()["content"],
        "# 技术结论"
    );
    o.decide_memory(me(), &proposal.id, true).await.unwrap();
    let block = m
        .list_blocks(&team, Some("jira"), true)
        .await
        .unwrap()
        .remove(0);
    assert!(block["sync"]["remote"].is_string());
    assert!(
        block["pending"]
            .as_array()
            .is_some_and(|pending| !pending.is_empty())
    );
}

#[tokio::test]
async fn inbox_read_remains_available_when_sync_fails() {
    let (root, _, dirs) = setup().await;
    let config = ConfigHandle::fixed(dirs.clone(), Config::load(&dirs, false).unwrap());
    let services =
        banzi::daemon::build(dirs, config, banzi::store::Store::open_in_memory().unwrap());
    let m = &services.memory;
    let o = &services.orchestrator;
    let team = "demo".into();
    m.sync_block(&team, "jira", true).await.unwrap();
    let info = m
        .list_blocks(&team, Some("jira"), true)
        .await
        .unwrap()
        .remove(0);
    let source: Binding = serde_json::from_value(info["binding"].clone()).unwrap();
    m.push_block(
        &team,
        "jira",
        info["commit"].as_str().unwrap(),
        &source,
        None,
    )
    .await
    .unwrap();
    let id = create(m, &team, "jira", "# 待审核").await;
    let remote = std::path::PathBuf::from(&source.url);
    let unavailable = root.path().join("knowledge.git.offline");
    fs::rename(&remote, &unavailable).unwrap();
    assert!(m.sync_block(&team, "jira", false).await.is_err());

    let (_, content, _, sync_error) = o.memory_draft(me(), &id).await.unwrap();
    assert_eq!(content, "# 待审核");
    assert!(sync_error.is_some());

    fs::rename(unavailable, remote).unwrap();
}

#[tokio::test]
async fn deleted_remote_does_not_recreate_branch_or_redirect_draft() {
    let (_root, m, _) = setup().await;
    let team = "demo".into();
    m.sync_block(&team, "jira", true).await.unwrap();
    let info = m
        .list_blocks(&team, Some("jira"), true)
        .await
        .unwrap()
        .remove(0);
    let source: Binding = serde_json::from_value(info["binding"].clone()).unwrap();
    let draft = create(&m, &team, "jira", "# 待审核").await;
    m.push_block(
        &team,
        "jira",
        info["commit"].as_str().unwrap(),
        &source,
        None,
    )
    .await
    .unwrap();
    git::run_ok(
        std::path::Path::new(&source.url),
        &["update-ref", "-d", "refs/heads/jira"],
    )
    .await
    .unwrap();
    assert!(m.sync_block(&team, "jira", true).await.is_err());
    assert!(m.decide(&draft, true).await.is_err());
    assert_eq!(m.inbox(&team).await.unwrap().len(), 1);
    assert!(m.read_block(&team, "jira", "MEMORY.md").await.is_ok());
    assert!(
        git::run_ok(
            std::path::Path::new(&source.url),
            &["branch", "--list", "jira"]
        )
        .await
        .unwrap()
        .is_empty()
    );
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
            format!("name='{name}'\n[repo]\nurl={repo:?}\n[[members]]\nid='dev'\nagent='dev'\n"),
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
    assert_eq!(info[0]["pending"].as_array().unwrap().len(), 1);
    let policy = json!({"team":"demo","revision":Memory::file_version(&dirs.global_config()).unwrap(),"block":"topic","authority":root.path().join("evidence"),"review_hours":12,"sync_fields":["status"]});
    o.memory_configure(me(), serde_json::from_value(policy).unwrap())
        .await
        .unwrap();
    let info = services
        .memory
        .list_blocks(&team, Some("topic"), true)
        .await
        .unwrap();
    assert_eq!(info[0]["sync_fields"], json!(["status"]));
    assert_eq!(info[0]["shared"], json!(["demo"]));
}

#[tokio::test]
async fn branch_creation_race_and_entry_versions_are_isolated() {
    let (_dir, m, _) = setup().await;
    let team = "demo".into();
    let (a, b) = tokio::join!(
        m.sync_block(&team, "jira", true),
        m.sync_block(&team, "jira", true)
    );
    a.unwrap();
    b.unwrap();
    let info = m
        .list_blocks(&team, Some("jira"), true)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(info["pending"].as_array().unwrap().len(), 1);
    let binding: Binding = serde_json::from_value(info["binding"].clone()).unwrap();
    m.sync_block(&team, "release", true).await.unwrap();
    let other = m
        .list_blocks(&team, Some("release"), true)
        .await
        .unwrap()
        .remove(0);
    let second: Binding = serde_json::from_value(other["binding"].clone()).unwrap();
    let sha = other["commit"].as_str().unwrap();
    m.push_block(&team, "release", sha, &second, None)
        .await
        .unwrap();
    let repo = std::path::Path::new(&binding.url);
    git::run_ok(repo, &["update-ref", "refs/heads/jira", sha])
        .await
        .unwrap();
    assert!(
        m.push_block(
            &team,
            "jira",
            info["commit"].as_str().unwrap(),
            &binding,
            None
        )
        .await
        .is_err()
    );
    assert_eq!(
        git::run_ok(repo, &["rev-parse", "refs/heads/jira"])
            .await
            .unwrap()
            .trim(),
        sha
    );
    assert!(m.sync_block(&team, "jira", true).await.is_err());
    assert_eq!(
        m.list_blocks(&team, Some("jira"), true).await.unwrap()[0]["commit"],
        info["commit"]
    );
}
