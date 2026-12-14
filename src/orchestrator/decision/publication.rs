//! 发布校验和重排影响。已完成节点传递影响提示，只有选中重做时才传递重新绑定。
use super::super::{BoardCard, BoardImpact, BoardIssue, BoardPlan, board::result_validator};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) fn issue(key: &str, field: &str, message: impl ToString) -> BoardIssue {
    BoardIssue {
        card: (!key.is_empty()).then(|| key.into()),
        field: field.into(),
        message: message.to_string(),
    }
}

fn edges(c: &BoardCard) -> impl DoubleEndedIterator<Item = &String> {
    c.after
        .iter()
        .chain(&c.review_of)
        .chain(&c.continue_of)
        .chain(c.inputs.iter().map(|i| &i.card))
}

pub(crate) fn validate(cards: &[BoardCard], turns: u32, minutes: u32) -> Vec<BoardIssue> {
    let mut errors = Vec::new();
    let mut graph = BTreeMap::new();
    let mut requests = BTreeSet::new();
    let mut continuations = BTreeSet::new();
    for c in cards {
        let key = &c.key;
        for (field, v) in [
            ("key", key),
            ("brief", &c.brief),
            ("done_criteria", &c.done_criteria),
        ] {
            if v.trim().is_empty() {
                errors.push(issue(key, field, "不能为空"));
            }
        }
        if graph.insert(key.as_str(), c).is_some() {
            errors.push(issue(key, "key", "任务卡重复"));
        }
        if let Some(r) = &c.request_id {
            if !requests.insert(r.as_str()) {
                errors.push(issue(key, "request_id", "委派请求重复"));
            }
            if c.continue_of.is_some() {
                errors.push(issue(key, "continue_of", "协助请求不能续接其他卡片"));
            }
        }
        if let Some(k) = &c.continue_of
            && !continuations.insert(k)
        {
            errors.push(issue(key, "continue_of", "同一卡片不能重复续接"));
        }
        if let Err(e) = result_validator(c.result_format.as_deref()) {
            errors.push(issue(key, "result_format", e));
        }
        for (field, v, limit) in [
            ("max_turns", c.max_turns, turns),
            ("max_minutes", c.max_minutes, minutes),
        ] {
            if v.is_some_and(|n| n == 0 || n > limit) {
                errors.push(issue(key, field, format!("必须在 1 到 {limit} 之间")));
            }
        }
        for input in &c.inputs {
            if let Err(e) =
                crate::workspace::shared::relative_path(std::path::Path::new(&input.artifact))
            {
                errors.push(issue(key, "inputs", e));
            }
            if !c.after.contains(&input.card) {
                errors.push(issue(
                    key,
                    "inputs",
                    format!("输入 {} 缺少前置关系", input.card),
                ));
            }
        }
    }
    for c in cards {
        for (field, keys) in [
            ("after", c.after.as_slice()),
            ("review_of", c.review_of.as_slice()),
            ("continue_of", c.continue_of.as_slice()),
        ] {
            for k in keys {
                if !graph.contains_key(k.as_str()) {
                    errors.push(issue(&c.key, field, format!("缺少前置卡片 {k}")));
                }
            }
        }
        if let Some(parent) = c.continue_of.as_ref().and_then(|k| graph.get(k.as_str()))
            && c.member.is_some()
            && parent.member.is_some()
            && c.member != parent.member
        {
            errors.push(issue(&c.key, "member", "续接成员与原卡片不符"));
        }
    }
    let mut done = BTreeSet::new();
    for root in graph.keys().copied() {
        let mut path = Vec::new();
        let mut active = BTreeSet::new();
        let mut stack = vec![(root, false)];
        while let Some((key, end)) = stack.pop() {
            if end {
                done.insert(key);
                active.remove(key);
                path.pop();
            } else if !done.contains(key)
                && let Some(c) = graph.get(key)
            {
                if !active.insert(key) {
                    path.push(key);
                    errors.push(issue(
                        key,
                        "after",
                        format!("任务依赖闭环：{}", path.join(" → ")),
                    ));
                    path.pop();
                    continue;
                }
                path.push(key);
                stack.push((key, true));
                stack.extend(edges(c).rev().map(|dep| (dep.as_str(), false)));
            }
        }
    }
    errors
}

/// 只有随旧请求创建且尚未开始的协助卡随请求方撤销。已执行的成果独立保留。
pub(crate) fn orphaned_help(plan: &BoardPlan, redo: &[String], owner: &str, started: bool) -> bool {
    !started
        && (redo.iter().any(|k| k == owner)
            || plan
                .published
                .iter()
                .any(|p| p.card.key == owner && !plan.draft.contains(&p.card)))
}

pub(crate) fn impact(
    plan: &BoardPlan,
    graph: &[BoardCard],
    states: &BTreeMap<String, String>,
    redo: &[String],
) -> (BoardImpact, BTreeSet<String>) {
    let mut out = BoardImpact::default();
    let mut changed: BTreeSet<_> = redo.iter().cloned().collect();
    for c in &plan.draft {
        match plan.published.iter().find(|old| old.card.key == c.key) {
            None => out.added.push(c.key.clone()),
            Some(old) if old.card != *c => out.modified.push(c.key.clone()),
            _ => continue,
        }
        changed.insert(c.key.clone());
    }
    for old in &plan.published {
        if !plan.draft.iter().any(|c| c.key == old.card.key) {
            out.removed.push(old.card.key.clone());
        }
    }
    let mut affected = BTreeSet::new();
    let mut reachable = changed.clone();
    reachable.extend(out.removed.iter().cloned());
    loop {
        let before = (reachable.len(), changed.len());
        for c in graph {
            if edges(c).any(|k| reachable.contains(k)) {
                affected.insert(c.key.clone());
                reachable.insert(c.key.clone());
            }
            if states.get(&c.key).is_none_or(|s| s == "queued")
                && edges(c).any(|k| changed.contains(k))
            {
                changed.insert(c.key.clone());
            }
        }
        if before == (reachable.len(), changed.len()) {
            break;
        }
    }
    for c in &plan.draft {
        let k = &c.key;
        match states.get(k).map(String::as_str) {
            Some("done") if affected.contains(k) && !out.modified.contains(k) => {
                out.affected_completed.push(k.clone())
            }
            Some("queued") if changed.contains(k) => out.rebind_queued.push(k.clone()),
            _ if !changed.contains(k) => out.unchanged.push(k.clone()),
            _ => {}
        }
    }
    (out, changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn preflight_collects_all_fields_and_cycles() {
        let cards=serde_json::from_value::<Vec<BoardCard>>(json!([
            {"key":"A","max_turns":0,"review_of":["B"]},{"key":"B","after":["A","missing"],"max_minutes":51}
        ])).unwrap();
        let errors = validate(&cards, 20, 50);
        for field in [
            "max_minutes",
            "max_turns",
            "brief",
            "done_criteria",
            "after",
        ] {
            assert!(errors.iter().any(|e| e.field == field));
        }
        assert!(errors.iter().any(|e| e.message.contains("闭环")));
    }
}
