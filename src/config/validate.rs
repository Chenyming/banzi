//! 项目组配置校验(方案 3.3;R-TEAM-2、3、4)。`teams check` 和热加载共用。
//! 返回所有错误而不是遇到第一个就停,方便一次改完。

use super::{Access, DirectWrite, GlobalConfig, MemberRole, TeamConfig, WriteMode};
use crate::paths::expand_tilde;
use std::collections::BTreeSet;

pub(super) fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}
pub fn validate_team(global: &GlobalConfig, team: &TeamConfig, check_fs: bool) -> Vec<String> {
    let mut errors = Vec::new();
    if let Some(blocks) = &team.memory.blocks {
        let project = format!("team:{}", team.name);
        let mut seen = BTreeSet::new();
        for block in blocks {
            if !seen.insert(block)
                || !(block == "global"
                    || block == &project
                    || global.memory.blocks.contains_key(block))
            {
                errors.push(format!("无效或重复挂载的记忆块: {block}"));
            }
        }
    }
    if !valid_name(&team.name) {
        errors.push("项目组名称必须是普通路径段".into());
    }
    for member in &team.members {
        if !valid_name(&member.id) {
            errors.push(format!("成员 ID 无效:{}", member.id));
        }
    }
    for (id, selected, preload) in team
        .members
        .iter()
        .map(|m| (m.id.as_str(), &m.skills, &m.preload))
        .chain(std::iter::once((
            "superagent",
            &team.superagent.skills,
            &team.superagent.preload,
        )))
    {
        if let Ok((_, agent)) = global.agent_for(team, id)
            && let Some(name) = preload
                .iter()
                .find(|n| !selected.contains(n) && !agent.skills.contains(n))
        {
            errors.push(format!(
                "成员 {id} 的 preload 技能 {name} 未在 skills 中登记"
            ));
        }
    }
    // 每个项目组有且只有一个 superagent:位置是固定的,这里只检查放上去的 agent 定义。
    if let Err(error) = global.superagent_agent(team) {
        errors.push(error.to_string());
    }

    for (name, root) in &team.roots {
        if let Some(hook) = &root.setup_hook {
            if hook.trim().is_empty() {
                errors.push(format!("路径 {name} 的 setup_hook 不能为空"));
            }
            if root.max_access == Access::Read {
                errors.push(format!("只读路径 {name} 不支持 setup_hook"));
            }
        }
    }

    let mut tool_names = BTreeSet::new();
    for tool in &team.tools {
        if !tool_names.insert(tool.name.as_str()) {
            errors.push(format!("工具 {} 重复定义", tool.name));
        }
        if tool
            .input_schema
            .get("type")
            .and_then(|value| value.as_str())
            != Some("object")
        {
            errors.push(format!(
                "工具 {} 的 input_schema 必须是 object 类型",
                tool.name
            ));
        }
        if let Err(error) = jsonschema::validator_for(&tool.input_schema) {
            errors.push(format!("工具 {} 的 JSON Schema 无效:{error}", tool.name));
        }
        if [
            "report",
            "team_info",
            "memory_search",
            "memory_read",
            "memory_propose",
            "assign",
            "get_team",
            "list_members",
            "send_message",
            "cancel_assignment",
            "cancel_tool",
            "finish_task",
            "status",
            "get_result",
            "read_transcript",
            "ask_me",
            "cancel",
            "request_access",
            "diff",
            "shared_write",
            "propose_merge",
            "fail_task",
        ]
        .contains(&tool.name.as_str())
        {
            errors.push(format!("工具 {} 使用了系统保留名称", tool.name));
        }
        if let Some(template) = &tool.args_template {
            let mut rest = template.as_str();
            while let Some(i) = rest.find('{') {
                rest = &rest[i + 1..];
                let Some(j) = rest.find('}') else {
                    errors.push(format!("工具 {} 的参数占位符未闭合", tool.name));
                    break;
                };
                let name = &rest[..j];
                if tool.input_schema["properties"].get(name).is_none() {
                    errors.push(format!(
                        "工具 {} 的占位符 {name} 未在 schema 声明",
                        tool.name
                    ));
                }
                rest = &rest[j + 1..];
            }
        }
    }

    let mut capabilities = BTreeSet::new();
    for capability in &team.capabilities {
        let name = &capability.id;
        if name.is_empty()
            || name == "access"
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || !capabilities.insert(name.as_str())
            || tool_names.contains(capability.tool_name().as_str())
        {
            errors.push(format!("能力 {name} 的 ID 无效、重复或与命令工具冲突"));
        }
        if capability.input_schema["type"] != "object"
            || jsonschema::validator_for(&capability.input_schema).is_err()
            || jsonschema::validator_for(&capability.result_schema).is_err()
        {
            errors.push(format!("能力 {name} 的输入或结果 schema 无效"));
        }
        for field in capability.history_match_fields.iter().flatten() {
            if capability.input_schema["properties"].get(field).is_none() {
                errors.push(format!("能力 {name} 未声明匹配字段 {field}"));
            }
        }
        for requester in &capability.requesters {
            if team.member(requester).is_none() {
                errors.push(format!("能力 {name} 的请求方 {requester} 未登记"));
            }
        }
    }

    let mut member_ids = BTreeSet::new();
    for member in &team.members {
        let who = format!("成员 {}", member.id);
        for capability in &member.capabilities {
            if !capabilities.contains(capability.as_str()) {
                errors.push(format!("{who} 声明了未登记的能力 {capability}"));
            }
        }
        if !member_ids.insert(member.id.as_str()) {
            errors.push(format!("{who} 重复定义"));
        }
        if member.id == crate::ids::MemberId::SUPERAGENT {
            errors.push(format!("{who}:`superagent` 是保留名"));
        }
        match global.agents.get(&member.agent) {
            None => errors.push(format!("{who} 引用了不存在的 agent 定义 {}", member.agent)),
            Some(agent) if member.description.is_none() && agent.description.is_none() => {
                errors.push(format!(
                    "{who} 没有职责说明:在成员条目或 agent 定义 {} 里写 description",
                    member.agent
                ));
            }
            Some(_) => {}
        }
        if member.max_instances == 0 {
            errors.push(format!("{who} 的 max_instances 不能为 0"));
        }
        if member.workdir.is_some() && !member.workdirs.is_empty() {
            errors.push(format!("{who} 不能同时配置 workdir 和 workdirs"));
        }

        let workdirs: Vec<&str> = member.candidate_workdirs().collect();
        if member.role == Some(MemberRole::MemoryCurator) {
            // 记忆管理员没有工作目录,只读任务的可读记录(R-MEM-3)。
            if !workdirs.is_empty() || !member.tools.is_empty() {
                errors.push(format!("{who} 是记忆管理员,不能配置工作目录或命令工具"));
            }
            continue;
        }
        if workdirs.is_empty() {
            errors.push(format!("{who} 没有配置 workdir 或 workdirs"));
        }
        let Some(mode) = member.mode else {
            errors.push(format!("{who} 没有配置 mode"));
            continue;
        };

        // 权限取最严:模式不能超过路径允许的范围。
        for name in &workdirs {
            let Some(root) = team.roots.get(*name) else {
                errors.push(format!("{who} 的工作目录引用了未登记的路径 {name}"));
                continue;
            };
            if mode != WriteMode::Read && root.max_access == Access::Read {
                errors.push(format!("{who}:路径 {name} 只读,只允许 read 模式"));
            }
            if mode == WriteMode::Direct && root.direct_write == DirectWrite::Off {
                errors.push(format!(
                    "{who}:路径 {name} 不允许直接写入(direct_write = \"off\")"
                ));
            }
            if check_fs {
                let path = expand_tilde(&root.path);
                if mode == WriteMode::Worktree && !path.join(".git").exists() {
                    errors.push(format!(
                        "{who}:worktree 模式要求路径 {name}({})是 Git 仓库",
                        path.display()
                    ));
                }
            }
            // 工具引用的命令必须在每个可能的工作目录里都登记过。
            for tool_name in &member.tools {
                if let Some(tool) = team.tool(tool_name)
                    && !root.commands.contains_key(&tool.command)
                {
                    errors.push(format!(
                        "{who}:工具 {tool_name} 引用的命令 {} 没有在路径 {name} 的 commands 中登记",
                        tool.command
                    ));
                }
            }
        }
        for name in &member.read {
            if !team.roots.contains_key(name) {
                errors.push(format!("{who} 的 read 引用了未登记的路径 {name}"));
            }
        }
        for tool_name in &member.tools {
            if team.tool(tool_name).is_none() {
                errors.push(format!("{who} 引用了未定义的工具 {tool_name}"));
            }
        }
        if mode == WriteMode::Read && !member.tools.is_empty() {
            errors.push(format!(
                "{who} 是 read 模式,不能配置命令工具(cwd 是源码路径本身,不能在那里跑编译)"
            ));
        }
    }

    if check_fs {
        for (name, root) in &team.roots {
            let path = expand_tilde(&root.path);
            if !path.is_dir() {
                errors.push(format!("路径 {name} 不存在:{}", path.display()));
            }
        }
        // prompt_file、rules_file 和配置目录隔离由 Config::load 使用目录上下文校验。
    }

    for template in &team.templates {
        for member in &template.members {
            if team.member(member).is_none() {
                errors.push(format!("模板 {} 引用了不存在的成员 {member}", template.id));
            }
        }
        if let Some(driver) = &template.driver
            && !["me", "collab", "superagent"].contains(&driver.as_str())
        {
            errors.push(format!(
                "模板 {} 的 driver 应为 me / collab / superagent:{driver}",
                template.id
            ));
        }
    }

    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global() -> GlobalConfig {
        toml::from_str(
            r#"
            [engines.fake]
            adapter = "fake"
            [agents.p]
            engine = "fake"
            description = "开发"
            [agents.lead]
            engine = "fake"
            [superagent]
            agent = "lead"
            "#,
        )
        .unwrap()
    }

    fn team(agents: &str) -> TeamConfig {
        toml::from_str(&format!(
            r#"
            name = "t"
            [roots.src]
            path = "/tmp"
            max_access = "write"
            commands = {{ check = "true" }}
            [roots.spec]
            path = "/tmp"
            max_access = "read"
            [[tools]]
            name = "check"
            description = "检查"
            command = "check"
            {agents}
            "#
        ))
        .unwrap()
    }

    #[test]
    fn setup_hook_requires_nonempty_command_and_writable_root() {
        for command in ["", "  \t"] {
            let mut config = team("");
            config.roots.get_mut("src").unwrap().setup_hook = Some(command.into());
            config.roots.get_mut("spec").unwrap().setup_hook = Some("true".into());
            let errors = validate_team(&global(), &config, false);
            assert!(
                errors
                    .iter()
                    .any(|error| error.contains("setup_hook 不能为空"))
            );
            assert!(
                errors
                    .iter()
                    .any(|error| error.contains("只读路径 spec 不支持 setup_hook"))
            );
        }
    }

    #[test]
    fn read_member_cannot_have_command_tools() {
        let team = team(
            r#"
            [[members]]
            id = "reviewer"
            agent = "p"
            description = "审查"
            workdir = "src"
            mode = "read"
            tools = ["check"]
            "#,
        );
        let errors = validate_team(&global(), &team, false);
        assert!(
            errors.iter().any(|error| error.contains("read 模式")),
            "{errors:?}"
        );
    }

    #[test]
    fn mode_cannot_exceed_root_access() {
        let team = team(
            r#"
            [[members]]
            id = "dev"
            agent = "p"
            description = "开发"
            workdir = "spec"
            mode = "worktree"
            [[members]]
            id = "hotfix"
            agent = "p"
            description = "直接写"
            workdir = "src"
            mode = "direct"
            [[members]]
            id = "ghost"
            agent = "p"
            description = "引用未登记路径"
            workdir = "nowhere"
            mode = "read"
            "#,
        );
        let errors = validate_team(&global(), &team, false);
        assert!(
            errors.iter().any(|error| error.contains("只读")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|error| error.contains("不允许直接写入")),
            "{errors:?}"
        );
        assert!(
            errors
                .iter()
                .any(|error| error.contains("未登记的路径 nowhere")),
            "{errors:?}"
        );
    }

    /// 每个项目组有且只有一个 superagent:项目组和全局都没指定 agent 定义时配置无效。
    #[test]
    fn a_team_must_have_a_superagent() {
        let mut global = global();
        let team = team("");
        assert!(validate_team(&global, &team, false).is_empty());

        global.superagent.agent = None;
        let errors = validate_team(&global, &team, false);
        assert!(
            errors.iter().any(|error| error.contains("没有 superagent")),
            "{errors:?}"
        );

        // 项目组自己指定的优先;任何 agent 定义都可以放在这个位置上。
        let mut team = team;
        team.superagent.agent = Some("p".into());
        assert!(validate_team(&global, &team, false).is_empty());
        assert_eq!(global.superagent_agent(&team).unwrap().0, "p");
    }

    #[test]
    fn description_falls_back_to_the_agent_definition() {
        let global = global();
        let team = team(
            r#"
            [[members]]
            id = "dev"
            agent = "p"
            workdir = "src"
            mode = "worktree"
            [[members]]
            id = "nameless"
            agent = "lead"
            workdir = "src"
            mode = "worktree"
            "#,
        );
        assert_eq!(global.description_of(team.member("dev").unwrap()), "开发");
        let errors = validate_team(&global, &team, false);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("成员 nameless 没有职责说明")),
            "{errors:?}"
        );
        assert!(
            !errors.iter().any(|error| error.contains("成员 dev")),
            "{errors:?}"
        );
    }
}
