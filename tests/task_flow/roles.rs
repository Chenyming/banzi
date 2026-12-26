//! 项目角色、只读技能和真实启动之间的边界。
use super::*;
use banzi::{tools::catalog::tools_for, workspace::git};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn file(h: &Harness) -> PathBuf {
    h.s.orchestrator.dirs.teams_config_dir().join("demo.toml")
}

fn apply(h: &Harness, text: &str) {
    fs::write(file(h), text).unwrap();
    let outcome = h.s.orchestrator.reload_config().unwrap();
    assert!(outcome.ok && outcome.broken_teams.is_empty(), "{outcome:?}");
}

fn preview(h: &Harness, params: Value) -> banzi::Result<Value> {
    h.s.orchestrator
        .preview_prompt(me(), serde_json::from_value(params)?, tools_for)
}

async fn direct(h: &Harness) -> banzi::router::SessionInfo {
    h.s.orchestrator
        .create_session(
            me(),
            CreateSessionParams {
                team: "demo".into(),
                member: "dev".into(),
                workdir: None,
                title: Some("检查角色".into()),
            },
        )
        .await
        .unwrap()
}

async fn commit(repo: &Path) {
    git::run_ok(repo, &["add", "-A"]).await.unwrap();
    git::run_ok(repo, &["commit", "-m", "Update skill content"])
        .await
        .unwrap();
}

async fn with_skills() -> (Harness, PathBuf) {
    let h = setup(json!([{"steps":[]}]), "read").await;
    let dirs = &h.s.orchestrator.dirs;
    let repo = h._dir.path().join("library");
    fs::create_dir_all(repo.join("skills/check/refs")).unwrap();
    fs::create_dir_all(repo.join("skills/other")).unwrap();
    git::run_ok(&repo, &["init", "-b", "main"]).await.unwrap();
    set_test_author(&repo).await;
    for name in ["check", "other"] {
        fs::write(
            repo.join(format!("skills/{name}/SKILL.md")),
            format!("---\nname: {name}\ndescription: 集成验收 {name}\n---\n已提交的入口 {name}"),
        )
        .unwrap();
    }
    fs::write(repo.join("skills/check/refs/note.md"), "甲乙丙").unwrap();
    commit(&repo).await;
    let global = fs::read_to_string(dirs.global_config()).unwrap();
    fs::write(
        dirs.global_config(),
        format!("{global}\n[skill_sources.repo]\nurl={repo:?}\n"),
    )
    .unwrap();
    let mut settings = fs::read_to_string(file(&h)).unwrap();
    settings
        .push_str("\nsystem_prompt='自定义职责'\nskills=['repo/check']\npreload=['repo/check']\n");
    apply(&h, &settings);
    (h, repo)
}

#[tokio::test]
async fn skill_publication_is_atomic_and_instances_keep_their_versions() {
    let (h, repo) = with_skills().await;
    let o = &h.s.orchestrator;
    let selected = json!({"skill":"repo/check","path":"refs/note.md"});
    let read = || o.read_skill(serde_json::from_value(selected.clone()).unwrap());
    let config = fs::read_to_string(file(&h)).unwrap();
    let params = json!({"team":"demo","member":"dev","scenario":"direct"});
    let missing = preview(&h, params.clone()).unwrap();
    assert_eq!(missing["issues"][0]["code"], "skill_missing");
    assert!(missing["capabilities"]["skills"][0]["digest"].is_null());
    assert_eq!(read().await.unwrap_err().code(), -32003);
    let note = repo.join("skills/check/refs/note.md");
    fs::write(&note, "工作区尚未提交").unwrap();
    let first = o.refresh_skills("repo".into()).await.unwrap();
    assert_eq!(
        first["added"],
        json!(["repo/check", "repo/other"]),
        "{first}"
    );
    assert_eq!(first["affected"], json!([{"team":"demo","member":"dev"}]));
    let initial = read().await.unwrap();
    assert_eq!(initial["content"], "甲乙丙");
    assert_eq!(initial["files"].as_array().unwrap().len(), 2);
    assert_eq!(initial["used_by"], first["affected"]);
    let page = o
        .read_skill(
            serde_json::from_value(json!({"skill":"repo/check","path":"refs/note.md","limit":1}))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page["content"], "甲");
    assert_eq!(page["next_offset"], 3);
    for bad in [
        json!({"path":"../SKILL.md"}),
        json!({"path":"/outside"}),
        json!({"path":"refs/note.md","offset":1}),
        json!({"offset":99999}),
    ] {
        let mut args = bad;
        args["skill"] = json!("repo/check");
        assert!(
            o.read_skill(serde_json::from_value(args).unwrap())
                .await
                .is_err()
        );
    }
    let view = preview(&h, params.clone()).unwrap();
    assert!(
        view["system_prompt"]
            .as_str()
            .unwrap()
            .contains("已提交的入口 check")
    );
    assert!(view["first_message"].is_null());
    assert_eq!(
        view["capabilities"]["skills"][0]["channels"],
        json!(["skill_read", "preload"])
    );
    let instance = direct(&h).await;
    let sid = &instance.id;
    let read_fixed = || h.s.tools.call(sid, "skill_read", selected.clone());
    assert_eq!(read_fixed().await.unwrap()["content"], "甲乙丙");
    assert!(
        h.s.tools
            .call(sid, "skill_read", json!({"skill":"repo/other"}))
            .await
            .is_err()
    );
    let snapshots = o.dirs.member_skills(&"demo".into(), &"dev".into());
    let fixed = fs::read_dir(&snapshots)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    assert!(
        fixed
            .join("check/SKILL.md")
            .metadata()
            .unwrap()
            .permissions()
            .readonly()
    );
    assert!(!fixed.join("other").exists());
    fs::write(&note, "甲乙丙").unwrap();
    fs::write(repo.join("skills/other/file"), "未选择的包有变化").unwrap();
    commit(&repo).await;
    let other = o.refresh_skills("repo".into()).await.unwrap();
    assert_eq!(other["updated"], json!(["repo/other"]));
    assert_eq!(other["affected"], json!([]));
    assert!(!h.s.host.needs_restart(sid).unwrap());
    fs::write(&note, "引用文件变了").unwrap();
    commit(&repo).await;
    let updated = o.refresh_skills("repo".into()).await.unwrap();
    assert_eq!(updated["updated"], json!(["repo/check"]));
    assert!(h.s.host.needs_restart(sid).unwrap());
    assert_eq!(read().await.unwrap()["content"], "引用文件变了");
    assert_eq!(read_fixed().await.unwrap()["commit"], first["commit"]);
    std::os::unix::fs::symlink("../check/SKILL.md", repo.join("skills/other/link")).unwrap();
    commit(&repo).await;
    let failed = o.refresh_skills("repo".into()).await.unwrap();
    assert_eq!(failed["error"]["code"], "invalid_bundle");
    assert_eq!(failed["commit"], updated["commit"]);
    assert_eq!(failed["affected"], json!([]));
    assert_eq!(read().await.unwrap()["content"], "引用文件变了");
    let catalog = o.skill_catalog(None, Some("check".into())).await.unwrap();
    assert_eq!(catalog["sources"][0]["error"], failed["error"]);
    assert_eq!(catalog["sources"][0]["skills"].as_array().unwrap().len(), 1);
    apply(&h, &config.replace("['repo/check']", "[]"));
    assert!(read_fixed().await.is_err());
    assert!(fixed.exists());
    apply(&h, &config);
    let global = fs::read_to_string(o.dirs.global_config()).unwrap();
    fs::write(
        o.dirs.global_config(),
        format!("{global}\nbranch='other'\n"),
    )
    .unwrap();
    apply(&h, &config);
    assert!(read_fixed().await.is_err());
    let versions = || {
        fs::read_dir(o.dirs.skill_source("repo"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("version-"))
            .count()
    };
    assert_eq!(versions(), 1);
    let rebound = o.refresh_skills("repo".into()).await.unwrap();
    assert_eq!(versions(), 0);
    assert!(fixed.exists());
    assert_eq!(rebound["error"]["code"], "fetch_failed");
    assert!(rebound["commit"].is_null());
    assert_eq!(read().await.unwrap_err().code(), -32003);
    o.change_member_session(me(), sid.clone(), false)
        .await
        .unwrap();
    assert!(!fixed.exists());
}

#[tokio::test]
async fn preview_draft_uses_only_saved_resources_and_separates_assignment_preload() {
    let (h, _repo) = with_skills().await;
    let o = &h.s.orchestrator;
    o.refresh_skills("repo".into()).await.unwrap();
    fs::write(
        o.dirs.team_meta(&"demo".into()).join("rules.md"),
        "项目规则正文",
    )
    .unwrap();
    let original = fs::read_to_string(file(&h)).unwrap();
    apply(&h, &original);
    let draft = format!(
        "{}\n[ members.options ]\napi_key='不应出现'\n",
        original.replace("id='dev'", "id='draft'").replace(
            h._dir.path().join("repo").to_str().unwrap(),
            "/不得尝试读取"
        )
    );
    let params = json!({"team":"demo","member":"draft","scenario":"member","draft":{"text":draft}});
    let view = preview(&h, params.clone()).unwrap();
    assert!(view["issues"].as_array().unwrap().is_empty());
    assert!(!view.to_string().contains("不应出现"));
    assert!(!view.to_string().contains("不得尝试读取"));
    let parts = view["sections"].as_array().unwrap();
    assert_eq!(
        parts
            .iter()
            .map(|s| s["text"].as_str().unwrap())
            .collect::<String>(),
        view["system_prompt"]
    );
    assert!(
        parts
            .iter()
            .any(|s| s["source"] == "meta/rules.md" && s["text"] == "项目规则正文")
    );
    assert!(
        !view["system_prompt"]
            .as_str()
            .unwrap()
            .contains("已提交的入口")
    );
    assert!(
        view["first_message"]["text"]
            .as_str()
            .unwrap()
            .contains("已提交的入口 check")
    );
    assert!(
        view["capabilities"]["add_dirs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| !d["path"].as_str().unwrap().contains("synced-skills"))
    );
    assert_eq!(h.s.host.running_count(), 0);
    assert_eq!(fs::read_to_string(file(&h)).unwrap(), original);
    assert_eq!(
        banzi::orchestrator::preview::offline(
            &o.dirs,
            serde_json::from_value(params).unwrap(),
            tools_for
        )
        .unwrap(),
        view
    );
    for params in [
        json!({"team":"demo","member":"dev","scenario":"direct","task":"t_1"}),
        json!({"team":"demo","member":"superagent","scenario":"member"}),
        json!({"team":"demo","member":"dev","scenario":"member","assignment":"a_1"}),
        json!({"team":"demo","member":"dev","scenario":"member","draft":{"text":original.replace("name='demo'","name='wrong'")}}),
    ] {
        assert_eq!(preview(&h, params).unwrap_err().code(), -32602);
    }
    let task = create(&h, Driver::Me).await;
    let assignment = o.assign(me(), assign(&task)).await.unwrap().assignment;
    let real=preview(&h,json!({"team":"demo","member":"dev","scenario":"member","task":task,"assignment":assignment})).unwrap();
    assert_eq!(real["placeholders"], json!([]));
    assert!(
        real["first_message"]["text"]
            .as_str()
            .unwrap()
            .contains("完成工作")
    );
    let lead = preview(
        &h,
        json!({"team":"demo","member":"superagent","scenario":"superagent","task":task}),
    )
    .unwrap();
    assert_eq!(lead["capabilities"]["add_dirs"], json!([]));
    assert_eq!(
        lead["capabilities"]["deny_actions"],
        json!(["read", "edit", "execute", "delegate"])
    );
    assert!(
        lead["first_message"]["text"]
            .as_str()
            .unwrap()
            .contains("完成工作")
    );
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn active_roles_block_save_and_hand_edits_mark_only_the_project_broken() {
    let h = setup(json!([]), "read").await;
    let o = &h.s.orchestrator;
    let old = fs::read_to_string(file(&h)).unwrap();
    let removed = old.split("[[members]]").next().unwrap();
    let session = direct(&h).await;
    let save = || {
        o.save_config(
            me(),
            "teams/demo.toml".into(),
            Some(old.clone()),
            removed.into(),
            vec![],
        )
    };
    let e = save().await.unwrap_err().to_rpc();
    assert_eq!(e.code, -32004);
    assert!(
        e.data.unwrap()["blockers"][0]
            .as_str()
            .unwrap()
            .contains(session.id.as_str())
    );
    assert_eq!(fs::read_to_string(file(&h)).unwrap(), old);
    fs::write(file(&h), removed).unwrap();
    let outcome = o.reload_config().unwrap();
    assert!(outcome.ok);
    assert_eq!(outcome.broken_teams.len(), 1);
    assert!(h.s.host.is_running(&session.id));
    assert!(h.s.tools.tools(&session.id).is_err());
    assert_eq!(
        o.team_worktrees(me(), "demo".into(), 10, None)
            .await
            .unwrap_err()
            .code(),
        -32008
    );
    apply(&h, &old);
    o.change_member_session(me(), session.id.clone(), false)
        .await
        .unwrap();
    let templates = o.dirs.team_templates_dir(&"demo".into());
    fs::create_dir_all(&templates).unwrap();
    fs::write(
        templates.join("run.toml"),
        "id='run'\ntitle='执行'\nprompt='处理'\nmembers=['dev']\n",
    )
    .unwrap();
    let blocker = save().await.unwrap_err().to_rpc();
    assert_eq!(blocker.code, -32004, "{blocker:?}");
    fs::write(
        templates.join("run.toml"),
        "id='run'\ntitle='执行'\nprompt='处理'\nmembers=[]\n",
    )
    .unwrap();
    save().await.unwrap();
    assert!(
        o.config
            .current()
            .team(&"demo".into())
            .unwrap()
            .member("dev")
            .is_some()
    );
    assert!(o.reload_config().unwrap().broken_teams.is_empty());
    assert!(o.router.get_session(&session.id).is_ok());
}

use super::memory::{call, rpc};
use banzi::api::methods as m;
async fn instances(h: &Harness, member: &str) -> Value {
    call(
        h,
        m::ROLES_INSTANCES,
        json!({"team":"demo","member":member}),
    )
    .await
}
fn target(row: &Value) -> Value {
    json!({"session":row["session"],"expected":row["expected"]})
}
async fn reload(h: &Harness, member: &str, targets: Value) -> Value {
    call(
        h,
        m::ROLES_RELOAD,
        json!({"team":"demo","member":member,"targets":targets}),
    )
    .await
}
fn replacement(result: &Value) -> SessionId {
    assert_eq!(result["status"], "reloaded", "{result}");
    SessionId::from(result["new_session"].as_str().unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn reload_direct_is_confirmed_fresh_and_preflight_failure_is_non_destructive() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "read").await;
    let o = &h.s.orchestrator;
    let old = direct(&h).await;
    let original = fs::read_to_string(file(&h)).unwrap();
    fs::write(old.cwd.join("notes"), "现场").unwrap();
    let row = instances(&h, "dev").await[0].clone();
    assert_eq!(row["scenario"], "direct");
    assert_eq!(row["needs_reload"], false);
    assert!(row["cycle"].is_null());
    assert!(row["expected"].is_string());
    for targets in [
        json!([]),
        json!([target(&row), target(&row)]),
        json!([{"session":old.id}]),
        json!([{"session":old.id,"expected":" "}]),
    ] {
        let e = rpc(
            &h,
            m::ROLES_RELOAD,
            json!({"team":"demo","member":"dev","targets":targets}),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code(), -32602);
        assert!(o.host.is_running(&old.id));
    }
    o.user_prompt(me(), old.id.clone(), vec!["旧输入".into()])
        .await
        .unwrap();
    let denied = reload(&h, "dev", json!([target(&row)])).await;
    assert_eq!(denied[0]["error"]["code"], "stale_target");
    assert!(o.host.is_running(&old.id));
    let running = instances(&h, "dev").await[0].clone();
    assert!(running["turn"].is_string());
    apply(
        &h,
        &format!("{original}\nmodel='changed'\noptions.private='绝不能回显'\n"),
    );
    let changed = instances(&h, "dev").await[0].clone();
    assert_eq!(changed["needs_reload"], true);
    assert!(!changed.to_string().contains("绝不能回显"));
    assert!(
        changed["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["field"] == "model" && c["after"] == "changed")
    );
    assert_eq!(
        reload(&h, "dev", json!([target(&running)])).await[0]["error"]["code"],
        "stale_target"
    );
    apply(&h, &original);
    let same = instances(&h, "dev").await[0].clone();
    assert_eq!(same["needs_reload"], false);
    assert_eq!(same["expected"], running["expected"]);
    fs::rename(&old.cwd, old.cwd.with_extension("moved")).unwrap();
    assert!(instances(&h, "dev").await[0]["expected"].is_null());
    let preflight = reload(&h, "dev", json!([target(&same)])).await;
    assert_eq!(preflight[0]["error"]["code"], "precheck_failed");
    assert!(o.host.is_running(&old.id));
    fs::rename(old.cwd.with_extension("moved"), &old.cwd).unwrap();
    fs::write(file(&h), original.split("[[members]]").next().unwrap()).unwrap();
    assert!(!o.reload_config().unwrap().broken_teams.is_empty());
    let broken = instances(&h, "dev").await[0].clone();
    assert!(broken["needs_reload"].is_null() && broken["expected"].is_null());
    assert_eq!(broken["issues"][0]["code"], "broken_team");
    assert_eq!(
        reload(&h, "dev", json!([target(&same)])).await[0]["error"]["code"],
        "broken_team"
    );
    apply(&h, &original);
    let valid = instances(&h, "dev").await[0].clone();
    assert_ne!(valid["expected"], same["expected"]);
    o.user_prompt(me(), old.id.clone(), vec!["不能转发".into()])
        .await
        .unwrap();
    let ready = instances(&h, "dev").await[0].clone();
    let result = reload(
        &h,
        "dev",
        json!([target(&ready),{"session":"s_9999","expected":"invalid"}]),
    )
    .await;
    let new = replacement(&result[0]);
    assert_eq!(result[1]["error"]["code"], "stale_target");
    assert_ne!(new, old.id);
    assert!(o.host.is_running(&new));
    assert!(!o.host.is_running(&old.id));
    let info = o.router.get_session(&new).unwrap();
    assert_eq!(info.cwd, old.cwd);
    assert_eq!(info.last_seq, 0);
    assert_eq!(fs::read_to_string(info.cwd.join("notes")).unwrap(), "现场");
    assert!(
        o.user_prompt(me(), old.id.clone(), vec!["迟到".into()])
            .await
            .is_err()
    );
    let states = o
        .store
        .conn()
        .prepare("SELECT state,reason FROM session_prompts ORDER BY id")
        .unwrap()
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(states.len(), 2);
    assert_eq!(states[1], ("fenced".into(), Some("role_reloaded".into())));
    assert!(matches!(states[0].0.as_str(), "uncertain" | "acknowledged"));
    if states[0].0 == "uncertain" {
        assert_eq!(states[0].1.as_deref(), Some("role_reloaded"));
    }
    assert_eq!(
        reload(&h, "dev", json!([target(&ready)])).await[0]["error"]["code"],
        "stale_target"
    );
    o.change_member_session(me(), new, false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn reload_member_interrupts_one_assignment_without_moving_pending_work_or_attention() {
    let h = setup(
        json!([{"steps":[{"type":"question","question":"待回答"}]}]),
        "read",
    )
    .await;
    let o = &h.s.orchestrator;
    let first = create(&h, Driver::Me).await;
    let second = create(&h, Driver::Me).await;
    for t in [&first, &second] {
        o.assign(me(), assign(t)).await.unwrap();
        wait(&h, t, |tree| {
            tree.assignments[0].state == AssignmentState::Blocked
        })
        .await;
    }
    let mut extra = assign(&first);
    extra.brief = "排队中的另一卡".into();
    o.assign(me(), extra).await.unwrap();
    let before = tree(&h, &first).await;
    let original = fs::read_to_string(file(&h)).unwrap();
    apply(&h, &format!("{original}\nsystem_prompt='新的职责'\n"));
    let rows = instances(&h, "dev").await;
    assert_eq!(rows.as_array().unwrap().len(), 2);
    let a = &rows[0];
    let b = &rows[1];
    assert_eq!(a["task"], first.as_str());
    assert_eq!(a["assignment"], before.assignments[0].id.as_str());
    let old = SessionId::from(a["session"].as_str().unwrap());
    let old_info = o.router.get_session(&old).unwrap();
    fs::write(old_info.cwd.join("draft"), "保留文件").unwrap();
    let question = o
        .router
        .attention
        .open_items()
        .unwrap()
        .into_iter()
        .find(|n| n.session.as_ref() == Some(&old))
        .unwrap();
    let new = replacement(&reload(&h, "dev", json!([target(a)])).await[0]);
    let closed = o.router.attention.get(&question.id).unwrap();
    assert_eq!(
        serde_json::to_value(&closed.resolution).unwrap()["reason"],
        "session_ended"
    );
    assert!(
        o.answer_attention(
            me(),
            question.id,
            Answer {
                option: None,
                text: Some("旧问题".into()),
                updated_input: None
            }
        )
        .await
        .is_err()
    );
    assert!(o.router.attention.open_items().unwrap().iter().any(|n| {
        n.session
            .as_ref()
            .is_some_and(|s| s.as_str() == b["session"])
    }));
    o.schedule().await.unwrap();
    let after = tree(&h, &first).await;
    assert_eq!(after.assignments[0].state, AssignmentState::Interrupted);
    assert_eq!(after.assignments[1].state, AssignmentState::Queued);
    assert_eq!(after.task.driver, before.task.driver);
    assert_eq!(after.task.cycle, before.task.cycle);
    assert_eq!(after.task.card_count, before.task.card_count);
    assert!(!after.task.recovery_available);
    let fresh = o.router.get_session(&new).unwrap();
    assert!(fresh.assignment.is_none());
    assert_eq!(fresh.last_seq, 0);
    assert_eq!(fresh.cwd, old_info.cwd);
    assert_eq!(
        fs::read_to_string(fresh.cwd.join("draft")).unwrap(),
        "保留文件"
    );
    let pending = instances(&h, "dev").await;
    assert_eq!(pending[0]["session"], b["session"]);
    assert_eq!(pending[0]["needs_reload"], true);
    assert_eq!(pending[1]["needs_reload"], false);
    let led = instances(&h, "superagent").await;
    let current = led
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["task"] == first.as_str())
        .unwrap();
    let lead = replacement(&reload(&h, "superagent", json!([target(current)])).await[0]);
    assert_eq!(
        tree(&h, &first).await.task.superagent_session,
        Some(lead.clone())
    );
    assert_eq!(o.router.get_session(&lead).unwrap().last_seq, 0);
    o.user_prompt(me(), new.clone(), vec!["新的指令".into()])
        .await
        .unwrap();
    assert!(o.router.get_session(&new).unwrap().last_seq > 0);
    o.cancel_task(me(), first, 1).await.unwrap();
    o.cancel_task(me(), second, 1).await.unwrap();
}

#[tokio::test]
async fn reload_curator_verifies_archive_and_allocates_an_empty_directory() {
    let h = memory::with_curator(json!([{"steps":[{"type":"wait"}]}]), "['global']").await;
    let o = &h.s.orchestrator;
    let response = call(
        &h,
        m::MEMORY_CURATOR_NEW,
        json!({"team":"demo","expected_session":null}),
    )
    .await;
    let old = SessionId::from(response["session"].as_str().unwrap());
    let cwd = o.router.get_session(&old).unwrap().cwd;
    fs::write(cwd.join("old"), "旧草稿").unwrap();
    let row = instances(&h, "memory_curator").await[0].clone();
    assert_eq!(row["scenario"], "memory_curator");
    let new = replacement(&reload(&h, "memory_curator", json!([target(&row)])).await[0]);
    let current = call(&h, m::MEMORY_CURATOR_GET, json!({"team":"demo"})).await;
    assert_eq!(current["session"], new.as_str());
    let fresh = o.router.get_session(&new).unwrap();
    assert_ne!(fresh.cwd, cwd);
    assert!(fs::read_dir(&fresh.cwd).unwrap().next().is_none());
    assert!(!cwd.exists());
    assert!(o.dirs.curator_conversation(&"demo".into(), &old).is_file());
    assert!(
        h.s.tools
            .call(&new, "skill_read", json!({"skill":"repo/check"}))
            .await
            .is_err()
    );
    assert!(
        o.router
            .list_sessions(None, None)
            .unwrap()
            .iter()
            .all(|s| s.id != new && s.id != old)
    );
}

/// 使用与外置引擎相同的 JSON-RPC 进程通道，测试目录中只保留验收所需字段。
fn external(h: &Harness, delivery: &str, native: bool) -> PathBuf {
    let log = h._dir.path().join("engine.jsonl");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake/roles.py");
    let path = h.s.orchestrator.dirs.global_config();
    let mut settings = fs::read_to_string(&path).unwrap();
    let native = if native { "native" } else { "off" };
    settings.push_str(&format!(
        r#"
[engines.external]
adapter = 'external'
command = 'python3'
args = [{script:?},{log:?},{delivery:?},{native:?}]
version = '0.x'
"#
    ));
    fs::write(path, settings).unwrap();
    log
}

fn received(log: &Path, method: &str) -> Vec<Value> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|r| r["method"] == method)
        .collect()
}

#[tokio::test]
async fn missing_role_environment_blocks_reload_before_sealing_the_session() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "worktree").await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    let old = instances(&h, "dev").await[0].clone();
    assert!(old["expected"].is_string(), "{old}");
    let sid = SessionId::from(old["session"].as_str().unwrap());
    assert!(o.host.is_running(&sid));
    let project = fs::read_to_string(file(&h)).unwrap().replace(
        "id='dev'",
        "id='dev'\nenv.ACCESS='{env.BANZI_MISSING_TEST_NAME_12832}'",
    );
    apply(&h, &project);
    let row = instances(&h, "dev").await[0].clone();
    assert_eq!(row["needs_reload"], true);
    assert!(row["expected"].is_null());
    let view = preview(
        &h,
        json!({"team":"demo","member":"dev","scenario":"member"}),
    )
    .unwrap();
    for item in [&view, &row] {
        assert!(!item.to_string().contains("BANZI_MISSING_TEST_NAME_12832"));
        assert!(
            item["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["code"] == "precheck_failed" && e["field"] == "env.ACCESS")
        );
    }
    assert_eq!(
        reload(&h, "dev", json!([target(&old)])).await[0]["status"],
        "rejected"
    );
    assert!(o.host.is_running(&sid));
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn role_environment_changes_require_reload_but_only_keys_reach_previews() {
    let h = setup(json!([]), "worktree").await;
    let project = fs::read_to_string(file(&h)).unwrap().replace(
        "id='dev'\nengine='fake'",
        "id='dev'\nengine='fake'\nenv.FIXTURE_ROLE='version-a/{ctx.team}/{ctx.member}/{ctx.session_id}'\nhooks=['prepare']",
    )+"\n[[hooks]]\nname='prepare'\ntrigger='before_assignment_start'\nprogram='true'\n";
    apply(&h, &project);
    for scenario in ["member", "direct"] {
        let view = preview(
            &h,
            json!({"team":"demo","member":"dev","scenario":scenario}),
        )
        .unwrap();
        assert_eq!(view["capabilities"]["env_keys"], json!(["FIXTURE_ROLE"]));
        assert_eq!(
            view["capabilities"]["hooks"],
            if scenario == "member" {
                json!(["prepare"])
            } else {
                json!([])
            }
        );
        assert!(!view.to_string().contains("version-a"));
        let tools = view["capabilities"]["tools"].as_array().unwrap();
        assert_eq!(tools.contains(&json!("print")), scenario == "member");
        assert!(!tools.contains(&json!("prepare")));
    }
    let old = direct(&h).await;
    apply(&h, &project.replace("version-a", "version-b"));
    let row = instances(&h, "dev").await[0].clone();
    assert_eq!(row["needs_reload"], true);
    assert!(row["changes"].to_string().contains("FIXTURE_ROLE"));
    assert!(!row.to_string().contains("version-"));
    let new = replacement(&reload(&h, "dev", json!([target(&row)])).await[0]);
    assert_ne!(old.id, new);
    assert_eq!(instances(&h, "dev").await[0]["needs_reload"], false);
}

#[tokio::test]
async fn reload_failed_engine_start_leaves_files_and_no_resumable_or_retryable_work() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "read").await;
    let o = &h.s.orchestrator;
    let task = create(&h, Driver::Me).await;
    o.assign(me(), assign(&task)).await.unwrap();
    wait(&h, &task, |tree| {
        tree.assignments[0].state == AssignmentState::Running
    })
    .await;
    let prior = tree(&h, &task).await;
    let old = prior.assignments[0].session.clone().unwrap();
    let info = o.router.get_session(&old).unwrap();
    let path = info.cwd.join("result.md");
    fs::write(&path, "未提交的文件").unwrap();
    let log = external(&h, "in_band", true);
    let project = fs::read_to_string(file(&h)).unwrap().replace(
        "id='dev'\nengine='fake'",
        "id='dev'\nengine='external'\noptions.fail_start=true",
    );
    apply(&h, &project);
    let row = instances(&h, "dev").await[0].clone();
    assert_eq!(row["needs_reload"], true);
    assert!(row["expected"].is_string(), "{row}");
    assert!(!log.exists(), "查询实例不能启动引擎");
    let result = reload(&h, "dev", json!([target(&row)])).await;
    assert_eq!(result[0]["status"], "start_failed", "{result}");
    assert_eq!(result[0]["error"]["code"], "launch_failed");
    assert!(result[0].get("new_session").is_none());
    assert!(!o.host.is_running(&old));
    assert_eq!(instances(&h, "dev").await, json!([]));
    assert!(
        o.user_prompt(me(), old.clone(), vec!["旧输入".into()])
            .await
            .is_err()
    );
    o.schedule().await.unwrap();
    let after = tree(&h, &task).await;
    assert_eq!(after.task.cycle, prior.task.cycle);
    assert_eq!(after.task.card_count, prior.task.card_count);
    assert_eq!(after.assignments[0].state, AssignmentState::Interrupted);
    assert!(!after.task.recovery_available);
    assert_eq!(fs::read_to_string(path).unwrap(), "未提交的文件");
    assert_eq!(
        reload(&h, "dev", json!([target(&row)])).await[0]["error"]["code"],
        "stale_target"
    );
    assert_eq!(received(&log, "session/start").len(), 1);
    assert!(received(&log, "session/prompt").is_empty());
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn reload_curator_archive_error_preserves_private_data_and_requires_manual_reconciliation() {
    let h = memory::with_curator(
        json!([{"steps":[{"type":"message","text":"管理员私有记录"}]}]),
        "['global']",
    )
    .await;
    let o = &h.s.orchestrator;
    let response = call(
        &h,
        m::MEMORY_CURATOR_SEND,
        json!({"team":"demo","expected_session":null,
        "content":[{"type":"text","text":"检查档案"}]}),
    )
    .await;
    let old = SessionId::from(response["session"].as_str().unwrap());
    let cwd = o.router.get_session(&old).unwrap().cwd;
    fs::write(cwd.join("work"), "仍须核对").unwrap();
    let path = o.dirs.curator_conversation(&"demo".into(), &old);
    let bytes = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(text) = fs::read_to_string(&path)
                && text.contains("管理员私有记录")
                && o.router.turn_state(&old) == banzi::router::TurnState::Idle
            {
                break text;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let row = instances(&h, "memory_curator").await[0].clone();
    let settings = fs::read_to_string(file(&h)).unwrap();
    let without = settings.split("[memory_curator]").next().unwrap();
    let remove = || {
        o.save_config(
            me(),
            "teams/demo.toml".into(),
            Some(settings.clone()),
            without.into(),
            vec![],
        )
    };
    let busy = remove().await.unwrap_err().to_rpc();
    assert_eq!(busy.code, -32004);
    assert!(
        busy.data.unwrap()["blockers"]
            .to_string()
            .contains(old.as_str())
    );
    fs::write(&path, "档案不符").unwrap();
    let result = reload(&h, "memory_curator", json!([target(&row)])).await;
    assert_eq!(result[0]["status"], "start_failed", "{result}");
    assert_eq!(result[0]["error"]["code"], "archive_error");
    let status = call(&h, m::MEMORY_CURATOR_GET, json!({"team":"demo"})).await;
    assert!(
        status["session"].is_null() && status["archive_error"].is_string(),
        "{status}"
    );
    assert_eq!(instances(&h, "memory_curator").await, json!([]));
    assert!(!o.host.is_running(&old));
    assert_eq!(fs::read_to_string(cwd.join("work")).unwrap(), "仍须核对");
    assert_eq!(fs::read_to_string(&path).unwrap(), "档案不符");
    assert!(
        json!(o.router.events_after(&old, 0).unwrap())
            .to_string()
            .contains("管理员私有记录")
    );
    let new = || {
        rpc(
            &h,
            m::MEMORY_CURATOR_NEW,
            json!({"team":"demo","expected_session":null}),
        )
    };
    assert!(new().await.is_err());
    let archive = remove().await.unwrap_err().to_rpc();
    assert_eq!(archive.code, -32004);
    assert!(
        archive.data.unwrap()["blockers"]
            .to_string()
            .contains("写档错误")
    );
    assert!(
        rpc(&h, m::MEMORY_RECONCILE, json!({"team":"demo"}))
            .await
            .is_err()
    );
    fs::write(&path, &bytes).unwrap();
    call(&h, m::MEMORY_RECONCILE, json!({"team":"demo"})).await;
    assert_eq!(instances(&h, "memory_curator").await, json!([]));
    assert!(!cwd.exists());
    let fresh = new().await.unwrap();
    assert_ne!(fresh["session"], response["session"]);
    call(
        &h,
        m::MEMORY_CURATOR_CLOSE,
        json!({"team":"demo","expected_session":fresh["session"]}),
    )
    .await;
    remove().await.unwrap();
    assert!(o.reload_config().unwrap().broken_teams.is_empty());
    assert!(
        o.config
            .current()
            .team(&"demo".into())
            .unwrap()
            .memory_curator
            .is_none()
    );
}

#[tokio::test]
async fn models_are_scoped_to_the_saved_role_or_running_instance_and_not_a_draft() {
    let h = setup(json!([]), "read").await;
    let o = &h.s.orchestrator;
    let log = external(&h, "in_band", true);
    let project = fs::read_to_string(file(&h)).unwrap().replace(
        "id='dev'\nengine='fake'",
        "id='dev'\nengine='external'\noptions.catalog='one'",
    );
    let project = format!(
        "{project}\n[[members]]\nid='qa'\ndescription='测试员'\nengine='external'\noptions.catalog='two'\n"
    );
    apply(&h, &project);
    let view = preview(
        &h,
        json!({"team":"demo","member":"dev","scenario":"direct"}),
    )
    .unwrap();
    assert_eq!(view["issues"][0]["code"], "capability_unknown");
    assert_eq!(view["capabilities"]["tools"], json!([]));
    assert!(!log.exists());
    for p in [
        json!({"engine_name":"external","team":"demo"}),
        json!({"engine_name":"external","member":"dev"}),
        json!({"engine_name":"fake","team":"demo","member":"dev"}),
        json!({"engine_name":"external","auth_home":"."}),
        json!({"engine_name":"external","options":{"catalog":"draft"}}),
    ] {
        assert_eq!(
            rpc(&h, m::CONFIG_MODELS, p).await.unwrap_err().code(),
            -32602
        );
    }
    assert!(!log.exists());
    let models = |member: &str| {
        rpc(
            &h,
            m::CONFIG_MODELS,
            json!({"engine_name":"external","team":"demo","member":member}),
        )
    };
    assert_eq!(models("absent").await.unwrap_err().code(), -32003);
    let defaults = call(&h, m::CONFIG_MODELS, json!({"engine_name":"external"})).await;
    assert_eq!(defaults["models"][0]["id"], "default");
    assert_eq!(models("dev").await.unwrap()["models"][0]["id"], "one");
    assert_eq!(models("qa").await.unwrap()["models"][0]["id"], "two");
    let active = direct(&h).await;
    let current = || rpc(&h, m::SESSIONS_MODELS, json!({"session":active.id}));
    let update = project.replace("catalog='one'", "catalog='three'");
    fs::write(file(&h), &update).unwrap();
    assert_eq!(models("dev").await.unwrap()["models"][0]["id"], "three");
    assert_eq!(current().await.unwrap()["models"][0]["id"], "one");
    assert_eq!(instances(&h, "dev").await[0]["needs_reload"], false);
    apply(&h, &update);
    assert_eq!(instances(&h, "dev").await[0]["needs_reload"], true);
    assert_eq!(current().await.unwrap()["models"][0]["id"], "one");
    fs::write(file(&h), "name='demo'").unwrap();
    assert_eq!(models("dev").await.unwrap_err().code(), -32008);
    fs::write(file(&h), &update).unwrap();
    o.change_member_session(me(), active.id.clone(), false)
        .await
        .unwrap();
    assert_eq!(current().await.unwrap_err().code(), -32004);
}

#[tokio::test]
async fn direct_skill_channels_and_previews_match_the_adapter_without_leaking_external_options() {
    for (delivery, native, expected) in [
        ("none", false, json!(["preload"])),
        ("in_band", false, json!(["skill_read", "preload"])),
        ("relay", false, json!(["skill_read", "preload"])),
        (
            "in_band",
            true,
            json!(["skill_dirs", "skill_read", "preload"]),
        ),
    ] {
        let (h, _) = with_skills().await;
        let o = &h.s.orchestrator;
        let log = external(&h, delivery, native);
        let project = fs::read_to_string(file(&h))
            .unwrap()
            .replace(
                "id='dev'\nengine='fake'",
                "id='dev'\nengine='external'\noptions.private='只用于引擎'",
            )
            .replace(
                "skills=['repo/check']",
                "skills=['repo/check','repo/other']",
            );
        apply(&h, &project);
        o.refresh_skills("repo".into()).await.unwrap();
        let session = direct(&h).await;
        let starts = received(&log, "session/start");
        assert_eq!(starts.len(), 1);
        let spec = &starts[0];
        let view = preview(
            &h,
            json!({"team":"demo","member":"dev","scenario":"direct"}),
        )
        .unwrap();
        assert!(!view.to_string().contains("只用于引擎"));
        assert_eq!(spec["system_prompt"], view["system_prompt"]);
        assert!(
            !spec["system_prompt"]
                .as_str()
                .unwrap()
                .contains("已提交的入口 other")
        );
        assert_eq!(view["capabilities"]["skills"][0]["channels"], expected);
        assert_eq!(spec["tools"], view["capabilities"]["tools"]);
        assert_eq!(spec["deny_actions"], json!(["delegate"]));
        assert_eq!(
            spec["servers"].as_array().unwrap().is_empty(),
            delivery != "relay"
        );
        assert_eq!(
            spec["skill_dirs"].as_array().unwrap().len(),
            if native { 2 } else { 0 }
        );
        assert!(!spec["add_dirs"].to_string().contains("synced-skills"));
        let read =
            h.s.tools
                .call(&session.id, "skill_read", json!({"skill":"repo/other"}))
                .await;
        if delivery == "none" {
            assert_eq!(view["capabilities"]["skills"][1]["channels"], json!([]));
            assert!(
                view["issues"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["code"] == "skill_on_demand_unavailable")
            );
            assert!(read.is_err());
        } else {
            assert!(read.unwrap().to_string().contains("已提交的入口 other"));
        }
        assert!(received(&log, "session/prompt").is_empty());
        o.change_member_session(me(), session.id, false)
            .await
            .unwrap();
    }
}

async fn delivered(log: &Path, count: usize) -> Vec<Value> {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let entries = received(log, "session/prompt");
            if entries.len() >= count {
                return entries;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_tasks_pin_distinct_native_bundles_and_only_the_requested_session_reloads() {
    let (h, repo) = with_skills().await;
    let o = &h.s.orchestrator;
    let log = external(&h, "in_band", true);
    let project = fs::read_to_string(file(&h))
        .unwrap()
        .replace("id='dev'\nengine='fake'", "id='dev'\nengine='external'");
    let project = format!(
        "{project}\n[[members]]\nid='qa'\nengine='fake'\ndescription='独立验收'\nskills=['repo/other']\n"
    );
    apply(&h, &project);
    o.refresh_skills("repo".into()).await.unwrap();

    let a = create(&h, Driver::Me).await;
    let b = create(&h, Driver::Me).await;
    let c = create(&h, Driver::Me).await;
    let card = o.assign(me(), assign(&a)).await.unwrap().assignment;
    let first = delivered(&log, 1).await;
    let spec = received(&log, "session/start").remove(0);
    let view = preview(
        &h,
        json!({"team":"demo","member":"dev","scenario":"member","task":a,"assignment":card}),
    )
    .unwrap();
    assert_eq!(spec["system_prompt"], view["system_prompt"]);
    assert_eq!(spec["tools"], view["capabilities"]["tools"]);
    assert_eq!(
        first[0]["content"][0]["text"],
        view["first_message"]["text"]
    );
    assert_eq!(spec["skill_dirs"].as_array().unwrap().len(), 1);
    assert!(
        view["sections"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["source"] == "description")
    );
    let old_bundle = Path::new(spec["skill_dirs"][0].as_str().unwrap());
    assert!(
        first[0]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains(&fs::read_to_string(old_bundle.join("SKILL.md")).unwrap())
    );

    o.assign(me(), assign(&b)).await.unwrap();
    delivered(&log, 2).await;
    let mut other = assign(&c);
    other.member = "qa".into();
    o.assign(me(), other).await.unwrap();
    let initial = instances(&h, "dev").await;
    let old_a = SessionId::from(initial[0]["session"].as_str().unwrap());
    let old_b = SessionId::from(initial[1]["session"].as_str().unwrap());
    let before_c = instances(&h, "qa").await;
    assert_eq!(before_c[0]["needs_reload"], false);
    git::run_ok(&repo, &["commit", "--allow-empty", "-m", "Same content"])
        .await
        .unwrap();
    assert_eq!(
        o.refresh_skills("repo".into()).await.unwrap()["updated"],
        json!([])
    );
    assert_eq!(instances(&h, "dev").await[0]["needs_reload"], false);
    fs::write(repo.join("skills/check/refs/note.md"), "修订后的参考").unwrap();
    commit(&repo).await;
    o.refresh_skills("repo".into()).await.unwrap();
    let changed = instances(&h, "dev").await;
    assert!(
        changed
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["needs_reload"] == true)
    );
    assert_eq!(instances(&h, "qa").await[0]["needs_reload"], false);
    assert_eq!(
        reload(&h, "dev", json!([target(&initial[0])])).await[0]["error"]["code"],
        "stale_target"
    );
    assert!(o.host.is_running(&old_a));

    let new = replacement(&reload(&h, "dev", json!([target(&changed[0])])).await[0]);
    assert_ne!(new, old_a);
    let starts = received(&log, "session/start");
    assert_eq!(starts.len(), 3);
    assert!(starts[2]["resume"].is_null());
    assert_eq!(received(&log, "session/prompt").len(), 2);
    assert!(!old_bundle.exists());
    assert!(o.host.is_running(&old_b));
    for (id, index, text) in [(&old_b, 1, "甲乙丙"), (&new, 2, "修订后的参考")] {
        let path = Path::new(starts[index]["skill_dirs"][0].as_str().unwrap()).join("refs/note.md");
        assert_eq!(fs::read_to_string(path).unwrap(), text);
        let output =
            h.s.tools
                .call(
                    id,
                    "skill_read",
                    json!({"skill":"repo/check","path":"refs/note.md"}),
                )
                .await
                .unwrap();
        assert_eq!(output["content"], text);
    }
    let saved = instances(&h, "dev").await;
    assert_eq!(saved[0]["needs_reload"], true);
    assert_eq!(saved[1]["needs_reload"], false);

    fs::remove_dir_all(repo.join("skills/check")).unwrap();
    commit(&repo).await;
    let deleted = o.refresh_skills("repo".into()).await.unwrap();
    assert_eq!(deleted["removed"], json!(["repo/check"]));
    let missing = instances(&h, "dev").await;
    assert!(missing[0]["expected"].is_null());
    assert_eq!(missing[0]["issues"][0]["code"], "skill_missing");
    assert_eq!(
        reload(&h, "dev", json!([target(&saved[1])])).await[0]["status"],
        "rejected"
    );
    assert!(o.host.is_running(&new));
    assert_eq!(
        h.s.tools
            .call(
                &new,
                "skill_read",
                json!({"skill":"repo/check","path":"refs/note.md"})
            )
            .await
            .unwrap()["content"],
        "修订后的参考"
    );
    let clean = project.replace("['repo/check']", "[]");
    apply(&h, &clean);
    assert!(
        h.s.tools
            .call(&new, "skill_read", json!({"skill":"repo/check"}))
            .await
            .is_err()
    );
    let pending = instances(&h, "dev").await;
    let fresh = replacement(&reload(&h, "dev", json!([target(&pending[1])])).await[0]);
    assert!(o.host.is_running(&fresh));
    assert_eq!(received(&log, "session/start")[3]["skill_dirs"], json!([]));
    for task in [a, b, c] {
        o.cancel_task(me(), task, 1).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn batch_reload_rechecks_each_target_and_seals_unanswered_permissions() {
    let h = setup(
        json!([{"steps":[{"type":"permission","tool_name":"fake","input":{},
        "action":{"kind":"other"},"on_allow":[{"type":"message","text":"旧审批不能生效"}]}]}]),
        "read",
    )
    .await;
    let o = &h.s.orchestrator;
    let chat = direct(&h).await;
    let task = create(&h, Driver::Me).await;
    let card = o.assign(me(), assign(&task)).await.unwrap().assignment;
    wait(&h, &task, |tree| {
        tree.sessions
            .iter()
            .any(|s| s.turn == banzi::router::TurnState::WaitingForInput)
    })
    .await;
    let rows = instances(&h, "dev").await;
    assert_eq!(rows[0]["session"], chat.id.as_str());
    assert_eq!(rows[1]["task"], task.as_str());
    let old = SessionId::from(rows[1]["session"].as_str().unwrap());
    let permission = o
        .router
        .attention
        .open_items()
        .unwrap()
        .into_iter()
        .find(|n| n.kind == AttentionKind::Permission && n.session.as_ref() == Some(&old))
        .unwrap();
    let active = o
        .router
        .deliveries(&task)
        .unwrap()
        .into_iter()
        .find(|d| d.session_id == old && d.state == "in_flight")
        .unwrap();
    // 第一个目标已进入新轮次，第二个目标仍是用户确认过的分派。
    o.user_prompt(me(), chat.id.clone(), vec!["保留这次输入".into()])
        .await
        .unwrap();
    let payload = json!([target(&rows[0]), target(&rows[1])]);
    let result = reload(&h, "dev", payload.clone()).await;
    assert_eq!(result[0]["session"], chat.id.as_str());
    assert_eq!(result[0]["error"]["code"], "stale_target");
    assert!(o.host.is_running(&chat.id));
    let next = replacement(&result[1]);
    let settled = o
        .router
        .deliveries(&task)
        .unwrap()
        .into_iter()
        .find(|d| d.delivery_id == active.delivery_id)
        .unwrap();
    assert_eq!(settled.session_id, old);
    assert_eq!(settled.state, "uncertain");
    assert_eq!(settled.reason.as_deref(), Some("role_reloaded"));
    assert!(!settled.retry_allowed);
    let closed = o.router.attention.get(&permission.id).unwrap();
    assert_eq!(
        serde_json::to_value(closed.resolution).unwrap()["reason"],
        "session_ended"
    );
    assert!(
        o.answer_attention(
            me(),
            permission.id,
            Answer {
                option: Some("allow".into()),
                text: None,
                updated_input: None
            }
        )
        .await
        .is_err()
    );
    let late = o
        .report(
            Caller::Member {
                task: task.clone(),
                session: old,
                assignment: card,
            },
            ReportParams {
                request_id: None,
                status: ReportStatus::Done,
                summary: "旧报告".into(),
                result: Value::Null,
                artifacts: vec![],
            },
        )
        .await;
    assert!(late.is_err());
    assert_eq!(
        tree(&h, &task).await.assignments[0].state,
        AssignmentState::Interrupted
    );
    let repeat = reload(&h, "dev", payload).await;
    assert!(
        repeat
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["error"]["code"] == "stale_target")
    );
    assert!(o.host.is_running(&next));
    assert_eq!(o.router.get_session(&next).unwrap().last_seq, 0);
    o.cancel_task(me(), task, 1).await.unwrap();
    o.change_member_session(me(), chat.id, false).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_assignments_filter_preload_and_skill_reads_by_the_current_grant() {
    let (h, _) = with_skills().await;
    let o = &h.s.orchestrator;
    let log = external(&h, "in_band", true);
    let project = fs::read_to_string(file(&h))
        .unwrap()
        .replace("id='dev'\nengine='fake'", "id='dev'\nengine='external'");
    apply(&h, &project);
    o.refresh_skills("repo".into()).await.unwrap();
    let task = create(&h, Driver::Me).await;
    let mut pinned = None;
    for (turn, settings, enabled) in [
        (1, project.clone(), true),
        (
            2,
            project.replace("preload=['repo/check']", "preload=[]"),
            true,
        ),
        (3, project.replace("['repo/check']", "[]"), false),
    ] {
        apply(&h, &settings);
        let mut params = assign(&task);
        params.brief = format!("第 {turn} 次验收");
        let card = o.assign(me(), params).await.unwrap().assignment;
        let entries = delivered(&log, turn).await;
        let text = entries[turn - 1]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(&format!("第 {turn} 次验收")));
        assert_eq!(text.contains("已提交的入口 check"), turn == 1, "{text}");
        let running = instances(&h, "dev").await;
        let session = SessionId::from(running[0]["session"].as_str().unwrap());
        assert_eq!(pinned.get_or_insert(session.clone()), &session);
        assert_eq!(running[0]["needs_reload"], turn != 1);
        let result =
            h.s.tools
                .call(&session, "skill_read", json!({"skill":"repo/check"}))
                .await;
        assert_eq!(result.is_ok(), enabled, "{result:?}");
        wait(&h, &task, |t| {
            t.sessions
                .iter()
                .any(|s| s.id == session && s.turn == banzi::router::TurnState::Idle)
        })
        .await;
        o.report(
            Caller::Member {
                task: task.clone(),
                session,
                assignment: card,
            },
            ReportParams {
                request_id: None,
                status: ReportStatus::Done,
                summary: "完成检查".into(),
                result: Value::Null,
                artifacts: vec![],
            },
        )
        .await
        .unwrap();
    }
    assert_eq!(received(&log, "session/start").len(), 1);
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lead_and_curator_keep_their_position_limits_with_native_skills_and_tool_relay() {
    let (h, _) = with_skills().await;
    let o = &h.s.orchestrator;
    let log = external(&h, "relay", true);
    let project = fs::read_to_string(file(&h)).unwrap().replace(
        "[superagent]\nengine='fake'",
        r#"[superagent]
engine='external'
skills=['repo/other']
preload=['repo/other']
system_prompt='仅按任务说明派卡'
[memory_curator]
engine='external'
system_prompt='整理本组资料'"#,
    );
    apply(&h, &project);
    o.refresh_skills("repo".into()).await.unwrap();
    let task = create(&h, Driver::Superagent).await;
    let first = delivered(&log, 1).await;
    let admin = call(
        &h,
        m::MEMORY_CURATOR_NEW,
        json!({"team":"demo","expected_session":null}),
    )
    .await;
    let starts = received(&log, "session/start");
    assert_eq!(starts.len(), 2);
    let lead = preview(
        &h,
        json!({"team":"demo","member":"superagent","scenario":"superagent","task":task}),
    )
    .unwrap();
    let curator = preview(
        &h,
        json!({"team":"demo","member":"memory_curator","scenario":"memory_curator"}),
    )
    .unwrap();
    for (spec, view) in [(&starts[0], &lead), (&starts[1], &curator)] {
        assert_eq!(spec["system_prompt"], view["system_prompt"]);
        assert_eq!(spec["add_dirs"], json!([]));
        assert_eq!(
            spec["deny_actions"],
            json!(["read", "edit", "execute", "delegate"])
        );
        assert_eq!(spec["tools"], view["capabilities"]["tools"]);
        assert_eq!(spec["servers"].as_array().unwrap().len(), 1);
        assert_eq!(view["capabilities"]["mcp"], json!([]));
    }
    assert_eq!(starts[0]["skill_dirs"].as_array().unwrap().len(), 1);
    assert!(
        starts[0]["skill_dirs"][0]
            .as_str()
            .unwrap()
            .ends_with("/other")
    );
    assert!(
        starts[0]["tools"]
            .as_array()
            .unwrap()
            .contains(&json!("skill_read"))
    );
    assert_eq!(
        first[0]["content"][0]["text"],
        lead["first_message"]["text"]
    );
    assert!(
        lead["first_message"]["text"]
            .as_str()
            .unwrap()
            .contains("已提交的入口 other")
    );
    assert!(
        !lead["first_message"]["text"]
            .as_str()
            .unwrap()
            .contains("已提交的入口 check")
    );
    assert_eq!(starts[1]["skill_dirs"], json!([]));
    assert!(
        !starts[1]["tools"]
            .as_array()
            .unwrap()
            .contains(&json!("skill_read"))
    );
    assert!(curator["first_message"].is_null());
    call(
        &h,
        m::MEMORY_CURATOR_CLOSE,
        json!({"team":"demo","expected_session":admin["session"]}),
    )
    .await;
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn paused_cards_and_reference_steps_prevent_removal_without_a_running_member() {
    let h = setup(json!([{"steps":[{"type":"wait"}]}]), "read").await;
    let o = &h.s.orchestrator;
    let old = fs::read_to_string(file(&h)).unwrap();
    let removed = old.split("[[members]]").next().unwrap();
    let task = create(&h, Driver::Me).await;
    let revision = tree(&h, &task).await.board.revision;
    o.control_card(
        me(),
        serde_json::from_value(json!({"task":task,"revision":revision,"action":"pause"})).unwrap(),
    )
    .await
    .unwrap();
    let card = o.assign(me(), assign(&task)).await.unwrap();
    let panel = tree(&h, &task).await;
    assert!(panel.board.paused && panel.assignments[0].session.is_none());
    assert_eq!(instances(&h, "dev").await, json!([]));
    let save = || {
        o.save_config(
            me(),
            "teams/demo.toml".into(),
            Some(old.clone()),
            removed.into(),
            vec![],
        )
    };
    let blocked = save().await.unwrap_err().to_rpc();
    assert_eq!(blocked.code, -32004);
    let blockers = blocked.data.unwrap()["blockers"].to_string();
    assert!(blockers.contains(card.assignment.as_str()) && blockers.contains(task.as_str()));
    assert_eq!(fs::read_to_string(file(&h)).unwrap(), old);
    fs::write(file(&h), removed).unwrap();
    let failed = o.reload_config().unwrap();
    assert!(failed.ok && failed.broken_teams.len() == 1);
    assert!(o.config.current().team(&"demo".into()).is_err());
    assert_eq!(
        tree(&h, &task).await.assignments[0].state,
        AssignmentState::Queued
    );
    apply(&h, &old);
    o.cancel_assignment(
        me(),
        AssignmentRef {
            assignment: card.assignment,
        },
    )
    .await
    .unwrap();
    let templates = o.dirs.team_templates_dir(&"demo".into());
    fs::create_dir_all(&templates).unwrap();
    let tpl = templates.join("review.toml");
    let base = "id='review'\ntitle='检查'\nprompt='核对材料'\n";
    fs::write(
        &tpl,
        format!("{base}reference_flow=[{{member='dev',brief='验收'}}]\n"),
    )
    .unwrap();
    let blocked = save().await.unwrap_err().to_rpc();
    assert_eq!(blocked.code, -32004);
    assert!(
        blocked.data.unwrap()["blockers"]
            .to_string()
            .contains("review")
    );
    fs::write(&tpl, base).unwrap();
    save().await.unwrap();
    assert!(o.reload_config().unwrap().broken_teams.is_empty());
    assert!(o.assign(me(), assign(&task)).await.is_err());
    assert_eq!(
        tree(&h, &task).await.assignments[0].state,
        AssignmentState::Cancelled
    );
    o.cancel_task(me(), task, 1).await.unwrap();
}

#[tokio::test]
async fn skill_refresh_accepts_a_linked_worktree_and_a_later_mounted_bare_repo() {
    let (h, repo) = with_skills().await;
    let o = &h.s.orchestrator;
    let linked = repo.with_file_name("linked library");
    let bare = repo.with_file_name("bare.git");
    git::run_ok(
        &repo,
        &["worktree", "add", "--detach", linked.to_str().unwrap()],
    )
    .await
    .unwrap();
    let url = format!("file://{}", linked.display()).replace(' ', "%20");
    let global = fs::read_to_string(o.dirs.global_config()).unwrap();
    fs::write(
        o.dirs.global_config(),
        format!(
            "{global}\n[skill_sources.linked]\nurl={url:?}\n[skill_sources.bare]\nurl={bare:?}\n"
        ),
    )
    .unwrap();
    apply(&h, &fs::read_to_string(file(&h)).unwrap());
    let source = o.refresh_skills("repo".into()).await.unwrap();
    assert!(source["commit"].is_string(), "{source}");
    // 登记时尚未挂载的裸仓库在首次刷新时必须重新检查。
    git::run_ok(&repo, &["clone", "--bare", ".", bare.to_str().unwrap()])
        .await
        .unwrap();
    for name in ["linked", "bare"] {
        let result = o.refresh_skills(name.into()).await.unwrap();
        assert_eq!(result["commit"], source["commit"], "{result}");
        assert_eq!(
            result["added"],
            json!([format!("{name}/check"), format!("{name}/other")]),
        );
    }
}

#[tokio::test]
async fn skill_refresh_checks_the_local_repository_again_and_retains_the_snapshot() {
    let (h, repo) = with_skills().await;
    let o = &h.s.orchestrator;
    let first = o.refresh_skills("repo".into()).await.unwrap();
    assert!(first["commit"].is_string(), "{first}");
    let moved = repo.with_file_name("library-moved");
    fs::rename(&repo, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &repo).unwrap();
    let result = o.refresh_skills("repo".into()).await.unwrap();
    assert_eq!(result["error"]["code"], "fetch_failed");
    assert_eq!(result["commit"], first["commit"]);
    assert_eq!(result["affected"], json!([]));
    assert_eq!(
        o.skill_catalog(None, None).await.unwrap()["sources"][0]["commit"],
        first["commit"]
    );
}

#[tokio::test]
async fn curator_retirement_commits_before_cleanup_and_can_finish_after_interruption() {
    let h = memory::with_curator(json!([{"steps":[]}]), "['global']").await;
    let o = &h.s.orchestrator;
    let new = || {
        rpc(
            &h,
            m::MEMORY_CURATOR_NEW,
            json!({"team":"demo","expected_session":null}),
        )
    };
    let session = new().await.unwrap();
    let sid = SessionId::from(session["session"].as_str().unwrap());
    let seq = banzi::store::seq_of(sid.as_str());
    let cwd = o.router.get_session(&sid).unwrap().cwd;
    fs::write(cwd.join("work"), "管理员工作文件").unwrap();
    let state = || {
        o.store
            .conn()
            .query_row(
                "SELECT retired,error IS NOT NULL FROM conversation_archives WHERE session_id=?",
                [seq],
                |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?)),
            )
            .unwrap()
    };
    let reconcile = || rpc(&h, m::MEMORY_RECONCILE, json!({"team":"demo"}));
    // 延迟外键只在提交时失败，覆盖事务内全部写入成功但未能提交的路径。
    o.store.conn().execute_batch(
        "CREATE TEMP TABLE retire_guard(id INTEGER PRIMARY KEY);
         CREATE TEMP TABLE retire_checks(id INTEGER REFERENCES retire_guard(id) DEFERRABLE INITIALLY DEFERRED);
         CREATE TEMP TRIGGER refuse_retire AFTER UPDATE OF retired ON conversation_archives
         WHEN NEW.retired BEGIN INSERT INTO retire_checks VALUES(NEW.session_id); END;"
    ).unwrap();
    assert!(
        rpc(
            &h,
            m::MEMORY_CURATOR_CLOSE,
            json!({"team":"demo","expected_session":sid})
        )
        .await
        .is_err()
    );
    assert_eq!(state(), (false, true));
    assert_eq!(
        fs::read_to_string(cwd.join("work")).unwrap(),
        "管理员工作文件"
    );
    assert!(new().await.is_err());
    // 第二次让封存提交成功，模拟目录已经清理但还没清掉待核对状态。
    o.store
        .conn()
        .execute_batch(
            "DROP TRIGGER refuse_retire;
         CREATE TEMP TRIGGER refuse_cleanup BEFORE UPDATE OF cwd ON sessions
         WHEN NEW.cwd='' BEGIN SELECT RAISE(ABORT,'cleanup interrupted'); END;",
        )
        .unwrap();
    assert!(reconcile().await.is_err());
    assert_eq!(state(), (true, true));
    assert!(!cwd.exists());
    assert!(new().await.is_err());
    o.store
        .conn()
        .execute_batch("DROP TRIGGER refuse_cleanup")
        .unwrap();
    let path = o.dirs.curator_conversation(&"demo".into(), &sid);
    let original = fs::read(&path).unwrap();
    fs::write(&path, "档案已变化").unwrap();
    assert!(reconcile().await.is_err());
    assert_eq!(state(), (true, true));
    fs::write(&path, original).unwrap();
    reconcile().await.unwrap();
    assert_eq!(state(), (true, false));
    assert!(
        o.router
            .get_session(&sid)
            .unwrap()
            .cwd
            .as_os_str()
            .is_empty()
    );
    assert!(!o.host.is_running(&sid));
}

#[tokio::test]
async fn failed_session_registration_rolls_back_and_shuts_down_the_started_engine() {
    let h = setup(json!([{"steps":[]}]), "read").await;
    let o = &h.s.orchestrator;
    let log = external(&h, "in_band", true);
    let project = fs::read_to_string(file(&h))
        .unwrap()
        .replace("id='dev'\nengine='fake'", "id='dev'\nengine='external'");
    apply(&h, &project);
    for (index, action) in ["IGNORE", "ABORT,'registration failed'"].iter().enumerate() {
        o.store
            .conn()
            .execute_batch(&format!(
                "CREATE TEMP TRIGGER refuse_registration BEFORE UPDATE OF generation ON sessions
             BEGIN SELECT RAISE({action}); END;"
            ))
            .unwrap();
        let result = o
            .create_session(
                me(),
                CreateSessionParams {
                    team: "demo".into(),
                    member: "dev".into(),
                    workdir: None,
                    title: None,
                },
            )
            .await;
        assert!(matches!(result, Err(banzi::Error::Sqlite(_))), "{result:?}");
        assert_eq!(o.host.running_count(), 0);
        let count: i64 = o
            .store
            .conn()
            .query_row("SELECT count(*) FROM instances", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
        let starts = received(&log, "session/start");
        assert_eq!(starts.len(), index + 1);
        let pid = &starts[index]["pid"];
        assert!(pid.is_number());
        assert!(
            received(&log, "shutdown")
                .iter()
                .any(|entry| &entry["pid"] == pid)
        );
        o.store
            .conn()
            .execute_batch("DROP TRIGGER refuse_registration")
            .unwrap();
    }
}

#[tokio::test]
async fn failed_direct_archive_is_reported_before_launching_a_replacement() {
    let h = setup(json!([{"steps":[]}]), "read").await;
    let o = &h.s.orchestrator;
    let old = direct(&h).await;
    let row = instances(&h, "dev").await[0].clone();
    let archive = o.dirs.direct_conversation(&old.id);
    fs::create_dir_all(archive.parent().unwrap()).unwrap();
    fs::write(&archive, "需要核对").unwrap();
    fs::write(old.cwd.join("notes"), "工作记录").unwrap();
    let result = reload(&h, "dev", json!([target(&row)])).await;
    assert_eq!(result[0]["status"], "start_failed", "{result}");
    assert_eq!(result[0]["error"]["code"], "archive_error");
    assert!(
        result[0]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("直接对话")
    );
    assert!(result[0].get("new_session").is_none());
    assert_eq!(o.host.running_count(), 0);
    assert_eq!(fs::read_to_string(&archive).unwrap(), "需要核对");
    assert_eq!(
        fs::read_to_string(old.cwd.join("notes")).unwrap(),
        "工作记录"
    );

    let (responder, answer) = tokio::sync::oneshot::channel();
    o.authorize(
        &old.id,
        banzi::event::PermissionRequest {
            action: banzi::event::ToolAction::Execute {
                command: "echo test".into(),
            },
            tool_name: "test".into(),
            input: json!({}),
            tool_call_id: None,
            proposed_diff: vec![],
            responder,
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        answer.await.unwrap(),
        banzi::event::PermissionDecision::Deny { .. }
    ));
}

#[tokio::test]
async fn reload_rechecks_selected_sources_after_async_preflight() {
    let (h, repo) = with_skills().await;
    let o = &h.s.orchestrator;
    let log = external(&h, "in_band", true);
    let global = fs::read_to_string(o.dirs.global_config()).unwrap();
    fs::write(
        o.dirs.global_config(),
        format!("{global}\n[skill_sources.extra]\nurl={repo:?}\n"),
    )
    .unwrap();
    let original = fs::read_to_string(file(&h)).unwrap();
    apply(&h, &original);
    for name in ["repo", "extra"] {
        let result = o.refresh_skills(name.into()).await.unwrap();
        assert!(result["commit"].is_string(), "{result}");
    }
    let old = direct(&h).await;
    let requested = original.replace("id='dev'\nengine='fake'", "id='dev'\nengine='external'");
    apply(&h, &requested);
    let row = instances(&h, "dev").await[0].clone();
    let params =
        serde_json::from_value(json!({"team":"demo","member":"dev","targets":[target(&row)]}))
            .unwrap();
    // 外置测试引擎首次异步握手时让出执行权，配置在获取来源锁之前切换。
    let mut replacing = Box::pin(o.reload_roles(me(), params));
    assert!(futures_util::poll!(&mut replacing).is_pending());
    apply(
        &h,
        &requested.replace(
            "skills=['repo/check']",
            "skills=['repo/check','extra/other']",
        ),
    );
    let result = replacing.await.unwrap();
    assert!(!received(&log, "initialize").is_empty());
    assert_eq!(result[0]["error"]["code"], "stale_target", "{result}");
    assert!(o.host.is_running(&old.id));
    assert!(received(&log, "session/start").is_empty());
    assert_ne!(instances(&h, "dev").await[0]["expected"], row["expected"]);
}
