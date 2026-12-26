//! 项目组配置校验(方案 3.3;R-TEAM-2、3、4)。`teams check` 和热加载共用。
//! 返回所有错误而不是遇到第一个就停,方便一次改完。

use super::{Access, GlobalConfig, TeamConfig};
use crate::paths::expand_tilde;
use std::collections::BTreeSet;

pub(crate) fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}
pub(crate) fn valid_skill_source(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

pub(crate) fn valid_skill_name(name: &str) -> bool {
    valid_name(name) && !name.starts_with('-')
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
    // 成员和模板的配置可以暂时未挂载，使用时仍须与当前挂载取交集。
    let mut registered = team.clone();
    registered.memory.blocks = Some(
        [
            format!("team:{}", team.name),
            format!("tasks:{}", team.name),
            "global".into(),
        ]
        .into_iter()
        .chain(global.memory.blocks.keys().cloned())
        .collect(),
    );
    for (id, role) in team.roles() {
        if !global.engines.contains_key(&role.engine) {
            errors.push(format!("角色 {id} 引用了不存在的引擎 {}", role.engine));
        }
        if let Some(blocks) = &role.memory_blocks
            && let Err(e) = registered.check_memory(&super::MemorySelection {
                blocks: Some(blocks.clone()),
                refs: vec![],
            })
        {
            errors.push(format!("角色 {id} 的记忆范围无效，{e}"));
        }
    }
    for selected in team.templates.iter().filter_map(|t| t.memory.as_ref()) {
        if let Err(e) = registered.check_memory(selected) {
            errors.push(e.to_string())
        }
    }
    if !valid_name(&team.name) {
        errors.push("项目组名称必须是普通路径段".into());
    }
    for member in &team.members {
        if !valid_name(&member.id) || member.id == crate::ids::MemberId::CURATOR {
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
        if let Some(name) = preload.iter().find(|n| !selected.contains(n)) {
            errors.push(format!(
                "成员 {id} 的 preload 技能 {name} 未在 skills 中登记"
            ));
        }
        let mut names = BTreeSet::new();
        for skill in selected.iter() {
            match skill.split_once('/') {
                Some((source, name)) if valid_skill_source(source) && valid_skill_name(name) => {
                    if !global.skill_sources.contains_key(source) {
                        errors.push(format!(
                            "成员 {id} 的 Skill {skill} 引用了不存在的来源 {source}"
                        ));
                    }
                    if !names.insert(name) {
                        errors.push(format!("成员 {id} 的 Skill 名称重复: {name}"));
                    }
                }
                _ => errors.push(format!("成员 {id} 的 Skill 必须使用 source/name: {skill}")),
            }
        }
        if preload.iter().collect::<BTreeSet<_>>().len() != preload.len() {
            errors.push(format!("成员 {id} 的 preload 有重复项"));
        }
    }

    if team.repo.url.trim().is_empty() || team.repo.branch == team.repo.meta_branch {
        errors.push("需要受管仓库地址及两个不同的分支".into());
    }
    if team.roots.contains_key(super::MANAGED_REPO) {
        errors.push("外部目录不能使用受管仓库保留名称 @repo".into());
    }

    let mut tool_names = BTreeSet::new();
    for tool in &team.tools {
        if team
            .repo
            .commands
            .get(&tool.command)
            .is_none_or(|line| line.trim().is_empty())
        {
            errors.push(format!(
                "工具 {} 引用的命令未登记在 repo.commands 中",
                tool.name
            ));
        }
        if !matches!(tool.workdir.as_str(), "home" | "shared")
            && !tool.workdir.strip_prefix("root:").is_some_and(|name| {
                valid_name(name)
                    && team
                        .roots
                        .get(name)
                        .is_some_and(|root| root.max_access == Access::Write)
            })
        {
            errors.push(format!(
                "工具 {} 的 workdir 必须为 home、shared 或已登记的可写 root:<名>",
                tool.name
            ));
        }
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
            "workspace_list",
            "workspace_read",
            "report_task",
            "request_delegate",
            "team_info",
            "memory_list",
            "memory_describe",
            "memory_search",
            "memory_read",
            "memory_propose",
            "skill_read",
            "memory_draft_list",
            "memory_draft_read",
            "memory_draft_diff",
            "memory_dreaming_list",
            "memory_dreaming_check",
            "memory_suggest_task",
            "assign",
            "assign_card",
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

    let mut member_ids = BTreeSet::new();
    for member in &team.members {
        let who = format!("成员 {}", member.id);
        if !member_ids.insert(member.id.as_str()) {
            errors.push(format!("{who} 重复定义"));
        }
        if member.id == crate::ids::MemberId::SUPERAGENT {
            errors.push(format!("{who}:`superagent` 是保留名"));
        }
        if member.description.trim().is_empty() {
            errors.push(format!("{who} 没有职责说明"));
        }
        for name in &member.mcp {
            if !global.mcp.contains_key(name) {
                errors.push(format!("{who} 引用了不存在的 MCP 服务 {name}"));
            }
        }
        let access = &member.add_dirs;
        for (name, permission) in access {
            match team.roots.get(name) {
                None => errors.push(format!("{who} 的 add_dirs 引用了未登记的路径 {name}")),
                Some(root) if *permission == Access::Write && root.max_access != Access::Write => {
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
                Some(tool)
                    if tool
                        .workdir
                        .strip_prefix("root:")
                        .is_some_and(|root| access.get(root) != Some(&Access::Write)) =>
                {
                    errors.push(format!(
                        "{who} 的工具 {name} 需要 workdir 对应的 add_dirs 写权限"
                    ))
                }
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
    }

    for template in &team.templates {
        if template.max_turns == Some(0) || template.max_cards == Some(0) {
            errors.push(format!("模板 {} 的轮次和卡片限额必须大于零", template.id));
        }
        for member in template
            .members
            .iter()
            .chain(template.reference_flow.iter().map(|step| &step.member))
        {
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
            "#,
        )
        .unwrap()
    }

    fn team(members: &str) -> TeamConfig {
        toml::from_str(&format!(
            r#"
            name = "t"
            repo.url = "./fixture"
            repo.commands = {{ check = "true" }}
            [superagent]
            engine = "fake"
            [roots.src]
            path = "/tmp"
            max_access = "write"
            [roots.spec]
            path = "/tmp"
            max_access = "read"
            [[tools]]
            name = "check"
            description = "检查"
            command = "check"
            {members}
            "#
        ))
        .unwrap()
    }

    #[test]
    fn unknown_repo_and_root_fields_are_rejected() {
        let config = "name='t'\nsuperagent.engine='fake'\nrepo.url='x'\n";
        for field in [
            "repo.setup_hook='x'",
            "roots.src.path='.'\nroots.src.max_access='read'\nroots.src.commands={}",
        ] {
            assert!(toml::from_str::<TeamConfig>(&format!("{config}{field}")).is_err());
        }
    }

    #[test]
    fn readonly_external_directory_keeps_worktree_command_tools() {
        let mut config = team(
            r#"
            [[members]]
            id = "reviewer"
            engine = "fake"
            description = "开发"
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
            engine = "fake"
            description = "开发"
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

    #[test]
    fn position_sets_the_available_fields() {
        assert!(toml::from_str::<TeamConfig>("name='t'\nrepo.url='x'").is_err());
        assert!(toml::from_str::<GlobalConfig>("[agents.dev]\nengine='fake'").is_err());
        assert!(
            toml::from_str::<super::super::TeamSuperagentConfig>("engine='fake'\nmcp=['foo']")
                .is_err()
        );
        let mut t = team(
            "[[members]]\nid='dev'\nengine='fake'\ndescription='开发'\nmode='strict'\noptions={foo=true}",
        );
        assert_eq!(t.role("dev").unwrap().mode.as_deref(), Some("strict"));
        assert!(t.role("superagent").unwrap().mode.is_none());
        assert!(validate_team(&global(), &t, false).is_empty());
        t.members[0].description.clear();
        t.members[0].mcp.push("unknown".into());
        t.superagent.role.engine = "unknown".into();
        assert_eq!(validate_team(&global(), &t, false).len(), 3);
    }

    #[test]
    fn source_names_use_lowercase_ascii_and_cannot_start_with_a_dash() {
        for name in ["", "-", "-lib", "A", "项目", "a/b", "a.b"] {
            assert!(!valid_skill_source(name), "{name}");
        }
        for name in ["common", "a-b_c", "_1", "42"] {
            assert!(valid_skill_source(name), "{name}");
        }
        let mut cfg = global();
        cfg.skill_sources.insert(
            "-lib".into(),
            toml::from_str("url='https://host/repo'").unwrap(),
        );
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn git_skill_identity_and_source_authorization_are_checked() {
        let mut global = global();
        global.skill_sources.insert(
            "common".into(),
            crate::config::SkillSourceConfig {
                url: "./skills".into(),
                branch: "main".into(),
                root: "skills".into(),
                resolved_sources: Vec::new(),
            },
        );
        let team = team(
            r#"
            [[members]]
            id = "dev"
            engine = "fake"
            description = "开发"
            skills = ["common/review", "other/review"]
            preload = ["common/review"]
        "#,
        );
        let errors = validate_team(&global, &team, false);
        assert!(
            errors.iter().any(|e| e.contains("不存在的来源 other")),
            "{errors:?}"
        );
        assert!(
            errors.iter().any(|e| e.contains("Skill 名称重复")),
            "{errors:?}"
        );
    }

    #[test]
    fn memory_curator_is_not_a_member_or_skill_position() {
        let config = team("[memory_curator]\nengine='fake'\nmemory_blocks=['global']");
        assert!(config.members.is_empty());
        assert!(
            !validate_team(&global(), &config, false)
                .iter()
                .any(|e| e.contains("memory_curator"))
        );
        assert!(
            toml::from_str::<super::super::MemoryCuratorConfig>(
                "engine='fake'\nskills=['demo/name']"
            )
            .is_err()
        );
        assert!(
            toml::from_str::<super::super::MemberConfig>(
                "engine='fake'\nid='curator'\nrole='memory_curator'"
            )
            .is_err()
        );
    }
}
