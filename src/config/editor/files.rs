use crate::config::{
    Config, GlobalConfig, TeamConfig, TeamEntry, TemplateConfig, text, valid_name,
};
use crate::{Error, Result, paths::Dirs};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Global,
    Team,
    Template,
    Blueprint,
}

impl Kind {
    fn from_path(path: &Path) -> Result<Self> {
        let parts: Vec<_> = path
            .components()
            .map(|part| match part {
                Component::Normal(name) => name.to_str(),
                _ => None,
            })
            .collect();
        let kind = match parts.as_slice() {
            [Some("config.toml")] => Some(Self::Global),
            [Some("teams"), Some(_)] => Some(Self::Team),
            [Some("team-templates"), Some(_)] => Some(Self::Blueprint),
            [Some("teams"), Some(dir), Some(_)]
                if dir.strip_suffix(".templates.d").is_some_and(valid_name) =>
            {
                Some(Self::Template)
            }
            _ => None,
        };
        kind.filter(|_| path.extension().is_some_and(|e| e == "toml"))
            .ok_or_else(|| {
                Error::InvalidParams("只能编辑配置目录中的项目组、模板和 config.toml".into())
            })
    }
}

/// 只在通过 Kind 校验后调用。读写从同一配置根逐级打开，保存时该根已加锁。
fn location<'a>(
    directory: &fs::File,
    relative: &'a Path,
    create: bool,
) -> io::Result<(fs::File, &'a std::ffi::OsStr)> {
    use rustix::fs::{Mode, OFlags, mkdirat, openat};
    let invalid = || io::Error::other("配置文件路径无效");
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut parent = directory.try_clone()?;
    for component in relative.parent().ok_or_else(invalid)?.components() {
        let Component::Normal(dir) = component else {
            return Err(invalid());
        };
        let opened = match openat(&parent, dir, flags, Mode::empty()) {
            Err(rustix::io::Errno::NOENT) if create => {
                mkdirat(&parent, dir, Mode::RWXU)?;
                openat(&parent, dir, flags, Mode::empty())
            }
            other => other,
        };
        parent = fs::File::from(opened?);
    }
    Ok((parent, relative.file_name().ok_or_else(invalid)?))
}

fn entries(dir: &Path) -> Result<Vec<fs::DirEntry>> {
    match fs::read_dir(dir) {
        Ok(iter) => Ok(iter.collect::<std::io::Result<Vec<_>>>()?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.into()),
    }
}

#[derive(Serialize)]
pub struct Catalog {
    version: &'static str,
    directory: PathBuf,
    files: Vec<String>,
    team_files: BTreeMap<String, String>,
}

pub fn index(dirs: &Dirs) -> Result<Catalog> {
    let mut files = vec!["config.toml".to_string()];
    for folder in ["teams", "team-templates"] {
        let base = dirs.config.join(folder);
        if base.is_symlink() {
            return Err(Error::InvalidParams(format!(
                "{} 是符号链接",
                base.display()
            )));
        }
        for entry in entries(&base)? {
            let name = entry.file_name().to_string_lossy().into_owned();
            let relative = format!("{folder}/{name}");
            let ty = entry.file_type()?;
            if ty.is_file() && name.ends_with(".toml") {
                files.push(relative);
            } else if folder == "teams" && ty.is_dir() && name.ends_with(".templates.d") {
                for tpl in entries(&entry.path())? {
                    if tpl.file_type()?.is_file()
                        && tpl.path().extension().is_some_and(|e| e == "toml")
                    {
                        files.push(format!("{relative}/{}", tpl.file_name().to_string_lossy()));
                    }
                }
            }
        }
    }
    files.sort();
    let mut team_files = BTreeMap::new();
    for file in files
        .iter()
        .filter(|f| matches!(Kind::from_path(Path::new(f)), Ok(Kind::Team)))
    {
        if let Ok(text) = fs::read_to_string(dirs.config.join(file))
            && let Ok(table) = toml::from_str::<toml::Table>(&text)
            && let Some(name) = table
                .get("name")
                .and_then(toml::Value::as_str)
                .filter(|n| valid_name(n))
        {
            team_files.insert(name.to_owned(), file.clone());
        }
    }
    Ok(Catalog {
        version: env!("CARGO_PKG_VERSION"),
        directory: dirs.config.clone(),
        files,
        team_files,
    })
}

fn current(directory: &fs::File, relative: &Path) -> Result<Option<text::Original>> {
    match location(directory, relative, false).and_then(|(dir, name)| text::read(&dir, name)) {
        Ok(original) => Ok(Some(original)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) if matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR)) => {
            Err(Error::InvalidParams(format!(
                "配置路径包含符号链接或无效目录 {}",
                relative.display()
            )))
        }
        Err(e) => Err(e.into()),
    }
}

pub fn read(dirs: &Dirs, file: &str) -> Result<Value> {
    let relative = Path::new(file);
    Kind::from_path(relative)?;
    let previous = match fs::File::open(&dirs.config) {
        Ok(directory) => current(&directory, relative)?.map(|v| v.text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let mut result = super::document::preview(previous.clone().unwrap_or_default());
    result["exists"] = json!(previous.is_some());
    Ok(result)
}

pub fn lock(dirs: &Dirs) -> Result<fs::File> {
    fs::create_dir_all(&dirs.config)?;
    let directory = fs::File::open(&dirs.config)?;
    directory.lock()?;
    Ok(directory)
}

pub fn save(dirs: &Dirs, file: &str, previous: Option<&str>, text: &str) -> Result<()> {
    save_checked(dirs, file, previous, text, |_, _| Ok(()))
}

pub(super) fn save_checked(
    dirs: &Dirs,
    file: &str,
    previous: Option<&str>,
    text: &str,
    check_team: impl FnOnce(Option<&TeamConfig>, &TeamConfig) -> Result<()>,
) -> Result<()> {
    // 先串行化在线、离线编辑，再检查目录和当前文件。
    let directory = lock(dirs)?;
    let relative = Path::new(file);
    let kind = Kind::from_path(relative)?;
    let invalid = |e: toml::de::Error| Error::Config(format!("{file}: {e}"));
    let identity = match kind {
        Kind::Global => {
            let mut global = toml::from_str::<GlobalConfig>(text).map_err(invalid)?;
            global.resolve_and_validate(dirs, true)?;
            None
        }
        Kind::Team | Kind::Blueprint => {
            let team = toml::from_str::<TeamConfig>(text).map_err(invalid)?;
            if !valid_name(&team.name) {
                return Err(Error::InvalidParams(
                    "项目组标识须由字母、数字、短横线或下划线组成".into(),
                ));
            }
            Some(team.name)
        }
        Kind::Template => Some(toml::from_str::<TemplateConfig>(text).map_err(invalid)?.id),
    };
    let original = current(&directory, relative)?;
    let conflict = || Error::InvalidState(format!("{file} 已被修改或已存在，请重新读取后再保存"));
    if original.as_ref().map(|v| v.text.as_str()) != previous {
        return Err(conflict());
    }
    if let Some(id) = identity
        && matches!(kind, Kind::Team | Kind::Template)
    {
        let catalog = index(dirs)?;
        if kind == Kind::Team
            && catalog
                .team_files
                .get(&id)
                .is_some_and(|existing| existing != file)
        {
            return Err(Error::InvalidState(format!("已有其他项目组使用标识 {id}")));
        }
        if kind == Kind::Team {
            let mut team = toml::from_str::<TeamConfig>(text).map_err(invalid)?;
            let old = previous.and_then(|t| toml::from_str::<TeamConfig>(t).ok());
            let mut errors = Vec::new();
            crate::config::load_templates(
                &dirs.team_templates_dir(&team.name.as_str().into()),
                &mut team,
                &mut errors,
            )?;
            check_team(old.as_ref(), &team)?;
            let mut global: GlobalConfig = crate::config::read_toml(&dirs.global_config())?;
            global.resolve_paths(dirs)?;
            errors.extend(crate::config::validate_team(&global, &team, false));
            if !errors.is_empty() {
                return Err(Error::Config(errors.join("、")));
            }
        }
        if kind == Kind::Template {
            let folder = Path::new(file)
                .parent()
                .ok_or_else(|| Error::InvalidParams("缺少模板目录".into()))?;
            let owner = folder
                .file_name()
                .and_then(|v| v.to_str())
                .and_then(|v| v.strip_suffix(".templates.d"))
                .unwrap_or_default();
            let owner_file = catalog
                .team_files
                .get(owner)
                .ok_or_else(|| Error::InvalidParams(format!("找不到模板所属的项目组 {owner}")))?;
            let team = crate::config::read_toml::<TeamConfig>(&dirs.config.join(owner_file))?;
            let template: TemplateConfig = toml::from_str(text).map_err(invalid)?;
            if let Some(member) = template
                .members
                .iter()
                .chain(template.reference_flow.iter().map(|step| &step.member))
                .find(|m| team.member(m).is_none())
            {
                return Err(Error::Config(format!(
                    "模板 {id} 引用了不存在的成员 {member}"
                )));
            }
            let mut duplicate = team.template(&id).is_some();
            for other in catalog
                .files
                .iter()
                .filter(|f| f.as_str() != file && Path::new(f).parent() == Some(folder))
            {
                if let Ok(template) =
                    crate::config::read_toml::<TemplateConfig>(&dirs.config.join(other))
                    && template.id == id
                {
                    duplicate = true;
                    break;
                }
            }
            if duplicate {
                return Err(Error::InvalidState(format!(
                    "项目组 {owner} 已有任务模板 {id}"
                )));
            }
        }
    }
    let (parent, name) = location(&directory, relative, original.is_none())?;
    text::publish(&parent, name, original.as_ref(), text).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound => conflict(),
        _ => e.into(),
    })
}

pub fn check(dirs: &Dirs) -> Value {
    let mut errors = crate::config::blueprint_errors(dirs);
    match Config::load(dirs, true) {
        Ok(config) => {
            for (name, entry) in config.teams {
                if let TeamEntry::Broken { errors: issues } = entry {
                    errors.extend(issues.into_iter().map(|issue| format!("{name} · {issue}")));
                }
            }
        }
        Err(e) => errors.push(e.to_string()),
    }
    json!({"ok":errors.is_empty(),"errors":errors})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn save_rechecks_the_parent_directory_after_team_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: tmp.path().join("config"),
            data: tmp.path().join("data"),
        };
        fs::create_dir_all(&dirs.config).unwrap();
        fs::write(dirs.global_config(), "[engines.fake]\nadapter='fake'\n").unwrap();
        let file = "teams/demo.toml";
        let original = "name='demo'\nrepo.url='./fixture'\nsuperagent.engine='fake'\n";
        save(&dirs, file, None, original).unwrap();
        let teams = dirs.teams_config_dir();
        let moved = tmp.path().join("moved");
        let edited = format!("{original}# 更新\n");
        let result = save_checked(&dirs, file, Some(original), &edited, |_, _| {
            // 新链接仍指向原文件，单靠内容或文件标识核对无法发现目录项已被替换。
            fs::rename(&teams, &moved)?;
            symlink(&moved, &teams)?;
            Ok(())
        });
        assert!(teams.is_symlink());
        assert!(result.is_err());
        assert!(read(&dirs, file).is_err());
        assert_eq!(
            fs::read_to_string(moved.join("demo.toml")).unwrap(),
            original
        );
    }
}
