//! 实际接收方的当轮记忆。选取受信的输入字段，不解析历史、唤醒摘要、工具结果或正文。
use super::db::id;
use super::*;
use crate::error::Error;
use crate::event::{MemoryOrigin as Origin, Prompt, PromptBlock, Source};
use crate::host::SessionRole;
use crate::memory::{Recall, RecallInput, reference::Reference};
use crate::router::SessionInfo;

pub(super) fn text_blocks(prompt: &Prompt) -> String {
    prompt
        .content
        .iter()
        .filter_map(|block| match block {
            PromptBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<String>()
}

fn select(input: &mut RecallInput, origin: Origin, refs: &[crate::config::MemoryRef]) {
    for r in refs {
        if let Ok(target) = Reference::new(&r.block, &r.key) {
            input.selected.push((origin, target))
        }
    }
}

#[async_trait::async_trait]
impl crate::router::DeliveryContext for Orchestrator {
    async fn prepare(&self, info: &SessionInfo, prompt: &Prompt) -> Result<Recall> {
        if info.role == SessionRole::MemoryCurator {
            return self.curator_context(info, prompt).await;
        }
        let config = self.config.current();
        let group = config.team(&info.team)?;
        let memory = self.session_memory(&info.id)?;
        if memory.names(&info.team)?.is_empty() {
            return Ok(Recall::default());
        }
        let mut input = RecallInput {
            navigation: true,
            automatic: true,
            ..Default::default()
        };
        if prompt.source == Source::Me {
            input.texts.push((Origin::UserMessage, text_blocks(prompt)));
        }
        if let Some(a) = &info.assignment {
            let p = self.assignment_params(a)?;
            let origin = if p.request.is_some() {
                Origin::Delegation
            } else {
                Origin::Assignment
            };
            input.texts.push((origin, p.brief));
            if let Some(text) = p.done_criteria {
                input.texts.push((origin, text));
            }
            select(&mut input, origin, &p.memory_refs);
        }
        if let Some(task) = &info.task {
            let (prompt, rendered, selection): (String, bool, Option<String>) =
                self.store.conn().query_row(
                "SELECT prompt,rendered_template,memory FROM tasks WHERE id=? AND team=? AND cycle=?",
                rusqlite::params![id(task.as_str(), "t_")?, info.team.as_str(), info.cycle],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
            input.texts.push((
                if rendered {
                    Origin::Template
                } else {
                    Origin::Task
                },
                prompt,
            ));
            for r in self
                .requirements(task)?
                .into_iter()
                .filter(|r| Some(r.cycle) == info.cycle)
            {
                input.texts.push((Origin::Task, r.text));
                if let Some(text) = r.done_criteria {
                    input.texts.push((Origin::Task, text))
                }
            }
            if let Some(raw) = selection {
                select(
                    &mut input,
                    Origin::Task,
                    &serde_json::from_str::<crate::config::MemorySelection>(&raw)?.refs,
                );
            }
            if let Some(s) = self.template_memory(task)? {
                select(&mut input, Origin::Template, &s.refs)
            }
        }
        let (_, agent) = config.global.agent_for(group, info.member.as_str())?;
        if let Some(system) = &agent.prompt_text {
            input.texts.push((Origin::SystemPrompt, system.clone()))
        }
        input
            .texts
            .push((Origin::ProjectRule, group.rules_text.clone()));
        let recall = memory.recall(&info.team, input).await?;
        if !Arc::ptr_eq(&config, &self.config.current())
            || memory.names(&info.team)? != self.session_memory(&info.id)?.names(&info.team)?
        {
            return Err(Error::unavailable());
        }
        Ok(recall)
    }
}

impl Orchestrator {
    pub(crate) fn session_memory(&self, session: &SessionId) -> Result<Memory> {
        let info = self.router.get_session(session)?;
        let memory = self
            .memory
            .scoped(&info.team, Some(&info.member), info.task.as_ref())?;
        if info.role == SessionRole::MemoryCurator {
            let op = self.curator_operation(&info)?;
            let selected = op
                .read_blocks
                .iter()
                .filter(|b| {
                    memory
                        .review_binding(&info.team, b)
                        .is_ok_and(|binding| op.bindings.get(*b) == Some(&binding))
                })
                .cloned()
                .collect::<Vec<_>>();
            return memory.narrow(&info.team, &selected);
        }
        Ok(memory)
    }
}
