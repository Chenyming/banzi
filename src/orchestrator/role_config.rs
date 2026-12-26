//! 保存时检查磁盘候选，发布时再按真实运行记录检查，不能靠上次有效配置推断移除清单。
use super::{Caller, MemberId, Orchestrator, TeamId};
use crate::{
    config::{Config, PromptScope, TeamConfig, TeamEntry, editor, watch::ReloadOutcome},
    error::{Error, Result},
    workspace::managed,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::Arc;

type References = BTreeMap<TeamId, BTreeSet<(String, String)>>;

fn missing(team: Option<&TeamConfig>, references: &BTreeSet<(String, String)>) -> Vec<String> {
    references
        .iter()
        .filter(|(member, _)| team.is_none_or(|t| t.role(member).is_err()))
        .map(|(member, reason)| format!("{member} 仍有{reason}"))
        .collect()
}

impl Orchestrator {
    fn role_references(&self) -> Result<References> {
        let mut refs = References::new();
        for live in self.host.instances() {
            refs.entry(live.team).or_default().insert((
                live.instance.member.as_str().into(),
                format!("运行实例 {}", live.session),
            ));
        }
        let conn = self.store.conn();
        // preparing 和手动暂停的分派在 assignments 中仍为 queued，不能只查运行会话。
        let mut assignments = conn.prepare(
            "SELECT t.team,a.member,t.id,a.id,a.state,a.preparing FROM assignments a
             JOIN tasks t ON t.id=a.task_id WHERE t.ended_at IS NULL AND a.cycle=t.cycle
             AND a.state IN ('queued','running','waiting','blocked')",
        )?;
        let mut rows = assignments.query([])?;
        while let Some(row) = rows.next()? {
            let task: i64 = row.get(2)?;
            let id: i64 = row.get(3)?;
            let state: String = row.get(4)?;
            let phase = match state.as_str() {
                "queued" if row.get::<_, bool>(5)? => "准备中的分派",
                "queued" => "排队或暂停的卡片",
                _ => "执行中的分派",
            };
            refs.entry(TeamId::from(row.get::<_, String>(0)?))
                .or_default()
                .insert((row.get(1)?, format!("{phase} t_{task} / a_{id}")));
        }
        let mut curators = conn.prepare(
            "SELECT s.team,s.id,s.closed_at IS NULL,a.error IS NOT NULL AND a.retired=0 FROM sessions s
             LEFT JOIN conversation_archives a ON a.session_id=s.id
             WHERE s.role='memory_curator' AND (s.closed_at IS NULL OR (a.error IS NOT NULL AND a.retired=0))"
        )?;
        let mut rows = curators.query([])?;
        while let Some(row) = rows.next()? {
            let refs = refs
                .entry(TeamId::from(row.get::<_, String>(0)?))
                .or_default();
            let session: i64 = row.get(1)?;
            if row.get::<_, bool>(2)? {
                refs.insert((
                    MemberId::CURATOR.into(),
                    format!("未关闭的会话 s_{session}"),
                ));
            }
            if row.get::<_, bool>(3)? {
                refs.insert((
                    MemberId::CURATOR.into(),
                    format!("未解决的写档错误 s_{session}"),
                ));
            }
        }
        Ok(refs)
    }

    pub(crate) fn validate_live_roles(&self, candidate: &mut Config) {
        let refs = match self.role_references() {
            Ok(refs) => refs,
            Err(e) => {
                for team in candidate.teams.values_mut() {
                    *team = TeamEntry::Broken {
                        errors: vec![format!("无法核对角色使用情况，{e}")],
                    };
                }
                return;
            }
        };
        for (id, refs) in refs {
            let errors = match candidate.teams.get(&id) {
                Some(TeamEntry::Ok(team)) => missing(Some(team), &refs),
                Some(TeamEntry::Broken { .. }) => continue,
                None => missing(None, &refs),
            };
            if !errors.is_empty() {
                candidate.teams.insert(id, TeamEntry::Broken { errors });
            }
        }
    }

    fn check_role_removal(&self, old: Option<&TeamConfig>, team: &TeamConfig) -> Result<()> {
        let refs = self.role_references()?;
        let mut blockers = Vec::new();
        if let Some(items) = refs.get(&TeamId::from(team.name.as_str())) {
            blockers.extend(missing(Some(team), items));
        }
        if let Some(previous) = old.filter(|t| t.name != team.name)
            && let Some(items) = refs.get(&TeamId::from(previous.name.as_str()))
        {
            blockers.extend(missing(None, items));
        }
        for template in &team.templates {
            for member in template
                .members
                .iter()
                .chain(template.reference_flow.iter().map(|step| &step.member))
            {
                if team.member(member).is_none() {
                    blockers.push(format!("任务模板 {} 引用了成员 {member}", template.id));
                }
            }
        }
        if blockers.is_empty() {
            Ok(())
        } else {
            Err(Error::RoleBlockers(blockers))
        }
    }

    pub async fn save_config(
        self: &Arc<Self>,
        caller: Caller,
        file: String,
        previous: Option<String>,
        text: String,
        changes: Vec<editor::Change>,
    ) -> Result<Value> {
        Self::require_me(&caller)?;
        let _schedule = self.scheduling.lock().await;
        let _launch = self.launching.lock().await;
        let orch = self.clone();
        tokio::task::spawn_blocking(move || {
            let _guard = orch
                .reloading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            editor::save_rendered_checked(
                &orch.dirs,
                &file,
                previous.as_deref(),
                &text,
                changes,
                |old, team| orch.check_role_removal(old, team),
            )
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub(crate) async fn reload_service(self: &Arc<Self>) -> Result<ReloadOutcome> {
        let _schedule = self.scheduling.lock().await;
        let _launch = self.launching.lock().await;
        let orch = self.clone();
        tokio::task::spawn_blocking(move || orch.reload_config())
            .await
            .map_err(anyhow::Error::from)?
    }

    fn rule_file(&self, scope: PromptScope, target: &str) -> Result<std::path::PathBuf> {
        let config = self.config.current();
        let team = TeamId::from(target);
        managed::verify_meta(&self.dirs, &team, &config.team(&team)?.repo.meta_branch)?;
        config.prompt_path(&self.dirs, scope, target)
    }

    pub fn prompt_file(&self, scope: PromptScope, target: &str) -> Result<String> {
        let path = self.rule_file(scope, target)?;
        match crate::config::read_rule_text(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            other => Ok(other?),
        }
    }

    pub fn save_prompt(
        &self,
        scope: PromptScope,
        target: &str,
        previous: &str,
        content: &str,
    ) -> Result<()> {
        let _guard = self
            .reloading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let path = self.rule_file(scope, target)?;
        let mut file = tempfile::NamedTempFile::new_in(
            path.parent()
                .ok_or_else(|| Error::Config("缺少规则目录".into()))?,
        )?;
        file.write_all(content.as_bytes())?;
        let conflict = || Error::InvalidState("规则已被修改，请重新读取后保存".into());
        match crate::config::read_rule_text(&path) {
            Ok(text) if text == previous => {
                file.as_file()
                    .set_permissions(path.metadata()?.permissions())?;
                file.as_file().sync_all()?;
                file.persist(path).map_err(|e| e.error)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && previous.is_empty() => {
                file.as_file().sync_all()?;
                file.persist_noclobber(path).map_err(|e| {
                    if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                        conflict()
                    } else {
                        e.error.into()
                    }
                })?;
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => return Err(conflict()),
        }
        Ok(())
    }
}
