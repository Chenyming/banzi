mod support;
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
    std::fs::write(dirs.global_config(), "[engines.fake]\nadapter='fake'\n").unwrap();
    support::init_repo(&dirs.config.join("fixture"));
    (dir, dirs)
}

#[test]
fn global_memory_excludes_team_roles_and_local_git_from_config_mounts() {
    let (_dir, dirs) = files();
    let global = std::fs::read_to_string(dirs.global_config()).unwrap();
    let reference = dirs.config.join("reference/hardware");
    std::fs::create_dir_all(&reference).unwrap();
    std::fs::write(reference.join("role.md"), "私有提示词").unwrap();
    let mount = "[memory.blocks.hardware]\npath='reference/hardware'\n";
    std::fs::write(dirs.global_config(), format!("{global}{mount}")).unwrap();
    Config::load(&dirs, true).unwrap();
    std::fs::write(
        dirs.global_config(),
        format!("{global}[memory.blocks.hardware]\npath='teams'\n"),
    )
    .unwrap();
    assert!(Config::load(&dirs, true).is_err());
    let repo = dirs.config.join("fixture");
    std::fs::write(
        dirs.global_config(),
        format!("{global}[memory.blocks.hardware]\nsource='git'\nurl={repo:?}\nbranch='main'\n"),
    )
    .unwrap();
    Config::load(&dirs, false).unwrap();
    assert!(
        Config::load(&dirs, true)
            .unwrap_err()
            .to_string()
            .contains("重叠")
    );
}

fn config_check(dirs: &Dirs, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_banzi"))
        .arg("--config-dir")
        .arg(&dirs.config)
        .arg("--data-dir")
        .arg(&dirs.data)
        .args(["config", "check"])
        .args(args)
        .output()
        .unwrap()
}

#[tokio::test]
async fn config_check_reads_disk_without_contacting_a_listening_socket() {
    let (dir, dirs) = files();
    let socket = dir.path().join("daemon.sock");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let global = std::fs::read_to_string(dirs.global_config()).unwrap();
    std::fs::write(
        dirs.global_config(),
        format!("{global}\n[gateway]\nsocket={socket:?}\n"),
    )
    .unwrap();
    std::fs::write(
        dirs.teams_config_dir().join("demo.toml"),
        "name='demo'
repo.url='./fixture'\nsuperagent.engine='fake'",
    )
    .unwrap();

    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_banzi"));
    command
        .env("BANZI_CONFIG_DIR", &dirs.config)
        .env("BANZI_DATA_DIR", &dirs.data)
        .args(["--json", "config", "check"])
        .kill_on_drop(true);
    let output = tokio::select! {
        biased;
        _ = listener.accept() => panic!("config check 连接了 daemon"),
        output = command.output() => output.unwrap(),
    };
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], true);
    assert_eq!(report["teams"][0]["name"], "demo");
    assert!(report.get("engines").is_none());
    assert!(!dirs.data.exists());
}

#[test]
fn config_check_reports_all_broken_teams_and_global_load_errors() {
    let (_dir, dirs) = files();
    let teams = dirs.teams_config_dir();
    std::fs::write(teams.join("syntax.toml"), "name=[").unwrap();
    std::fs::write(
        teams.join("files.toml"),
        "name='files'
repo.url='./fixture'\nsuperagent.engine='fake'\nrules_file='missing.md'",
    )
    .unwrap();
    std::fs::write(
        teams.join("valid.toml"),
        "name='valid'
repo.url='./fixture'\nsuperagent.engine='fake'",
    )
    .unwrap();
    let output = config_check(&dirs, &["--json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], false);
    assert!(
        report["teams"][0]["errors"][0]
            .as_str()
            .unwrap()
            .contains("rules_file")
    );
    assert!(
        report["teams"][1]["errors"][0]
            .as_str()
            .unwrap()
            .contains("syntax.toml")
    );
    assert_eq!(report["teams"][2]["ok"], true);

    std::fs::write(dirs.global_config(), "[agents.dev]\nengine='unknown'").unwrap();
    let output = config_check(&dirs, &["--json"]);
    assert_eq!(output.status.code(), Some(1));
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["ok"], false);
    assert!(report["error"].as_str().unwrap().contains("unknown"));
    assert_eq!(report["teams"], serde_json::json!([]));
}

#[test]
fn config_check_accepts_an_absent_teams_directory_but_rejects_a_regular_file() {
    let (_dir, dirs) = files();
    let teams = dirs.teams_config_dir();
    std::fs::remove_dir(&teams).unwrap();
    let output = config_check(&dirs, &[]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("没有项目组配置"));
    std::fs::write(&teams, "").unwrap();
    let output = config_check(&dirs, &[]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains(teams.to_str().unwrap()));
}

#[test]
fn config_directory_cannot_hide_inside_writable_root_via_symlink() {
    let (dir, dirs) = files();
    let alias = dir.path().join("alias");
    symlink(dir.path(), &alias).unwrap();
    std::fs::write(
        dirs.teams_config_dir().join("demo.toml"),
        format!(
            "name='demo'
repo.url='./fixture'\nsuperagent.engine='fake'\n[roots.src]\npath={alias:?}\nmax_access='write'\n"
        ),
    )
    .unwrap();
    let config = Config::load(&dirs, true).unwrap();
    let TeamEntry::Broken { errors } = &config.teams[&"demo".into()] else {
        panic!("应当拒绝配置目录可写");
    };
    assert!(errors.iter().any(|e| e.contains("R-TEAM-5")));
}
#[test]
fn roots_are_checked_before_clone_with_a_linked_data_directory() {
    let (dir, mut dirs) = files();
    let real = dir.path().join("managed-data");
    std::fs::create_dir(&real).unwrap();
    symlink(&real, &dirs.data).unwrap();
    dirs.data = dirs.data.join("future");
    let config_file = dirs.teams_config_dir().join("demo.toml");
    let write_root = |root: &std::path::Path| {
        std::fs::write(&config_file, format!("name='demo'\nrepo.url='./fixture'\nsuperagent.engine='fake'\n[roots.reference]\npath={root:?}\nmax_access='read'")).unwrap();
    };
    write_root(&real);
    let id = "demo".into();
    let load = || banzi::workspace::managed::load(&dirs).unwrap();
    assert!(load().team(&id).unwrap_err().to_string().contains("重叠"));
    assert!(!dirs.team_repo(&id).exists());
    write_root(&dirs.config.join("fixture"));
    assert!(load().team(&id).unwrap_err().to_string().contains("重叠"));
    assert!(!dirs.team_repo(&id).exists());
    let outside = dir.path().join("public-reference");
    std::fs::create_dir(&outside).unwrap();
    write_root(&outside);
    assert!(load().team(&id).is_ok());
    write_root(&real);
    assert!(load().team(&id).unwrap_err().to_string().contains("重叠"));
}

#[test]
fn removed_prompt_file_option_is_rejected_and_duplicate_team_is_visible() {
    let (_dir, dirs) = files();
    let global = std::fs::read_to_string(dirs.global_config()).unwrap();
    std::fs::write(
        dirs.global_config(),
        format!("{global}prompt_file='missing.md'\n"),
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
            "name='demo'
repo.url='./fixture'\nsuperagent.engine='fake'\n",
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
    let s = banzi::daemon::build(
        dirs.clone(),
        handle.clone(),
        banzi::store::Store::open(&dirs.sqlite()).unwrap(),
    );
    let original = std::fs::read_to_string(dirs.global_config()).unwrap();
    std::fs::write(dirs.global_config(), "this is invalid toml").unwrap();
    let failure = s.orchestrator.reload_config().unwrap();
    assert!(handle.current().global.engines.contains_key("fake"));
    assert_eq!(failure.generation, 0);
    assert!(failure.error.is_some());
    std::fs::write(
        dirs.global_config(),
        format!("{original}version='新定义'\n"),
    )
    .unwrap();
    let success = s.orchestrator.reload_config().unwrap();
    assert_eq!(success.generation, 1);
    assert!(success.error.is_none());
    assert_eq!(
        handle.current().global.engines["fake"].version.as_deref(),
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

#[tokio::test]
async fn saved_prompts_rules_and_memory_mounts_wait_for_explicit_reload() {
    use banzi::config::{PromptScope, watch::ConfigHandle};
    use banzi::ids::TeamId;
    let (_dir, dirs) = files();
    let global = std::fs::read_to_string(dirs.global_config()).unwrap();
    let external = dirs.data.join("knowledge");
    std::fs::create_dir_all(&external).unwrap();
    std::fs::write(external.join("readme.md"), "外部资料").unwrap();
    std::fs::write(
        dirs.global_config(),
        format!("{global}\n[memory.blocks.knowledge]\npath={external:?}"),
    )
    .unwrap();
    let team_path = dirs.teams_config_dir().join("demo.toml");
    let team_text = "name='demo'
repo.url='./fixture'\nsuperagent.engine='fake'\nsuperagent.system_prompt='角色一'\n[memory]\nblocks=['knowledge']";
    std::fs::write(&team_path, team_text).unwrap();
    banzi::workspace::managed::load(&dirs).unwrap();
    std::fs::write(
        dirs.team_meta(&TeamId::from("demo")).join("rules.md"),
        "规则一",
    )
    .unwrap();
    let config = ConfigHandle::fixed(
        dirs.clone(),
        banzi::workspace::managed::load(&dirs).unwrap(),
    );
    let services = banzi::daemon::build(
        dirs.clone(),
        config.clone(),
        banzi::store::Store::open(&dirs.sqlite()).unwrap(),
    );
    let team = TeamId::from("demo");
    let before = config.current();
    services
        .orchestrator
        .save_prompt(PromptScope::Team, "demo", "规则一", "规则二")
        .unwrap();
    assert!(
        services
            .orchestrator
            .save_prompt(PromptScope::Team, "demo", "规则一", "过期编辑")
            .is_err()
    );
    std::fs::write(
        &team_path,
        team_text
            .replace("['knowledge']", "[]")
            .replace("角色一", "角色二"),
    )
    .unwrap();
    assert_eq!(
        before
            .team(&team)
            .unwrap()
            .superagent
            .role
            .system_prompt
            .as_deref(),
        Some("角色一")
    );
    assert_eq!(config.current().team(&team).unwrap().rules_text, "规则一");
    assert_eq!(
        services
            .memory
            .read_block(&team, "knowledge", "readme.md")
            .await
            .unwrap(),
        "外部资料"
    );
    std::fs::write(
        dirs.teams_config_dir().join("bad.toml"),
        "name='bad'\nrules_file='missing'",
    )
    .unwrap();
    let outcome = services.orchestrator.reload_config().unwrap();
    assert!(outcome.ok);
    assert_eq!(outcome.broken_teams.len(), 1);
    assert_eq!(outcome.broken_teams[0].team.as_str(), "bad");
    assert_eq!(
        config
            .current()
            .team(&team)
            .unwrap()
            .superagent
            .role
            .system_prompt
            .as_deref(),
        Some("角色二")
    );
    assert_eq!(config.current().team(&team).unwrap().rules_text, "规则二");
    assert!(
        services
            .memory
            .read_block(&team, "knowledge", "readme.md")
            .await
            .is_err()
    );
    assert!(
        services
            .memory
            .search(&team, "外部资料")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(before.team(&team).unwrap().rules_text, "规则一");
}

#[tokio::test]
async fn rule_creation_and_updates_require_the_team_metadata_checkout() {
    use banzi::{
        config::{PromptScope, watch::ConfigHandle},
        workspace::{git, managed},
    };
    let (_dir, dirs) = files();
    std::fs::write(
        dirs.teams_config_dir().join("demo.toml"),
        "name='demo'\nrepo.url='./fixture'\nsuperagent.engine='fake'",
    )
    .unwrap();
    let team = "demo".into();
    let config = ConfigHandle::fixed(dirs.clone(), managed::load(&dirs).unwrap());
    let services = banzi::daemon::build(
        dirs.clone(),
        config,
        banzi::store::Store::open(&dirs.sqlite()).unwrap(),
    );
    let meta = dirs.team_meta(&team);
    let file = meta.join("rules.md");
    git::run_ok(&meta, &["switch", "-c", "other"])
        .await
        .unwrap();
    let save = |previous, content| {
        services
            .orchestrator
            .save_prompt(PromptScope::Team, "demo", previous, content)
    };
    assert!(save("", "项目规则").is_err());
    assert!(!file.exists());
    std::fs::write(&file, "原文").unwrap();
    assert!(save("原文", "新规则").is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "原文");
    git::run_ok(&meta, &["switch", "banzi/meta"]).await.unwrap();
    std::fs::remove_file(&file).unwrap();
    save("", "项目规则").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
    save("项目规则", "更新").unwrap();
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o640);
    assert!(save("项目规则", "过期编辑").is_err());
    let other = meta.join("other.md");
    std::fs::rename(&file, &other).unwrap();
    symlink(&other, &file).unwrap();
    assert!(save("更新", "不应写入").is_err());
    assert_eq!(std::fs::read_to_string(other).unwrap(), "更新");
}
#[tokio::test]
async fn published_memory_blocks_preserve_external_directories_and_summarize_the_body() {
    use banzi::{config::watch::ConfigHandle, memory::Memory};
    let (_dir, dirs) = files();
    let team = "demo".into();
    let external = dirs.data.join("wiki");
    let global = dirs.global_memory();
    let header =
        "---\r\ntags: [design, review]\r\n---\r\n\r\n# 标题\r\n\r\n正文一\r\n正文二\r\n正文三";
    for folder in ["proposals", "blocks", "_inbox", ".hidden"] {
        std::fs::create_dir_all(external.join(folder)).unwrap();
        std::fs::write(external.join(folder).join("published.md"), header).unwrap();
    }
    std::fs::write(external.join("plain.md"), "第一行\n\n第二行").unwrap();
    std::fs::write(external.join("separator.md"), "---\n\n第一段\n---\n第二段").unwrap();
    for folder in ["_inbox", "proposals", "blocks/local"] {
        std::fs::create_dir_all(global.join(folder)).unwrap();
        std::fs::write(global.join(folder).join("note.md"), "条目").unwrap();
    }
    symlink(global.join("_inbox"), dirs.data.join("inbox-alias")).unwrap();
    let mut config = std::fs::read_to_string(dirs.global_config()).unwrap();
    config.push_str(&format!("\n[memory.blocks.wiki]\npath={external:?}\n"));
    for path in [&dirs.data.join("inbox-alias"), &dirs.data] {
        std::fs::write(
            dirs.global_config(),
            format!("{config}\n[memory.blocks.invalid]\npath={path:?}\n"),
        )
        .unwrap();
        assert!(ConfigHandle::load(dirs.clone()).is_err());
    }
    config.push_str("\n[memory.blocks.local]\n");
    std::fs::write(dirs.global_config(), config).unwrap();
    std::fs::write(
        dirs.teams_config_dir().join("demo.toml"),
        "name='demo'
repo.url='./fixture'\nsuperagent.engine='fake'\n[memory]\nblocks=['wiki','global','local']",
    )
    .unwrap();
    let handle = ConfigHandle::load(dirs.clone()).unwrap();
    let memory = Memory::configured(dirs, handle);

    let hits = memory
        .search_blocks(
            &team,
            "  ",
            Some("wiki"),
            &["design".into(), "review".into()],
        )
        .await
        .unwrap();
    assert_eq!(hits.len(), 3);
    for folder in ["proposals", "blocks", "_inbox"] {
        let path = format!("{folder}/published.md");
        let hit = hits.iter().find(|h| h.path == path).unwrap();
        assert_eq!(hit.title, "标题");
        assert_eq!(hit.snippet, "正文一\n正文二\n正文三");
        assert_eq!(
            memory.read_block(&team, "wiki", &path).await.unwrap(),
            header
        );
    }
    let all = memory
        .search_blocks(&team, "", Some("wiki"), &[])
        .await
        .unwrap();
    for (file, snippet) in [
        ("plain.md", "第一行\n第二行"),
        ("separator.md", "---\n第一段\n---"),
    ] {
        assert_eq!(
            all.iter().find(|h| h.path == file).unwrap().snippet,
            snippet
        );
    }
    for (block, path) in [
        ("wiki", ".hidden/published.md"),
        ("global", "_inbox/note.md"),
        ("global", "blocks/local/note.md"),
        ("global", "proposals/note.md"),
    ] {
        assert!(memory.read_block(&team, block, path).await.is_err());
        let hits = memory
            .search_blocks(&team, "", Some(block), &[])
            .await
            .unwrap();
        assert!(hits.iter().all(|h| h.path != path));
    }
    assert_eq!(
        memory.read_block(&team, "local", "note.md").await.unwrap(),
        "条目"
    );

    // 一个来源的单个坏文件和整个目录暂时移走都不能影响其他块。
    std::fs::write(external.join("broken.md"), [0xff, 0xfe]).unwrap();
    let page = memory.browse(&team, &Default::default()).await.unwrap();
    assert!(
        page["incomplete"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "wiki")
    );
    assert_eq!(page["counts"]["wiki"], 5);
    assert_eq!(page["counts"]["local"], 1);
    std::fs::rename(&external, external.with_file_name("offline")).unwrap();
    let page = memory.browse(&team, &Default::default()).await.unwrap();
    assert!(
        page["incomplete"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "wiki")
    );
    assert!(page["counts"].get("wiki").is_none());
    assert_eq!(page["counts"]["local"], 1);
}

#[tokio::test]
async fn existing_metadata_updates_rules_and_keeps_business_history_separate() {
    use banzi::{
        ids::TeamId,
        workspace::{git, managed, worktree},
    };
    let (_dir, dirs) = files();
    let team = TeamId::from("demo");
    let source = dirs.config.join("fixture");
    git::run_ok(&source, &["switch", "--orphan", "banzi/meta"])
        .await
        .unwrap();
    std::fs::write(source.join("rules.md"), "项目规则一").unwrap();
    git::run_ok(&source, &["add", "rules.md"]).await.unwrap();
    git::run_ok(
        &source,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "Add team rules",
        ],
    )
    .await
    .unwrap();
    git::run_ok(&source, &["switch", "main"]).await.unwrap();
    std::fs::write(
        dirs.teams_config_dir().join("demo.toml"),
        "name='demo'\nrepo.url='./fixture'\nsuperagent.engine='fake'\n",
    )
    .unwrap();
    let config = managed::load(&dirs).unwrap();
    let first = &config.team(&team).unwrap().rules_text;
    assert_eq!(first, "项目规则一");
    let repo = dirs.team_repo(&team);
    let meta = dirs.team_meta(&team);
    assert!(!repo.join("rules.md").exists());
    assert!(
        !git::run(&repo, &["merge-base", "main", "banzi/meta"])
            .await
            .unwrap()
            .success
    );
    let task = "t_1".into();
    let tree = worktree::create_task(&dirs, &team, &task).await.unwrap();
    assert!(git::run_ok(&tree, &["rev-parse", "HEAD"]).await.is_err());
    std::fs::write(tree.join("AGENTS.md"), "任务入口").unwrap();
    std::fs::write(meta.join("rules.md"), "项目规则二").unwrap();
    let updated = managed::load(&dirs).unwrap();
    assert_eq!(updated.team(&team).unwrap().rules_text, "项目规则二");
    assert_eq!(
        std::fs::read_to_string(tree.join("AGENTS.md")).unwrap(),
        "任务入口"
    );
    assert_eq!(git::current_branch(&tree).await.unwrap(), "task/t_1");
    assert!(!git::is_clean(&tree).await.unwrap());
    git::run_ok(&meta, &["reset", "--hard", "main"])
        .await
        .unwrap();
    let broken = managed::load(&dirs).unwrap();
    assert!(
        broken
            .team(&team)
            .unwrap_err()
            .to_string()
            .contains("独立的提交历史")
    );
}

#[tokio::test]
async fn reloading_rules_never_changes_task_exclusions_or_creates_missing_public() {
    use banzi::workspace::{git, managed, worktree};
    let (_dir, dirs) = files();
    std::fs::write(
        dirs.teams_config_dir().join("demo.toml"),
        "name='demo'\nrepo.url='./fixture'\nsuperagent.engine='fake'",
    )
    .unwrap();
    let team = "demo".into();
    managed::load(&dirs).unwrap().team(&team).unwrap();
    let exclude = dirs.team_repo(&team).join(".git/info/exclude");
    let initial = std::fs::read(&exclude).unwrap();
    let root = worktree::create_task(&dirs, &team, &"t_1".into())
        .await
        .unwrap();
    std::fs::write(root.join("AGENTS.md"), "手工说明").unwrap();
    std::fs::write(root.join(".banzi/task.json"), "{}").unwrap();
    for rules in ["初始规则", " "] {
        std::fs::write(dirs.team_meta(&team).join("rules.md"), rules).unwrap();
        managed::load(&dirs).unwrap().team(&team).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("AGENTS.md")).unwrap(),
            "手工说明"
        );
        assert_eq!(std::fs::read(&exclude).unwrap(), initial);
        let status = git::run_ok(&root, &["status", "--porcelain", "-uall"])
            .await
            .unwrap();
        assert!(status.contains("AGENTS.md") && status.contains(".banzi/task.json"));
    }
    std::fs::remove_dir(dirs.public(&team)).unwrap();
    assert!(managed::load(&dirs).unwrap().team(&team).is_err());
    assert!(!dirs.public(&team).exists());
}

#[test]
fn global_save_checks_memory_and_local_skill_sources_before_writing() {
    use banzi::config::editor;
    let (temp, dirs) = files();
    let original = std::fs::read_to_string(dirs.global_config()).unwrap();
    let alias = temp.path().join("alias");
    std::fs::create_dir_all(&dirs.data).unwrap();
    symlink(&dirs.data, &alias).unwrap();
    let private = dirs.team_repo(&"demo".into());
    support::init_repo(&private);
    let linked = temp.path().join("linked");
    let status = std::process::Command::new("git")
        .current_dir(&private)
        .args(["worktree", "add", "--quiet", "--detach"])
        .arg(&linked)
        .status()
        .unwrap();
    assert!(status.success());
    let save = |extra: &str| {
        editor::save(
            &dirs,
            "config.toml",
            Some(&original),
            &format!("{original}{extra}"),
        )
    };
    for path in [
        dirs.data.clone(),
        dirs.config.clone(),
        dirs.config.join("fixture"),
        dirs.global_memory(),
        dirs.team_meta(&"demo".into()),
        private,
        dirs.data.join("logs"),
        dirs.data.join("runtime"),
        dirs.data.join("sessions"),
        dirs.skill_source("shared"),
        alias.join("teams/demo/main"),
        linked,
        temp.path().to_owned(),
    ] {
        for url in [
            path.display().to_string(),
            format!("file://{}", path.display()),
        ] {
            let extra = format!("[skill_sources.lib]\nurl={url:?}\n");
            assert!(save(&extra).is_err(), "{url}");
            assert_eq!(
                std::fs::read_to_string(dirs.global_config()).unwrap(),
                original
            );
            std::fs::write(dirs.global_config(), format!("{original}{extra}")).unwrap();
            assert!(Config::load(&dirs, true).is_err(), "{url}");
            std::fs::write(dirs.global_config(), &original).unwrap();
        }
    }
    for extra in [
        "[skill_sources.lib]\nurl='./fixture'\n".to_owned(),
        "[memory.blocks.lib]\npath='teams'\n".to_owned(),
        format!("[memory.blocks.lib]\npath={:?}\n", alias.join("sessions")),
    ] {
        assert!(save(&extra).is_err());
        assert_eq!(
            std::fs::read_to_string(dirs.global_config()).unwrap(),
            original
        );
    }

    let valid = temp.path().join("library with space");
    support::init_repo(&valid);
    let url = format!("file://{}", valid.display()).replace(' ', "%20");
    let missing = temp.path().join("unavailable");
    save(&format!(
        "[skill_sources.lib]\nurl={url:?}\n[skill_sources.offline]\nurl={missing:?}\n"
    ))
    .unwrap();
    Config::load(&dirs, true).unwrap();
}
