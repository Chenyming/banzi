//! 配置文件编辑服务。只处理配置目录中的文件、TOML 文档和写入锁。

mod document;
mod files;

use crate::config::{GlobalConfig, TeamConfig, TemplateConfig};
use crate::error::Result;
use crate::paths::Dirs;
use serde_json::{Value, json};

pub use document::Change;
pub use files::{Catalog, check, index, read, save};

/// 取得配置目录的跨进程写入锁。配置保存和 Skill 配置迁移必须共用这把锁。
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
    let text = document::render(text, changes)?;
    files::save(dirs, file, previous, &text)?;
    let mut reply = document::preview(text);
    reply["check"] = files::check(dirs);
    Ok(reply)
}
