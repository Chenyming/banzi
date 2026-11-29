//! 把 agent 定义 + 成员配置 + [`LaunchRequest`] 组装成 `engine::SessionSpec`(方案 6.1 的注入层次)。
//!
//! | 层 | 来源 | 这里怎么处理 |
//! |---|---|---|
//! | 会话参数 | agent 定义(模型、模式、工具、MCP、提示词)+ 请求(cwd、附加目录、规则) | 合并进 `SessionSpec` |
//! | 首条 prompt | 分派说明、完成标准、PLAN.md 路径、预加载技能、记忆 | 不在这里;由 `orchestrator` 生成后经 router 发送 |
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

    // 这个位置上放的是哪个 agent 定义:成员用自己引用的;superagent 是项目组指定的或全局默认的。
    let (_agent_name, agent) = config.global.agent_for(team, member_id.as_str())?;

    // 按位置加的限制,不看 agent 定义写了什么:superagent 只能通过编排工具做事。
    let mut deny_actions =
        if member.is_some_and(|m| m.role == Some(crate::config::MemberRole::MemoryCurator)) {
            vec![ActionKind::Edit, ActionKind::Execute, ActionKind::Delegate]
        } else {
            match request.role {
                SessionRole::Superagent => {
                    vec![ActionKind::Edit, ActionKind::Execute, ActionKind::Delegate]
                }
                SessionRole::Member
                    if member.is_some_and(|m| m.mode == Some(crate::config::WriteMode::Read)) =>
                {
                    vec![ActionKind::Edit, ActionKind::Delegate]
                }
                SessionRole::Direct => vec![ActionKind::Edit, ActionKind::Delegate],
                SessionRole::Member => Vec::new(),
            }
        };

    if request.role == SessionRole::Member
        && member.is_some_and(|member| {
            team.capabilities
                .iter()
                .any(|capability| capability.allows(member))
        })
        && !deny_actions.contains(&ActionKind::Execute)
    {
        deny_actions.push(ActionKind::Execute);
    }

    let mut mcp_servers = request.mcp_servers.clone();
    for name in &agent.mcp {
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

    let mut prompt_parts = Vec::new();
    if let Some(file) = &agent.prompt_file {
        prompt_parts.push(std::fs::read_to_string(
            dirs.config.join(crate::paths::expand_tilde(file)),
        )?);
    }
    prompt_parts.push(request.system_prompt.clone());
    let system_prompt = Some(prompt_parts.join("\n\n")).filter(|text| !text.trim().is_empty());

    let mut deny_tools = agent.deny_tools.clone();
    for tool in &request.extra_deny_tools {
        if !deny_tools.contains(tool) {
            deny_tools.push(tool.clone());
        }
    }

    let spec = SessionSpec {
        cwd: request.cwd.clone(),
        add_dirs: request.add_dirs.clone(),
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
        home: dirs
            .member_home(&request.team, member_id)
            .join(request.instance.to_string()),
        env: instance_env(dirs, &request.team, team, member, &request.instance, 0),
        resume: request.resume.clone(),
        stderr_log: Some(dirs.agent_log(&request.instance)),
    };
    Ok((agent.engine.clone(), spec))
}

/// 进程级环境变量(方案第 2 节;R-WS-9)。任务级信息不走环境变量,写进首条 prompt。
///
/// `slot` 是该实例在全局实例槽位里的序号(0..max_agents_total),决定端口段。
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
    env.insert("BANZI_INSTANCE".into(), instance.to_string());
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
            "/d/teams/zed/cache/server-dev-2/target"
        );
        assert_eq!(env["BANZI_INSTANCE"], "server-dev-2");
        assert_eq!(env["BANZI_PORT_BASE"], "20300");
    }
}
