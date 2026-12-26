//! 写入任务档案之前的确定性检查。只处理内存里的副本，不改变实时事件。
use crate::{Error, Result};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub const MASK: &str = "[已脱敏]";
pub const MAX_STREAM: usize = 1024 * 1024;

pub fn sensitive(text: &str) -> bool {
    !super::trace::scan_secrets(text).is_empty()
}

pub(crate) fn protected_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase().replace('-', "_");
    matches!(
        key.as_str(),
        "password"
            | "passwd"
            | "secret"
            | "secret_key"
            | "secret_access_key"
            | "authorization"
            | "cookie"
            | "set_cookie"
            | "api_key"
            | "apikey"
            | "private_key"
            | "token"
            | "credentials"
            | "client_secret"
            | "credential"
    ) || key.ends_with("_token")
        || key.ends_with("_password")
        || key.ends_with("_api_key")
        || key.ends_with("_secret_key")
        || key.ends_with("_secret_access_key")
        || key.ends_with("_secret")
}

/// 每个字段都需要处理，不能在第一次命中后短路。返回本次是否发生遮盖。
pub fn fields(value: &mut Value) -> bool {
    let mut changed = false;
    match value {
        Value::Object(map) => {
            map.retain(|key, value| {
                if sensitive(key) {
                    changed = true;
                    return false;
                }
                if protected_key(key) && !value.is_null() {
                    *value = MASK.into();
                    changed = true;
                } else {
                    changed |= fields(value);
                }
                true
            });
        }
        Value::Array(items) => {
            for item in items {
                changed |= fields(item);
            }
        }
        Value::String(text) if sensitive(text) => {
            *text = MASK.to_owned();
            changed = true;
        }
        _ => (),
    }
    changed
}

#[derive(Default)]
struct Stream {
    pieces: Vec<usize>,
    text: String,
    masked: bool,
    finished: bool,
    marker: bool,
}

impl Stream {
    fn mask(&mut self) {
        self.text.clear();
        self.masked = true;
    }

    fn piece(&mut self, index: usize, value: Option<&str>, warning: &mut bool) {
        let Some(text) = value else { return };
        if self.finished {
            self.mask();
            *warning = true;
        }
        if self.text.len().saturating_add(text.len()) > MAX_STREAM {
            self.mask();
            *warning = true;
        }
        if !self.masked {
            self.text.push_str(text);
        }
        self.pieces.push(index);
    }

    fn flush(&mut self, rows: &mut [Value], field: &str) {
        if self.masked || sensitive(&self.text) {
            self.mask();
            for i in self.pieces.drain(..) {
                let value = &mut rows[i]["event"][field];
                if value.as_str().is_some_and(|v| !v.is_empty()) {
                    *value = if self.marker { "" } else { MASK }.into();
                    self.marker = true;
                }
            }
        } else {
            self.pieces.clear();
            self.text.clear();
        }
        self.finished = true;
    }
}

#[derive(Default)]
struct Call {
    turn: Option<String>,
    stream: Stream,
}

pub struct Conversation {
    pub rows: Vec<Value>,
    pub pending: bool,
    pub warning: bool,
}

/// 草稿内容只属于项目组收件箱。先按整次调用移除私有载荷，再进入通用分片脱敏。
fn omit_private_tools(rows: &mut [Value]) {
    let mut hidden = HashMap::new();
    for row in rows.iter() {
        let e = &row["event"];
        let Some(call) = e["call_id"].as_str() else {
            continue;
        };
        let name = e["name"]
            .as_str()
            .or_else(|| e["origin"]["name"].as_str())
            .unwrap_or_default();
        if let Some(index) = name
            .find("memory_propose")
            .or_else(|| name.find("memory_draft_"))
        {
            let name = &name[index..];
            let public = match name {
                "memory_propose" | "memory_draft_read" | "memory_draft_diff"
                | "memory_draft_list" => name,
                _ => "memory_draft",
            };
            hidden.insert(
                (row["session_id"].to_string(), call.to_string()),
                public.to_owned(),
            );
        }
    }
    for row in rows {
        let e = &row["event"];
        if !matches!(
            e["type"].as_str(),
            Some("tool_call_started" | "tool_call_updated")
        ) {
            continue;
        }
        let Some(call) = e["call_id"].as_str() else {
            continue;
        };
        if let Some(name) = hidden.get(&(row["session_id"].to_string(), call.to_owned())) {
            let mut record = serde_json::json!({"type":e["type"],"call_id":call,"name":name});
            if let Some(status @ ("running" | "completed" | "declined" | "cancelled" | "failed")) =
                e["status"].as_str()
            {
                record["status"] = status.into();
            }
            row["event"] = record;
        }
    }
}

/// 诊断原始帧可能先于工具名送达，也可能只含无标识的参数增量。
/// 可投稿的会话仅留协议定位，不落原始载荷、自由文本、错误或无法解析的帧。
pub(crate) fn diagnostic_frame(message: &str) -> Option<String> {
    let raw: Value = serde_json::from_str(message).ok()?;
    let mut result = serde_json::Map::new();
    for key in ["method", "type", "jsonrpc"] {
        if let Some(value) = raw[key].as_str().filter(|s| {
            s.len() <= 96
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"./_-".contains(&c))
        }) {
            result.insert(key.to_owned(), Value::String(value.into()));
        }
    }
    if raw["id"].is_number() {
        result.insert("id".into(), raw["id"].clone());
    }
    (!result.is_empty()).then(|| Value::Object(result).to_string())
}

/// 重建流边界只依赖原始顺序。终态之后的迟到片段单独遮盖，不能回头改变已经写出的行。
pub fn conversation(
    mut rows: Vec<Value>,
    boundaries: &HashSet<(String, i64)>,
) -> Result<Conversation> {
    omit_private_tools(&mut rows);
    let mut texts = HashMap::<(String, String, String), Stream>::new();
    let mut calls = HashMap::<(String, String), Call>::new();
    let mut ended = HashSet::new();
    let mut warning = false;
    for i in 0..rows.len() {
        let session = rows[i]["session_id"]
            .as_str()
            .ok_or_else(|| Error::InvalidState("档案事件没有会话标识".into()))?
            .to_owned();
        let boundary = !boundaries.is_empty()
            && boundaries.contains(&(session.clone(), rows[i]["seq"].as_i64().unwrap_or_default()));
        let turn = rows[i]["turn_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let event = &rows[i]["event"];
        let kind = event["type"].as_str().unwrap_or_default();
        match kind {
            "assistant_delta" | "thought_delta" => {
                let turn = turn.ok_or_else(|| {
                    Error::InvalidState(format!("{session} 文本增量缺少 turn_id，请核对"))
                })?;
                let late = ended.contains(&(session.clone(), turn.clone()));
                let stream = texts
                    .entry((session.clone(), turn, kind.into()))
                    .or_default();
                if late {
                    stream.mask();
                    warning = true;
                }
                stream.piece(i, event["text"].as_str(), &mut warning);
            }
            "tool_call_started" | "tool_call_updated" => {
                let call_id = event["call_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| Error::InvalidState("无法识别工具调用，请核对".into()))?;
                let key = (session.clone(), call_id.to_owned());
                if kind == "tool_call_started" {
                    if calls.contains_key(&key) {
                        return Err(Error::InvalidState(format!(
                            "{session} 重复使用工具调用标识，请核对"
                        )));
                    }
                    let mut call = Call {
                        turn,
                        ..Default::default()
                    };
                    if call
                        .turn
                        .as_ref()
                        .is_none_or(|t| ended.contains(&(session.clone(), t.clone())))
                    {
                        call.stream.mask();
                        warning = true;
                    }
                    calls.insert(key, call);
                } else {
                    let call = calls.entry(key).or_insert_with(|| {
                        let mut call = Call::default();
                        call.stream.mask();
                        warning = true;
                        call
                    });
                    if turn.is_some() && turn != call.turn {
                        call.stream.mask();
                        warning = true;
                    }
                    call.stream
                        .piece(i, event["output_delta"].as_str(), &mut warning);
                    if matches!(
                        event["status"].as_str(),
                        Some("completed" | "failed" | "declined" | "cancelled")
                    ) {
                        call.stream.flush(&mut rows, "output_delta");
                    }
                }
            }
            "turn_completed" => {
                let Some(turn) = turn else {
                    continue;
                };
                ended.insert((session.clone(), turn.clone()));
                for kind in ["assistant_delta", "thought_delta"] {
                    if let Some(stream) =
                        texts.get_mut(&(session.clone(), turn.clone(), kind.into()))
                    {
                        stream.flush(&mut rows, "text");
                    }
                }
                for ((owner, _), call) in &mut calls {
                    if owner == &session
                        && call.turn.as_ref() == Some(&turn)
                        && !call.stream.finished
                    {
                        call.stream.mask();
                        warning = true;
                    }
                }
            }
            _ => (),
        }
        if boundary {
            // 记录的是当时的关闭位置，不能用恢复进程后的 closed_at 推断过去的完整性。
            for ((owner, _, _), stream) in &mut texts {
                if owner == &session && !stream.finished {
                    stream.mask();
                    stream.flush(&mut rows, "text");
                    warning = true;
                }
            }
            for ((owner, _), call) in &mut calls {
                if owner == &session && !call.stream.finished {
                    call.stream.mask();
                    call.stream.flush(&mut rows, "output_delta");
                    warning = true;
                }
            }
        }
    }
    // 只落盘连续安全前缀。已关闭且缺终态的流不可再等待。
    let mut ready = rows.len();
    let mut finish = |stream: &mut Stream, field: &str| {
        if !stream.finished && !stream.masked {
            if let Some(first) = stream.pieces.first() {
                ready = ready.min(*first);
            }
            return;
        }
        stream.flush(&mut rows, field);
        warning |= stream.masked;
    };
    for stream in texts.values_mut() {
        finish(stream, "text");
    }
    for call in calls.values_mut() {
        finish(&mut call.stream, "output_delta");
    }
    let pending = ready < rows.len();
    rows.truncate(ready);
    for row in &mut rows {
        warning |= fields(row);
    }
    Ok(Conversation {
        rows,
        pending,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn private_memory_calls_drop_every_piece_even_without_credentials() {
        for name in [
            "memory_propose",
            "mcp__banzi__memory_draft_diff",
            "memory_draft_read",
            "memory_draft_list",
        ] {
            let events = vec![
                row(
                    Some("1"),
                    json!({"type":"tool_call_started","name":name,"call_id":"c1","input":{"content":"私有正文","evidence":"仅限组内"}}),
                ),
                row(
                    Some("1"),
                    json!({"type":"tool_call_updated","call_id":"c1","status":"running","output_delta":"私有结果"}),
                ),
                row(
                    Some("1"),
                    json!({"type":"tool_call_updated","call_id":"c1","status":"failed","error":"私有错误","result_summary":"私有摘要"}),
                ),
                end(),
            ];
            let data = conversation(events, &HashSet::new()).unwrap();
            let body = json!(data.rows).to_string();
            assert!(
                !body.contains("私有") && !body.contains("仅限组内"),
                "{body}"
            );
            assert_eq!(data.rows[2]["event"]["status"], "failed");
            assert_eq!(data.rows.len(), 4);
            assert!(!data.pending);
        }
        assert_eq!(
            diagnostic_frame(r#"{"id":1,"method":"tool","params":{"content":"私有正文"}}"#)
                .map(|frame| serde_json::from_str::<Value>(&frame).unwrap()),
            Some(json!({"id":1,"method":"tool"}))
        );
        assert!(diagnostic_frame("私有增量").is_none());
    }
    fn row(turn: Option<&str>, event: Value) -> Value {
        json!({"session_id":"s_1","turn_id":turn,"event":event})
    }
    fn start(id: &str) -> Value {
        row(
            Some("1"),
            json!({"type":"tool_call_started","call_id":id,"input":{"access_token":"abc"}}),
        )
    }
    fn update(turn: Option<&str>, id: &str, status: &str, text: &str) -> Value {
        row(
            turn,
            json!({"type":"tool_call_updated","call_id":id,"status":status,"output_delta":text,"title":"ghp_private","result_summary":"password=hunter2"}),
        )
    }
    fn end() -> Value {
        row(
            Some("1"),
            json!({"type":"turn_completed","reason":"completed"}),
        )
    }
    #[test]
    fn text_credentials_and_split_private_keys_are_masked() {
        for value in [
            "  password: demo",
            "secret : demo",
            r#"{"token": "example"}"#,
            "Authorization: custom",
            "Api_Key = example",
            "access_token=example",
            "Basic dTpw",
            "basic dXNlcjpwYXNz",
            "Bearer test",
            "-----BEGIN EC PRIVATE KEY-----",
            "-----BEGIN ENCRYPTED PRIVATE KEY-----",
            "xoxb-example",
            "AxByCzDuEvFwG0H1I2J3K4L5M6N7O8P9Q+R/Sabc",
        ] {
            assert!(sensitive(value), "{value}");
        }
        for value in [
            "Basic usage",
            "普通 token 名称",
            "-----BEGIN PUBLIC KEY-----",
            "3d34c142fa498ced701bea48da1d0001f9864d67",
            "p_0f5cf2b131d1d6a851dd55bff2559d24c4693a29e8295516dfe948457ad7f30b",
        ] {
            assert!(!sensitive(value), "{value}");
        }
        let delta = |text: &str| row(Some("1"), json!({"type":"assistant_delta","text":text}));
        let output = conversation(
            vec![
                delta("-----BEGIN ENC"),
                delta("RYPTED PRIVATE KEY-----\n"),
                delta("示例内容\n-----END ENCRYPTED PRIVATE KEY-----"),
                end(),
            ],
            &HashSet::new(),
        )
        .unwrap();
        assert_eq!(output.rows[0]["event"]["text"], MASK);
        assert!(output.warning && !json!(output.rows).to_string().contains("示例内容"));
    }
    #[test]
    fn sensitive_values_raise_a_warning_and_all_siblings_are_checked() {
        let mut value = json!({"nested":[{"token":"private"},{"password":"hidden"}, "bearer value"],
            "secret-key":"example","AWS_SECRET_ACCESS_KEY":"example","safe":123});
        assert!(fields(&mut value));
        assert_eq!(
            value,
            json!({"nested":[{"token":MASK},{"password":MASK}, MASK],
                "secret-key":MASK,"AWS_SECRET_ACCESS_KEY":MASK,"safe":123})
        );
        let delta = |text: &str| row(Some("1"), json!({"type":"assistant_delta","text":text}));
        let checked = conversation(
            vec![delta("pass"), delta("word=value"), end()],
            &HashSet::new(),
        )
        .unwrap();
        assert!(checked.warning && !checked.pending);
        assert_eq!(checked.rows[0]["event"]["text"], MASK);
        assert_eq!(checked.rows[1]["event"]["text"], "");
        assert!(
            !conversation(vec![delta("普通内容"), end()], &HashSet::new())
                .unwrap()
                .warning
        );
    }

    #[test]
    fn interleaved_streams_keep_order_and_use_one_marker() {
        let mut rows = vec![start("a"), start("b")];
        for part in ["", "sk-", "proj-", "example"] {
            for kind in ["assistant_delta", "thought_delta"] {
                rows.push(row(Some("1"), json!({"type":kind,"text":part})));
            }
            rows.push(update(None, "a", "running", part));
        }
        rows.push(update(None, "b", "completed", "benign"));
        rows.push(update(None, "a", "completed", "tail"));
        assert!(conversation(rows.clone(), &HashSet::new()).unwrap().pending);
        rows.push(end());
        let output = conversation(rows.clone(), &HashSet::new()).unwrap();
        assert_eq!(output.rows.len(), rows.len());
        let mut deltas = String::new();
        for row in &output.rows {
            let event = &row["event"];
            deltas.push_str(
                event["text"]
                    .as_str()
                    .or(event["output_delta"].as_str())
                    .unwrap_or_default(),
            );
        }
        assert_eq!(deltas, format!("{MASK}{MASK}{MASK}benign"));
        let data = serde_json::to_string(&output.rows).unwrap();
        assert!(!data.contains("hunter2") && !data.contains("ghp_") && !data.contains("abc"));
    }

    #[test]
    fn async_tool_replay_does_not_unmask_or_repeat() {
        for first in ["", "a"] {
            let mut rows = vec![start("a"), update(Some("1"), "a", "running", first), end()];
            let first_pass = conversation(rows.clone(), &HashSet::new()).unwrap();
            assert!(!first_pass.pending);
            rows.extend([
                update(None, "a", "running", "second"),
                update(Some("2"), "a", "completed", "final"),
                update(None, "a", "failed", "late"),
            ]);
            let output = conversation(rows, &HashSet::new()).unwrap();
            assert_eq!(output.rows[..3], first_pass.rows);
            assert!(output.warning);
            let deltas = output
                .rows
                .iter()
                .filter_map(|r| r["event"]["output_delta"].as_str())
                .collect::<String>();
            assert_eq!(deltas, MASK);
        }
    }
    #[test]
    fn replay_after_resuming_same_session_keeps_interrupted_fragments_masked() {
        let mut rows = vec![
            start("a"),
            update(None, "a", "running", "part"),
            row(
                Some("1"),
                json!({"type":"assistant_delta","text":"unfinished"}),
            ),
        ];
        rows[2]["seq"] = json!(3);
        let closed = HashSet::from([("s_1".to_string(), 3)]);
        let old = conversation(rows.clone(), &closed).unwrap();
        assert!(!old.pending && old.warning);
        rows.push(update(None, "a", "completed", "tail"));
        rows.push(end());
        rows.push(row(
            Some("2"),
            json!({"type":"assistant_delta","text":"current"}),
        ));
        rows.push(row(Some("2"), json!({"type":"turn_completed"})));
        let new = conversation(rows, &closed).unwrap();
        assert_eq!(new.rows[..3], old.rows);
        assert_eq!(new.rows[1]["event"]["output_delta"], MASK);
        assert_eq!(new.rows[2]["event"]["text"], MASK);
        assert_eq!(new.rows[3]["event"]["output_delta"], "");
        assert_eq!(new.rows[5]["event"]["text"], "current");
    }

    #[test]
    fn closing_incomplete_or_oversize_and_ambiguous_streams() {
        let event = json!({"type":"assistant_delta","text":"unfinished"});
        assert!(conversation(vec![row(None, event.clone())], &HashSet::new()).is_err());
        assert!(conversation(vec![start("a"), start("a")], &HashSet::new()).is_err());
        let output = conversation(
            vec![row(Some("1"), event)],
            &HashSet::from([("s_1".into(), 0)]),
        )
        .unwrap();
        assert_eq!(output.rows[0]["event"]["text"], MASK);
        let output = conversation(
            vec![
                row(
                    Some("1"),
                    json!({"type":"thought_delta","text":"x".repeat(MAX_STREAM+1)}),
                ),
                end(),
            ],
            &HashSet::new(),
        )
        .unwrap();
        assert!(output.warning);
        assert_eq!(output.rows[0]["event"]["text"], MASK);
    }
}
