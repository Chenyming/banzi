//! 按需统计和可读记录(R-REC-4)。输入是原始消息流 + 业务事件,不建索引表。
//!
//! 原始消息是引擎原生格式,所以“从一行原始消息里取出轮次 / 工具调用 / 费用”这一步
//! 由适配器提供(`engine::EngineAdapter::summarize_raw`,2b 时加),这里只做汇总和排版,
//! 保持本模块不认识任何引擎格式。

use crate::error::Result;
use crate::ids::{AssignmentId, TaskId};
use crate::store::Store;
use serde::{Deserialize, Serialize};

/// `tasks/trace` 的返回:时间线 + 统计。App 的“时间线”标签页直接渲染它。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskTrace {
    pub entries: Vec<TraceEntry>,
    pub turns: u64,
    pub tool_calls: u64,
    pub cost_usd: Option<f64>,
    pub usage: Option<crate::event::TokenUsage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceEntry {
    pub cycle: u32,
    pub seq: i64,
    pub assignment: Option<AssignmentId>,
    pub ts: String,
    /// 业务事件的 kind,或消息流里提取的 `turn` / `tool_call` / `skill_loaded`。
    pub kind: String,
    pub actor: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub data: serde_json::Value,
}

pub fn task_trace(_store: &Store, _task: &TaskId) -> Result<TaskTrace> {
    let seq = crate::store::seq_of(_task.as_str())
        .ok_or_else(|| crate::Error::InvalidParams("无效任务 ID".into()))?;
    let conn = _store.conn();
    let mut trace = TaskTrace::default();
    let mut stmt = conn.prepare(
        "SELECT ts,kind,actor,data,seq,assignment_id,cycle FROM events WHERE task_id=? ORDER BY seq",
    )?;
    let rows = stmt.query_map([seq], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, Option<i64>>(5)?.map(AssignmentId::from_seq),
            r.get::<_, u32>(6)?,
        ))
    })?;
    for row in rows {
        let (ts, kind, actor, data, seq, assignment, cycle) = row?;
        let data: serde_json::Value = serde_json::from_str(&data)?;
        let title = data
            .get("summary")
            .or_else(|| data.get("reason"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(if kind == "task_usage_recorded" {
                "本轮用量"
            } else {
                &kind
            })
            .to_owned();
        trace.entries.push(TraceEntry {
            cycle,
            seq,
            assignment,
            ts,
            kind,
            actor,
            title,
            data,
        });
    }
    trace.turns = conn.query_row(
        "SELECT COALESCE(sum(turns),0) FROM assignments WHERE task_id=?",
        [seq],
        |r| r.get::<_, i64>(0),
    )? as u64;
    trace.tool_calls = conn.query_row(
        "SELECT count(*) FROM tool_requests WHERE trigger IS NULL AND task_id=?",
        [seq],
        |r| r.get::<_, i64>(0),
    )? as u64;
    let (cost, usage): (Option<f64>, Option<String>) = conn.query_row(
        "SELECT CASE WHEN cost_reported THEN cost_usd END, token_usage FROM tasks WHERE id=?",
        [seq],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    trace.cost_usd = cost;
    trace.usage = usage.map(|raw| serde_json::from_str(&raw)).transpose()?;
    Ok(trace)
}

/// 导出和记忆提议前扫描形似 token、私钥的内容(R-REC-6、R-MEM-5)。返回命中的描述。
pub fn scan_secrets(text: &str) -> Vec<String> {
    // 文本也可能是 YAML、请求头、日志片段或带引号的 JSON。只返回类别，不回显命中值。
    static CREDENTIAL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"(?i)(?:password|passwd|secret(?:[_-]?(?:access[_-]?)?key)?|authorization|api[_-]?key|token|private[_-]?key|密码|密钥)["']?\s*[:=：]"#,
            r"|\bbearer\s+",
            r"|\bbasic[ \t]+(?:[a-z0-9+/]{4})*(?:[a-z0-9+/]{4}|[a-z0-9+/]{3}=|[a-z0-9+/]{2}==)(?:$|[^a-z0-9+/=])",
            r"|-----BEGIN[ ]+(?:[A-Z0-9-]+[ ]+)*PRIVATE[ ]+KEY-----",
        )).expect("固定凭据表达式")
    });
    let mut findings = Vec::new();
    if CREDENTIAL.is_match(text) {
        findings.push("疑似凭据字段、认证头或私钥".into());
    }
    for marker in [
        "sk-proj-",
        "sk-ant-",
        "ghp_",
        "github_pat_",
        "AKIA",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxs-",
    ] {
        if text.contains(marker) {
            findings.push(format!("疑似凭据前缀 {marker}"));
        }
    }
    for token in text
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '/' | '+' | '='))
    {
        if token.starts_with("sk-") && token.len() >= 24 {
            findings.push("疑似 API key".into());
        }
        if token.len() >= 32
            && token.bytes().any(|b| b.is_ascii_uppercase())
            && token.bytes().any(|b| b.is_ascii_lowercase())
            && token
                .bytes()
                .any(|b| b.is_ascii_digit() || matches!(b, b'/' | b'+'))
        {
            let mut frequencies = std::collections::HashMap::<u8, usize>::new();
            for b in token.bytes() {
                *frequencies.entry(b).or_default() += 1;
            }
            let entropy: f64 = frequencies
                .values()
                .map(|n| {
                    let p = *n as f64 / token.len() as f64;
                    -p * p.log2()
                })
                .sum();
            if entropy > 4.5 {
                findings.push("疑似高熵密钥串".into());
            }
        }
    }
    findings.sort();
    findings.dedup();
    findings
}
