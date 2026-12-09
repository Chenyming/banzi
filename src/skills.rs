//! 技能选择、从源加载及成员私有副本的手动同步。

use crate::config::{AgentConfig, GlobalConfig, MemberConfig, SkillsConfig, TeamConfig};
use crate::engine::SkillsSpec;
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 项目组同步技能和成员预读私有正文时使用的内容及版本信息。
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

fn add_names(into: &mut Vec<String>, names: &[String]) {
    for name in names {
        if !into.contains(name) {
            into.push(name.clone());
        }
    }
}

/// 手动同步时使用的显式技能名，含角色定义与项目组追加项。
pub fn member_selection(agent: &AgentConfig, member: &MemberConfig) -> Vec<String> {
    let mut names = agent.skills.clone();
    add_names(&mut names, &member.skills);
    names
}

/// superagent 自己的显式技能清单。
pub fn superagent_selection(global: &GlobalConfig, team: &TeamConfig) -> Vec<String> {
    let mut names = global
        .superagent_agent(team)
        .map(|(_, agent)| agent.skills.clone())
        .unwrap_or_default();
    add_names(&mut names, &team.superagent.skills);
    names
}

/// 手动同步时从已配置的源读取选定技能。
async fn load_selected(
    config: &SkillsConfig,
    library: &std::path::Path,
    names: &[String],
) -> Result<Vec<LoadedSkill>> {
    use sha2::{Digest, Sha256};
    let mut loaded = Vec::new();
    let mut local = std::collections::BTreeMap::new();
    if !names.is_empty() {
        for (item, path, content) in project_skills(library)? {
            if names.contains(&item.name)
                && local.insert(item.name.clone(), (path, content)).is_some()
            {
                return Err(crate::Error::Config(format!("技能 {} 名称重复", item.name)));
            }
        }
    }
    let project_commit = if !local.is_empty()
        && library
            .parent()
            .is_some_and(|meta| meta.join(".git").is_file())
    {
        crate::workspace::git::run_ok(library, &["rev-parse", "HEAD"])
            .await?
            .trim()
            .to_owned()
    } else {
        String::new()
    };
    for name in names {
        if let Some((path, content)) = local.remove(name) {
            loaded.push(LoadedSkill {
                name: name.clone(),
                digest: format!("{:x}", Sha256::digest(content.as_bytes())),
                content,
                path,
                commit: project_commit.clone(),
            });
        } else {
            let result = tokio::process::Command::new(&config.skit)
                .args(["load", name, "--json", "--verify"])
                .env("SKIT_CACHE", crate::paths::expand_tilde(&config.cache))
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

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillVersion {
    name: String,
    digest: String,
    commit: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Manifest {
    synced_at: String,
    pub(crate) skills: Vec<SkillVersion>,
}

fn checked_name(name: &str) -> Result<()> {
    if name == "_lib"
        || name.is_empty()
        || name.starts_with(['.', '-'])
        || name.contains(['/', '\\', '\0'])
    {
        return Err(crate::Error::InvalidParams(format!("无效技能名 {name}")));
    }
    Ok(())
}

pub(crate) fn read_manifest(root: &std::path::Path) -> Result<Option<Manifest>> {
    match std::fs::read(root.join("current/.manifest.json")) {
        Ok(bytes) => {
            let manifest: Manifest = serde_json::from_slice(&bytes)?;
            for skill in &manifest.skills {
                checked_name(&skill.name)?;
            }
            Ok(Some(manifest))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub fn session_skills(root: &std::path::Path) -> Result<SkillsSpec> {
    let mut dirs = Vec::new();
    if let Some(manifest) = read_manifest(root)? {
        let root = root.canonicalize()?;
        for skill in manifest.skills {
            dirs.push(root.join("current").join(skill.name));
        }
    }
    Ok(SkillsSpec { dirs })
}

pub fn private_preload(root: &std::path::Path, names: &[String]) -> Result<Vec<LoadedSkill>> {
    let versions = read_manifest(root)?.map(|m| m.skills).unwrap_or_default();
    names
        .iter()
        .map(|name| {
            let version = versions
                .iter()
                .find(|skill| &skill.name == name)
                .ok_or_else(|| crate::Error::Config(format!("技能 {name} 尚未同步到成员目录")))?;
            let path = root.canonicalize()?.join("current").join(name);
            Ok(LoadedSkill {
                name: name.clone(),
                content: std::fs::read_to_string(path.join("SKILL.md"))?,
                path,
                digest: version.digest.clone(),
                commit: version.commit.clone(),
            })
        })
        .collect()
}

fn copy_tree(
    source: &std::path::Path,
    target: &std::path::Path,
    digest: &mut sha2::Sha256,
) -> Result<()> {
    use sha2::Digest;
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir(target)?;
    let mut entries = std::fs::read_dir(source)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let path = target.join(&name);
        let ty = entry.file_type()?;
        digest.update(name.as_encoded_bytes());
        digest.update([0]);
        if ty.is_dir() {
            digest.update(b"D");
            copy_tree(&entry.path(), &path, digest)?;
        } else if ty.is_file() {
            digest.update(b"F");
            let count = std::fs::copy(entry.path(), &path)?;
            digest.update((path.metadata()?.permissions().mode() & 0o111).to_le_bytes());
            digest.update(count.to_le_bytes());
            std::io::copy(&mut std::fs::File::open(&path)?, digest)?;
            let mode = path.metadata()?.permissions().mode() & 0o555;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
        } else {
            return Err(crate::Error::Config(format!(
                "技能包含链接或特殊文件 {}",
                entry.path().display()
            )));
        }
    }
    digest.update(b"E");
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CatalogItem {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    tags: Vec<String>,
}

/// 清单和同步共用同一套本地技能识别规则；目录名不参与技能选择。
fn local_skills(entries: std::fs::ReadDir) -> impl Iterator<Item = (CatalogItem, PathBuf, String)> {
    entries.filter_map(|entry| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(%error, "无法读取技能库条目");
                return None;
            }
        };
        if !entry.file_type().is_ok_and(|ty| ty.is_dir()) {
            return None;
        }
        let dir = entry.path();
        let file = dir.join("SKILL.md");
        match read_local_skill(&file) {
            Ok(Some((item, content))) => Some((item, dir, content)),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(path = %file.display(), %error, "跳过无法加载的技能");
                None
            }
        }
    })
}

fn read_local_skill(file: &std::path::Path) -> Result<Option<(CatalogItem, String)>> {
    use std::io::ErrorKind;
    match std::fs::symlink_metadata(file) {
        Ok(meta) if !meta.is_file() => return Ok(None),
        Ok(_) => {}
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    }
    let content = std::fs::read_to_string(file)?;
    let meta = skill_metadata(&content)?;
    let tags = meta.pointer("/metadata/tags").cloned();
    let mut item: CatalogItem = serde_json::from_value(meta)?;
    if let Some(tags) = tags {
        item.tags = serde_json::from_value(tags)?;
    }
    checked_name(&item.name)?;
    Ok(Some((item, content)))
}

fn project_skills(library: &std::path::Path) -> Result<Vec<(CatalogItem, PathBuf, String)>> {
    match std::fs::read_dir(library) {
        Ok(entries) => Ok(local_skills(entries).collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.into()),
    }
}
pub async fn catalog(config: &SkillsConfig, library: &std::path::Path) -> Result<Vec<CatalogItem>> {
    let mut items = std::collections::BTreeMap::new();
    for (item, _, _) in project_skills(library)? {
        if items.insert(item.name.clone(), item).is_some() {
            return Err(crate::Error::Config("项目技能名称重复".into()));
        }
    }
    let remote = skit_catalog(config).await;
    match remote {
        Ok(skills) => {
            for skill in skills {
                items.entry(skill.name.clone()).or_insert(skill);
            }
        }
        Err(e) if !items.is_empty() => tracing::warn!(%e,"skit 目录不可用，只展示项目技能"),
        Err(e) => return Err(e),
    }
    Ok(items.into_values().collect())
}
async fn skit_catalog(config: &SkillsConfig) -> Result<Vec<CatalogItem>> {
    let output = tokio::process::Command::new(&config.skit)
        .args(["search", "", "--json"])
        .env("SKIT_CACHE", crate::paths::expand_tilde(&config.cache))
        .kill_on_drop(true)
        .output()
        .await?;
    if !output.status.success() {
        return Err(crate::Error::Config(format!(
            "无法读取技能目录: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let result: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    Ok(serde_json::from_value(
        result.get("result").unwrap_or(&result)["skills"].clone(),
    )?)
}

/// 修改已登记的 TOML 文件，保留其他成员和注释。通过当前磁盘内容检测同一成员的并发编辑。
pub fn save_selection(
    path: &std::path::Path,
    member: &str,
    previous: &[String],
    selected: &[String],
    inherited: &[String],
) -> Result<()> {
    use std::io::Write;
    use toml_edit::{DocumentMut, Item, TableLike};
    for name in selected {
        checked_name(name)?;
    }
    let mut doc = std::fs::read_to_string(path)?
        .parse::<DocumentMut>()
        .map_err(|e| crate::Error::Config(e.to_string()))?;
    let table: Option<&mut dyn TableLike> = if member == "superagent" {
        if !doc.contains_key("superagent") {
            doc["superagent"] = Item::Table(toml_edit::Table::new());
        }
        doc["superagent"].as_table_like_mut()
    } else {
        let members = doc
            .get_mut("members")
            .ok_or_else(|| crate::Error::NotFound(member.into()))?;
        if members.is_array_of_tables() {
            members
                .as_array_of_tables_mut()
                .and_then(|a| {
                    a.iter_mut()
                        .find(|t| t.get("id").and_then(Item::as_str) == Some(member))
                })
                .map(|t| t as &mut dyn TableLike)
        } else {
            members
                .as_array_mut()
                .and_then(|a| {
                    a.iter_mut()
                        .filter_map(|v| v.as_inline_table_mut())
                        .find(|t| t.get("id").and_then(toml_edit::Value::as_str) == Some(member))
                })
                .map(|t| t as &mut dyn TableLike)
        }
    };
    let table = table.ok_or_else(|| crate::Error::Config(format!("配置中缺少成员 {member}")))?;
    let current: Vec<_> = table
        .get("skills")
        .and_then(Item::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .collect();
    if current != previous {
        return Err(crate::Error::InvalidState(
            "技能选择已被修改，请重新加载清单".into(),
        ));
    }
    let array: toml_edit::Array = selected.iter().map(String::as_str).collect();
    table.insert("skills", toml_edit::value(array));
    if let Some(preload) = table.get_mut("preload").and_then(Item::as_array_mut) {
        preload.retain(|v| {
            v.as_str()
                .is_some_and(|n| selected.iter().chain(inherited).any(|s| s == n))
        });
    }
    let mut temp = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| crate::Error::Config("项目组配置没有父目录".into()))?,
    )?;
    temp.as_file()
        .set_permissions(path.metadata()?.permissions())?;
    temp.write_all(doc.to_string().as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// 在同一文件系统准备完整副本，通过一次 rename 发布目录指针。失败时保留原版本。
pub(crate) async fn prepare_sync(
    config: &SkillsConfig,
    library: &std::path::Path,
    names: &[String],
    root: &std::path::Path,
) -> Result<PreparedSkills> {
    use sha2::Digest;
    for name in names {
        checked_name(name)?;
    }
    let loaded = load_selected(config, library, names).await?;
    std::fs::create_dir_all(root)?;
    let stage = tempfile::Builder::new()
        .prefix("version-")
        .tempdir_in(root)?;
    let mut skills = Vec::new();
    let mut libraries = std::collections::BTreeMap::new();
    for skill in loaded {
        let source = skill.path.canonicalize()?;
        if root.canonicalize()?.starts_with(&source) {
            return Err(crate::Error::Config("技能目录包含同步目标".into()));
        }
        let mut digest = sha2::Sha256::new();
        copy_tree(&source, &stage.path().join(&skill.name), &mut digest)?;
        let entry = std::fs::read_to_string(stage.path().join(&skill.name).join("SKILL.md"))?;
        let metadata = skill_metadata(&entry)?;
        if let Some(deps) = metadata.pointer("/metadata/lib") {
            let deps: Vec<String> = serde_json::from_value(deps.clone())?;
            let parent = source
                .parent()
                .ok_or_else(|| crate::Error::Config("技能缺少父目录".into()))?;
            for name in deps {
                checked_name(&name)?;
                let dep = parent.join("_lib").join(&name);
                if !dep.symlink_metadata()?.is_dir()
                    || root.canonicalize()?.starts_with(dep.canonicalize()?)
                {
                    return Err(crate::Error::Config(format!("技能组件路径无效: {name}")));
                }
                let staging = tempfile::TempDir::new_in(stage.path())?;
                let mut hash = sha2::Sha256::new();
                let copied = staging.path().join(&name);
                copy_tree(&dep, &copied, &mut hash)?;
                let hash = hash.finalize();
                digest.update(name.as_bytes());
                digest.update(hash);
                if let Some(existing) = libraries.get(&name) {
                    if existing != &hash {
                        return Err(crate::Error::Config(format!(
                            "选中的技能依赖不一致的组件版本: {name}"
                        )));
                    }
                } else {
                    let target = stage.path().join("_lib");
                    std::fs::create_dir_all(&target)?;
                    std::fs::rename(copied, target.join(&name))?;
                    libraries.insert(name, hash);
                }
            }
        }
        skills.push(SkillVersion {
            name: skill.name,
            commit: skill.commit,
            digest: format!("sha256:{:x}", digest.finalize()),
        });
    }
    let manifest = Manifest {
        synced_at: chrono::Utc::now().to_rfc3339(),
        skills,
    };
    std::fs::write(
        stage.path().join(".manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    Ok(PreparedSkills {
        root: root.to_owned(),
        stage,
        manifest,
    })
}
#[derive(Default, Serialize)]
pub(crate) struct SkillChanges {
    added: Vec<String>,
    updated: Vec<String>,
    removed: Vec<String>,
}

pub(crate) struct PreparedSkills {
    root: PathBuf,
    stage: tempfile::TempDir,
    manifest: Manifest,
}
impl PreparedSkills {
    pub(crate) fn publish(self) -> Result<(Manifest, SkillChanges)> {
        let Self {
            root,
            stage,
            manifest,
        } = self;
        let root = root.as_path();
        let old = std::fs::read_link(root.join("current")).ok();
        let previous = read_manifest(root)?.map(|m| m.skills).unwrap_or_default();
        let mut changes = SkillChanges::default();
        for skill in &manifest.skills {
            match previous.iter().find(|s| s.name == skill.name) {
                None => changes.added.push(skill.name.clone()),
                Some(old) if old != skill => changes.updated.push(skill.name.clone()),
                _ => {}
            }
        }
        changes.removed = previous
            .into_iter()
            .filter(|skill| !manifest.skills.iter().any(|s| s.name == skill.name))
            .map(|skill| skill.name)
            .collect();
        let pointer = tempfile::tempdir_in(root)?;
        let version = stage
            .path()
            .file_name()
            .ok_or_else(|| crate::Error::Config("私有技能版本目录无名称".into()))?;
        std::os::unix::fs::symlink(version, pointer.path().join("next"))?;
        std::fs::rename(pointer.path().join("next"), root.join("current"))?;
        let _published = stage.keep();
        if let Some(old) = old.filter(|p| {
            p.components().count() == 1 && p.to_str().is_some_and(|n| n.starts_with("version-"))
        }) && let Err(error) = std::fs::remove_dir_all(root.join(old))
        {
            tracing::warn!(%error,"旧技能版本清理失败");
        }
        Ok((manifest, changes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn sync(
        library: &std::path::Path,
        names: &[String],
        root: &std::path::Path,
    ) -> Result<Manifest> {
        Ok(prepare_sync(
            &SkillsConfig {
                skit: "/nonexistent/skit".into(),
                ..Default::default()
            },
            library,
            names,
            root,
        )
        .await?
        .publish()?
        .0)
    }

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
            [superagent]
            agent = "lead"
            "#,
        )
        .unwrap();
        let team: TeamConfig = toml::from_str(
            r#"
            name = "t"
            repo.url = "./fixture"
            [superagent]
            skills = ["team-conventions"]
            [[members]]
            id = "server-dev"
            agent = "coder"
            skills = ["release-notes"]
            [[members]]
            id = "android-dev"
            agent = "coder"
            "#,
        )
        .unwrap();
        (global, team)
    }

    #[test]
    fn project_selects_source_and_roles_accept_only_explicit_skills() {
        for text in [
            "[agents.dev]\nengine='fake'\nskill_scope={tags=['rust']}",
            "[skills]\nmode='center'",
        ] {
            assert!(
                toml::from_str::<GlobalConfig>(text)
                    .unwrap_err()
                    .to_string()
                    .contains("unknown field")
            );
        }
        let team =
            "name='demo'\n[[members]]\nid='dev'\nagent='coder'\nskill_scope={names=['rust']}";
        assert!(
            toml::from_str::<TeamConfig>(team)
                .unwrap_err()
                .to_string()
                .contains("unknown field")
        );
    }

    /// 成员条目只能在 agent 定义的基础上追加:定义里的技能一个都不会少。
    #[test]
    fn members_extend_the_agent_definition() {
        let (global, team) = configs();
        let coder = &global.agents["coder"];
        let server = team.member("server-dev").unwrap();
        assert_eq!(
            member_selection(coder, server),
            ["git-commit", "release-notes"]
        );

        // 同一个定义的另一个成员不受影响。
        let android = team.member("android-dev").unwrap();
        assert_eq!(member_selection(coder, android), ["git-commit"]);
    }

    #[test]
    fn superagent_syncs_only_its_own_selection() {
        let (global, team) = configs();
        assert_eq!(
            superagent_selection(&global, &team),
            ["orchestration", "team-conventions"]
        );
    }

    #[tokio::test]
    async fn sync_copies_whole_skill_and_only_publishes_successful_updates() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let source = library.join("test");
        std::fs::create_dir_all(source.join("scripts")).unwrap();
        let script = source.join("scripts/check");
        std::fs::write(&script, b"first").unwrap();
        let dependency = library.join("_lib/common");
        std::fs::create_dir_all(&dependency).unwrap();
        std::fs::write(dependency.join("asset"), "dependency").unwrap();
        std::fs::write(
            source.join("SKILL.md"),
            "---\nname: test\nmetadata:\n  lib: [common]\n---\nTest skill",
        )
        .unwrap();
        let config = SkillsConfig {
            skit: "/nonexistent/skit".into(),
            ..Default::default()
        };
        let root = temp.path().join("private");
        let names = vec!["test".to_string()];
        let first = sync(&library, &names, &root).await.unwrap();
        let alias = temp.path().join("private-alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let native = session_skills(&alias).unwrap();
        let preloaded = private_preload(&alias, &names).unwrap();
        assert_eq!(
            native.dirs,
            [root.canonicalize().unwrap().join("current/test")]
        );
        assert_eq!(preloaded[0].path, native.dirs[0]);
        let copied = root.join("current/_lib/common/asset");
        assert_eq!(std::fs::read_to_string(&copied).unwrap(), "dependency");
        assert!(!copied.is_symlink());
        let private = root.join("current/test/scripts/check");
        assert!(private.is_file());
        assert!(!private.is_symlink());
        assert!(private.metadata().unwrap().permissions().readonly());
        std::fs::write(&script, b"second").unwrap();
        assert_eq!(std::fs::read(&private).unwrap(), b"first");
        assert!(
            sync(&library, &["test".into(), "unknown".into()], &root)
                .await
                .is_err()
        );
        assert_eq!(std::fs::read(&private).unwrap(), b"first");
        let second = sync(&library, &names, &root).await.unwrap();
        assert_ne!(first.skills[0].digest, second.skills[0].digest);
        assert_eq!(std::fs::read(&private).unwrap(), b"second");
        let (_, changes) = prepare_sync(&config, &library, &[], &root)
            .await
            .unwrap()
            .publish()
            .unwrap();
        assert_eq!(changes.removed, names);
        assert!(!copied.exists());
        assert!(session_skills(&root).unwrap().dirs.is_empty());
    }

    #[tokio::test]
    async fn local_catalog_and_sync_resolve_declared_names_despite_broken_neighbors() {
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let write_skill = |dir: &str, bytes: &[u8]| {
            let dir = library.join(dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("SKILL.md"), bytes).unwrap();
        };
        let valid = b"---\nname: valid\nmetadata:\n  tags: [native]\n---\nValid skill";
        write_skill("alias", valid);
        write_skill("valid", b"missing frontmatter");
        write_skill("encoding", &[0xff]);
        write_skill(
            "bad-tags",
            b"---\nname: bad-tags\nmetadata:\n  tags: 42\n---",
        );
        let config = SkillsConfig {
            skit: "/nonexistent/skit".into(),
            ..Default::default()
        };
        let items = catalog(&config, &library).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "valid");
        assert_eq!(items[0].tags, ["native"]);

        let root = temp.path().join("private");
        let names = ["valid".into()];
        let manifest = sync(&library, &names, &root).await.unwrap();
        assert_eq!(manifest.skills[0].name, "valid");
        write_skill("duplicate", valid);
        let error = sync(&library, &names, &root).await.unwrap_err();
        assert!(error.to_string().contains("名称重复"));
        std::fs::remove_dir_all(library.join("duplicate")).unwrap();
        std::fs::remove_dir_all(library.join("alias")).unwrap();
        assert!(sync(&library, &names, &root).await.is_err());
        assert_eq!(
            std::fs::read(root.join("current/valid/SKILL.md")).unwrap(),
            valid
        );
    }
}
