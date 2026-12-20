//! 按明确的来源映射复核。语义修订必须进入原项目组收件箱。
use super::{memory_desk::Location, *};
use crate::{
    Error,
    memory::{Destination, Layer, ProposeParams},
    store::events::{BusinessEvent, EventKind},
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

impl Orchestrator {
    pub fn memory_reviews(&self, p: Location) -> Result<Vec<Value>> {
        let team = &p.scope.team;
        let binding = self.memory.review_binding(team, &p.block)?;
        let conn = self.store.conn();
        let mut stmt=conn.prepare("SELECT result FROM memory_reviews WHERE id IN (SELECT max(id) FROM memory_reviews WHERE team=? AND block=? AND binding=? GROUP BY entry) ORDER BY id DESC")?;
        let rows = stmt.query_map(params![team.as_str(), p.block, binding], |r| {
            db::decode::<Value>(r.get(0)?)
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub async fn run_memory_review(&self, caller: Caller, p: Location) -> Result<Vec<Value>> {
        Self::require_me(&caller)?;
        self.review_range(caller, &p.scope.team, &p.block, &p.key)
            .await
    }

    pub(crate) async fn scheduled_memory_review(&self) -> Result<()> {
        let config = self.config.current();
        let now = chrono::Utc::now().timestamp();
        for (block, policy) in &config.global.memory.blocks {
            let Some(hours) = policy.review_hours else {
                continue;
            };
            let Some(team) = config.teams.iter().find_map(|(id, t)| match t {
                crate::config::TeamEntry::Ok(g) if g.mounted_memory().contains(block) => Some(id),
                _ => None,
            }) else {
                continue;
            };
            let binding = self.memory.review_binding(team, block)?;
            let due=self.store.conn().execute("INSERT INTO memory_schedules VALUES(?,?) ON CONFLICT(binding) DO UPDATE SET started=excluded.started WHERE started<=?",params![binding,now,now-i64::from(hours)*3600])?;
            if due != 0
                && let Err(e) = self.review_range(Caller::System, team, block, "").await
            {
                tracing::warn!(%block,%e,"定期来源复核失败，保留原文")
            }
        }
        Ok(())
    }

    async fn review_range(
        &self,
        caller: Caller,
        team: &TeamId,
        block: &str,
        key: &str,
    ) -> Result<Vec<Value>> {
        let _review = self.memory_reviews.lock().await;
        let binding = self.memory.review_binding(team, block)?;
        let keys = if key.is_empty() {
            self.memory
                .find_entries(team, "", Some(block), &[], usize::MAX)
                .await?
                .into_iter()
                .map(|e| e.key)
                .filter(|k| !matches!(k.as_str(), "MEMORY.md" | "_pinned.md" | "_index.md"))
                .collect()
        } else {
            vec![if key.ends_with(".md") {
                key.into()
            } else {
                format!("{key}.md")
            }]
        };
        let mut results = vec![];
        for key in keys {
            if self.memory.review_binding(team, block)? != binding {
                return Err(Error::InvalidState("复核期间配置已变化".into()));
            }
            let last=self.store.conn().query_row("SELECT fingerprint,verified,result FROM memory_reviews WHERE team=? AND block=? AND binding=? AND entry=? ORDER BY id DESC LIMIT 1",
                params![team.as_str(),block,binding,key],|r|Ok((r.get::<_,Option<String>>(0)?,r.get::<_,Option<String>>(1)?,db::decode::<Value>(r.get(2)?)?))).optional()?;
            let mut fingerprint = last.as_ref().and_then(|r| r.0.clone());
            let mut verified = last.as_ref().and_then(|r| r.1.clone());
            let mut result = match self
                .check_entry(team, block, &key, &binding, fingerprint.as_deref())
                .await
            {
                Ok((fp, mut row)) => {
                    fingerprint = Some(fp);
                    if row["status"] == "跳过"
                        && let Some((_, _, old)) = &last
                    {
                        row["proposal"] = old["proposal"].clone();
                    }
                    row
                }
                Err(e) => json!({"status":"待核实","reason":e.to_string()}),
            };
            let now = chrono::Utc::now().to_rfc3339();
            if result["status"] == "核实通过" || result["status"] == "自动同步" {
                verified = Some(now.clone())
            }
            result["block"] = json!(block);
            result["key"] = json!(key);
            result["checked"] = json!(now);
            result["verified"] = json!(verified);
            let mut event = BusinessEvent::new(EventKind::MemoryReviewed, db::actor(&caller));
            event.team = Some(team.clone());
            event.data = result.clone();
            self.store.conn().execute("INSERT INTO memory_reviews(team,block,binding,entry,fingerprint,checked,verified,result) VALUES(?,?,?,?,?,?,?,?)",
                params![team.as_str(),block,binding,key,fingerprint,now,verified,result.to_string()])?;
            self.store.append_event(&event)?;
            results.push(result)
        }
        Ok(results)
    }

    async fn check_entry(
        &self,
        team: &TeamId,
        block: &str,
        key: &str,
        binding: &str,
        previous: Option<&str>,
    ) -> Result<(String, Value)> {
        let doc = self.memory.document(team, block, key).await?;
        let evidence = self.memory.review_evidence(team, block, &doc).await?;
        let fp = evidence.fingerprint;
        let snapshot = evidence.snapshot;
        let reason = format!("{} · 版本 {}", snapshot.evidence, snapshot.version);
        if previous == Some(&fp) {
            return Ok((fp, json!({"status":"跳过","reason":"条目和依据均未变化"})));
        }
        let matched = snapshot
            .entry_version
            .as_ref()
            .is_some_and(|v| doc["version"] == *v);
        if snapshot.entry_version.is_some() && !matched {
            return Err(Error::InvalidState("原文已变化，须重新核对依据".into()));
        }
        if let Some(task) = &snapshot.review_task {
            if !matched
                || self.task_info(task)?.team != *team
                || self
                    .config
                    .current()
                    .global
                    .memory
                    .blocks
                    .get(block)
                    .and_then(|b| b.curator.as_ref())
                    .is_none()
            {
                return Err(Error::Denied(
                    "提交语义调查需指定本组的终态任务、原文版本及块管理员".into(),
                ));
            }
            let review = super::curation::Investigation {
                block: block.into(),
                key: key.into(),
                binding: binding.into(),
                version: doc["version"].as_str().unwrap_or_default().into(),
                fingerprint: fp.clone(),
            };
            self.queue_curation(Caller::System, task, Some(block), Some(&review))?;
            return Ok((
                fp,
                json!({"status":"已交管理员","reason":reason,"task":task}),
            ));
        }
        let automatic = snapshot.candidate.is_none() && evidence.updates.is_some();
        if !automatic && snapshot.candidate.is_none() {
            if matched && snapshot.verified {
                return Ok((fp, json!({"status":"核实通过","reason":reason})));
            }
            if evidence.matched_fields {
                return Ok((fp, json!({"status":"跳过","reason":"权威字段与原文一致"})));
            }
            return Err(Error::InvalidState(
                "缺少对应版本的核实结论或授权字段，保留原文".into(),
            ));
        }
        let _decision = self.memory_decisions.lock().await;
        let content = snapshot
            .candidate
            .unwrap_or_else(|| doc["content"].as_str().unwrap_or_default().into());
        let destination = Destination {
            preserve_body: automatic,
            block: Some(block.into()),
            key: Some(key.into()),
            version: doc["version"].as_str().map(String::from),
            scope: Some(format!("{block}/{key}")),
            fields: evidence.updates.clone(),
            ..Default::default()
        };
        if self.memory.review_binding(team, block)? != binding {
            return Err(Error::InvalidState("授权已变化".into()));
        }
        let proposal = self
            .memory
            .propose_from(
                team,
                None,
                None,
                None,
                ProposeParams {
                    content,
                    path: None,
                    layer: Layer::Team,
                    evidence: reason.clone(),
                },
                destination,
            )
            .await?;
        let mut event = BusinessEvent::new(EventKind::MemoryProposed, db::actor(&Caller::System));
        event.team = Some(team.clone());
        event.data = json!(proposal);
        self.store.append_event(&event)?;
        let mut row = json!({"status":"待审修订","reason":reason,"proposal":proposal.id});
        if automatic {
            row["before"] = doc["metadata"]["authority"].clone();
            row["after"] = json!(evidence.updates);
            if self
                .memory
                .review_evidence(team, block, &doc)
                .await
                .is_ok_and(|e| e.fingerprint == fp)
                && self.memory.review_binding(team, block)? == binding
            {
                match self
                    .apply_review_locked(Caller::System, &proposal.id, true, None)
                    .await
                {
                    Ok(()) => {
                        row["status"] = json!("自动同步");
                        row["proposal"] = Value::Null
                    }
                    Err(e) => row["reason"] = json!(e.to_string()),
                }
            } else {
                row["reason"] = json!("授权或依据已变化，保留草稿")
            }
        }
        Ok((fp, row))
    }
}
