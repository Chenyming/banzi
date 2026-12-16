//! 只检查真实的协助等待和成员占用。独立移交不阻塞来源。
use super::db::id;
use super::*;
use crate::Error;
use rusqlite::{Connection, params};
use std::collections::BTreeMap;

type Edges = BTreeMap<i64, Vec<i64>>;

fn path_to(graph: &Edges, mut stack: Vec<i64>, target: i64) -> Option<Vec<i64>> {
    let mut parents = BTreeMap::new();
    for &root in &stack {
        parents.insert(root, None);
    }
    while let Some(node) = stack.pop() {
        if node == target {
            let mut path = vec![node];
            let mut cursor = node;
            while let Some(Some(parent)) = parents.get(&cursor) {
                path.push(*parent);
                cursor = *parent;
            }
            path.reverse();
            return Some(path);
        }
        for &next in graph.get(&node).into_iter().flatten() {
            if let std::collections::btree_map::Entry::Vacant(entry) = parents.entry(next) {
                entry.insert(Some(node));
                stack.push(next);
            }
        }
    }
    None
}

pub(super) fn check(conn: &Connection, req: &DelegationInfo, member: &MemberId) -> Result<()> {
    let owner = id(req.requester.as_str(), "a_")?;
    if conn.query_row(
        "SELECT member FROM assignments WHERE id=?",
        [owner],
        |row| row.get::<_, String>(0),
    )? == member.as_str()
    {
        return Err(Error::InvalidState("不能把委派卡派回给来源成员".into()));
    }
    if req.envelope.mode == DelegateMode::Handoff {
        return Ok(());
    }
    let mut graph = Edges::new();
    let mut stmt=conn.prepare("SELECT requester_id,assignment_id FROM delegation_status WHERE task_id=?1 AND status='assigned' AND mode='assist'
        UNION SELECT q.id,h.id FROM assignments q JOIN assignments h ON h.task_id=q.task_id AND h.member=q.member
          WHERE q.task_id=?1 AND q.state='queued' AND h.state IN ('running','waiting','blocked')")?;
    for pair in stmt.query_map([id(req.task.as_str(), "t_")?], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })? {
        let (a, b) = pair?;
        graph.entry(a).or_default().push(b);
    }
    let needs=conn.prepare("SELECT a.id FROM assignments a WHERE a.task_id=? AND a.member=? AND a.state IN ('running','waiting','blocked')")?
        .query_map(params![id(req.task.as_str(),"t_")?,member.as_str()],|r|r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    if let Some(chain) = path_to(&graph, needs, owner) {
        let path = chain
            .into_iter()
            .map(|a| format!("a_{a}"))
            .collect::<Vec<_>>()
            .join(" → ");
        return Err(Error::InvalidState(format!(
            "等待闭环：{} → {}（{member}） → {path}",
            req.requester, req.id
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waits_include_indirect_hold_and_ignore_unrelated_cycles() {
        let graph = Edges::from([(1, vec![2]), (2, vec![3]), (4, vec![5]), (5, vec![4])]);
        assert_eq!(path_to(&graph, vec![1], 3), Some(vec![1, 2, 3]));
        assert_eq!(path_to(&graph, vec![4], 3), None);
    }
}
