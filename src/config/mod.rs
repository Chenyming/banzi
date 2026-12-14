//! 配置:TOML 加载、校验、热加载(方案 3;R-TEAM-1…7)。
//!
//! - 在磁盘或 Web 保存配置，手动重载后发布新快照。
//! - 出错的项目组标红([`TeamEntry::Broken`]),不影响其他项目组(R-TEAM-4)。
//! - 其他模块拿到的是 `Arc<Config>` 快照;热加载整体替换快照,只影响新的分派和工具请求(方案 3.3)。

mod global;
mod team;
mod validate;
pub mod watch;

pub use global::*;
pub use team::*;
pub(crate) use validate::valid_name;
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

#[derive(Debug, Copy, Clone, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PromptScope {
    Agent,
    Team,
}

impl Config {
    /// 运行中的本机端点由 daemon 登记。配置文件可以正在编辑，监听地址在下次启动时切换。
    pub fn local_socket(dirs: &Dirs) -> std::path::PathBuf {
        use std::os::unix::ffi::OsStringExt;
        use std::os::unix::fs::FileTypeExt;
        if let Ok(bytes) = std::fs::read(dirs.daemon_lock()) {
            let path = std::path::PathBuf::from(std::ffi::OsString::from_vec(bytes));
            if path.is_absolute() && path.metadata().is_ok_and(|m| m.file_type().is_socket()) {
                return path;
            }
        }
        let gateway = Self::load(dirs, false)
            .map(|c| c.global.gateway)
            .unwrap_or_default();
        crate::paths::expand_tilde(&gateway.socket)
    }

    pub fn prompt_path(
        &self,
        dirs: &Dirs,
        scope: PromptScope,
        target: &str,
    ) -> Result<std::path::PathBuf> {
        match scope {
            PromptScope::Team => {
                let id = TeamId::from(target);
                self.team(&id)?.rule_path(dirs, &id)
            }
            PromptScope::Agent => {
                let file = self
                    .global
                    .agent(target)?
                    .prompt_file
                    .as_ref()
                    .ok_or_else(|| Error::Config(format!("{target} 未登记规则文件")))?;
                Ok(dirs.config.join(crate::paths::expand_tilde(file)))
            }
        }
    }

    /// 读 `config.toml` 和 `teams/*.toml`。全局配置出错直接返回错误(daemon 起不来,
    /// 热加载时保留旧快照);单个项目组出错只把它标红。
    ///
    /// `check_fs` 为 true 时校验路径存在、worktree 模式的路径是 Git 仓库等文件系统条件;
    /// 单元测试用示例配置时传 false。
    pub fn load(dirs: &Dirs, check_fs: bool) -> Result<Self> {
        Self::load_with(dirs, check_fs, |_, _| Ok(()))
    }

    pub fn load_with(
        dirs: &Dirs,
        check_fs: bool,
        prepare: impl Fn(&Dirs, &TeamConfig) -> Result<()>,
    ) -> Result<Self> {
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
            for (name, agent) in &mut global.agents {
                if let Some(file) = &agent.prompt_file {
                    let path = dirs.config.join(crate::paths::expand_tilde(file));
                    agent.prompt_text = Some(read_rule_text(&path).map_err(|error| {
                        Error::Config(format!(
                            "agent {name} 的 prompt_file {}: {error}",
                            path.display()
                        ))
                    })?);
                }
            }
        }

        let mut teams = BTreeMap::new();
        let teams_dir = dirs.teams_config_dir();
        let entries = match std::fs::read_dir(&teams_dir) {
            Ok(entries) => Some(entries),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(Error::Config(format!("{}: {error}", teams_dir.display()))),
        };
        if let Some(entries) = entries {
            let mut files: Vec<_> = entries
                .map(|entry| entry.map(|e| e.path()))
                .collect::<std::io::Result<Vec<_>>>()?
                .into_iter()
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
                        team.config_path = path.clone();
                        if team.repo.url.starts_with("~/") {
                            team.repo.url = crate::paths::expand_tilde(&team.repo.url)
                                .to_string_lossy()
                                .into_owned();
                        }
                        if team.repo.url.starts_with("./") || team.repo.url.starts_with("../") {
                            team.repo.url = std::path::absolute(dirs.config.join(&team.repo.url))?
                                .to_string_lossy()
                                .into_owned();
                        }
                        let mut template_errors = Vec::new();
                        let template_dir = dirs.team_templates_dir(&TeamId(team.name.clone()));
                        if validate::valid_name(&team.name)
                            && let Err(error) =
                                load_templates(&template_dir, &mut team, &mut template_errors)
                        {
                            template_errors
                                .push(format!("模板目录 {}: {error}", template_dir.display()));
                        }

                        let mut errors = team.import_legacy_commands();
                        errors.extend(validate_team(&global, &team, check_fs));
                        if check_fs {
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
        let mut private_paths = Vec::new();
        if check_fs {
            for (id, entry) in teams.iter_mut().filter(|(id, _)| valid_name(id.as_str())) {
                for path in [dirs.team_meta(id), dirs.team_repo(id)] {
                    match canonicalize_planned_dir(&path) {
                        Ok(resolved) => private_paths.push(resolved),
                        Err(e) => {
                            let message = format!("受管目录 {} 无法解析：{e}", path.display());
                            match entry {
                                TeamEntry::Ok(_) => {
                                    *entry = TeamEntry::Broken {
                                        errors: vec![message],
                                    }
                                }
                                TeamEntry::Broken { errors } => errors.push(message),
                            }
                        }
                    }
                }
            }
        }
        for (id, entry) in &mut teams {
            let TeamEntry::Ok(team) = entry else {
                continue;
            };
            let mut load_team = || -> Result<()> {
                if check_fs {
                    for (name, root) in &team.roots {
                        let path = crate::paths::expand_tilde(&root.path).canonicalize()?;
                        if private_paths
                            .iter()
                            .any(|private| path.starts_with(private) || private.starts_with(&path))
                        {
                            return Err(Error::Config(format!(
                                "外部目录 {name} 与受管仓库或资料工作树重叠"
                            )));
                        }
                    }
                }
                prepare(dirs, team)?;
                if check_fs {
                    let rules = team.rule_path(dirs, id)?;
                    if rules.exists() || team.rules_file.is_some() {
                        Arc::make_mut(team).rules_text = read_rule_text(&rules).map_err(|e| {
                            Error::Config(format!("rules_file {}: {e}", rules.display()))
                        })?;
                    }
                }
                Ok(())
            };
            if let Err(e) = load_team() {
                *entry = TeamEntry::Broken {
                    errors: vec![e.to_string()],
                };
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

impl TeamConfig {
    fn rule_path(&self, dirs: &Dirs, id: &TeamId) -> Result<std::path::PathBuf> {
        let rules = dirs.team_meta(id).join("rules.md");
        if rules.is_symlink() {
            return Err(Error::Config("项目规则文件不能是符号链接".into()));
        }
        if !rules.exists()
            && let Some(file) = &self.rules_file
        {
            return Ok(dirs.config.join(crate::paths::expand_tilde(file)));
        }
        Ok(rules)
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
        if member == "dispatcher" {
            if let Some(name) = &team.dispatcher_agent {
                return self.agent(name).map(|agent| (name.as_str(), agent));
            }
            return self.superagent_agent(team);
        }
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

/// 首次建仓前，沿真实存在的祖先解析路径，缺少的普通目录名保留原顺序。
fn canonicalize_planned_dir(path: &Path) -> std::io::Result<std::path::PathBuf> {
    let path = std::path::absolute(path)?;
    let mut ancestor = path.as_path();
    loop {
        match ancestor.symlink_metadata() {
            Ok(_) => {
                let resolved = ancestor.canonicalize()?;
                if !resolved.metadata()?.is_dir() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::NotADirectory,
                        ancestor.display().to_string(),
                    ));
                }
                let suffix = path.strip_prefix(ancestor).map_err(std::io::Error::other)?;
                return Ok(resolved.join(suffix));
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound && ancestor.file_name().is_some() =>
            {
                ancestor = ancestor.parent().ok_or(e)?;
            }
            Err(e) => return Err(e),
        }
    }
}

fn read_rule_text(path: &Path) -> std::io::Result<String> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::other("规则路径必须是普通文件"));
    }
    std::fs::read_to_string(path)
}

fn load_templates(dir: &Path, team: &mut TeamConfig, errors: &mut Vec<String>) -> Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut entries = entries.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for path in entries.into_iter().map(|entry| entry.path()) {
        if path.extension().is_some_and(|ext| ext == "toml") {
            match read_toml::<TemplateConfig>(&path) {
                Ok(template) if team.template(&template.id).is_some() => {
                    errors.push(format!("模板名称重复:{}", template.id))
                }
                Ok(template) => team.templates.push(template),
                Err(error) => errors.push(error.to_string()),
            }
        }
    }
    Ok(())
}

pub(crate) fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| Error::Config(format!("{}:{error}", path.display())))?;
    toml::from_str(&text).map_err(|error| Error::Config(format!("{}:{error}", path.display())))
}

/// 项目组模板是创建项目组的来源。离线配置检查检验文件结构，实际路径和引用在实例化后校验。
pub(crate) fn blueprint_errors(dirs: &Dirs) -> Vec<String> {
    let dir = dirs.team_blueprints_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return vec![],
        Err(e) => return vec![format!("{}: {e}", dir.display())],
    };
    let mut errors = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) if entry.path().extension().is_some_and(|ext| ext == "toml") => {
                let path = entry.path();
                match read_toml::<TeamConfig>(&path) {
                    Ok(team) if !valid_name(&team.name) => {
                        errors.push(format!("{}: 项目组标识无效", path.display()))
                    }
                    Err(e) => errors.push(e.to_string()),
                    Ok(_) => (),
                }
            }
            Err(e) => errors.push(format!("{}: {e}", dir.display())),
            _ => (),
        }
    }
    errors.sort();
    errors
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
        let team = config.team(&TeamId::from("zed")).unwrap();
        assert_eq!(team.members.len(), 8);
        assert_eq!(team.member("server-build").unwrap().capabilities, ["build"]);
        assert_eq!(
            team.capability("checkout").unwrap().requesters,
            ["server-dev"]
        );
    }
}
