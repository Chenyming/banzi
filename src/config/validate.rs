//! 项目组配置校验(方案 3.3;R-TEAM-2、3、4)。`teams check` 和热加载共用。
//! 返回所有错误而不是遇到第一个就停,方便一次改完。

use super::{Access, GlobalConfig, MemberRole, TeamConfig};
use crate::paths::expand_tilde;
use std::collections::BTreeSet;

pub(crate) fn valid_name(s: &str) -> bool {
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
                    || block == &format!("tasks:{}", team.name)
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
    if let Some(name) = &team.dispatcher_agent
        && !global.agents.contains_key(name)
    {
        errors.push(format!("dispatcher_agent 引用了不存在的定义 {name}"));
    }
    if let Err(error) = global.superagent_agent(team) {
        errors.push(error.to_string());
    }

    if team.repo.url.trim().is_empty() || team.repo.branch == team.repo.meta_branch {
        errors.push("需要受管仓库地址及两个不同的分支".into());
    }
    if team
        .repo
        .setup_hook
        .as_deref()
        .is_some_and(|hook| hook.trim().is_empty())
    {
        errors.push("repo.setup_hook 不能为空".into());
    }
    if team.roots.contains_key(super::MANAGED_REPO) {
        errors.push("外部目录不能使用受管仓库保留名称 @repo".into());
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
            "report_task",
            "request_delegate",
            "team_info",
            "memory_search",
            "memory_read",
            "memory_propose",
            "assign",
            "edit_board",
            "validate_board",
            "dispatch_choice",
            "propose_card",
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
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            || !capabilities.insert(name.as_str())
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
        if member.id == "dispatcher" {
            errors.push(format!("{who}: dispatcher 是保留名"));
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
        let access = member.external_access(team);
        if member.role == Some(MemberRole::MemoryCurator) {
            if !access.is_empty() || !member.tools.is_empty() {
                errors.push(format!(
                    "{who} 是记忆管理员，不能附加外部目录或登记命令工具"
                ));
            }
            continue;
        }
        for (name, permission) in access {
            match team.roots.get(&name) {
                None => errors.push(format!("{who} 的 add_dirs 引用了未登记的路径 {name}")),
                Some(root) if permission == Access::Write && root.max_access != Access::Write => {
                    errors.push(format!(
                        "{who} 的 add_dirs.{name} 超过外部目录的只读权限上限"
                    ));
                }
                Some(_) => {}
            }
        }
        for name in &member.tools {
            match team.tool(name) {
                None => errors.push(format!("{who} 引用了未定义的工具 {name}")),
                Some(tool) if !team.repo.commands.contains_key(&tool.command) => errors.push(
                    format!("{who} 的工具 {name} 引用的命令未登记在 repo.commands 中"),
                ),
                Some(_) => {}
            }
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
            repo.url = "./fixture"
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
    fn setup_hook_requires_nonempty_command() {
        let mut config = team("");
        config.repo.setup_hook = Some(" ".into());
        assert!(
            validate_team(&global(), &config, false)
                .iter()
                .any(|e| e.contains("setup_hook 不能为空"))
        );
    }

    #[test]
    fn readonly_external_directory_keeps_worktree_command_tools() {
        let mut config = team(
            r#"
            [[members]]
            id = "reviewer"
            agent = "p"
            add_dirs = { spec = "read", src = "write" }
            tools = ["check"]
            "#,
        );
        config.repo.commands.insert("check".into(), "true".into());
        let errors = validate_team(&global(), &config, false);
        assert!(errors.is_empty(), "{errors:?}");
    }

    #[test]
    fn external_access_must_reference_registered_root_and_respect_limit() {
        let config = team(
            r#"
            [[members]]
            id = "dev"
            agent = "p"
            add_dirs = { spec = "write", nowhere = "read" }
            "#,
        );
        let errors = validate_team(&global(), &config, false);
        assert!(
            errors
                .iter()
                .any(|e| e.contains("超过外部目录的只读权限上限")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|e| e.contains("未登记的路径 nowhere")),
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
            [[members]]
            id = "nameless"
            agent = "lead"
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
