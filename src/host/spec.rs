//! 把 agent 定义 + 成员配置 + [`LaunchRequest`] 组装成 `engine::SessionSpec`(方案 6.1 的注入层次)。
//!
//! | 层 | 来源 | 这里怎么处理 |
//! |---|---|---|
//! | 会话参数 | agent 定义(模型、模式、工具、MCP、提示词)+ 请求(cwd、附加目录、规则) | 合并进 `SessionSpec` |
//! | 首条 prompt | 分派说明、完成标准、预加载技能、记忆 | 不在这里;由 `orchestrator` 生成后经 router 发送 |
//! | 进程级 | 成员运行目录、环境变量 | `home`、[`instance_env`] |

use super::{LaunchRequest, SessionRole};
use crate::config::{Config, MemberConfig, TeamConfig};
use crate::engine::{ActionKind, McpServerSpec, SessionSpec};
use crate::error::Result;
use crate::ids::{InstanceId, TeamId};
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
            SessionRole::Superagent | SessionRole::Dispatcher => {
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
    for name in agent.mcp.iter().filter(|_| {
        !curator
            && !matches!(
                request.role,
                SessionRole::Superagent | SessionRole::Dispatcher
            )
    }) {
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

    // 默认借用带队人的模型设置时，带队人的拆解提示词不适用于派发角色。
    let mut system_prompt = if curator
        || (request.role == SessionRole::Dispatcher && team.dispatcher_agent.is_none())
    {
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

    let mut add_dirs = request.add_dirs.clone();
    if let Some(member) = member.filter(|m| m.role.is_none()) {
        for (name, access) in member.external_access(team) {
            let root = team
                .roots
                .get(&name)
                .ok_or_else(|| crate::Error::Config(format!("未登记外部目录 {name}")))?;
            let path = crate::paths::expand_tilde(&root.path).canonicalize()?;
            let writable = access == crate::config::Access::Write
                && root.max_access == crate::config::Access::Write;
            if let Some(existing) = add_dirs.iter_mut().find(|dir| dir.path == path) {
                existing.writable &= writable;
            } else {
                add_dirs.push(crate::engine::AddDir { path, writable });
            }
        }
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
        cwd: request.cwd.clone(),
        add_dirs,
        system_prompt,
        allow_tools: agent.allow_tools.clone(),
        deny_tools,
        deny_actions,
        permission_mode: agent.mode.clone(),
        mcp_servers,
        // 由 Host::launch 向 ToolProvider 取,这里不知道有哪些工具。
        banzi_tools: Default::default(),
        skills: request.skills.clone(),
        model: agent.model.clone(),
        thinking: agent.thinking.clone(),
        options: agent.options.clone(),
        max_turns: request.max_turns,
        home: if request.role == SessionRole::Superagent {
            dirs.member_home(&request.team, member_id)
                .join(request.instance.to_string())
        } else {
            dirs.member_home(&request.team, member_id)
        },
        env: instance_env(dirs, &request.team, team, member, &request.instance, 0),
        resume: request.resume.clone(),
        stderr_log: Some(dirs.agent_log(&request.team, &request.instance)),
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
    _team: &TeamConfig,
    member: Option<&MemberConfig>,
    instance: &InstanceId,
    slot: u32,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("BANZI_TEAM".into(), team_id.to_string());
    env.insert("BANZI_MEMBER".into(), instance.member.to_string());
    env.insert("BANZI_PORT_BASE".into(), port_base(slot).to_string());
    if let Some(member) = member {
        let cache = dirs.instance_cache(team_id, instance);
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
        let team: TeamConfig = toml::from_str(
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
            &team,
            team.member("server-dev"),
            &instance,
            3,
        );
        assert_eq!(
            env["CARGO_TARGET_DIR"],
            "/d/teams/zed/cache/server-dev/target"
        );
        assert_eq!(env["BANZI_PORT_BASE"], "20300");
    }
}
