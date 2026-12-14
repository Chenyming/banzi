//! 等待边只来自已提交的协助、前置分派、独占成员和工作树租约。
use super::db::id;
use super::*;
use crate::Error;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::path::Path;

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

fn lease_holders(conn: &Connection, checkout: &str) -> Result<Vec<i64>> {
    let cwd:Option<String>=conn.query_row("SELECT s.cwd FROM capability_requests c JOIN assignments a ON a.id=c.assignment_id JOIN sessions s ON s.id=a.session_id WHERE c.id=?",[id(checkout,"c_")?],|r|r.get(0)).optional()?;
    let mut owners = Vec::new();
    if let Some(cwd) = cwd {
        let want = Path::new(&cwd);
        let mut stmt = conn.prepare("SELECT root_path,assignment_id FROM leases")?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let path: String = r.get(0)?;
            if want.starts_with(&path) || Path::new(&path).starts_with(want) {
                owners.push(r.get(1)?);
            }
        }
    }
    Ok(owners)
}

pub(super) fn check(
    conn: &Connection,
    team: &TeamId,
    req: &CapabilityRequestInfo,
    member: &MemberId,
    after: &[AssignmentId],
) -> Result<()> {
    let owner = id(req.requester.as_str(), "a_")?;
    let mut graph = Edges::new();
    let mut stmt=conn.prepare("SELECT requester_id,assignment_id FROM capability_status WHERE status='assigned'
        UNION SELECT q.id,h.id FROM assignments q JOIN tasks t ON t.id=q.task_id JOIN tasks u ON u.team=t.team JOIN assignments h ON h.task_id=u.id AND h.member=q.member
          WHERE q.state='queued' AND h.state IN ('running','waiting','blocked')
        UNION SELECT q.id,CAST(substr(j.value,3) AS INTEGER) FROM assignments q,json_each(q.params,'$.after') j WHERE q.state='queued'")?;
    for pair in stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (a, b) = pair?;
        graph.entry(a).or_default().push(b);
    }
    let mut stmt=conn.prepare("SELECT a.id,json_extract(c.args,'$.checkout_request') FROM assignments a JOIN capability_requests c ON c.assignment_id=a.id WHERE a.state='queued' AND json_extract(c.args,'$.checkout_request') IS NOT NULL")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))? {
        let (assignment, checkout) = row?;
        graph.entry(assignment).or_default().extend(
            lease_holders(conn, &checkout)?
                .into_iter()
                .filter(|a| *a != assignment),
        );
    }
    let mut needs=conn.prepare("SELECT a.id FROM assignments a JOIN tasks t ON t.id=a.task_id WHERE t.team=? AND a.member=? AND a.state IN ('running','waiting','blocked')")?
        .query_map(params![team.as_str(),member.as_str()],|r|r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for a in after {
        needs.push(id(a.as_str(), "a_")?);
    }
    if let Some(checkout) = req.args["checkout_request"].as_str() {
        needs.extend(
            lease_holders(conn, checkout)?
                .into_iter()
                .filter(|a| req.assignment.as_ref() != Some(&AssignmentId::from_seq(*a))),
        );
    }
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
