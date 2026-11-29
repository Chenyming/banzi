use banzi::{
    config::{Config, TeamEntry},
    paths::Dirs,
};
use std::os::unix::fs::symlink;

fn files() -> (tempfile::TempDir, Dirs) {
    let dir = tempfile::tempdir().unwrap();
    let dirs = Dirs {
        config: dir.path().join("config"),
        data: dir.path().join("data"),
    };
    std::fs::create_dir_all(dirs.teams_config_dir()).unwrap();
    std::fs::write(dirs.global_config(),"[engines.fake]\nadapter='fake'\n[agents.dev]\nengine='fake'\ndescription='测试'\n[superagent]\nagent='dev'\n").unwrap();
    (dir, dirs)
}
#[test]
fn config_directory_cannot_hide_inside_writable_root_via_symlink() {
    let (dir, dirs) = files();
    let alias = dir.path().join("alias");
    symlink(dir.path(), &alias).unwrap();
    std::fs::write(
        dirs.teams_config_dir().join("demo.toml"),
        format!("name='demo'\n[roots.src]\npath={alias:?}\nmax_access='write'\n"),
    )
    .unwrap();
    let config = Config::load(&dirs, true).unwrap();
    let TeamEntry::Broken { errors } = &config.teams[&"demo".into()] else {
        panic!("应当拒绝配置目录可写");
    };
    assert!(errors.iter().any(|e| e.contains("R-TEAM-5")));
}
#[test]
fn missing_prompt_fails_global_reload_and_duplicate_team_is_visible() {
    let (_dir, dirs) = files();
    let global = std::fs::read_to_string(dirs.global_config()).unwrap();
    std::fs::write(
        dirs.global_config(),
        global.replace(
            "description='测试'",
            "description='测试'\nprompt_file='missing.md'",
        ),
    )
    .unwrap();
    assert!(
        Config::load(&dirs, true)
            .unwrap_err()
            .to_string()
            .contains("prompt_file")
    );
    std::fs::write(dirs.global_config(), global).unwrap();
    for name in ["one", "two"] {
        std::fs::write(
            dirs.teams_config_dir().join(format!("{name}.toml")),
            "name='demo'\n",
        )
        .unwrap();
    }
    let config = Config::load(&dirs, true).unwrap();
    let TeamEntry::Broken { errors } = &config.teams[&"demo".into()] else {
        panic!("重复名称不能被静默覆盖");
    };
    assert!(errors.iter().any(|e| e.contains("相同项目组")));
}

#[tokio::test]
async fn reload_failure_preserves_snapshot_and_records_both_outcomes() {
    let (_dir, dirs) = files();
    let handle = banzi::config::watch::ConfigHandle::load(dirs.clone()).unwrap();
    let mut outcomes = handle.subscribe_outcomes();
    let s = banzi::daemon::build(
        dirs.clone(),
        handle.clone(),
        banzi::store::Store::open(&dirs.sqlite()).unwrap(),
    );
    let original = std::fs::read_to_string(dirs.global_config()).unwrap();
    std::fs::write(dirs.global_config(), "this is invalid toml").unwrap();
    assert!(handle.reload().is_err());
    assert!(handle.current().global.agents.contains_key("dev"));
    let failure = outcomes.recv().await.unwrap();
    assert_eq!(failure.generation, 0);
    assert!(failure.error.is_some());
    s.orchestrator.config_reloaded(failure).unwrap();
    std::fs::write(
        dirs.global_config(),
        original.replace("description='测试'", "description='新定义'"),
    )
    .unwrap();
    handle.reload().unwrap();
    let success = outcomes.recv().await.unwrap();
    assert_eq!(success.generation, 1);
    assert!(success.error.is_none());
    s.orchestrator.config_reloaded(success).unwrap();
    assert_eq!(
        handle.current().global.agents["dev"].description.as_deref(),
        Some("新定义")
    );
    let rows: Vec<String> = s
        .store
        .conn()
        .prepare("SELECT data FROM events WHERE kind='config_changed' ORDER BY seq")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&rows[0]).unwrap()["ok"],
        false
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&rows[1]).unwrap()["ok"],
        true
    );
}
