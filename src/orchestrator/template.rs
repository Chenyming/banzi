//! 任务模板(R-TASK-8、16、17;方案 4.9;阶段 2b)。
//!
//! 模板保存成员范围、带参数的提示词和供用户参考的分工示例。
use crate::config::TemplateConfig;
use crate::error::{Error, Result};
use crate::ids::TaskId;
use crate::store::Store;
use std::collections::BTreeMap;
use std::path::Path;

/// 用参数渲染模板的提示词。`{名字}` 占位必须都有对应参数,否则报错并列出缺少的。
pub fn render_prompt(template: &TemplateConfig, args: &BTreeMap<String, String>) -> Result<String> {
    let mut rest = template.prompt.as_str();
    let mut text = String::new();
    let mut missing = Vec::new();
    while let Some(i) = rest.find('{') {
        if let Some(prefix) = rest[..i].strip_suffix(crate::memory::reference::PREFIX)
            && let Some((n, _)) = crate::memory::reference::braced(&rest[prefix.len()..])
        {
            text.push_str(&rest[..prefix.len() + n]);
            rest = &rest[prefix.len() + n..];
            continue;
        }
        text.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find('}') else { break };
        let name = &rest[1..end];
        if let Some(value) = args.get(name) {
            text.push_str(value);
        } else if name.is_empty() || name.contains(char::is_whitespace) {
            text.push_str(&rest[..=end]);
        } else {
            missing.push(name);
        }
        rest = &rest[end + 1..];
    }
    text.push_str(rest);
    if missing.is_empty() {
        Ok(text)
    } else {
        Err(Error::InvalidParams(format!(
            "模板 {} 缺少参数:{}",
            template.id,
            missing.join("、")
        )))
    }
}

/// 从任务生成模板草案。只保存可供参考的分工，不复制委派参数、来源关系或执行顺序约束。
pub fn save_from_task(
    _store: &Store,
    _task: &TaskId,
    _id: &str,
    _out_dir: &Path,
) -> Result<String> {
    use std::io::Write;
    if _id.is_empty()
        || !_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(Error::InvalidParams(
            "模板名只允许字母、数字、短横线和下划线".into(),
        ));
    }
    let conn = _store.conn();
    let seq = super::db::id(_task.as_str(), "t_")?;
    let (title, prompt, driver, max_turns, max_cards, hint_dispatch): (
        String,
        String,
        String,
        u32,
        u32,
        bool,
    ) = conn.query_row(
        "SELECT title,prompt,driver,max_turns,max_cards,hint_dispatch FROM tasks WHERE id=?",
        [seq],
        |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        },
    )?;
    let mut template = TemplateConfig {
        memory: conn
            .query_row("SELECT memory FROM tasks WHERE id=?", [seq], |r| {
                r.get::<_, Option<String>>(0)
            })?
            .map(|s| serde_json::from_str(&s))
            .transpose()?,
        id: _id.into(),
        max_turns: Some(max_turns),
        max_cards: Some(max_cards),
        hint_dispatch: Some(hint_dispatch),
        title,
        prompt,
        driver: Some(driver),
        members: vec![],
        reference_flow: vec![],
    };
    let mut stmt =
        conn.prepare("SELECT member,params FROM assignments WHERE task_id=? ORDER BY id")?;
    let rows = stmt.query_map([seq], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (member, params) = row?;
        let p: super::ops::AssignParams = serde_json::from_str(&params)?;
        if !template.members.contains(&member) {
            template.members.push(member.clone());
        }
        let mut brief = p.brief;
        if let Some(done) = p.done_criteria {
            brief.push_str(&format!("\n完成标准:{done}"));
        }
        template
            .reference_flow
            .push(crate::config::FlowStep { member, brief });
    }
    std::fs::create_dir_all(_out_dir)?;
    let path = _out_dir.join(format!("{_id}.toml"));
    let text = toml::to_string_pretty(&template).map_err(|e| Error::Other(e.into()))?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_and_reports_missing_arguments() {
        let template = TemplateConfig {
            memory: None,
            id: "release-check".into(),
            max_turns: None,
            max_cards: None,
            hint_dispatch: None,
            title: "发版前检查".into(),
            driver: None,
            members: vec![],
            prompt: "检查 {版本} 相对上一个 tag 的改动".into(),
            reference_flow: vec![],
        };
        let args = BTreeMap::from([("版本".to_owned(), "v0.2".to_owned())]);
        assert_eq!(
            render_prompt(&template, &args).unwrap(),
            "检查 v0.2 相对上一个 tag 的改动"
        );
        assert!(render_prompt(&template, &BTreeMap::new()).is_err());
        let template = TemplateConfig {
            prompt: "{版本} @memory:{版本} @memory:{x/文 档}".into(),
            ..template
        };
        assert_eq!(
            render_prompt(&template, &args).unwrap(),
            "v0.2 @memory:{版本} @memory:{x/文 档}"
        );
    }
}
