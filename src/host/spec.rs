//! 把 项目角色 + [`LaunchRequest`] 组装成 `engine::SessionSpec`(方案 6.1 的注入层次)。
//!
//! | 层 | 来源 | 这里怎么处理 |
//! |---|---|---|
//! | 会话参数 | 项目角色(模型、模式、工具、MCP、提示词)+ 请求(cwd、附加目录、规则) | 合并进 `SessionSpec` |
//! | 首条 prompt | 分派说明、完成标准、预加载技能、记忆 | 不在这里;由 `orchestrator` 生成后经 router 发送 |
//! | 进程级 | 成员运行目录、环境变量 | `home`、[`instance_env`] |

use super::{LaunchRequest, SessionRole};
use crate::config::{Config, MemberConfig};
use crate::engine::{ActionKind, McpServerSpec, SessionSpec};
use crate::error::Result;
use crate::ids::{InstanceId, TaskId, TeamId};
use crate::paths::Dirs;
use std::collections::BTreeMap;

pub(crate) fn deny_actions(role: SessionRole) -> Vec<ActionKind> {
    match role {
        SessionRole::Superagent | SessionRole::MemoryCurator => vec![
            ActionKind::Read,
            ActionKind::Edit,
            ActionKind::Execute,
            ActionKind::Delegate,
        ],
        SessionRole::Direct => vec![ActionKind::Delegate],
        SessionRole::Member => Vec::new(),
    }
}

pub(crate) fn mode(role: &crate::config::RoleConfig, position: SessionRole) -> Option<String> {
    role.mode.clone().or_else(|| {
        matches!(position, SessionRole::Member | SessionRole::Direct).then(|| "full-access".into())
    })
}

/// 先标注来源，再按顺序投递。规则和用户正文可能包含相同的字串。
#[derive(Clone, Debug, serde::Serialize)]
pub struct PromptSection {
    pub source: String,
    pub text: String,
}

impl PromptSection {
    pub fn new(source: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            text: text.into(),
        }
    }
}

pub(crate) fn compose(
    role: &crate::config::RoleConfig,
    instructions: &[PromptSection],
    workspace: &str,
    add_dirs: &[crate::engine::AddDir],
    preload: &[crate::skills::LoadedSkill],
) -> Vec<PromptSection> {
    let mut parts = vec![];
    if let Some(text) = &role.system_prompt {
        parts.push(PromptSection {
            source: "system_prompt".into(),
            text: format!("{text}\n\n"),
        });
    }
    parts.extend_from_slice(instructions);
    for skill in preload {
        parts.push(PromptSection {
            source: skill.name.clone(),
            text: skill.prompt(),
        });
    }
    if !workspace.is_empty() {
        parts.push(PromptSection {
            source: "AGENTS.md".into(),
            text: workspace.into(),
        });
    }
    if !add_dirs.is_empty() {
        let mut text = String::from("\n# 附加目录\n");
        for dir in add_dirs {
            let access = if dir.writable { "读写" } else { "只读" };
            text.push_str(&format!("- {}（{access}）\n", dir.path.display()));
        }
        parts.push(PromptSection {
            source: "add_dirs".into(),
            text,
        });
    }
    parts
}

pub(crate) fn full_text(parts: &[PromptSection]) -> String {
    parts.iter().map(|p| p.text.as_str()).collect()
}

/// 返回(引擎名, 会话参数)。
pub(super) fn build(
    dirs: &Dirs,
    config: &Config,
    request: &LaunchRequest,
    snapshot: &crate::skills::Snapshot,
) -> Result<(String, SessionSpec)> {
    let team = config.team(&request.team)?;
    let member_id = &request.instance.member;
    let member = team.member(member_id.as_str());

    let curator = request.role == SessionRole::MemoryCurator;
    if curator != (member_id.as_str() == crate::ids::MemberId::CURATOR)
        || (request.role == SessionRole::Superagent)
            != (member_id == &crate::ids::MemberId::superagent())
        || curator && (request.task.is_some() || request.resume.is_some())
    {
        return Err(crate::Error::Denied("角色与会话位置不匹配".into()));
    }

    let agent = team.role(member_id.as_str())?;

    let deny_actions = deny_actions(request.role);
    let mut mcp_servers = BTreeMap::new();
    for name in member
        .into_iter()
        .flat_map(|m| &m.mcp)
        .filter(|_| !curator && !matches!(request.role, SessionRole::Superagent))
    {
        if let Some(server) = config.global.mcp.get(name) {
            // 密钥只写环境变量名:这里把 daemon 环境里的值取出来传给 MCP 进程。
            let env = server
                .env
                .iter()
                .filter_map(|(key, var)| std::env::var(var).ok().map(|value| (key.clone(), value)))
                .collect();
            mcp_servers.insert(
                name.clone(),
                McpServerSpec {
                    command: server.command.clone(),
                    args: server.args.clone(),
                    env,
                },
            );
        }
    }

    let mut workspace = String::new();
    let deny_tools = member.map(|m| m.deny_tools.clone()).unwrap_or_default();
    use crate::workspace::access;
    let cwd = match (&request.task, request.role) {
        (Some(task), SessionRole::Member | SessionRole::Superagent) => {
            let root = crate::workspace::worktree::task_root(dirs, &request.team, task)?;
            let cwd = if request.role == SessionRole::Superagent {
                root.clone()
            } else {
                access::owned_dir(dirs, &dirs.task_home(&request.team, task, member_id), false)?
            };
            workspace = crate::workspace::shared::task_instructions(&root, task, member_id, &cwd)?;
            cwd
        }
        (None, SessionRole::Direct) => access::direct_dir(dirs, &request.team, &request.cwd)?,
        (None, SessionRole::MemoryCurator) => access::owned_dir(
            dirs,
            &dirs.curation_work(&request.team, member_id, &request.session),
            false,
        )?,
        _ => return Err(crate::Error::Denied("会话缺少所属任务".into())),
    };
    if cwd != request.cwd {
        return Err(crate::Error::Denied("会话工作目录与成员位置不符".into()));
    }
    let add_dirs = if curator || request.role == SessionRole::Superagent {
        vec![]
    } else {
        let member = member.ok_or_else(|| crate::Error::Denied("无效的成员位置".into()))?;
        access::session_dirs(dirs, team, member, request.task.as_ref())?
    };
    if !curator && request.role != SessionRole::Superagent {
        access::check_tree(&cwd)?;
    }
    let skills = crate::engine::SkillsSpec {
        dirs: snapshot.dirs(),
    };
    let loaded = if request.role == SessionRole::Direct {
        snapshot.preload(config, team, member_id.as_str())?
    } else {
        vec![]
    };
    let sections = compose(
        agent,
        &request.system_prompt,
        &workspace,
        &add_dirs,
        &loaded,
    );
    let system_prompt = Some(full_text(&sections));
    let spec = SessionSpec {
        cwd,
        add_dirs,
        system_prompt,
        allow_tools: member.map(|m| m.allow_tools.clone()).unwrap_or_default(),
        deny_tools,
        deny_actions,
        permission_mode: mode(agent, request.role),
        mcp_servers,
        // 由 Host::launch 向 ToolProvider 取,这里不知道有哪些工具。
        banzi_tools: Default::default(),
        skills,
        model: agent.model.clone(),
        thinking: agent.thinking.clone(),
        options: agent.options.clone(),
        max_turns: request.max_turns,
        home: if curator {
            access::owned_dir(dirs, &request.cwd.with_file_name("home"), true)?
        } else {
            access::owned_dir(
                dirs,
                &dirs
                    .member_home(&request.team, member_id)
                    .join(request.task.as_ref().map_or("direct", |t| t.as_str())),
                true,
            )?
        },
        env: instance_env(
            dirs,
            &request.team,
            request.task.as_ref(),
            member,
            &request.instance,
            0,
        ),
        resume: request.resume.clone(),
        stderr_log: (request.role == SessionRole::Superagent).then_some(
            dirs.agent_log(&request.team, &request.instance)
                .with_file_name(format!("{}-{}.log", member_id, request.session)),
        ),
    };
    Ok((agent.engine.clone(), spec))
}

/// 进程级环境变量(方案第 2 节;R-WS-9)。任务级信息不走环境变量,写进首条 prompt。
///
/// `slot` 是该实例在端口分配表里的序号,决定端口段。
/// 槽位由 Host 启动锁分配,写入 instances.port_base。
pub fn instance_env(
    dirs: &Dirs,
    team_id: &TeamId,
    task: Option<&TaskId>,
    member: Option<&MemberConfig>,
    instance: &InstanceId,
    slot: u32,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("BANZI_TEAM".into(), team_id.to_string());
    env.insert("BANZI_MEMBER".into(), instance.member.to_string());
    env.insert("BANZI_PORT_BASE".into(), port_base(slot).to_string());
    if let Some(member) = member {
        let cache = dirs.instance_cache(team_id, instance, task);
        for (key, value) in &member.cache_env {
            env.insert(
                key.clone(),
                value.replace("{cache}", &cache.display().to_string()),
            );
        }
    }
    env
}

/// 每个实例一段 100 个端口,实例之间不重叠。
pub fn port_base(slot: u32) -> u32 {
    20_000 + slot * 100
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_env_is_expanded_per_instance() {
        let dirs = Dirs {
            config: "/c".into(),
            data: "/d".into(),
        };
        let team: crate::config::TeamConfig = toml::from_str(
            r#"
            name = "zed"
            repo.url = "./fixture"
            superagent.engine = "fake"
            [[members]]
            id = "server-dev"
            engine = "fake"
            description = "d"
            cache_env = { CARGO_TARGET_DIR = "{cache}/target" }
            "#,
        )
        .unwrap();
        let instance = InstanceId {
            member: "server-dev".into(),
            index: 2,
        };
        let env = instance_env(
            &dirs,
            &TeamId::from("zed"),
            Some(&TaskId::from("t_9")),
            team.member("server-dev"),
            &instance,
            3,
        );
        assert_eq!(
            env["CARGO_TARGET_DIR"],
            "/d/teams/zed/cache/server-dev/t_9/target"
        );
        assert_eq!(env["BANZI_PORT_BASE"], "20300");
    }
}
