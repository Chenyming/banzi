//! 任务模板(R-TASK-8、16、17;方案 4.9;阶段 2b)。
//!
//! 模板 = 成员范围 + 带参数的提示词 + 可选的参考流程。`reference_flow` 是给 superagent 的
//! **参考**,不是系统执行的脚本(“不做工作流语言”);渲染见 `prompts::superagent_first_prompt`。

use crate::config::{FlowRequest, FlowStep, TemplateConfig};
use crate::error::{Error, Result};
use crate::ids::TaskId;
use crate::store::Store;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

/// 用参数渲染模板的提示词。`{名字}` 占位必须都有对应参数,否则报错并列出缺少的。
pub fn render_prompt(template: &TemplateConfig, args: &BTreeMap<String, String>) -> Result<String> {
    let mut text = template.prompt.clone();
    for (name, value) in args {
        text = text.replace(&format!("{{{name}}}"), value);
    }
    let missing: Vec<&str> = text
        .split('{')
        .skip(1)
        .filter_map(|rest| rest.split_once('}').map(|(name, _)| name))
        .filter(|name| !name.is_empty() && !name.contains(char::is_whitespace))
        .collect();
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

/// `tasks save-template <任务> --id <模板名>`(方案 4.9):
/// 1. 从事件表取出该任务的分派序列(`AssignmentCreated` 的 data 里有 params 原文):
///    成员、说明、完成标准、续接关系、使用的工具、合并顺序;
/// 2. 把说明中明显与任务相关的具体值(版本号、路径、分支名)替换为 `{参数}` 占位,其余留给我手改;
/// 3. 写到 `<配置目录>/teams/<项目组>.templates.d/<模板名>.toml`(`agents`、`prompt`、`reference_flow`);
/// 4. 我编辑后热加载生效。
///
/// 这是系统唯一会写配置目录的地方,而且只新建文件、不覆盖已有文件。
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
    let (title, prompt, driver): (String, String, String) = conn.query_row(
        "SELECT title,prompt,driver FROM tasks WHERE id=?",
        [seq],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut template = TemplateConfig {
        id: _id.into(),
        title,
        prompt,
        driver: Some(driver),
        members: vec![],
        reference_flow: vec![],
    };
    let mut order = std::collections::HashMap::new();
    let mut stmt =
        conn.prepare("SELECT a.id,a.member,a.params,
            CASE WHEN c.status='done' AND a.created_by IN ('me','superagent') THEN
                json_object('capability',c.capability,'args',c.args,'requester',sender.member,'workdir',a.workdir)
            END
            FROM assignments a LEFT JOIN capability_status c ON c.assignment_id=a.id
            LEFT JOIN assignments sender ON sender.id=c.requester_id WHERE a.task_id=? ORDER BY a.id")?;
    let rows = stmt.query_map([seq], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    for row in rows {
        let (id, member, params, request) = row?;
        let p: super::ops::AssignParams = serde_json::from_str(&params)?;
        let continued = p
            .continue_of
            .as_ref()
            .and_then(|a| order.get(a.as_str()))
            .copied();
        if !template.members.contains(&member) {
            template.members.push(member.clone());
        }
        let mut brief = p.brief;
        if let Some(done) = p.done_criteria {
            brief.push_str(&format!("\n完成标准:{done}"));
        }
        if let Some(format) = p.result_format {
            brief.push_str(&format!("\n结果格式:{format}"));
        }
        order.insert(
            crate::ids::AssignmentId::from_seq(id).to_string(),
            template.reference_flow.len(),
        );
        template.reference_flow.push(crate::config::FlowStep {
            member,
            brief,
            after: continued.into_iter().collect(),
            continue_of: continued,
            request: request
                .as_deref()
                .map(serde_json::from_str::<FlowRequest>)
                .transpose()?,
        });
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

#[derive(Serialize, Deserialize)]
pub(super) struct ReplayTemplate {
    pub id: String,
    pub version: String,
    pub steps: Vec<FlowStep>,
}

pub(super) fn replay_snapshot(
    template: &TemplateConfig,
    args: &BTreeMap<String, String>,
) -> Result<String> {
    fn render(value: &mut serde_json::Value, args: &BTreeMap<String, String>) -> bool {
        match value {
            serde_json::Value::String(text) => {
                for (key, replacement) in args {
                    *text = text.replace(&format!("{{{key}}}"), replacement);
                }
                !text.contains('{')
            }
            serde_json::Value::Object(fields) => {
                fields.values_mut().all(|value| render(value, args))
            }
            serde_json::Value::Array(values) => values.iter_mut().all(|value| render(value, args)),
            _ => true,
        }
    }
    let mut steps = template.reference_flow.clone();
    for step in &mut steps {
        if let Some(request) = &mut step.request {
            let mut params: serde_json::Value = serde_json::from_str(&request.args)?;
            if render(&mut params, args) {
                request.args = params.to_string();
            } else {
                step.request = None;
            }
        }
    }
    let version = format!("{:x}", Sha256::digest(serde_json::to_vec(template)?));
    Ok(serde_json::to_string(&ReplayTemplate {
        id: template.id.clone(),
        version,
        steps,
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_and_reports_missing_arguments() {
        let template = TemplateConfig {
            id: "release-check".into(),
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
    }
}
