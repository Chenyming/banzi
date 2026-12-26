//! 启动配置只保存在运行实例内。续接签名与差异使用同一份有效字段，不含临时设置或任务进度。
use super::{Host, SessionRole};
use crate::config::Config;
use crate::ids::{SessionId, TeamId};
use crate::skills::{Selection, Snapshot};
use crate::{Error, Result, engine};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) struct Startup {
    pub config: Arc<Config>,
    pub fields: Value,
    pub skills: Arc<Snapshot>,
    pub generation: i64,
}

pub(crate) fn signature(fields: &Value) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(fields)?)))
}

/// 只纳入本位置引用的资源。该对象仅用于内部比较，禁止直接返回客户端或写日志。
pub(crate) fn definition(
    config: &Config,
    id: &TeamId,
    member: &str,
    position: SessionRole,
    skills: &Selection,
) -> Result<Value> {
    let team = config.team(id)?;
    let role = team.role(member)?;
    let global = &config.global;
    let engine = global
        .engines
        .get(&role.engine)
        .ok_or_else(|| Error::Config("引擎未登记".into()))?;
    let adapter = engine::build_adapter(engine);
    let auth = engine::auth_home_for_role(adapter.as_ref(), global, role);
    let mut fields = serde_json::to_value(role)?;
    fields["engine_config"] = json!(engine);
    fields["auth"] = json!(auth);
    fields["isolate_native"] = json!(global.memory.isolate_native);
    let mounted = team.mounted_memory();
    let memory = mounted
        .iter()
        .filter(|key| {
            role.memory_blocks
                .as_ref()
                .is_none_or(|list| list.contains(key))
        })
        .map(|key| (key, global.memory.blocks.get(key)))
        .collect::<Vec<_>>();
    fields["memory_blocks"] = json!(memory);
    if position != SessionRole::MemoryCurator {
        let (selected, preload) = team.selected_skills(member);
        fields["rules"] = json!(team.rules_text);
        fields["skills"] = json!(selected);
        fields["preload"] = json!(preload);
        fields["skill_versions"] = skills.identity();
    }
    if position == SessionRole::Superagent {
        fields["roots"] = json!(team.roots);
        fields["members"] = json!(
            team.members
                .iter()
                .map(|m| (&m.id, &m.description, &m.add_dirs))
                .collect::<Vec<_>>()
        );
    }
    if let Some(m) = team.member(member) {
        fields["mode"] = json!(role.mode.as_deref().unwrap_or("full-access"));
        fields["description"] = json!(m.description);
        fields["add_dirs"] = json!(
            m.add_dirs
                .iter()
                .map(|(name, access)| (name, (access, team.roots.get(name))))
                .collect::<BTreeMap<_, _>>()
        );
        fields["cache_env"] = json!(m.cache_env);
        fields["allow_tools"] = json!(m.allow_tools);
        fields["deny_tools"] = json!(m.deny_tools);
        fields["mcp"] = json!(
            m.mcp
                .iter()
                .map(|key| (key, global.mcp.get(key)))
                .collect::<BTreeMap<_, _>>()
        );
        if position == SessionRole::Member {
            fields["allow_delegate"] = json!(m.allow_delegate);
            fields["auto_approve"] = json!(m.auto_approve);
            fields["auto_approve_commands"] = json!(m.auto_approve_commands);
            fields["policy"] = json!(global.policies.worktree);
            fields["tools"] = json!(
                m.tools
                    .iter()
                    .map(|key| {
                        let tool = team.tool(key);
                        (
                            key,
                            tool,
                            tool.and_then(|t| team.repo.commands.get(&t.command)),
                        )
                    })
                    .collect::<Vec<_>>()
            );
        }
    }
    Ok(fields)
}

impl Host {
    pub(crate) fn known_capabilities(
        &self,
        name: &str,
        engine: &crate::config::EngineConfig,
    ) -> Option<engine::Capabilities> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .find_map(|entry| {
                let config = &entry.startup.config;
                let role = config
                    .team(&entry.team)
                    .ok()?
                    .role(entry.instance.member.as_str())
                    .ok()?;
                (role.engine == name && config.global.engines.get(name) == Some(engine))
                    .then_some(entry.capabilities)
            })
    }

    pub(crate) fn startup(&self, session: &SessionId) -> Result<Arc<Startup>> {
        self.running
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session)
            .map(|entry| entry.startup.clone())
            .ok_or_else(|| Error::InvalidState("会话没有运行实例".into()))
    }

    pub fn needs_restart(&self, session: &SessionId) -> Result<bool> {
        let (team, member, role, startup) = {
            let running = self
                .running
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = running
                .get(session)
                .ok_or_else(|| Error::InvalidState("会话没有运行实例".into()))?;
            (
                entry.team.clone(),
                entry.instance.member.clone(),
                entry.role,
                entry.startup.clone(),
            )
        };
        let config = self.config.current();
        let skills = Selection::resolve(&self.dirs, &config, config.team(&team)?, member.as_str())?;
        Ok(definition(&config, &team, member.as_str(), role, &skills)? != startup.fields)
    }
}
