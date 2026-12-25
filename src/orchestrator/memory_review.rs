//! 快照只在用户指定的 Dreaming 中检查，不自动修改正文或字段。
use super::{memory_desk::Location, *};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
impl Orchestrator {
    pub fn memory_reviews(&self, p: Location) -> Result<Vec<Value>> {
        let team = &p.scope.team;
        let memory = self
            .memory
            .scoped(team, p.scope.member.as_ref(), p.scope.task.as_ref())?;
        let binding = memory.review_binding(team, &p.block)?;
        let key = if p.key.is_empty() {
            None
        } else {
            Some(crate::memory::reference::canonical_key(&p.key)?)
        };
        let conn = self.store.conn();
        let mut stmt=conn.prepare("SELECT result FROM memory_reviews WHERE id IN
            (SELECT max(id) FROM memory_reviews WHERE team=?1 AND block=?2 AND binding=?3 AND (?4 IS NULL OR entry=?4) GROUP BY entry) ORDER BY id DESC")?;
        let rows = stmt.query_map(params![team.as_str(), p.block, binding, key], |r| {
            db::decode::<Value>(r.get(0)?)
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
    pub(super) async fn check_authority(&self, team: &TeamId, doc: &Value) -> Result<Value> {
        let block = doc["block"]
            .as_str()
            .ok_or_else(crate::Error::unavailable)?;
        let key = doc["key"].as_str().ok_or_else(crate::Error::unavailable)?;
        let binding = self.memory.review_binding(team, block)?;
        let outcome = self.memory.review_evidence(team, block, doc).await;
        if self.memory.review_binding(team, block)? != binding
            || self.memory.agent_entry(team, block, key).await?["entry_version"]
                != doc["entry_version"]
        {
            return Err(crate::Error::conflict(
                "entry_changed",
                "快照核对期间来源或条目已变化",
            ));
        }
        let checked = chrono::Utc::now().to_rfc3339();
        let conn = self.store.conn();
        let previous:Option<(Option<String>,Option<String>,Value)>=conn.query_row(
            "SELECT verified,fingerprint,result FROM memory_reviews WHERE team=? AND block=? AND binding=? AND entry=? ORDER BY id DESC LIMIT 1",
            params![team.as_str(),block,binding,key],|r|Ok((r.get(0)?,r.get(1)?,db::decode(r.get(2)?)?))).optional()?;
        let mut verified = previous.as_ref().and_then(|p| p.0.clone());
        let mut fingerprint = None;
        let mut evidence = previous
            .as_ref()
            .map(|p| p.2["evidence"].clone())
            .unwrap_or_default();
        let mut details = Value::Null;
        let reason = match outcome {
            Ok(read) => {
                let same = previous.as_ref().and_then(|p| p.1.as_ref()) == Some(&read.fingerprint);
                fingerprint = Some(read.fingerprint);
                let snapshot = read.snapshot;
                let matches = snapshot.entry_version.as_deref() == doc["entry_version"].as_str();
                if snapshot.verified && matches {
                    verified = Some(checked.clone());
                    evidence = json!(snapshot.evidence);
                }
                details = json!(snapshot);
                if same {
                    details["candidate"] = Value::Null
                }
                if !matches {
                    "缺少当前条目版本的依据"
                } else if !snapshot.verified {
                    "证据不足，待核实"
                } else if same {
                    "来源无变化"
                } else {
                    "依据支持当前版本"
                }
                .into()
            }
            Err(e) => e.to_string(),
        };
        let result = json!({"key":key,"checked":checked,"verified":verified,"entry_version":doc["entry_version"],"reason":reason,"evidence":evidence});
        conn.execute("INSERT INTO memory_reviews(team,block,binding,entry,fingerprint,checked,verified,result) VALUES(?,?,?,?,?,?,?,?)",
            params![team.as_str(),block,binding,key,fingerprint,checked,verified,result.to_string()])?;
        Ok(json!({"record":result,"snapshot":details}))
    }
}
