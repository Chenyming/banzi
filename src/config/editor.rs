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

    #[test]
    fn schema_matches_project_roles_and_position_boundaries() {
        let schema = schema();
        let team = jsonschema::validator_for(&schema["team"]).unwrap();
        let example = json!({
            "name":"demo", "repo":{"url":"repo","commands":{"check":"cargo check"}},
            "superagent":{"engine":"echo","skills":["shared/test"]},
            "members":[{"engine":"echo","id":"reader","description":"阅读资料","mcp":["notes"]}],
            "memory_curator":{"engine":"echo","memory_blocks":[]}
        });
        assert!(team.is_valid(&example));
        assert!(serde_json::from_value::<TeamConfig>(example.clone()).is_ok());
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
