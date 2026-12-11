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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceEntry {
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
        "SELECT ts,kind,actor,data,seq,assignment_id FROM events WHERE task_id=? ORDER BY seq",
    )?;
    let rows = stmt.query_map([seq], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, Option<i64>>(5)?.map(AssignmentId::from_seq),
        ))
    })?;
    for row in rows {
        let (ts, kind, actor, data, seq, assignment) = row?;
        let data: serde_json::Value = serde_json::from_str(&data)?;
        let title = data
            .get("summary")
            .or_else(|| data.get("reason"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&kind)
            .to_owned();
        trace.entries.push(TraceEntry {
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
        "SELECT count(*) FROM tool_requests WHERE task_id=?",
        [seq],
        |r| r.get::<_, i64>(0),
    )? as u64;
    trace.cost_usd=conn.query_row("SELECT CASE WHEN EXISTS(SELECT 1 FROM events WHERE task_id=?1 AND json_extract(data,'$.turn_cost_usd') IS NOT NULL) THEN cost_usd ELSE NULL END FROM tasks WHERE id=?1",[seq],|r|r.get(0))?;
    Ok(trace)
}

/// 任务结束时生成 `records/transcript.md`;记忆管理员只读它(R-MEM-3)。
/// 内容:任务说明、PLAN.md、每个分派的说明和 report、合并结果;不含原始工具输出。
pub fn write_transcript(_store: &Store, _task: &TaskId, _path: &std::path::Path) -> Result<()> {
    use std::fmt::Write as _;
    let seq = crate::store::seq_of(_task.as_str())
        .ok_or_else(|| crate::Error::InvalidParams("无效任务 ID".into()))?;
    let conn = _store.conn();
    let (title, prompt, summary): (String, String, Option<String>) = conn.query_row(
        "SELECT title,prompt,summary FROM tasks WHERE id=?",
        [seq],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let mut text = format!("# {title}\n\n任务:{_task}\n\n{prompt}\n\n");
    let task_dir = _path
        .parent()
        .and_then(|p| p.parent())
        .ok_or_else(|| crate::Error::InvalidParams("transcript 路径无效".into()))?;
    if let Ok(plan) = std::fs::read_to_string(task_dir.join("PLAN.md")) {
        let _ = writeln!(text, "## 计划\n\n{plan}\n");
    }
    let mut stmt=conn.prepare("SELECT id,member,state,params,report,merged_at FROM assignments WHERE task_id=? ORDER BY id")?;
    let rows = stmt.query_map([seq], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, Option<String>>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    for row in rows {
        let (id, member, state, params, report, merged) = row?;
        let params: serde_json::Value = serde_json::from_str(&params)?;
        let _ = writeln!(
            text,
            "## a_{id} · {member} · {state}\n\n{}\n\n结果:{}\n\n合并:{}\n",
            params["brief"].as_str().unwrap_or_default(),
            report.unwrap_or_else(|| "未上报".into()),
            merged.unwrap_or_else(|| "未合并".into())
        );
    }
    drop(stmt);
    drop(conn);
    let trace = task_trace(_store, _task)?;
    let _ = writeln!(text, "## 编排记录");
    for entry in &trace.entries {
        let _ = writeln!(text, "- {} {} {}", entry.seq, entry.kind, entry.data);
    }
    let _ = writeln!(text, "## 总结\n\n{}", summary.unwrap_or_default());
    if let Some(parent) = _path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(
        _path.with_file_name("manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({"task":_task,"trace":trace}))?,
    )?;
    std::fs::write(_path, text)?;
    Ok(())
}

/// 导出和记忆提议前扫描形似 token、私钥的内容(R-REC-6、R-MEM-5)。返回命中的描述。
pub fn scan_secrets(_text: &str) -> Vec<String> {
    let mut findings = Vec::new();
    for marker in [
        "-----BEGIN PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "sk-proj-",
        "sk-ant-",
        "ghp_",
        "github_pat_",
        "AKIA",
    ] {
        if _text.contains(marker) {
            findings.push(format!("疑似凭据前缀 {marker}"));
        }
    }
    for token in _text
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '/' | '+' | '='))
    {
        if token.starts_with("sk-") && token.len() >= 24 {
            findings.push("疑似 API key".into());
        }
        if token.len() >= 48
            && token.bytes().any(|b| b.is_ascii_uppercase())
            && token.bytes().any(|b| b.is_ascii_lowercase())
            && token.bytes().any(|b| b.is_ascii_digit())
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
