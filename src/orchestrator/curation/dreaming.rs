//! 清单固定选项和版本，阅读与完成是两个独立动作。进度仅存在当前实例。
use super::*;
use crate::memory::{Browse, Operation};
use std::collections::BTreeSet;

fn changed() -> Error {
    Error::conflict("entry_changed", "该项已变化，已从本批跳过")
}

impl Orchestrator {
    fn skip_selection(&self, s: &SessionId, target: Reference) {
        if let Some(state) = self.curators().get_mut(s) {
            state.checked.remove(&target);
            state.skipped.insert(target, "条目或授权已变化".into());
        }
    }
    pub(super) fn visible_target(&self, info: &SessionInfo, op: &Plan, block: &str) -> bool {
        self.curator_memory(&info.team)
            .and_then(|m| m.review_binding(&info.team, block))
            .is_ok_and(|id| op.bindings.get(block) == Some(&id))
    }
    pub(super) fn visible_progress(&self, info: &SessionInfo, r: &State) -> Result<Value> {
        let Some(op) = &r.operation else {
            return Ok(Value::Null);
        };
        if !op.dreaming {
            return Ok(Value::Null);
        }
        let mut items = vec![];
        let (mut checked, mut skipped, mut insufficient, mut investigate) = (0, 0, 0, 0);
        let visible: BTreeSet<_> = op
            .read_blocks
            .iter()
            .filter(|b| self.visible_target(info, op, b))
            .collect();
        for item in &op.targets {
            let key = item.target();
            if !visible.contains(&key.block) {
                skipped += 1;
                items.push(json!({"state":"changed_skipped","reason":"unavailable"}));
                continue;
            }
            let mut row = json!(item);
            if let Some(reason) = r.skipped.get(&key) {
                skipped += 1;
                row["state"] = json!("changed_skipped");
                row["reason"] = json!(reason);
            } else if let Some(&(i, q)) = r.checked.get(&key) {
                checked += 1;
                insufficient += usize::from(i);
                investigate += usize::from(q);
                row["state"] = json!("checked");
                row["insufficient"] = json!(i);
                row["investigate"] = json!(q);
            } else {
                row["state"] = json!("unchecked");
            }
            items.push(row);
        }
        Ok(
            json!({"total":items.len(),"checked":checked,"unchecked":items.len()-checked-skipped,
            "changed_skipped":skipped,"insufficient":insufficient,"investigate":investigate,"items":items}),
        )
    }

    pub(super) async fn summarize_dreaming(&self, info: &SessionInfo) {
        let Some(op) = self
            .curators()
            .get(&info.id)
            .and_then(|s| s.operation.clone())
            .filter(|op| op.dreaming)
        else {
            return;
        };
        let mut current = BTreeMap::new();
        if let Ok(memory) = self
            .curator_memory(&info.team)
            .and_then(|m| m.narrow(&info.team, &op.read_blocks))
            && let Ok(rows) = memory.find_entries(&info.team, &Browse::default()).await
        {
            for row in rows {
                if let Some(version) = row.entry_version {
                    current.insert(
                        Reference {
                            block: row.block,
                            key: row.key,
                        },
                        version,
                    );
                }
            }
        }
        for item in &op.targets {
            if current.get(&item.target()) != Some(&item.entry_version)
                || !self.visible_target(info, &op, &item.block)
            {
                self.skip_selection(&info.id, item.target());
            }
        }
    }

    pub(in crate::orchestrator) async fn dreaming_page(
        &self,
        info: &SessionInfo,
        p: DreamingList,
    ) -> Result<Value> {
        let op = self.curator_operation(info)?;
        if !op.dreaming {
            return Err(Error::Denied("本轮没有用户确认的 Dreaming".into()));
        }
        let limit = p.limit.unwrap_or(50).min(50);
        if limit == 0 {
            return Err(Error::InvalidParams("limit 须大于零".into()));
        }
        self.summarize_dreaming(info).await;
        let states = self.curators();
        let r = states.get(&info.id).ok_or_else(turn_changed)?;
        let mut result = self.visible_progress(info, r)?;
        let rows = result["items"].as_array_mut().ok_or_else(turn_changed)?;
        let total = rows.len();
        let offset = p.cursor.unwrap_or_default().min(total);
        let end = (offset + limit).min(total);
        *rows = rows.drain(offset..end).collect();
        result["next_cursor"] = json!((end < total).then_some(end));
        Ok(result)
    }

    pub(in crate::orchestrator) async fn curator_validate_read(
        &self,
        info: &SessionInfo,
        doc: &mut Value,
    ) -> Result<()> {
        let op = self.curator_operation(info)?;
        let block = doc["block"]
            .as_str()
            .ok_or_else(Error::unavailable)?
            .to_owned();
        let key = doc["key"]
            .as_str()
            .ok_or_else(Error::unavailable)?
            .to_owned();
        let target = Reference::new(&block, &key)?;
        if !self.visible_target(info, &op, &block) {
            return Err(Error::unavailable());
        }
        if let Some(item) = op.targets.iter().find(|i| i.block == block && i.key == key) {
            if doc["entry_version"] != item.entry_version
                || self
                    .curators()
                    .get(&info.id)
                    .is_some_and(|r| r.skipped.contains_key(&target))
            {
                self.skip_selection(&info.id, target);
                return Err(changed());
            }
            if op.authority
                && self
                    .config
                    .current()
                    .global
                    .memory
                    .blocks
                    .get(&block)
                    .is_some_and(|b| b.authority.is_some())
            {
                doc["authority"] = self.check_authority(&info.team, doc).await?;
            }
        }
        Ok(())
    }

    pub(in crate::orchestrator) async fn dreaming_check(
        &self,
        info: &SessionInfo,
        p: DreamingCheck,
    ) -> Result<Value> {
        let op = self.curator_operation(info)?;
        let target = Reference::new(&p.block, &p.key)?;
        if !op.dreaming
            || !op.targets.iter().any(|i| {
                i.block == target.block && i.key == target.key && i.entry_version == p.entry_version
            })
        {
            return Err(Error::unavailable());
        }
        self.require_full_read(info, &target.block, &target.key, &p.entry_version)?;
        let doc = self
            .session_memory(&info.id)?
            .agent_entry(&info.team, &target.block, &target.key)
            .await;
        if doc.is_err()
            || doc?["entry_version"] != p.entry_version
            || !self.visible_target(info, &op, &p.block)
        {
            self.skip_selection(&info.id, target);
            return Err(changed());
        }
        let mut states = self.curators();
        let state = states
            .get_mut(&info.id)
            .filter(|s| {
                s.active && !s.stopping && s.operation.as_ref().is_some_and(|v| Arc::ptr_eq(v, &op))
            })
            .ok_or_else(turn_changed)?;
        if state.skipped.contains_key(&target) {
            return Err(changed());
        }
        state
            .checked
            .insert(target, (p.insufficient, p.investigate));
        Ok(
            json!({"checked":state.checked.len(),"total":op.targets.len(),"changed_skipped":state.skipped.len()}),
        )
    }

    pub(in crate::orchestrator) async fn curator_validate_proposal(
        &self,
        info: &SessionInfo,
        c: &Candidate,
        sources: &[DraftRef],
    ) -> Result<()> {
        let op = self.curator_operation(info)?;
        if !op.propose_blocks.contains(&c.block) || !self.visible_target(info, &op, &c.block) {
            return Err(Error::Denied("超出用户允许的提议范围".into()));
        }
        let memory = self.session_memory(&info.id)?;
        for source in sources {
            memory.agent_draft(
                &info.team,
                &source.proposal_id,
                Some(source.expected_revision),
            )?;
        }
        if op.dreaming {
            let target = Reference::new(&c.block, &c.source_key()?)?;
            if c.operation != Operation::Create {
                let item = op
                    .targets
                    .iter()
                    .find(|i| i.block == target.block && i.key == target.key)
                    .ok_or_else(Error::unavailable)?;
                let doc = memory
                    .agent_entry(&info.team, &target.block, &target.key)
                    .await;
                if doc.is_err()
                    || doc?["entry_version"] != item.entry_version
                    || self
                        .curators()
                        .get(&info.id)
                        .is_some_and(|s| s.skipped.contains_key(&target))
                {
                    self.skip_selection(&info.id, target);
                    return Err(changed());
                }
            } else {
                // 可从只读来源拟到另一个可写块，但必须有本批实际查阅且仍匹配的材料。
                self.summarize_dreaming(info).await;
                let skipped = self
                    .curators()
                    .get(&info.id)
                    .map(|s| s.skipped.clone())
                    .ok_or_else(turn_changed)?;
                if !op.targets.iter().any(|r| {
                    !skipped.contains_key(&r.target())
                        && self
                            .require_full_read(info, &r.block, &r.key, &r.entry_version)
                            .is_ok()
                }) {
                    return Err(Error::Denied("缺少本批仍然有效的已读条目".into()));
                }
            }
        }
        Ok(())
    }

    pub(in crate::orchestrator) fn curator_submitted(&self, info: &SessionInfo, draft: &Draft) {
        if let Some(state) = self.curators().get_mut(&info.id) {
            state.drafts.push(draft.reference());
        }
    }

    pub(in crate::orchestrator) fn suggest_task(
        &self,
        info: &SessionInfo,
        p: SuggestedTask,
    ) -> Result<Value> {
        let op = self.curator_operation(info)?;
        if p.title.trim().is_empty()
            || p.prompt.trim().is_empty()
            || p.deliverables.trim().is_empty()
        {
            return Err(Error::InvalidParams(
                "请同时给出标题、目标和交付要求".into(),
            ));
        }
        for r in &p.refs {
            Reference::new(&r.block, &r.key)?;
            if !self.visible_target(info, &op, &r.block) {
                return Err(Error::unavailable());
            }
        }
        // 同一轮次内的同一份建议在所有窗口使用同一个确认键，后续事件不能改变它。
        let key = digest(&(&info.id, self.router.active_turn(&info.id)?, &p))?;
        let mut states = self.curators();
        let state = states
            .get_mut(&info.id)
            .filter(|s| s.active && !s.stopping)
            .ok_or_else(turn_changed)?;
        state.suggested = Some((key, p));
        Ok(json!({"suggested":true,"created":false}))
    }
}
