//! 技能源只由用户显式刷新。Agent 只能读取当前仍获授权的实例固定版本。
use super::*;
use crate::Error;
use crate::skills::{self, ReadRequest};
use crate::store::events::{Actor, BusinessEvent, EventKind};
use serde_json::Value;

impl Orchestrator {
    pub async fn skill_catalog(
        &self,
        source: Option<String>,
        query: Option<String>,
    ) -> Result<Value> {
        let dirs = self.dirs.clone();
        let config = self.config.current();
        tokio::task::spawn_blocking(move || {
            skills::catalog(&dirs, &config, source.as_deref(), query.as_deref())
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub async fn refresh_skills(&self, source: String) -> Result<Value> {
        let _publication = self
            .memory
            .lock(format!("skill-source:{source}"))
            .lock_owned()
            .await;
        let dirs = self.dirs.clone();
        let config = self.config.current();
        let span = tracing::Span::current();
        let result = tokio::task::spawn_blocking(move || {
            span.in_scope(|| skills::refresh(&dirs, &config, &source))
        })
        .await
        .map_err(anyhow::Error::from)??;
        let mut event = BusinessEvent::new(EventKind::SkillSourceRefreshed, Actor::Me);
        event.data = result.clone();
        self.store.append_event(&event)?;
        Ok(result)
    }

    pub async fn read_skill(&self, req: ReadRequest) -> Result<Value> {
        let dirs = self.dirs.clone();
        let config = self.config.current();
        tokio::task::spawn_blocking(move || skills::read(&dirs, &config, &req))
            .await
            .map_err(anyhow::Error::from)?
    }

    pub fn read_instance_skill(
        &self,
        session: &SessionId,
        generation: i64,
        req: ReadRequest,
    ) -> Result<Value> {
        let info = self.router.get_session(session)?;
        let startup = self.host.startup(session)?;
        if info.role == crate::host::SessionRole::MemoryCurator
            || startup.generation != generation
            || !self.router.is_current_generation(session, generation)
            || matches!(
                self.host.capabilities(session)?.banzi_tools,
                crate::engine::ToolDelivery::None
            )
        {
            return Err(Error::Denied("当前实例不能读取技能".into()));
        }
        let config = self.config.current();
        startup.skills.read(
            &config,
            config.team(&info.team)?,
            info.member.as_str(),
            &req,
        )
    }
}
