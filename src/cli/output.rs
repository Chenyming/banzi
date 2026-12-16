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
    let mut lines = vec![task_line(&tree["task"])];
    let board = &tree["board"];
    let assignments = &tree["assignments"];
    let requests = &tree["delegations"];
    let origin = |request: &Value| {
        rows(assignments)
            .find(|a| a["id"] == request["requester"])
            .map_or_else(|| field(request, "requester"), |a| field(a, "member"))
    };
    let pending = rows(requests).filter(|r| r["state"] == "pending").count();
    lines.push(format!(
        "  任务看板 · 待分派 {pending} 张 · 已分派 {} 张",
        rows(&board["published"]).count()
    ));
    let task = &tree["task"];
    if let Some(max) = task["max_cards"].as_u64() {
        lines.push(format!(
            "  任务卡 {} / {max} · 每次分派最多 {} 轮 · 按建议自动派发{}",
            task["card_count"],
            task["max_turns"],
            if task["hint_dispatch"] == true {
                "开启"
            } else {
                "关闭"
            }
        ));
    }
    if !board["reason"].is_null() {
        lines.push(format!("  暂停 · {}", field(board, "reason")));
    }
    for request in rows(requests).filter(|r| r["assignment"].is_null()) {
        lines.push(format!(
            "  {}  [{}] {} → {}  {}",
            field(request, "id"),
            field(request, "state"),
            origin(request),
            if request["state"] == "pending" {
                "待选择"
            } else {
                "—"
            },
            field(&request["envelope"], "summary")
        ));
        if let Some(reason) = request["reason"].as_str() {
            lines.push(format!("    {}", text(&Value::String(reason.into()))));
        }
    }
    for a in rows(assignments) {
        let (label, source, summary) = match rows(requests).find(|r| r["assignment"] == a["id"]) {
            Some(r) => (
                format!("{} / {}", field(a, "id"), field(r, "id")),
                origin(r),
                field(&r["envelope"], "summary"),
            ),
            None => (
                field(a, "id"),
                if a["created_by"] == "me" {
                    "用户".to_owned()
                } else {
                    field(a, "created_by")
                },
                field(a, "brief"),
            ),
        };
        let mut short = summary.chars().take(80).collect::<String>();
        if summary.len() > short.len() {
            short.push('…');
        }
        lines.push(format!(
            "  {label}  [{}] {source} → {}  {short}",
            if a["unreported"] == true {
                "未上报".to_string()
            } else {
                field(a, "state")
            },
            field(a, "member")
        ));
        if a["dispatch_method"] == "target_hint" {
            lines.push("    按来源建议自动派发".into());
        }
        if let Some(sha) = a["commit_sha"].as_str() {
            lines.push(format!("    关联提交 {sha}"));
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
    for card in rows(&board["published"]).filter(|c| !c["curation_state"].is_null()) {
        lines.push(format!(
            "  记忆整理  [{}] 用户 → {}  {}  {}",
            field(card, "curation_state"),
            field(&card["card"], "member"),
            field(card, "curation_session"),
            field(card, "issue")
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
    fn task_cards_show_origin_and_summary_once() {
        let tree = json!({
            "assignments":[
                {"id":"a_1","created_by":"me","member":"dev","brief":"修改配方","state":"waiting"},
                {"id":"a_2","created_by":"superagent","member":"builder","brief":"执行说明","state":"running"}
            ],
            "board":{"published":[{},{}]},
            "delegations":[
                {"id":"c_1","requester":"a_1","assignment":"a_2","state":"assigned","envelope":{"summary":"编译验证"}},
                {"id":"c_2","requester":"a_2","assignment":null,"state":"pending","envelope":{"summary":"检查日志"}}
            ]
        });
        let output = task_tree(&tree);
        assert!(output.contains("用户 → dev  修改配方"));
        assert!(output.contains("a_2 / c_1  [running] dev → builder  编译验证"));
        assert!(output.contains("c_2  [pending] builder → 待选择  检查日志"));
        assert_eq!(output.matches("c_1").count(), 1);
    }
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
