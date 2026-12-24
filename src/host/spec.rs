//! 把 agent 定义 + 成员配置 + [`LaunchRequest`] 组装成 `engine::SessionSpec`(方案 6.1 的注入层次)。
//!
//! | 层 | 来源 | 这里怎么处理 |
//! |---|---|---|
//! | 会话参数 | agent 定义(模型、模式、工具、MCP、提示词)+ 请求(cwd、附加目录、规则) | 合并进 `SessionSpec` |
//! | 首条 prompt | 分派说明、完成标准、预加载技能、记忆 | 不在这里;由 `orchestrator` 生成后经 router 发送 |
//! | 进程级 | 成员运行目录、环境变量 | `home`、[`instance_env`] |

use super::{LaunchRequest, SessionRole};
use crate::config::{Config, MemberConfig};
use crate::engine::{ActionKind, McpServerSpec, SessionSpec};
use crate::error::Result;
use crate::ids::{InstanceId, TaskId, TeamId};
use crate::paths::Dirs;
use std::collections::BTreeMap;

/// 返回(引擎名, 会话参数)。
pub(super) fn build(
    dirs: &Dirs,
    config: &Config,
    request: &LaunchRequest,
) -> Result<(String, SessionSpec)> {
    let team = config.team(&request.team)?;
    let member_id = &request.instance.member;
    let member = team.member(member_id.as_str());

    // 任务内的 Direct 会话仅用于记忆整理，角色变更不能使它降级成普通会话。
    let curator = request.role == SessionRole::Direct && request.task.is_some();
    let configured_curator =
        member.is_some_and(|m| m.role == Some(crate::config::MemberRole::MemoryCurator));
    if curator != configured_curator {
        return Err(crate::Error::Denied("记忆管理员与会话位置不匹配".into()));
    }

    // 这个位置上放的是哪个 agent 定义:成员用自己引用的;superagent 是项目组指定的或全局默认的。
    let (_agent_name, agent) = config.global.agent_for(team, member_id.as_str())?;

    // 按位置加的限制,不看 agent 定义写了什么:superagent 只能通过编排工具做事。
    let deny_actions = if curator {
        vec![
            ActionKind::Read,
            ActionKind::Edit,
            ActionKind::Execute,
            ActionKind::Delegate,
        ]
    } else {
        match request.role {
            SessionRole::Superagent => {
                vec![
                    ActionKind::Read,
                    ActionKind::Edit,
                    ActionKind::Execute,
                    ActionKind::Delegate,
                ]
            }
            SessionRole::Direct => vec![ActionKind::Delegate],
            SessionRole::Member => Vec::new(),
        }
    };

    let mut mcp_servers = request.mcp_servers.clone();
    for name in agent
        .mcp
        .iter()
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

    let mut system_prompt = if curator {
        Some(request.system_prompt.clone())
    } else {
        agent.system_prompt(&request.system_prompt)
    };

    let mut deny_tools = agent.deny_tools.clone();
    for tool in &request.extra_deny_tools {
        if !deny_tools.contains(tool) {
            deny_tools.push(tool.clone());
        }
    }

    use crate::workspace::access;
    let cwd = match (&request.task, request.role) {
        (Some(task), SessionRole::Member | SessionRole::Superagent) => {
            let root = crate::workspace::worktree::task_root(dirs, &request.team, task)?;
            let cwd = if request.role == SessionRole::Superagent {
                root.clone()
            } else {
                access::owned_dir(dirs, &dirs.task_home(&request.team, task, member_id), false)?
            };
            system_prompt.get_or_insert_with(String::new).push_str(
                &crate::workspace::shared::task_instructions(&root, task, member_id, &cwd)?,
            );
            cwd
        }
        (None, SessionRole::Direct) => access::direct_dir(dirs, &request.team, &request.cwd)?,
        (Some(_), SessionRole::Direct) => access::owned_dir(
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
        access::session_dirs(dirs, team, member, request.task.as_ref(), &request.add_dirs)?
    };
    if !curator && request.role != SessionRole::Superagent {
        access::check_tree(&cwd)?;
    }
    let mut skills = request.skills.clone();
    let allowed = member.map(|m| &m.skills).unwrap_or(&team.superagent.skills);
    if !skills.dirs.is_empty() {
        let installed =
            crate::skills::read_manifest(&dirs.member_skills(&request.team, member_id))?;
        skills.dirs.retain(|dir| {
            installed.as_ref().is_some_and(|m| {
                m.skills.iter().any(|skill| {
                    dir.file_name().and_then(|s| s.to_str()) == Some(skill.name.as_str())
                        && allowed.contains(&crate::skills::display_ref(skill))
                })
            })
        });
    }
    for dir in &mut skills.dirs {
        *dir = access::skill_dir(dirs, &request.team, member_id, dir)?;
    }
    if member.is_some_and(|m| m.role.is_none()) && !add_dirs.is_empty() {
        let prompt = system_prompt.get_or_insert_with(String::new);
        prompt.push_str("\n# 附加目录\n");
        for dir in &add_dirs {
            let access = if dir.writable { "读写" } else { "只读" };
            prompt.push_str(&format!("- {}（{access}）\n", dir.path.display()));
        }
    }
    let spec = SessionSpec {
        cwd,
        add_dirs,
        system_prompt,
        allow_tools: agent.allow_tools.clone(),
        deny_tools,
        deny_actions,
        permission_mode: agent.mode.clone(),
        mcp_servers,
        // 由 Host::launch 向 ToolProvider 取,这里不知道有哪些工具。
        banzi_tools: Default::default(),
        skills,
        model: agent.model.clone(),
        thinking: agent.thinking.clone(),
        options: agent.options.clone(),
        max_turns: request.max_turns,
        home: access::owned_dir(
            dirs,
            &dirs
                .member_home(&request.team, member_id)
                .join(request.task.as_ref().map_or("direct", |t| t.as_str())),
            true,
        )?,
        env: instance_env(
            dirs,
            &request.team,
            request.task.as_ref(),
            member,
            &request.instance,
            0,
        ),
        resume: request.resume.clone(),
        stderr_log: Some(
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
            [[members]]
            id = "server-dev"
            agent = "p"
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
