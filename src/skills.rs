//! 技能(方案第 6.2–6.4 节;R-SKILL-*)。技能中心是独立项目(skit),banzi 只调用。
//!
//! **谁有哪些技能:** agent 定义(`[agents.<名>]`)自带预加载列表 `skills` 和可检索范围
//! `skill_scope`;项目组的成员条目只能在此基础上追加([`member_scope`]、[`member_preload`])。
//! superagent 的范围 = 各成员范围的合集 + 它自己的(R-SKILL-1)。
//!
//! **怎么送到 agent 手里:** 由引擎适配器决定(R-SKILL-6)。这里只算出“有哪些”,
//! 做成 `engine::SkillsSpec` 交给适配器:
//! - 技能中心可用前(`[skills] mode = "native"`):给本地技能库里范围内的技能目录,
//!   能原生加载技能的引擎把它们放进自己的技能目录;
//! - 技能中心可用后(`mode = "center"`):给 `skit mcp --tags … --project … --names …`,
//!   能挂外部 MCP 的引擎把它挂上;另外分派前 `skit load <名称> --json` 预加载,
//!   把 SKILL.md 正文和本地路径写进首条 prompt,缓存目录以只读方式加入附加目录。
//!
//! 两种送达方式都用不了的引擎,只有首条 prompt 里预加载的正文。

use crate::config::{
    AgentConfig, GlobalConfig, MemberConfig, SkillScope, SkillsConfig, SkillsMode, TeamConfig,
};
use crate::engine::{McpServerSpec, SkillsSpec};
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// `skit load --json` / `load_skill` 的返回里 banzi 用到的部分(需求设计第 5 节第 2 点)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedSkill {
    pub name: String,
    /// SKILL.md 正文。
    pub content: String,
    /// 本地缓存路径。
    pub path: PathBuf,
    /// 内容摘要和技能库提交号,写进 `SkillLoaded` 事件(R-SKILL-4)。技能中心没有语义化版本。
    pub digest: String,
    pub commit: String,
}

fn merge(into: &mut SkillScope, from: &SkillScope) {
    for tag in &from.tags {
        if !into.tags.contains(tag) {
            into.tags.push(tag.clone());
        }
    }
    for name in &from.names {
        if !into.names.contains(name) {
            into.names.push(name.clone());
        }
    }
    if into.project.is_none() {
        into.project = from.project.clone();
    }
}

fn add_names(into: &mut Vec<String>, names: &[String]) {
    for name in names {
        if !into.contains(name) {
            into.push(name.clone());
        }
    }
}

/// 成员可以检索到的技能范围:agent 定义的范围 + 成员条目追加的 + 两处的预加载列表。
/// 成员条目只能加,不能减。
pub fn member_scope(agent: &AgentConfig, member: &MemberConfig) -> SkillScope {
    let mut scope = agent.skill_scope.clone();
    merge(&mut scope, &member.skill_scope);
    add_names(&mut scope.names, &agent.skills);
    add_names(&mut scope.names, &member.skills);
    scope
}

/// 成员每次启动都预加载的技能:agent 定义的在前,成员追加的在后。
pub fn member_preload(agent: &AgentConfig, member: &MemberConfig) -> Vec<String> {
    let mut names = agent.skills.clone();
    add_names(&mut names, &member.skills);
    names
}

/// superagent 的技能范围:各成员范围的合集 + 它自己的 agent 定义的 + 项目组追加的。
pub fn superagent_scope(global: &GlobalConfig, team: &TeamConfig) -> SkillScope {
    let mut scope = SkillScope::default();
    for member in &team.members {
        if let Some(agent) = global.agents.get(&member.agent) {
            merge(&mut scope, &member_scope(agent, member));
        }
    }
    if let Ok((_, agent)) = global.superagent_agent(team) {
        merge(&mut scope, &agent.skill_scope);
        add_names(&mut scope.names, &agent.skills);
    }
    add_names(&mut scope.names, &team.superagent.skills);
    scope
}

/// superagent 预加载的技能:它的 agent 定义的 + 项目组 `[superagent] skills` 追加的。
pub fn superagent_preload(global: &GlobalConfig, team: &TeamConfig) -> Vec<String> {
    let mut names = global
        .superagent_agent(team)
        .map(|(_, agent)| agent.skills.clone())
        .unwrap_or_default();
    add_names(&mut names, &team.superagent.skills);
    names
}

/// 一个会话能用的技能,交给适配器送达(`host::LaunchRequest::skills`)。
pub fn session_skills(config: &SkillsConfig, scope: &SkillScope) -> Result<SkillsSpec> {
    if scope.names.is_empty() && scope.tags.is_empty() && scope.project.is_none() {
        return Ok(SkillsSpec::default());
    }
    Ok(match config.mode {
        SkillsMode::Native => SkillsSpec {
            dirs: native_skill_dirs(config, scope)?,
            mcp: None,
        },
        SkillsMode::Center => SkillsSpec {
            dirs: Vec::new(),
            mcp: Some(center_mcp(config, scope)),
        },
    })
}

/// 本地技能库里在范围内的技能目录:名称在 `scope.names` 里,或 frontmatter 的
/// `metadata.tags` / `metadata.project` 匹配。内置适配器把它们链接进成员运行目录
/// (`engine::HomeSpec::skill_dirs`),修改后在该成员空闲时重启实例生效。
pub fn native_skill_dirs(_config: &SkillsConfig, _scope: &SkillScope) -> Result<Vec<PathBuf>> {
    let library = crate::paths::expand_tilde(&_config.local_library);
    if !library.exists()
        && _scope.names.is_empty()
        && _scope.tags.is_empty()
        && _scope.project.is_none()
    {
        return Ok(vec![]);
    }
    let mut dirs = Vec::new();
    let mut entries = std::fs::read_dir(&library)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if !path.is_dir() || !path.join("SKILL.md").is_file() {
            continue;
        }
        let content = std::fs::read_to_string(path.join("SKILL.md"))?;
        let metadata = skill_metadata(&content)?;
        let name = metadata
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let tags = metadata
            .pointer("/metadata/tags")
            .and_then(serde_json::Value::as_array);
        let project = metadata
            .pointer("/metadata/project")
            .and_then(serde_json::Value::as_str);
        if _scope.names.iter().any(|n| n == name)
            || tags.is_some_and(|tags| {
                tags.iter().any(|t| {
                    t.as_str()
                        .is_some_and(|s| _scope.tags.iter().any(|v| v == s))
                })
            })
            || _scope
                .project
                .as_deref()
                .is_some_and(|s| Some(s) == project)
        {
            dirs.push(std::fs::canonicalize(path)?);
        }
    }
    Ok(dirs)
}

/// 技能中心的本地 MCP 配置(带范围)。
pub fn center_mcp(config: &SkillsConfig, scope: &SkillScope) -> McpServerSpec {
    let mut args = vec!["mcp".to_owned()];
    if !scope.tags.is_empty() {
        args.extend(["--tags".to_owned(), scope.tags.join(",")]);
    }
    if let Some(project) = &scope.project {
        args.extend(["--project".to_owned(), project.clone()]);
    }
    if !scope.names.is_empty() {
        args.extend(["--names".to_owned(), scope.names.join(",")]);
    }
    McpServerSpec {
        command: config.skit.clone(),
        args,
        env: std::collections::BTreeMap::from([(
            "SKIT_CACHE".into(),
            crate::paths::expand_tilde(&config.cache)
                .to_string_lossy()
                .into_owned(),
        )]),
    }
}

/// center 模式:分派前预加载。
pub async fn preload(_config: &SkillsConfig, _names: &[String]) -> Result<Vec<LoadedSkill>> {
    use sha2::{Digest, Sha256};
    let mut loaded = Vec::new();
    for name in _names {
        if _config.mode == SkillsMode::Center {
            let result = tokio::process::Command::new(&_config.skit)
                .args(["load", name, "--json"])
                .env("SKIT_CACHE", crate::paths::expand_tilde(&_config.cache))
                .kill_on_drop(true)
                .output()
                .await?;
            if !result.status.success() {
                return Err(crate::Error::Config(format!(
                    "加载技能 {name} 失败:{}",
                    String::from_utf8_lossy(&result.stderr)
                )));
            }
            let value: serde_json::Value = serde_json::from_slice(&result.stdout)?;
            let mut value = value.get("result").cloned().unwrap_or(value);
            value["name"] = serde_json::json!(name);
            loaded.push(serde_json::from_value(value)?);
        } else {
            let scope = SkillScope {
                names: vec![name.clone()],
                ..Default::default()
            };
            let paths = native_skill_dirs(_config, &scope)?;
            if paths.len() != 1 {
                return Err(crate::Error::Config(format!(
                    "技能 {name} 不存在或名称重复"
                )));
            }
            let path = paths[0].clone();
            let content = std::fs::read_to_string(path.join("SKILL.md"))?;
            loaded.push(LoadedSkill {
                name: name.clone(),
                digest: format!("{:x}", Sha256::digest(content.as_bytes())),
                content,
                path,
                commit: String::new(),
            });
        }
    }
    Ok(loaded)
}

fn skill_metadata(content: &str) -> Result<serde_json::Value> {
    let mut lines = content.lines();
    if lines.next() != Some("---") {
        return Err(crate::Error::Config("技能缺少 YAML frontmatter".into()));
    }
    let mut yaml = String::new();
    let mut closed = false;
    for line in lines {
        if line == "---" {
            closed = true;
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    if !closed {
        return Err(crate::Error::Config("技能 frontmatter 未结束".into()));
    }
    serde_yaml_ng::from_str(&yaml).map_err(|e| crate::Error::Config(format!("技能元数据无效:{e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configs() -> (GlobalConfig, TeamConfig) {
        let global: GlobalConfig = toml::from_str(
            r#"
            [engines.fake]
            adapter = "fake"
            [agents.lead]
            engine = "fake"
            skills = ["orchestration"]
            [agents.coder]
            engine = "fake"
            description = "写代码"
            skills = ["git-commit"]
            skill_scope = { tags = ["git"] }
            [superagent]
            agent = "lead"
            "#,
        )
        .unwrap();
        let team: TeamConfig = toml::from_str(
            r#"
            name = "t"
            [superagent]
            skills = ["team-conventions"]
            [[members]]
            id = "server-dev"
            agent = "coder"
            skills = ["release-notes"]
            skill_scope = { tags = ["rust", "git"], project = "zed" }
            [[members]]
            id = "android-dev"
            agent = "coder"
            skill_scope = { tags = ["android"] }
            "#,
        )
        .unwrap();
        (global, team)
    }

    /// 成员条目只能在 agent 定义的基础上追加:定义里的技能一个都不会少。
    #[test]
    fn members_extend_the_agent_definition() {
        let (global, team) = configs();
        let coder = &global.agents["coder"];
        let server = team.member("server-dev").unwrap();
        let scope = member_scope(coder, server);
        assert_eq!(scope.tags, ["git", "rust"]);
        assert_eq!(scope.project.as_deref(), Some("zed"));
        assert_eq!(scope.names, ["git-commit", "release-notes"]);
        assert_eq!(
            member_preload(coder, server),
            ["git-commit", "release-notes"]
        );

        // 同一个定义的另一个成员不受影响。
        let android = team.member("android-dev").unwrap();
        assert_eq!(member_scope(coder, android).tags, ["git", "android"]);
        assert_eq!(member_preload(coder, android), ["git-commit"]);
    }

    #[test]
    fn superagent_sees_the_union_plus_its_own() {
        let (global, team) = configs();
        let scope = superagent_scope(&global, &team);
        assert_eq!(scope.tags, ["git", "rust", "android"]);
        assert_eq!(
            scope.names,
            [
                "git-commit",
                "release-notes",
                "orchestration",
                "team-conventions"
            ]
        );
        assert_eq!(
            superagent_preload(&global, &team),
            ["orchestration", "team-conventions"]
        );
    }

    #[test]
    fn delivery_form_follows_the_skills_mode() {
        let (global, team) = configs();
        let scope = superagent_scope(&global, &team);
        let center = SkillsConfig {
            mode: SkillsMode::Center,
            ..Default::default()
        };
        let spec = session_skills(&center, &scope).unwrap();
        assert!(spec.dirs.is_empty());
        let mcp = spec.mcp.unwrap();
        assert_eq!(mcp.command, "skit");
        assert!(mcp.args.join(" ").contains("--tags git,rust,android"));
    }
}
