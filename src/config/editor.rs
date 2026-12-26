//! 配置文件编辑服务。只处理配置目录中的文件、TOML 文档和写入锁。

mod document;
mod files;

use crate::config::{GlobalConfig, TeamConfig, TemplateConfig};
use crate::error::Result;
use crate::paths::Dirs;
use serde_json::{Value, json};

pub use document::Change;
pub use files::{Catalog, check, index, read, save};

/// 取得配置目录的跨进程写入锁。在线和离线编辑、可信模型查询共用这把锁。
pub fn lock(dirs: &Dirs) -> Result<std::fs::File> {
    files::lock(dirs)
}

pub fn schema() -> Value {
    json!({
        "global": schemars::schema_for!(GlobalConfig),
        "team": schemars::schema_for!(TeamConfig),
        "template": schemars::schema_for!(TemplateConfig)
    })
}

pub fn render(text: &str, changes: Vec<Change>) -> Result<Value> {
    Ok(document::preview(document::render(text, changes)?))
}

pub fn save_rendered(
    dirs: &Dirs,
    file: &str,
    previous: Option<&str>,
    text: &str,
    changes: Vec<Change>,
) -> Result<Value> {
    save_rendered_checked(dirs, file, previous, text, changes, |_, _| Ok(()))
}

pub(crate) fn save_rendered_checked(
    dirs: &Dirs,
    file: &str,
    previous: Option<&str>,
    text: &str,
    changes: Vec<Change>,
    check_team: impl FnOnce(Option<&TeamConfig>, &TeamConfig) -> Result<()>,
) -> Result<Value> {
    let text = document::render(text, changes)?;
    files::save_checked(dirs, file, previous, &text, check_team)?;
    let mut reply = document::preview(text);
    reply["check"] = files::check(dirs);
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SessionPolicy;

    #[test]
    fn session_policy_can_be_saved_for_one_member_without_rewriting_other_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: tmp.path().join("config"),
            data: tmp.path().join("data"),
        };
        save(
            &dirs,
            "config.toml",
            None,
            "[engines.fake]\nadapter='fake'\n",
        )
        .unwrap();
        let file = "teams/demo.toml";
        let original = "name='demo'\nrepo.url='./fixture'\nsuperagent.engine='fake'\n\
            [[members]]\nid='reader'\nengine='fake'\ndescription='阅读' # 保留注释\n\
            [[members]]\nid='fetch'\nengine='fake'\ndescription='下载'\n";
        save(&dirs, file, None, original).unwrap();
        let set = |text: &str, policy: &str| {
            let changes = json!([{"path":["members",1,"session_policy"],"literal":json!(policy).to_string()}]);
            save_rendered(
                &dirs,
                file,
                Some(text),
                text,
                serde_json::from_value(changes).unwrap(),
            )
        };
        let saved = set(original, "per_assignment").unwrap();
        let text = saved["text"].as_str().unwrap();
        assert_eq!(
            text,
            format!("{original}session_policy = \"per_assignment\"\n")
        );
        let team: TeamConfig = toml::from_str(text).unwrap();
        assert_eq!(team.members[0].session_policy, SessionPolicy::Persistent);
        assert_eq!(team.members[1].session_policy, SessionPolicy::PerAssignment);
        assert!(set(text, "per_turn").is_err());
        assert!(set(original, "persistent").is_err());
        assert_eq!(read(&dirs, file).unwrap()["text"], text);
        let restored = set(text, "persistent").unwrap();
        assert_eq!(
            restored["data"]["members"][1]["session_policy"],
            "persistent"
        );
    }

    #[test]
    fn editing_new_programs_keeps_hook_order_and_nested_environments() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: tmp.path().join("config"),
            data: tmp.path().join("data"),
        };
        save(
            &dirs,
            "config.toml",
            None,
            "[engines.test]\nadapter='fake'\n",
        )
        .unwrap();
        let file = "teams/demo.toml";
        let initial = "name='demo'\nrepo.url='./repo'\nsuperagent.engine='test'\n[[members]]\nid='dev'\nengine='test'\ndescription='开发' # 保留\n";
        save(&dirs, file, None, initial).unwrap();
        let changes = json!([
            {"path":["hooks",0],"literal":r#"{ "name" = "", "trigger" = "before_assignment_done", "program" = "" }"#},
            {"path":["hooks",0,"name"],"literal":"'verify'"},
            {"path":["hooks",0,"program"],"literal":"'verify-files'"},
            {"path":["hooks",0,"args"],"literal":"[\"附件 {ctx.shared}\\n{ctx.assignment_id}\", \"\"]"},
            {"path":["hooks",0,"env","DEST"],"literal":"'{ctx.shared}/{ctx.assignment_id}'"},
            {"path":["hooks",1],"literal":"{name='prepare',trigger='before_assignment_start',program='make-dir'}"},
            {"path":["members",0,"env","APP_CACHE"],"literal":"'{ctx.cache}/files'"},
            {"path":["members",0,"hooks"],"literal":"['prepare','verify']"},
            {"path":["superagent","env","LANG"],"literal":"'zh_CN.UTF-8'"}
        ]);
        let saved = save_rendered(
            &dirs,
            file,
            Some(initial),
            initial,
            serde_json::from_value(changes).unwrap(),
        )
        .unwrap();
        let text = saved["text"].as_str().unwrap();
        assert!(text.contains("# 保留"));
        let team: TeamConfig = toml::from_str(text).unwrap();
        assert_eq!(team.members[0].hooks, ["prepare", "verify"]);
        assert_eq!(team.members[0].role.env["APP_CACHE"], "{ctx.cache}/files");
        assert_eq!(team.superagent.role.env["LANG"], "zh_CN.UTF-8");
        assert_eq!(
            team.hooks[0].run.env["DEST"],
            "{ctx.shared}/{ctx.assignment_id}"
        );
        assert_eq!(
            team.hooks[0].run.args,
            ["附件 {ctx.shared}\n{ctx.assignment_id}", ""]
        );
        let bad = json!([{"path":["members",0,"env","HOME"],"literal":"'bad'"}]);
        assert!(
            save_rendered(
                &dirs,
                file,
                Some(text),
                text,
                serde_json::from_value(bad).unwrap()
            )
            .is_err()
        );
        assert_eq!(read(&dirs, file).unwrap()["text"], text);
    }

    #[test]
    fn schema_matches_project_roles_and_position_boundaries() {
        let schema = schema();
        let team = jsonschema::validator_for(&schema["team"]).unwrap();
        let example = json!({
            "name":"demo", "repo":{"url":"repo"},
            "tools":[{"name":"list","description":"列出","program":"ls","args":["-l"]}],
            "hooks":[{"name":"check","trigger":"before_assignment_done","program":"true"}],
            "superagent":{"engine":"echo","skills":["shared/test"]},
            "members":[{"engine":"echo","id":"reader","description":"阅读资料","mcp":["notes"],"hooks":["check"],"env":{"LANG":"C"}}],
            "memory_curator":{"engine":"echo","memory_blocks":[]}
        });
        assert!(team.is_valid(&example));
        assert!(serde_json::from_value::<TeamConfig>(example.clone()).is_ok());
        for (path, policy, valid) in [
            ("/members/0", "persistent", true),
            ("/members/0", "per_assignment", true),
            ("/members/0", "per_turn", false),
            ("/superagent", "per_assignment", false),
            ("/memory_curator", "per_assignment", false),
        ] {
            let mut candidate = example.clone();
            candidate.pointer_mut(path).unwrap()["session_policy"] = json!(policy);
            assert_eq!(team.is_valid(&candidate), valid, "{candidate}");
            assert_eq!(
                serde_json::from_value::<TeamConfig>(candidate).is_ok(),
                valid
            );
        }
        for pointer in ["/repo", "/superagent", "/members/0", "/memory_curator"] {
            let mut bad = example.clone();
            let (field, value) = match pointer {
                "/repo" => ("setup_hook", json!("x")),
                "/superagent" => ("mcp", json!(["notes"])),
                "/members/0" => ("agent", json!("reader")),
                _ => ("skills", json!(["shared/test"])),
            };
            bad.pointer_mut(pointer).unwrap()[field] = value;
            assert!(!team.is_valid(&bad), "{bad}");
            assert!(serde_json::from_value::<TeamConfig>(bad).is_err());
        }
        let global = jsonschema::validator_for(&schema["global"]).unwrap();
        assert!(global.is_valid(&json!({})));
        assert!(!global.is_valid(&json!({"agents":{"reader":{"engine":"echo"}}})));
    }
}
