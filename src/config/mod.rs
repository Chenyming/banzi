//! 配置:TOML 加载、校验、热加载(方案 3;R-TEAM-1…7)。
//!
//! - 配置只能在服务器上改文件;系统只读,App 只读展示。
//! - 出错的项目组标红([`TeamEntry::Broken`]),不影响其他项目组(R-TEAM-4)。
//! - 其他模块拿到的是 `Arc<Config>` 快照;热加载整体替换快照,只影响新的分派和工具请求(方案 3.3)。

mod global;
mod team;
mod validate;
pub mod watch;

pub use global::*;
pub use team::*;
pub use validate::validate_team;

use crate::error::{Error, Result};
use crate::ids::TeamId;
use crate::paths::Dirs;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

/// 一次加载得到的完整配置快照。
#[derive(Debug, Clone)]
pub struct Config {
    pub global: GlobalConfig,
    pub teams: BTreeMap<TeamId, TeamEntry>,
}

#[derive(Debug, Clone)]
pub enum TeamEntry {
    Ok(Arc<TeamConfig>),
    /// 解析或校验失败;`errors` 逐条说明原因,`teams check` 和 `teams/list` 原样展示。
    Broken {
        errors: Vec<String>,
    },
}

impl Config {
    /// 读 `config.toml` 和 `teams/*.toml`。全局配置出错直接返回错误(daemon 起不来,
    /// 热加载时保留旧快照);单个项目组出错只把它标红。
    ///
    /// `check_fs` 为 true 时校验路径存在、worktree 模式的路径是 Git 仓库等文件系统条件;
    /// 单元测试用示例配置时传 false。
    pub fn load(dirs: &Dirs, check_fs: bool) -> Result<Self> {
        let global_path = dirs.global_config();
        let mut global: GlobalConfig = read_toml(&global_path)?;
        // 脚本相对配置目录解析,不随 daemon 的工作目录或成员 cwd 改变。
        for engine in global.engines.values_mut() {
            if let Some(script) = &mut engine.script {
                let path = dirs.config.join(crate::paths::expand_tilde(script));
                *script = std::path::absolute(path)?.to_string_lossy().into_owned();
            }
        }
        global.validate()?;
        if check_fs {
            for (name, agent) in &global.agents {
                if let Some(file) = &agent.prompt_file {
                    let path = dirs.config.join(crate::paths::expand_tilde(file));
                    if !path.is_file() {
                        return Err(Error::Config(format!(
                            "agent {name} 的 prompt_file 不存在或不是普通文件:{}",
                            path.display()
                        )));
                    }
                }
            }
        }

        let mut teams = BTreeMap::new();
        let teams_dir = dirs.teams_config_dir();
        if teams_dir.is_dir() {
            let mut files: Vec<_> = std::fs::read_dir(&teams_dir)?
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|path| path.extension().is_some_and(|ext| ext == "toml"))
                .collect();
            files.sort();
            for path in files {
                let fallback_name = path
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let (name, entry) = match read_toml::<TeamConfig>(&path) {
                    Ok(mut team) => {
                        let mut template_errors = Vec::new();
                        let template_dir = dirs.team_templates_dir(&TeamId(team.name.clone()));
                        if validate::valid_name(&team.name) && template_dir.is_dir() {
                            let mut files = std::fs::read_dir(template_dir)?
                                .collect::<std::io::Result<Vec<_>>>()?;
                            files.sort_by_key(|e| e.file_name());
                            for file in files {
                                if file.path().extension().is_some_and(|ext| ext == "toml") {
                                    match read_toml::<TemplateConfig>(&file.path()) {
                                        Ok(template) => {
                                            if team.template(&template.id).is_some() {
                                                template_errors
                                                    .push(format!("模板名称重复:{}", template.id));
                                            } else {
                                                team.templates.push(template);
                                            }
                                        }
                                        Err(error) => template_errors.push(error.to_string()),
                                    }
                                }
                            }
                        }

                        let mut errors = validate_team(&global, &team, check_fs);
                        if check_fs {
                            if let Some(file) = &team.rules_file {
                                let path = dirs.config.join(crate::paths::expand_tilde(file));
                                if !path.is_file() {
                                    errors.push(format!(
                                        "rules_file 不存在或不是普通文件:{}",
                                        path.display()
                                    ));
                                }
                            }
                            let config_path = dirs.config.canonicalize()?;
                            for (name, root) in &team.roots {
                                if root.max_access == Access::Write
                                    && let Ok(path) =
                                        crate::paths::expand_tilde(&root.path).canonicalize()
                                    && config_path.starts_with(path)
                                {
                                    errors
                                        .push(format!("配置目录位于可写路径 {name} 内(R-TEAM-5)"));
                                }
                            }
                        }
                        errors.extend(template_errors);
                        let name = team.name.clone();
                        if errors.is_empty() {
                            (name, TeamEntry::Ok(Arc::new(team)))
                        } else {
                            (name, TeamEntry::Broken { errors })
                        }
                    }
                    Err(error) => (
                        fallback_name,
                        TeamEntry::Broken {
                            errors: vec![error.to_string()],
                        },
                    ),
                };
                let key = TeamId(name);
                match teams.entry(key) {
                    std::collections::btree_map::Entry::Occupied(mut slot) => {
                        slot.insert(TeamEntry::Broken {
                            errors: vec!["多个文件声明了相同项目组名称".into()],
                        });
                    }
                    std::collections::btree_map::Entry::Vacant(slot) => {
                        slot.insert(entry);
                    }
                }
            }
        }
        Ok(Self { global, teams })
    }

    pub fn team(&self, id: &TeamId) -> Result<&Arc<TeamConfig>> {
        match self.teams.get(id) {
            Some(TeamEntry::Ok(team)) => Ok(team),
            Some(TeamEntry::Broken { errors }) => Err(Error::Config(format!(
                "项目组 {id} 的配置有错:{}",
                errors.join(";")
            ))),
            None => Err(Error::NotFound(format!("项目组 {id}"))),
        }
    }
}

impl GlobalConfig {
    /// 项目组的 superagent 位置上放的是哪个 agent 定义:项目组指定的优先,否则用全局默认。
    /// 每个项目组有且只有一个 superagent(R-TEAM-9),两处都没写是配置错误。
    pub fn superagent_agent<'a>(
        &'a self,
        team: &'a TeamConfig,
    ) -> Result<(&'a str, &'a AgentConfig)> {
        let name = team
            .superagent
            .agent
            .as_deref()
            .or(self.superagent.agent.as_deref())
            .ok_or_else(|| {
                Error::Config(format!(
                    "项目组 {} 没有 superagent:在它的 [superagent] agent 或全局 [superagent] agent 里指定一个 agent 定义",
                    team.name
                ))
            })?;
        self.agent(name).map(|agent| (name, agent))
    }

    /// 一个位置(成员 ID,或 `superagent`)用的 agent 定义:(定义名, 定义)。
    pub fn agent_for<'a>(
        &'a self,
        team: &'a TeamConfig,
        member: &str,
    ) -> Result<(&'a str, &'a AgentConfig)> {
        if member == crate::ids::MemberId::SUPERAGENT {
            return self.superagent_agent(team);
        }
        let member = team
            .member(member)
            .ok_or_else(|| Error::NotFound(format!("成员 {member}")))?;
        self.agent(&member.agent)
            .map(|agent| (member.agent.as_str(), agent))
    }

    fn agent(&self, name: &str) -> Result<&AgentConfig> {
        self.agents
            .get(name)
            .ok_or_else(|| Error::Config(format!("agent 定义 {name} 不存在")))
    }

    /// 成员的职责说明:成员条目里写了就用它,否则用 agent 定义的。校验保证两处至少有一处。
    pub fn description_of<'a>(&'a self, member: &'a MemberConfig) -> &'a str {
        member
            .description
            .as_deref()
            .or_else(|| {
                self.agents
                    .get(&member.agent)
                    .and_then(|agent| agent.description.as_deref())
            })
            .unwrap_or_default()
    }
}

fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| Error::Config(format!("{}:{error}", path.display())))?;
    toml::from_str(&text).map_err(|error| Error::Config(format!("{}:{error}", path.display())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn example_dirs() -> Dirs {
        Dirs {
            config: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("config.example"),
            data: PathBuf::from("/nonexistent"),
        }
    }

    /// 示例配置就是方案 3.1 / 3.2 的原文;这个测试保证配置结构和文档不脱节。
    #[test]
    fn example_config_parses_and_validates() {
        let config = Config::load(&example_dirs(), false).unwrap();
        assert_eq!(config.global.limits.max_agents_total, 8);
        let team = config.team(&TeamId::from("zed")).unwrap();
        assert_eq!(team.members.len(), 8);
        assert_eq!(team.member("server-build").unwrap().capabilities, ["build"]);
        assert_eq!(
            team.capability("checkout").unwrap().requesters,
            ["server-dev"]
        );
        assert_eq!(team.member("server-dev").unwrap().max_instances, 2);
        assert!(team.superagent.plan_approval);
    }
}
