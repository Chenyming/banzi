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
fn cycle_label(value: &Value) -> String {
    value["cycle"]
        .as_u64()
        .map(|n| format!("第 {n} 次工作 · "))
        .unwrap_or_default()
}
fn reference_cost(value: &Value) -> Option<String> {
    let amount = value["usage"]["reference_cost_usd"].as_f64()?;
    Some(format!("折算 ${amount}"))
}
fn task_line(task: &Value) -> String {
    let archive = &task["archive"];
    let mut title = format!(
        "{}  [{}] {}{}  驱动 {}  {}",
        field(task, "id"),
        field(task, "state"),
        cycle_label(task),
        field(task, "team"),
        field(task, "driver"),
        field(task, "title")
    );
    if let Some(amount) = reference_cost(task) {
        title.push_str(&format!("  {amount}"));
    }
    if task["workspace_mode"] == "legacy" {
        title.push_str("  旧版工作树待迁移");
    } else if archive["error"].is_string() {
        title.push_str(&format!("  档案待核对 · {}", field(archive, "error")));
    } else if archive["pending"] == true {
        title.push_str("  档案尚待写入");
    }
    if archive["warning"].is_string() {
        title.push_str(&format!("  {}", field(archive, "warning")));
    }
    title
}
fn history_and_limits(tree: &Value, lines: &mut Vec<String>) {
    for item in rows(&tree["requirements"]) {
        let criteria = if item["done_criteria"].is_string() {
            format!("  验收 {}", field(item, "done_criteria"))
        } else {
            String::new()
        };
        lines.push(format!(
            "  {}补充需求 {}{criteria}",
            cycle_label(item),
            field(item, "text")
        ));
    }
    for record in rows(&tree["completion_history"]) {
        lines.push(format!(
            "  {}完成于 {}  {}",
            cycle_label(record),
            field(record, "ended_at"),
            field(record, "summary")
        ));
        for file in rows(&record["deliverables"]) {
            lines.push(format!("    交付路径（当前内容） {}", text(file)));
        }
    }
    let preview = &tree["reopen_preview"];
    if !preview.is_object() {
        return;
    }
    if preview["blocked"].is_string() {
        lines.push(format!("  暂时无法重开 · {}", field(preview, "blocked")));
    }
    lines.push(format!(
        "  历史投递待核查 {} 条，仅可核查，不可重发",
        field(preview, "uncertain")
    ));
    let quota = |name: &str, q: &Value| {
        format!(
            "  {name} · 已用 {} · 上限 {} · 剩余 {}",
            field(q, "used"),
            field(q, "limit"),
            field(q, "remaining")
        )
    };
    lines.push(quota("累计任务卡", &preview["cards"]));
    if let Some(tools) = preview["tools"]
        .as_object()
        .filter(|tools| !tools.is_empty())
    {
        for (name, info) in tools {
            lines.push(quota(&text(&Value::String(name.clone())), info));
        }
        lines.push("  可调整项目组 max_calls_per_task 并重载配置，同组任务共用该上限设置。".into());
    }
    lines.push("  重开保留未提交改动，不启动会话。卡片上限可在重开后调整 max_cards。".into());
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
    history_and_limits(tree, &mut lines);
    let board = &tree["board"];
    let assignments = &tree["assignments"];
    let requests = &tree["delegations"];
    let origin = |request: &Value| {
        rows(assignments)
            .find(|a| a["id"] == request["requester"])
            .map_or_else(|| field(request, "requester"), |a| field(a, "member"))
    };
    let current = |item: &&Value| item["cycle"] == tree["task"]["cycle"];
    let pending = rows(requests)
        .filter(current)
        .filter(|r| r["state"] == "pending")
        .count();
    lines.push(format!(
        "  本次看板 · 待分派 {pending} 张 · 已分派 {} 张",
        rows(&board["published"]).filter(current).count()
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
    if board["paused"] == true {
        lines.push("  看板已暂停".into());
    }
    if !board["reason"].is_null() {
        lines.push(format!("  暂停 · {}", field(board, "reason")));
    }
    for request in rows(requests).filter(|r| r["assignment"].is_null()) {
        lines.push(format!(
            "  {}{}  [{}] {} → {}  {}",
            cycle_label(request),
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
            "  {}{label}  [{}] {source} → {}  {short}",
            cycle_label(a),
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
        for file in rows(&a["report"]["artifacts"]) {
            lines.push(format!("    交付路径（当前内容） {}", text(file)));
        }
        if let Some(reason) = a["wait_reason"].as_str() {
            lines.push(format!("    等待:{}", text(&Value::String(reason.into()))));
        }
        for r in rows(&a["tool_requests"]) {
            lines.push(format!(
                "    {}  {}  {}  [{}]  exit:{}",
                field(r, "id"),
                r["trigger"].as_str().unwrap_or("tool"),
                field(r, "tool"),
                field(r, "state"),
                field(r, "exit_code")
            ));
            if let Some(reason) = r["error"].as_str() {
                lines.push(format!("      {reason}"))
            }
            for file in rows(&r["result"]["artifacts"]) {
                lines.push(format!("      交付 {}", text(file)))
            }
        }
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

fn memory_warning(method: &str, value: &Value) -> Option<&'static str> {
    let marked = |v: &Value| v["sensitive"] == true;
    let publication = |v: &Value| rows(&v["publication"]["files"]).any(marked);
    let detected = match method {
        m::MEMORY_PUSH_PREVIEW => {
            return match value["sensitive"].as_bool() {
                Some(true) => {
                    Some("待推送的提交可能包含敏感内容，请逐笔核对，包括后来删除的内容。")
                }
                None => Some("未能完成敏感内容检查，请自行核对各笔提交。"),
                Some(false) => None,
            };
        }
        m::INBOX_READ => marked(value) || marked(&value["original"]),
        m::INBOX_LIST => rows(&value["items"]).any(marked),
        m::MEMORY_INBOX_SAVE | m::MEMORY_REFRESH_BASELINE | m::MEMORY_INITIALIZE_PREVIEW => {
            marked(value)
        }
        m::MEMORY_INBOX_PREVIEW => rows(&value["items"]).any(publication),
        m::MEMORY_MERGE_PREVIEW => publication(value),
        _ => false,
    };
    detected.then_some("可能包含敏感内容，请核对要保存或公开的文字。")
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
                "轮次 {} · 工具调用 {} · {}",
                field(value, "turns"),
                field(value, "tool_calls"),
                reference_cost(value).unwrap_or_else(|| "暂无用量".into())
            )];
            lines.extend(rows(&value["entries"]).map(|e| {
                format!(
                    "{}{}  {}  {}  {}",
                    cycle_label(e),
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
                    "{}{}  {} / {}  [{}]",
                    cycle_label(v),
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
        _ => {
            let body = serde_json::to_string_pretty(value)?;
            return Ok(match memory_warning(method, value) {
                Some(note) => format!("{note}\n{body}"),
                None => body,
            });
        }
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
    fn task_reference_cost_is_distinct_from_reported_cost() {
        let task = json!({"cost_usd":39.0,"usage":{"reference_cost_usd":2.05}});
        assert!(task_line(&task).contains("折算 $2.05"));
        let trace = render(m::TASKS_TRACE, &task, false).unwrap();
        assert!(trace.contains("折算 $2.05") && !trace.contains("39"));
        assert_eq!(reference_cost(&json!({"cost_usd":39.0})), None);
    }

    #[test]
    fn memory_warnings_leave_machine_output_intact() {
        for (method, value, expected) in [
            (
                m::MEMORY_INBOX_SAVE,
                json!({"sensitive":true}),
                "可能包含敏感内容",
            ),
            (
                m::MEMORY_INBOX_PREVIEW,
                json!({"items":[{},{"publication":{"files":[{"sensitive":true}]}}]}),
                "可能包含敏感内容",
            ),
            (
                m::MEMORY_PUSH_PREVIEW,
                json!({"sensitive":true}),
                "待推送的提交",
            ),
            (
                m::MEMORY_PUSH_PREVIEW,
                json!({"sensitive":null}),
                "未能完成",
            ),
        ] {
            assert!(render(method, &value, false).unwrap().starts_with(expected));
            assert_eq!(
                render(method, &value, true).unwrap(),
                serde_json::to_string_pretty(&value).unwrap()
            );
        }
        let safe = json!({"sensitive":false});
        assert_eq!(
            render(m::MEMORY_PUSH_PREVIEW, &safe, false).unwrap(),
            serde_json::to_string_pretty(&safe).unwrap()
        );
    }
    #[test]
    fn task_status_distinguishes_history_and_cumulative_limits() {
        let status = json!({
            "task":{"state":"done","cycle":2,"archive":{"error":"末行不完整"}},
            "board":{"paused":true,"published":[{"cycle":1},{"cycle":2}]},
            "assignments":[{"cycle":1,"id":"a_9","state":"done","member":"dev"}],
            "completion_history":[{"cycle":1,"summary":"完整交付","deliverables":["shared/ok"]}],
            "requirements":[{"cycle":2,"text":"核实","done_criteria":"覆盖一项"}],
            "reopen_preview":{"uncertain":1,"cards":{"used":1,"limit":1,"remaining":0},
                "tools":{"build":{"used":2,"limit":1,"remaining":0}}}
        });
        let output = render(m::TASKS_STATUS, &status, false).unwrap();
        for expected in [
            "档案待核对 · 末行不完整",
            "第 1 次工作 · a_9",
            "完整交付",
            "shared/ok",
            "第 2 次工作 · 补充需求 核实",
            "覆盖一项",
            "已分派 1 张",
            "看板已暂停",
            "历史投递待核查 1 条",
            "build · 已用 2 · 上限 1 · 剩余 0",
        ] {
            assert!(output.contains(expected), "{expected} · {output}");
        }
    }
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
