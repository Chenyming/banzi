//! CLI 展示层;不改变协议结果,脚本可用 --json 获取完整字段。
use crate::api::methods as m;
use crate::error::Result;
use serde_json::Value;

fn text(v: &Value) -> String {
    if v.is_null() {
        return "—".into();
    }
    let value = v
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| v.to_string());
    // 名称、标题等可能含控制字符,展示时不能执行终端转义序列。
    value
        .chars()
        .map(|c| {
            if c.is_control() {
                c.escape_default().to_string()
            } else {
                c.to_string()
            }
        })
        .collect()
}
fn field(v: &Value, key: &str) -> String {
    text(&v[key])
}
fn rows(v: &Value) -> impl Iterator<Item = &Value> {
    v.as_array().into_iter().flatten()
}
fn task_line(task: &Value) -> String {
    format!(
        "{}  [{}] {}  驱动:{}  {}",
        field(task, "id"),
        field(task, "state"),
        field(task, "team"),
        field(task, "driver"),
        field(task, "title")
    )
}
fn attention_title(item: &Value) -> String {
    let mut title = field(item, "title");
    if item["payload"]["processing"] == true {
        title.push_str("（处理中）");
    } else if let Some(reason) = item["payload"]
        .get("last_error")
        .or_else(|| item["payload"].get("reason"))
    {
        title.push_str(&format!("  {}", text(reason)));
    }
    title
}
fn task_tree(tree: &Value) -> String {
    let mut lines = vec![format!(
        "{}  历史代分派:{}",
        task_line(&tree["task"]),
        if tree["task"]["assignment_replay"].as_bool() == Some(true) {
            "开启"
        } else {
            "关闭"
        }
    )];
    let board = &tree["board"];
    if let Some(revision) = board["revision"].as_i64() {
        lines.push(format!(
            "  任务板版本 {revision} · 草稿 {} 张 · 已发布 {} 张",
            rows(&board["draft"]).count(),
            rows(&board["published"]).count()
        ));
    }
    if let Some(reason) = board["reason"].as_str() {
        lines.push(format!(
            "  任务板暂停 · {}",
            text(&Value::String(reason.into()))
        ));
    }
    for card in rows(&board["published"]) {
        if let Some(state) = card["curation_state"].as_str() {
            lines.push(format!(
                "  记忆整理 · {} · {state} · {} · {}",
                field(&card["card"], "member"),
                field(card, "curation_session"),
                field(card, "issue")
            ));
            continue;
        }
        lines.push(format!(
            "  卡片 {} · {} · 分派 {} · {}",
            field(&card["card"], "key"),
            field(&card["card"], "brief"),
            field(card, "assignment"),
            field(card, "issue")
        ));
    }
    for a in rows(&tree["assignments"]) {
        lines.push(format!(
            "  {}  {}  [{}] {}",
            field(a, "id"),
            field(a, "member"),
            field(a, "state"),
            field(a, "brief")
        ));
        if !a["replay_basis"].is_null() {
            lines.push(format!("    代分派依据:{}", field(a, "replay_basis")));
        }
        if let Some(reason) = a["wait_reason"].as_str() {
            lines.push(format!("    等待:{}", text(&Value::String(reason.into()))));
        }
        for r in rows(&a["tool_requests"]) {
            lines.push(format!(
                "    {}  {}  [{}]  exit:{}",
                field(r, "id"),
                field(r, "tool"),
                field(r, "state"),
                field(r, "exit_code")
            ));
        }
    }
    for request in rows(&tree["capability_requests"]) {
        lines.push(format!(
            "  能力请求 {}  {}  [{}]  {} → {}",
            field(request, "id"),
            field(request, "capability"),
            field(request, "state"),
            field(request, "requester"),
            field(request, "assignment")
        ));
    }
    for item in rows(&tree["attention"]) {
        lines.push(format!(
            "  待处理 {}  [{}] {}",
            field(item, "id"),
            field(item, "kind"),
            attention_title(item)
        ));
    }
    lines.join("\n")
}

pub(super) fn render(method: &str, value: &Value, json: bool) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(value)?);
    }
    let lines: Vec<String> = match method {
        m::BOARD_GET => {
            let mut lines = vec![format!(
                "运行实例 {}  直接会话 {}",
                field(value, "agents_running"),
                field(value, "direct_sessions")
            )];
            lines.extend(rows(&value["running"]).map(task_tree));
            lines.extend(rows(&value["queued"]).map(|t| format!("排队 {}", task_line(t))));
            lines.extend(rows(&value["recent"]).map(|t| format!("最近 {}", task_line(t))));
            lines
        }
        m::TASKS_STATUS | m::TASKS_GET => vec![task_tree(value)],
        m::TASKS_SET_ASSIGNMENT_REPLAY => vec![format!(
            "{}  历史代分派:{}",
            field(value, "id"),
            if value["assignment_replay"].as_bool() == Some(true) {
                "开启"
            } else {
                "关闭"
            }
        )],
        m::TASKS_LIST => rows(value).map(task_line).collect(),
        m::ATTENTION_LIST => rows(value)
            .map(|v| {
                let options = rows(&v["options"])
                    .map(|o| format!("{}:{}", field(o, "id"), field(o, "label")))
                    .collect::<Vec<_>>()
                    .join(" / ");
                format!(
                    "{}  [{}]  {}\n  任务:{} 会话:{}  {}",
                    field(v, "id"),
                    field(v, "kind"),
                    attention_title(v),
                    field(v, "task"),
                    field(v, "session"),
                    options
                )
            })
            .collect(),
        m::TASKS_TRACE => {
            let mut lines = vec![format!(
                "轮次:{} 工具调用:{} 费用(USD):{}",
                field(value, "turns"),
                field(value, "tool_calls"),
                field(value, "cost_usd")
            )];
            lines.extend(rows(&value["entries"]).map(|e| {
                format!(
                    "{}  {}  {}  {}",
                    field(e, "ts"),
                    field(e, "actor"),
                    field(e, "kind"),
                    field(e, "title")
                )
            }));
            lines
        }
        m::DEVICES_ADD => vec![format!(
            "设备:{}\n{}",
            field(value, "name"),
            field(value, "link")
        )],
        m::DEVICES_LIST => rows(value)
            .map(|v| {
                format!(
                    "{}  {}  创建:{}  最近连接:{}",
                    field(v, "name"),
                    if v["revoked"] == true {
                        "已吊销"
                    } else {
                        "有效"
                    },
                    field(v, "created_at"),
                    field(v, "last_seen")
                )
            })
            .collect(),
        m::SESSIONS_LIST => rows(value)
            .map(|v| {
                format!(
                    "{}  {} / {}  [{}]",
                    field(v, "id"),
                    field(v, "team"),
                    field(v, "member"),
                    field(v, "turn")
                )
            })
            .collect(),
        m::BREAKERS_LIST => rows(value)
            .map(|v| {
                format!(
                    "{}  {}  {}",
                    field(v, "target"),
                    field(v, "reason"),
                    field(v, "opened_at")
                )
            })
            .collect(),
        m::TASKS_DIFF => vec![value.as_str().unwrap_or_default().to_owned()],
        _ => return Ok(serde_json::to_string_pretty(value)?),
    };
    Ok(if lines.is_empty() {
        "暂无记录".into()
    } else {
        lines.join("\n")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn text_escapes_terminal_controls_and_json_preserves_original() {
        let v = json!([{"name":"a\u{1b}[2J\nb","revoked":false}]);
        let human = render(m::DEVICES_LIST, &v, false).unwrap();
        assert!(!human.contains('\u{1b}') && human.contains("\\n"));
        assert_eq!(
            serde_json::from_str::<Value>(&render(m::DEVICES_LIST, &v, true).unwrap()).unwrap(),
            v
        );
    }
}
