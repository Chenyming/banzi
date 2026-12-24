//! 具名 Git 技能源、Skill 包校验和成员私有副本。
//!
//! Skill 的唯一身份是 `source/name`。本模块只负责纯校验、Git checkout 读取和
//! 原子发布私有副本，提议审核的业务状态由编排层持久化。

use crate::config::{GlobalConfig, MemberConfig, SkillSourceConfig, SkillsConfig, TeamConfig};
use crate::engine::SkillsSpec;
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoadedSkill {
    pub name: String,
    pub content: String,
    pub path: PathBuf,
    pub digest: String,
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SkillVersion {
    pub source: String,
    pub name: String,
    pub digest: String,
    pub commit: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub synced_at: String,
    pub(crate) skills: Vec<SkillVersion>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogItem {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub commit: String,
}

pub fn valid_source_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

pub fn valid_skill_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['.', '-'])
        && !name.contains(['/', '\\', '\0'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn parse_skill_ref(value: &str) -> Result<(&str, &str)> {
    let (source, name) = value
        .split_once('/')
        .ok_or_else(|| Error::InvalidParams(format!("Skill 必须使用 source/name: {value}")))?;
    if value.matches('/').count() != 1 || !valid_source_name(source) || !valid_skill_name(name) {
        return Err(Error::InvalidParams(format!("无效 Skill 身份: {value}")));
    }
    Ok((source, name))
}

fn parse_manifest_ref<'a>(source: &'a str, name: &'a str) -> Result<(&'a str, &'a str)> {
    if source.is_empty() && valid_skill_name(name) {
        return Ok((source, name));
    }
    if valid_source_name(source) && valid_skill_name(name) {
        Ok((source, name))
    } else {
        Err(Error::InvalidParams(format!(
            "无效 Skill 身份: {source}/{name}"
        )))
    }
}

pub fn member_selection(_agent: &crate::config::AgentConfig, member: &MemberConfig) -> Vec<String> {
    member.skills.clone()
}

pub fn superagent_selection(_global: &GlobalConfig, team: &TeamConfig) -> Vec<String> {
    team.superagent.skills.clone()
}

fn skill_metadata(content: &str) -> Result<serde_json::Value> {
    let mut lines = content.lines();
    if lines.next() != Some("---") {
        return Err(Error::Config("技能缺少 YAML frontmatter".into()));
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
        return Err(Error::Config("技能 frontmatter 未结束".into()));
    }
    serde_yaml_ng::from_str(&yaml).map_err(|e| Error::Config(format!("技能元数据无效:{e}")))
}

fn validate_relative(path: &Path) -> Result<()> {
    if path.is_absolute()
        || path.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(Error::Config(format!("技能路径越界: {}", path.display())));
    }
    Ok(())
}

/// 校验技能包并返回确定性摘要。所有来源、提议和同步都复用这条路径。
pub fn validate_package(root: &Path, expected_name: &str, limits: &SkillsConfig) -> Result<String> {
    if !valid_skill_name(expected_name) {
        return Err(Error::InvalidParams(format!("无效技能名 {expected_name}")));
    }
    let skill_file = root.join("SKILL.md");
    let meta = std::fs::symlink_metadata(&skill_file)
        .map_err(|_| Error::Config("技能必须包含 SKILL.md".into()))?;
    if !meta.is_file() {
        return Err(Error::Config("SKILL.md 不能是链接或特殊文件".into()));
    }
    let content = std::fs::read_to_string(&skill_file)
        .map_err(|e| Error::Config(format!("SKILL.md 不是 UTF-8 文本:{e}")))?;
    let front = skill_metadata(&content)?;
    let declared = front
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if declared != expected_name {
        return Err(Error::Config(format!(
            "SKILL.md name {declared} 与目录名 {expected_name} 不一致"
        )));
    }

    fn walk(
        dir: &Path,
        base: &Path,
        total: &mut u64,
        hasher: &mut Sha256,
        limits: &SkillsConfig,
    ) -> Result<()> {
        let mut entries = std::fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let rel = entry
                .path()
                .strip_prefix(base)
                .map_err(|_| Error::Config("技能路径越界".into()))?
                .to_owned();
            validate_relative(&rel)?;
            let ty = entry.file_type()?;
            hasher.update(rel.to_string_lossy().as_bytes());
            hasher.update([0]);
            if ty.is_dir() {
                hasher.update(b"D");
                walk(&entry.path(), base, total, hasher, limits)?;
            } else if ty.is_file() {
                let size = entry.metadata()?.len();
                if size > limits.max_file_bytes {
                    return Err(Error::Config(format!(
                        "技能文件 {} 超过 {} 字节上限",
                        rel.display(),
                        limits.max_file_bytes
                    )));
                }
                *total = total
                    .checked_add(size)
                    .ok_or_else(|| Error::Config("技能包大小溢出".into()))?;
                if *total > limits.max_bundle_bytes {
                    return Err(Error::Config(format!(
                        "技能包超过 {} 字节上限",
                        limits.max_bundle_bytes
                    )));
                }
                let bytes = std::fs::read(entry.path())?;
                if std::str::from_utf8(&bytes).is_err() {
                    return Err(Error::Config(format!(
                        "技能文件 {} 不是 UTF-8 文本",
                        rel.display()
                    )));
                }
                hasher.update(b"F");
                hasher.update(&bytes);
            } else {
                return Err(Error::Config(format!(
                    "技能包含链接或特殊文件 {}",
                    rel.display()
                )));
            }
        }
        Ok(())
    }
    let mut total = 0;
    let mut hasher = Sha256::new();
    walk(root, root, &mut total, &mut hasher, limits)?;
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

/// 校验 agent 提交的 bundle_path。路径必须位于调用方授权的某个根目录内，且不能通过
/// 符号链接逃逸。返回包摘要，调用方可以把它作为提议基线的一部分持久化。
pub fn validate_bundle_path(
    bundle: &Path,
    allowed_roots: &[PathBuf],
    expected_name: &str,
    limits: &SkillsConfig,
) -> Result<String> {
    let bundle = bundle
        .canonicalize()
        .map_err(|e| Error::InvalidParams(format!("技能 bundle_path 无法读取: {e}")))?;
    if !allowed_roots
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .any(|root| bundle.starts_with(root))
    {
        return Err(Error::Denied("技能 bundle_path 不在允许的工作区内".into()));
    }
    let digest = validate_package(&bundle, expected_name, limits)?;
    scan_package_secrets(&bundle)?;
    Ok(digest)
}

fn scan_package_secrets(root: &Path) -> Result<()> {
    fn walk(dir: &Path) -> Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_dir() {
                walk(&entry.path())?;
                continue;
            }
            if !ty.is_file() {
                return Err(Error::Config(format!(
                    "技能包含链接或特殊文件 {}",
                    entry.path().display()
                )));
            }
            let text = std::fs::read_to_string(entry.path()).map_err(|_| {
                Error::Config(format!(
                    "技能文件 {} 不是 UTF-8 文本",
                    entry.path().display()
                ))
            })?;
            let findings = crate::records::trace::scan_secrets(&text);
            let upper = text.to_ascii_uppercase();
            if !findings.is_empty()
                || upper.contains("AWS_SECRET_ACCESS_KEY")
                || upper.contains("API_KEY=")
                || upper.contains("API-KEY:")
            {
                return Err(Error::Denied(format!(
                    "技能文件 {} 命中疑似密钥: {}",
                    entry.path().display(),
                    findings.join(", ")
                )));
            }
        }
        Ok(())
    }
    walk(root)
}

static SOURCE_LOCKS: OnceLock<Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    OnceLock::new();

fn source_lock_key(source: &SkillSourceConfig) -> String {
    format!("{}\n{}", source.url, source.branch)
}

fn source_lock(source: &SkillSourceConfig) -> Arc<tokio::sync::Mutex<()>> {
    let locks = SOURCE_LOCKS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let key = source_lock_key(source);
    let mut locks = locks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    locks
        .entry(key)
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

pub(crate) async fn lock_source(source: &SkillSourceConfig) -> tokio::sync::OwnedMutexGuard<()> {
    source_lock(source).lock_owned().await
}

pub fn validate_selection(
    global: &GlobalConfig,
    team: &TeamConfig,
    member: &str,
    selected: &[String],
) -> Result<()> {
    let (allowed, is_legacy) = if member == "superagent" {
        (
            &team.superagent.skill_sources,
            global.skill_sources.is_empty(),
        )
    } else {
        let member = team
            .member(member)
            .ok_or_else(|| Error::NotFound(member.into()))?;
        (&member.skill_sources, global.skill_sources.is_empty())
    };
    let mut names = BTreeSet::new();
    for value in selected {
        if is_legacy {
            if !valid_skill_name(value) {
                return Err(Error::InvalidParams(format!("无效技能名 {value}")));
            }
            if !names.insert(value.as_str()) {
                return Err(Error::InvalidParams(format!("Skill 名称重复: {value}")));
            }
            continue;
        }
        let (source, name) = parse_skill_ref(value)?;
        if !global.skill_sources.contains_key(source) {
            return Err(Error::Config(format!("不存在的 Skill 来源 {source}")));
        }
        if !allowed.iter().any(|item| item == source) {
            return Err(Error::Denied(format!("Skill 来源 {source} 未授权")));
        }
        if !names.insert(name) {
            return Err(Error::InvalidParams(format!("Skill 名称重复: {name}")));
        }
    }
    Ok(())
}

fn copy_tree(source: &Path, target: &Path, limits: &SkillsConfig, total: &mut u64) -> Result<()> {
    std::fs::create_dir_all(target)?;
    let mut entries = std::fs::read_dir(source)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if entry.file_name() == ".git" {
            return Err(Error::Config("技能包不能包含 .git 目录".into()));
        }
        let target_path = target.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_tree(&entry.path(), &target_path, limits, total)?;
        } else if ty.is_file() {
            let size = entry.metadata()?.len();
            if size > limits.max_file_bytes {
                return Err(Error::Config(format!(
                    "技能文件 {} 超过 {} 字节上限",
                    entry.path().display(),
                    limits.max_file_bytes
                )));
            }
            let next = total
                .checked_add(size)
                .ok_or_else(|| Error::Config("技能包大小溢出".into()))?;
            if next > limits.max_bundle_bytes {
                return Err(Error::Config(format!(
                    "技能包超过 {} 字节上限",
                    limits.max_bundle_bytes
                )));
            }
            std::fs::copy(entry.path(), target_path)?;
            *total = next;
        } else {
            return Err(Error::Config(format!(
                "技能包含链接或特殊文件 {}",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

pub(crate) fn copy_package(source: &Path, target: &Path, limits: &SkillsConfig) -> Result<()> {
    if target.exists() {
        return Err(Error::InvalidState("Skill 提议目标已存在".into()));
    }
    if source.file_name().is_some_and(|name| name == ".git") {
        return Err(Error::Config("技能包不能是 .git 目录".into()));
    }
    let mut total = 0;
    copy_tree(source, target, limits, &mut total)
}

pub(crate) fn read_manifest(root: &Path) -> Result<Option<Manifest>> {
    use std::os::unix::fs::MetadataExt;
    let Some(version) = crate::workspace::access::skill_version(root)? else {
        return Ok(None);
    };
    let dir = root.join(version);
    let path = dir.join(".manifest.json");
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(Error::Config("技能清单必须是无硬链接的普通文件".into()));
    }
    match std::fs::read(path) {
        Ok(bytes) => {
            let manifest: Manifest = serde_json::from_slice(&bytes)?;
            for skill in &manifest.skills {
                parse_manifest_ref(&skill.source, &skill.name)?;
                if !dir.join(&skill.name).symlink_metadata()?.is_dir() {
                    return Err(Error::Config("私有技能目录不能是链接".into()));
                }
            }
            Ok(Some(manifest))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub fn session_skills(root: &Path) -> Result<SkillsSpec> {
    let mut dirs = Vec::new();
    if let Some(manifest) = read_manifest(root)? {
        let root = root.canonicalize()?;
        for skill in manifest.skills {
            dirs.push(root.join("current").join(skill.name));
        }
    }
    Ok(SkillsSpec { dirs })
}

pub fn private_preload(root: &Path, names: &[String]) -> Result<Vec<LoadedSkill>> {
    let versions = read_manifest(root)?.map(|m| m.skills).unwrap_or_default();
    names
        .iter()
        .map(|full| {
            let (source, name) = if full.contains('/') {
                parse_skill_ref(full)?
            } else {
                ("", full.as_str())
            };
            let version = versions
                .iter()
                .find(|v| v.source == source && v.name == name)
                .ok_or_else(|| Error::Config(format!("技能 {full} 尚未同步到成员目录")))?;
            let path = root.canonicalize()?.join("current").join(name);
            let entry = path.join("SKILL.md");
            let meta = entry.symlink_metadata()?;
            use std::os::unix::fs::MetadataExt;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(Error::Denied("技能入口必须是无硬链接的普通文件".into()));
            }
            Ok(LoadedSkill {
                name: full.clone(),
                content: std::fs::read_to_string(entry)?,
                path,
                digest: version.digest.clone(),
                commit: version.commit.clone(),
            })
        })
        .collect()
}

pub fn read_resource(
    root: &Path,
    skill_ref: &str,
    relative: &str,
) -> Result<(String, LoadedSkill)> {
    let (source, name) = parse_skill_ref(skill_ref)?;
    let version = read_manifest(root)?
        .ok_or_else(|| Error::Config("成员技能 manifest 不存在".into()))?
        .skills
        .into_iter()
        .find(|item| item.source == source && item.name == name)
        .ok_or_else(|| Error::NotFound(skill_ref.into()))?;
    let relative_path = Path::new(relative);
    validate_relative(relative_path)?;
    let base = root.canonicalize()?.join("current").join(name);
    let path = base.join(relative_path);
    let raw_metadata = std::fs::symlink_metadata(&path)?;
    use std::os::unix::fs::MetadataExt;
    if !raw_metadata.is_file() || raw_metadata.nlink() != 1 {
        return Err(Error::InvalidParams(
            "Skill 资源必须是无硬链接的普通文件".into(),
        ));
    }
    let base = base.canonicalize()?;
    let canonical = path.canonicalize()?;
    if !canonical.starts_with(&base) {
        return Err(Error::Denied("Skill 资源路径越界".into()));
    }
    let content = std::fs::read_to_string(&canonical)
        .map_err(|e| Error::Config(format!("Skill 资源不是 UTF-8 文本: {e}")))?;
    Ok((
        relative.to_owned(),
        LoadedSkill {
            name: skill_ref.to_owned(),
            content,
            path: base,
            digest: version.digest,
            commit: version.commit,
        },
    ))
}

async fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = tokio::process::Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .await?;
    if !output.status.success() {
        return Err(Error::Config(format!(
            "git {} 失败: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

pub async fn ensure_source(source: &SkillSourceConfig, checkout: &Path) -> Result<String> {
    let _source_guard = lock_source(source).await;
    ensure_source_locked(source, checkout).await
}

pub(crate) async fn ensure_source_locked(
    source: &SkillSourceConfig,
    checkout: &Path,
) -> Result<String> {
    if !checkout.join(".git").exists() {
        if let Some(parent) = checkout.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let output = tokio::process::Command::new("git")
            .args([
                "clone",
                "--branch",
                &source.branch,
                &source.url,
                &checkout.to_string_lossy(),
            ])
            .output()
            .await?;
        if !output.status.success() {
            return Err(Error::Config(format!(
                "克隆 Skill 来源失败: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }
    }
    let branch = git(checkout, &["branch", "--show-current"]).await?;
    if branch != source.branch {
        return Err(Error::Config(format!(
            "Skill 来源当前分支 {branch}，需要 {}",
            source.branch
        )));
    }
    if !git(checkout, &["status", "--porcelain"]).await?.is_empty() {
        return Err(Error::InvalidState("Skill 来源工作树有未提交修改".into()));
    }
    let origin = git(checkout, &["config", "--get", "remote.origin.url"]).await?;
    if origin != source.url {
        return Err(Error::InvalidState(format!(
            "Skill 来源 origin 已变更，配置为 {}，实际为 {}",
            source.url, origin
        )));
    }
    // 只有工作树干净时才刷新，避免覆盖用户在内部 checkout 中留下的草稿。
    let fetched = tokio::process::Command::new("git")
        .current_dir(checkout)
        .args(["fetch", "--quiet", "origin", &source.branch])
        .output()
        .await?;
    if !fetched.status.success() {
        return Err(Error::Config(format!(
            "刷新 Skill 来源失败: {}",
            String::from_utf8_lossy(&fetched.stderr)
        )));
    }
    let ff = tokio::process::Command::new("git")
        .current_dir(checkout)
        .args(["merge", "--ff-only", &format!("origin/{}", source.branch)])
        .output()
        .await?;
    if !ff.status.success() {
        return Err(Error::InvalidState(format!(
            "Skill 来源无法快进到 {}: {}",
            source.branch,
            String::from_utf8_lossy(&ff.stderr)
        )));
    }
    git(checkout, &["rev-parse", "HEAD"]).await
}

fn selected_from_sources(
    sources: &BTreeMap<String, SkillSourceConfig>,
    source_roots: &BTreeMap<String, PathBuf>,
    source_commits: &BTreeMap<String, String>,
    refs: &[String],
    limits: &SkillsConfig,
) -> Result<Vec<LoadedSkill>> {
    let mut result = Vec::new();
    for full in refs {
        let (source, name) = parse_skill_ref(full)?;
        let source_cfg = sources
            .get(source)
            .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source}")))?;
        let root = source_roots
            .get(source)
            .ok_or_else(|| Error::Config(format!("未准备 Skill 来源 {source}")))?
            .join(&source_cfg.root)
            .join(name);
        let digest = validate_package(&root, name, limits)?;
        let commit = source_commits.get(source).cloned().unwrap_or_default();
        result.push(LoadedSkill {
            name: full.clone(),
            content: std::fs::read_to_string(root.join("SKILL.md"))?,
            path: root,
            digest,
            commit,
        });
    }
    Ok(result)
}

pub(crate) async fn prepare_sync_from_sources(
    sources: &BTreeMap<String, SkillSourceConfig>,
    source_base: &Path,
    refs: &[String],
    root: &Path,
    limits: &SkillsConfig,
) -> Result<PreparedSkills> {
    let mut roots = BTreeMap::new();
    let mut commits = BTreeMap::new();
    let source_names = refs
        .iter()
        .map(|r| parse_skill_ref(r).map(|x| x.0.to_owned()))
        .collect::<Result<BTreeSet<_>>>()?;
    let mut _source_guards = Vec::new();
    let mut lock_configs = BTreeMap::new();
    for source_name in &source_names {
        let cfg = sources
            .get(source_name)
            .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source_name}")))?;
        lock_configs.entry(source_lock_key(cfg)).or_insert(cfg);
    }
    for (_, cfg) in lock_configs {
        _source_guards.push(source_lock(cfg).lock_owned().await);
    }
    for source_name in source_names {
        let cfg = sources
            .get(&source_name)
            .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source_name}")))?;
        let checkout = source_base.join(&source_name);
        let commit = ensure_source_locked(cfg, &checkout).await?;
        commits.insert(source_name.clone(), commit);
        roots.insert(source_name, checkout);
    }
    let loaded = selected_from_sources(sources, &roots, &commits, refs, limits)?;
    std::fs::create_dir_all(root)?;
    let stage = tempfile::Builder::new()
        .prefix("version-")
        .tempdir_in(root)?;
    let mut versions = Vec::new();
    for skill in loaded {
        let (_, name) = parse_skill_ref(&skill.name)?;
        let mut total = 0;
        copy_tree(&skill.path, &stage.path().join(name), limits, &mut total)?;
        versions.push(SkillVersion {
            source: skill.name.split('/').next().unwrap().to_owned(),
            name: name.to_owned(),
            digest: skill.digest,
            commit: skill.commit,
        });
    }
    let manifest = Manifest {
        synced_at: chrono::Utc::now().to_rfc3339(),
        skills: versions,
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

async fn legacy_load(config: &SkillsConfig, library: &Path, name: &str) -> Result<LoadedSkill> {
    let local = library.join(name);
    if local.join("SKILL.md").is_file() {
        let digest = validate_package(&local, name, config)?;
        return Ok(LoadedSkill {
            name: name.into(),
            content: std::fs::read_to_string(local.join("SKILL.md"))?,
            path: local,
            digest,
            commit: String::new(),
        });
    }
    let output = tokio::process::Command::new(&config.skit)
        .args(["load", name, "--json", "--verify"])
        .env("SKIT_CACHE", crate::paths::expand_tilde(&config.cache))
        .output()
        .await?;
    if !output.status.success() {
        return Err(Error::Config(format!(
            "加载技能 {name} 失败: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let value = value.get("result").cloned().unwrap_or(value);
    let path: PathBuf = serde_json::from_value(
        value
            .get("path")
            .cloned()
            .ok_or_else(|| Error::Config("旧技能加载结果缺少 path".into()))?,
    )?;
    let content = std::fs::read_to_string(path.join("SKILL.md"))?;
    let digest = value
        .get("digest")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
    let commit = value
        .get("commit")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_owned();
    Ok(LoadedSkill {
        name: name.into(),
        content,
        path,
        digest,
        commit,
    })
}

pub(crate) async fn prepare_sync_legacy(
    config: &SkillsConfig,
    library: &Path,
    names: &[String],
    root: &Path,
) -> Result<PreparedSkills> {
    std::fs::create_dir_all(root)?;
    let stage = tempfile::Builder::new()
        .prefix("version-")
        .tempdir_in(root)?;
    let mut versions = Vec::new();
    for name in names {
        let skill = legacy_load(config, library, name).await?;
        let mut total = 0;
        copy_tree(&skill.path, &stage.path().join(name), config, &mut total)?;
        versions.push(SkillVersion {
            source: String::new(),
            name: name.clone(),
            digest: skill.digest,
            commit: skill.commit,
        });
    }
    let manifest = Manifest {
        synced_at: chrono::Utc::now().to_rfc3339(),
        skills: versions,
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

pub(crate) struct PreparedSkills {
    root: PathBuf,
    stage: tempfile::TempDir,
    manifest: Manifest,
}
pub(crate) fn display_ref(skill: &SkillVersion) -> String {
    if skill.source.is_empty() {
        skill.name.clone()
    } else {
        format!("{}/{}", skill.source, skill.name)
    }
}
#[derive(Debug, Default, Serialize)]
pub(crate) struct SkillChanges {
    pub added: Vec<String>,
    pub updated: Vec<String>,
    pub removed: Vec<String>,
}
impl PreparedSkills {
    pub(crate) fn publish(self) -> Result<(Manifest, SkillChanges)> {
        let previous = read_manifest(&self.root)?
            .map(|m| m.skills)
            .unwrap_or_default();
        let old = std::fs::read_link(self.root.join("current")).ok();
        let mut changes = SkillChanges::default();
        for item in &self.manifest.skills {
            match previous
                .iter()
                .find(|p| p.source == item.source && p.name == item.name)
            {
                None => changes.added.push(display_ref(item)),
                Some(p) if p != item => changes.updated.push(display_ref(item)),
                _ => {}
            }
        }
        changes.removed = previous
            .into_iter()
            .filter(|p| {
                !self
                    .manifest
                    .skills
                    .iter()
                    .any(|n| n.source == p.source && n.name == p.name)
            })
            .map(|p| display_ref(&p))
            .collect();
        let pointer = tempfile::tempdir_in(&self.root)?;
        let version = self
            .stage
            .path()
            .file_name()
            .ok_or_else(|| Error::Config("私有技能版本目录无名称".into()))?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(version, pointer.path().join("next"))?;
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(version, pointer.path().join("next"))?;
        std::fs::rename(pointer.path().join("next"), self.root.join("current"))?;
        let _ = self.stage.keep();
        if let Some(old) = old.filter(|p| {
            p.components().count() == 1 && p.to_str().is_some_and(|n| n.starts_with("version-"))
        }) {
            let _ = std::fs::remove_dir_all(self.root.join(old));
        }
        Ok((self.manifest, changes))
    }
}

/// 读取授权来源的目录，供 catalog API 使用。
#[derive(Default, Serialize)]
pub struct SkillCatalog {
    pub items: Vec<CatalogItem>,
    pub source_errors: Vec<SourceError>,
}

#[derive(Serialize)]
pub struct SourceError {
    pub source: String,
    pub message: &'static str,
}

pub async fn catalog_from_sources(
    sources: &BTreeMap<String, SkillSourceConfig>,
    source_base: &Path,
    allowed: &[String],
    limits: &SkillsConfig,
) -> SkillCatalog {
    let mut result = SkillCatalog::default();
    for source in allowed {
        // 来源失败只影响该来源。避免向客户端透传可能含凭据的 Git 错误。
        let message = match sources.get(source) {
            None => "未配置此技能源",
            Some(cfg) => {
                match catalog_for_source(source, cfg, &source_base.join(source), limits).await {
                    Ok(items) => {
                        result.items.extend(items);
                        continue;
                    }
                    Err(message) => message,
                }
            }
        };
        result.source_errors.push(SourceError {
            source: source.clone(),
            message,
        });
    }
    result.items.sort_by(|a, b| a.name.cmp(&b.name));
    result
}

async fn catalog_for_source(
    source: &str,
    cfg: &SkillSourceConfig,
    checkout: &Path,
    limits: &SkillsConfig,
) -> std::result::Result<Vec<CatalogItem>, &'static str> {
    let _source_lock = lock_source(cfg).await;
    let commit = if checkout.join(".git").exists() {
        git(checkout, &["rev-parse", "HEAD"])
            .await
            .map_err(|_| "无法读取本地来源版本")?
    } else {
        ensure_source_locked(cfg, checkout)
            .await
            .map_err(|_| "首次获取来源失败，请检查仓库、分支和访问权限")?
    };
    let entries = std::fs::read_dir(checkout.join(&cfg.root))
        .map_err(|_| "无法读取技能目录，请检查来源根目录")?;
    let mut result = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| "无法读取技能目录项")?;
        if !entry
            .file_type()
            .map_err(|_| "无法读取技能文件类型")?
            .is_dir()
        {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !valid_skill_name(&name) {
            continue;
        }
        if let Err(error) = validate_package(&entry.path(), &name, limits) {
            tracing::warn!(source = %source, skill = %name, %error, "跳过无效 Skill 包");
            continue;
        }
        let content = match std::fs::read_to_string(entry.path().join("SKILL.md")) {
            Ok(content) => content,
            Err(error) => {
                tracing::warn!(source = %source, skill = %name, %error, "跳过无法读取的 Skill");
                continue;
            }
        };
        let meta = match skill_metadata(&content) {
            Ok(meta) => meta,
            Err(error) => {
                tracing::warn!(source = %source, skill = %name, %error, "跳过元数据无效的 Skill");
                continue;
            }
        };
        result.push(CatalogItem {
            name: format!("{source}/{name}"),
            description: meta
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_owned(),
            tags: Vec::new(),
            source: source.to_owned(),
            commit: commit.clone(),
        });
    }
    Ok(result)
}

pub async fn catalog_legacy(config: &SkillsConfig, library: &Path) -> Result<Vec<CatalogItem>> {
    let mut result = Vec::new();
    if let Ok(entries) = std::fs::read_dir(library) {
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !valid_skill_name(&name) || !entry.path().join("SKILL.md").is_file() {
                continue;
            }
            let content = std::fs::read_to_string(entry.path().join("SKILL.md"))?;
            let meta = skill_metadata(&content)?;
            result.push(CatalogItem {
                name,
                description: meta
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_owned(),
                tags: Vec::new(),
                source: String::new(),
                commit: String::new(),
            });
        }
    }
    let output = tokio::process::Command::new(&config.skit)
        .args(["search", "", "--json"])
        .env("SKIT_CACHE", crate::paths::expand_tilde(&config.cache))
        .output()
        .await?;
    if output.status.success() {
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)?;
        let remote = value
            .get("result")
            .unwrap_or(&value)
            .get("skills")
            .cloned()
            .unwrap_or_default();
        for item in serde_json::from_value::<Vec<CatalogItem>>(remote).unwrap_or_default() {
            if !result.iter().any(|old: &CatalogItem| old.name == item.name) {
                result.push(item);
            }
        }
    }
    result.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(result)
}

pub fn save_selection(
    path: &Path,
    member: &str,
    previous: &[String],
    selected: &[String],
) -> Result<()> {
    use std::io::Write;
    use toml_edit::{DocumentMut, Item, TableLike};
    for name in selected {
        if name.contains('/') {
            parse_skill_ref(name)?;
        } else if !valid_skill_name(name) {
            return Err(Error::InvalidParams(format!("无效技能名 {name}")));
        }
    }
    let mut doc = std::fs::read_to_string(path)?
        .parse::<DocumentMut>()
        .map_err(|e| Error::Config(e.to_string()))?;
    let table: Option<&mut dyn TableLike> = if member == "superagent" {
        if !doc.contains_key("superagent") {
            doc["superagent"] = Item::Table(toml_edit::Table::new());
        }
        doc["superagent"].as_table_like_mut()
    } else {
        doc.get_mut("members").and_then(|members| {
            if members.is_array_of_tables() {
                return members.as_array_of_tables_mut().and_then(|a| {
                    a.iter_mut()
                        .find(|t| t.get("id").and_then(Item::as_str) == Some(member))
                        .map(|t| t as &mut dyn TableLike)
                });
            }
            members.as_array_mut().and_then(|a| {
                a.iter_mut()
                    .filter_map(|v| v.as_inline_table_mut())
                    .find(|t| t.get("id").and_then(toml_edit::Value::as_str) == Some(member))
                    .map(|t| t as &mut dyn TableLike)
            })
        })
    };
    let table = table.ok_or_else(|| Error::NotFound(member.into()))?;
    let current: Vec<_> = table
        .get("skills")
        .and_then(Item::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .collect();
    if current != previous {
        return Err(Error::InvalidState(
            "技能选择已被修改，请重新加载清单".into(),
        ));
    }
    table.insert(
        "skills",
        toml_edit::value(
            selected
                .iter()
                .map(String::as_str)
                .collect::<toml_edit::Array>(),
        ),
    );
    if let Some(preload) = table.get_mut("preload").and_then(Item::as_array_mut) {
        preload.retain(|v| v.as_str().is_some_and(|n| selected.iter().any(|s| s == n)));
    }
    let mut temp = tempfile::NamedTempFile::new_in(
        path.parent()
            .ok_or_else(|| Error::Config("项目组配置没有父目录".into()))?,
    )?;
    temp.as_file()
        .set_permissions(path.metadata()?.permissions())?;
    temp.write_all(doc.to_string().as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SkillSourceConfig;

    fn limits() -> SkillsConfig {
        SkillsConfig::default()
    }
    fn make_skill(root: &Path, name: &str) {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(
            root.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: demo\n---\nbody"),
        )
        .unwrap();
    }

    #[test]
    fn skill_refs_are_explicit_and_names_cannot_collide() {
        assert_eq!(
            parse_skill_ref("common/review").unwrap(),
            ("common", "review")
        );
        assert!(parse_skill_ref("review").is_err());
        let refs = ["a/review", "b/review"];
        let mut names = BTreeSet::new();
        assert!(
            refs.iter()
                .any(|r| !names.insert(parse_skill_ref(r).unwrap().1))
        );
    }

    #[test]
    fn package_validation_checks_frontmatter_and_text_limits() {
        let dir = tempfile::tempdir().unwrap();
        make_skill(dir.path(), "review");
        assert!(validate_package(dir.path(), "review", &limits()).is_ok());
        std::fs::write(dir.path().join("SKILL.md"), "---\nname: other\n---\n").unwrap();
        assert!(validate_package(dir.path(), "review", &limits()).is_err());
        std::fs::write(dir.path().join("SKILL.md"), [0xff, 0xfe]).unwrap();
        assert!(validate_package(dir.path(), "review", &limits()).is_err());
    }

    #[test]
    fn bundle_path_is_confined_and_scans_suspected_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("review");
        make_skill(&bundle, "review");
        assert!(
            validate_bundle_path(&bundle, &[dir.path().to_owned()], "review", &limits()).is_ok()
        );
        std::fs::write(bundle.join("scripts.txt"), "API_KEY=secret").unwrap();
        assert!(
            validate_bundle_path(&bundle, &[dir.path().to_owned()], "review", &limits()).is_err()
        );
        assert!(
            validate_bundle_path(&bundle, &[dir.path().join("else")], "review", &limits()).is_err()
        );
    }

    #[test]
    fn package_copy_enforces_limits_and_rejects_git_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("review");
        make_skill(&source, "review");
        std::fs::write(source.join("large.txt"), vec![b'x'; 2048]).unwrap();
        let mut small = limits();
        small.max_file_bytes = 1024;
        assert!(copy_package(&source, &dir.path().join("staged"), &small).is_err());

        let with_git = dir.path().join("with-git");
        make_skill(&with_git, "with-git");
        std::fs::create_dir(with_git.join(".git")).unwrap();
        assert!(copy_package(&with_git, &dir.path().join("staged-git"), &limits()).is_err());
    }

    #[test]
    fn source_config_has_git_defaults() {
        let source: SkillSourceConfig = toml::from_str("url='x'").unwrap();
        assert_eq!(source.branch, "main");
        assert_eq!(source.root, "skills");
    }

    #[tokio::test]
    async fn git_source_sync_records_source_and_commit() {
        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("remote");
        std::fs::create_dir_all(remote.join("skills/review")).unwrap();
        make_skill(&remote.join("skills/review"), "review");
        async fn run(remote: &Path, args: &[&str]) {
            let output = tokio::process::Command::new("git")
                .current_dir(remote)
                .args(args)
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        run(&remote, &["init", "-b", "main"]).await;
        run(&remote, &["config", "user.email", "banzi@example.invalid"]).await;
        run(&remote, &["config", "user.name", "banzi-test"]).await;
        run(&remote, &["add", "."]).await;
        run(&remote, &["commit", "-m", "initial"]).await;
        let sources = BTreeMap::from([(
            String::from("common"),
            SkillSourceConfig {
                url: remote.display().to_string(),
                branch: "main".into(),
                root: "skills".into(),
            },
        )]);
        let root = dir.path().join("private");
        let mut mixed = sources.clone();
        mixed.insert(
            "broken".into(),
            SkillSourceConfig {
                url: dir.path().join("unavailable").display().to_string(),
                ..sources["common"].clone()
            },
        );
        let checkouts = dir.path().join("checkouts");
        let catalog = catalog_from_sources(
            &mixed,
            &checkouts,
            &["broken".into(), "common".into()],
            &limits(),
        )
        .await;
        assert_eq!(catalog.items.len(), 1);
        assert_eq!(catalog.items[0].name, "common/review");
        assert_eq!(catalog.source_errors.len(), 1);
        assert_eq!(catalog.source_errors[0].source, "broken");
        assert!(!catalog.source_errors[0].message.contains("unavailable"));
        let failed = catalog_from_sources(&mixed, &checkouts, &["broken".into()], &limits()).await;
        assert!(failed.items.is_empty());
        assert_eq!(failed.source_errors.len(), 1);
        let prepared = prepare_sync_from_sources(
            &sources,
            &dir.path().join("checkouts"),
            &["common/review".into()],
            &root,
            &limits(),
        )
        .await
        .unwrap();
        let (manifest, changes) = prepared.publish().unwrap();
        assert_eq!(manifest.skills[0].source, "common");
        assert_eq!(manifest.skills[0].name, "review");
        assert_eq!(changes.added, vec!["common/review"]);
        assert!(root.join("current/review/SKILL.md").is_file());
    }
}
