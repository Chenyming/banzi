//! 只读 Git 技能库。来源发布和实例使用是两个生命周期，任何读取都不拉取 Git。
mod import;

use crate::config::{Config, SkillSourceConfig, TeamConfig, valid_skill_name};
use crate::ids::{MemberId, TeamId};
use crate::paths::Dirs;
use crate::workspace::access::owned_dir;
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use import::refresh;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReadRequest {
    pub skill: String,
    pub path: Option<String>,
    #[serde(default)]
    pub offset: usize,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct LoadedSkill {
    pub name: String,
    pub content: String,
    pub digest: String,
    pub commit: String,
}

impl LoadedSkill {
    pub fn prompt(&self) -> String {
        format!("\n# 技能：{}\n{}\n", self.name, self.content)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Entry {
    size: u64,
    digest: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Package {
    description: String,
    digest: String,
    files: BTreeMap<String, Entry>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct Publication {
    binding: String,
    version: Option<String>,
    commit: Option<String>,
    updated_at: Option<String>,
    skills: BTreeMap<String, Package>,
    error: Option<Value>,
}

fn digest(bytes: impl AsRef<[u8]>) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn binding(source: &SkillSourceConfig) -> String {
    digest(format!(
        "{}\0{}\0{}",
        source.url, source.branch, source.root
    ))
}

fn parse_ref(skill: &str) -> Result<(&str, &str)> {
    skill
        .split_once('/')
        .filter(|(source, name)| {
            crate::config::valid_skill_source(source) && valid_skill_name(name)
        })
        .ok_or_else(|| Error::InvalidParams("技能须使用 source/name".into()))
}

fn check_path(path: &str) -> Result<()> {
    if path.contains('\\')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|p| matches!(p, "" | "." | "..") || p.eq_ignore_ascii_case(".git"))
    {
        return Err(Error::InvalidParams("请使用包内相对路径".into()));
    }
    Ok(())
}

/// 不跟随任何一级链接。相对路径逐级锚定已打开的目录，防止读取时被替换。
fn open_file(root: &Path, path: &str) -> Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    check_path(path)?;
    let mut dir = File::options()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root)?;
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        if parts.peek().is_some() {
            flags |= OFlags::DIRECTORY;
        }
        dir = File::from(openat(&dir, part, flags, Mode::empty()).map_err(std::io::Error::from)?);
    }
    let meta = dir.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(Error::Denied("只可读取技能包内普通文件".into()));
    }
    Ok(dir)
}

impl Publication {
    fn load(base: &Path) -> Result<Self> {
        if !base.join("catalog.json").try_exists()? {
            return Ok(Self::default());
        }
        let published: Self = serde_json::from_reader(open_file(base, "catalog.json")?)?;
        if let Some(version) = &published.version
            && !version
                .strip_prefix("version-")
                .is_some_and(|id| id.len() == 6 && id.bytes().all(|c| c.is_ascii_alphanumeric()))
        {
            return Err(Error::InvalidState("技能源快照标识无效".into()));
        }
        Ok(published)
    }

    fn for_source(self, source: &SkillSourceConfig) -> Self {
        let key = binding(source);
        if self.binding == key {
            self
        } else {
            Self {
                binding: key,
                ..Self::default()
            }
        }
    }

    fn save(&self, base: &Path) -> Result<()> {
        let mut temp = tempfile::NamedTempFile::new_in(base)?;
        serde_json::to_writer(&mut temp, self)?;
        temp.as_file().sync_all()?;
        temp.persist(base.join("catalog.json"))
            .map_err(|e| e.error)?;
        Ok(())
    }
}

struct Source {
    published: Publication,
    // 读取和复制的整个期间持有共享锁。只有切换发布指针和回收旧版才需独占锁。
    _lease: Option<Arc<File>>,
}

fn source(dirs: &Dirs, name: &str, cfg: &SkillSourceConfig) -> Result<Source> {
    let base = dirs.skill_source(name);
    if !base.try_exists()? {
        return Ok(Source {
            published: Publication {
                binding: binding(cfg),
                ..Default::default()
            },
            _lease: None,
        });
    }
    let base = owned_dir(dirs, &base, false)?;
    let lease = File::open(&base)?;
    lease.lock_shared()?;
    Ok(Source {
        published: Publication::load(&base)?.for_source(cfg),
        _lease: Some(Arc::new(lease)),
    })
}

pub fn catalog(
    dirs: &Dirs,
    config: &Config,
    filter: Option<&str>,
    query: Option<&str>,
) -> Result<Value> {
    if let Some(name) = filter
        && !config.global.skill_sources.contains_key(name)
    {
        return Err(Error::NotFound(format!("技能源 {name}")));
    }
    let q = query.unwrap_or_default().trim().to_lowercase();
    let mut sources = vec![];
    for (name, cfg) in &config.global.skill_sources {
        if filter.is_some_and(|id| id != name) {
            continue;
        }
        let mut row =
            json!({"source":name,"branch":cfg.branch,"commit":null,"updated_at":null,"skills":[]});
        match source(dirs, name, cfg) {
            Ok(src) => {
                let p = src.published;
                row["commit"] = json!(p.commit);
                row["updated_at"] = json!(p.updated_at);
                if let Some(error) = p.error {
                    row["error"] = error;
                }
                row["skills"] = Value::Array(p.skills.iter().filter_map(|(id, pkg)| {
                    let skill = format!("{name}/{id}");
                    (skill.to_lowercase().contains(&q) || pkg.description.to_lowercase().contains(&q))
                        .then(|| json!({"skill":skill, "description":pkg.description, "digest":pkg.digest}))
                }).collect());
            }
            Err(_) => {
                row["error"] = json!({"code":"import_failed","message":"无法读取已导入的快照，请检查存储并重新导入"})
            }
        }
        sources.push(row);
    }
    Ok(json!({"sources":sources}))
}

pub(crate) fn used_by(config: &Config, ids: &[String]) -> Vec<Value> {
    let mut out = vec![];
    for (team, entry) in &config.teams {
        let crate::config::TeamEntry::Ok(group) = entry else {
            continue;
        };
        for (member, _) in group.roles() {
            let (selected, _) = group.selected_skills(member);
            if ids.iter().any(|id| selected.contains(id)) {
                out.push(json!({"team":team,"member":member}));
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
struct Bundle {
    skill: String,
    binding: String,
    commit: String,
    updated_at: String,
    package: Package,
    root: PathBuf,
    // 已发布的包持有来源读锁，实例副本独立管理。
    lease: Option<Arc<File>>,
}

impl Bundle {
    fn load(dirs: &Dirs, name: &str, skill: &str, src: &Source) -> Result<Self> {
        let published = &src.published;
        let missing = || Error::NotFound(format!("技能 {skill} 未导入或已移除"));
        let version = published.version.as_ref().ok_or_else(missing)?;
        let (source, _) = parse_ref(skill)?;
        let package = published.skills.get(name).ok_or_else(missing)?.clone();
        let root = owned_dir(
            dirs,
            &dirs.skill_source(source).join(version).join(name),
            false,
        )?;
        Ok(Self {
            skill: skill.into(),
            binding: published.binding.clone(),
            commit: published.commit.clone().ok_or_else(missing)?,
            updated_at: published.updated_at.clone().ok_or_else(missing)?,
            package,
            root,
            lease: src._lease.clone(),
        })
    }

    fn text(&self, path: &str) -> Result<String> {
        check_path(path)?;
        let entry = self
            .package
            .files
            .get(path)
            .ok_or_else(|| Error::NotFound("技能文件".into()))?;
        let file = open_file(&self.root, path)?;
        let mut text = String::new();
        file.take(entry.size.saturating_add(1))
            .read_to_string(&mut text)?;
        if text.len() as u64 != entry.size || digest(&text) != entry.digest {
            return Err(Error::InvalidState("技能包内容与导入记录不符".into()));
        }
        Ok(text)
    }

    fn read(&self, req: &ReadRequest) -> Result<Value> {
        let path = req.path.as_deref().unwrap_or("SKILL.md");
        let text = self.text(path)?;
        let offset = req.offset;
        if !text.is_char_boundary(offset) {
            return Err(Error::InvalidParams(
                "offset 越界或不在 UTF-8 字符边界".into(),
            ));
        }
        let limit = req.limit.unwrap_or(64 * 1024).clamp(4, 1024 * 1024);
        let end = text.floor_char_boundary(offset.saturating_add(limit).min(text.len()));
        Ok(
            json!({"skill": self.skill, "commit":self.commit, "digest":self.package.digest,
            "path":path, "content": &text[offset..end], "offset":offset,
            "next_offset":end,"size":text.len(),"truncated":end<text.len()}),
        )
    }

    fn preload(&self) -> Result<LoadedSkill> {
        Ok(LoadedSkill {
            name: self.skill.clone(),
            digest: self.package.digest.clone(),
            commit: self.commit.clone(),
            content: self.text("SKILL.md")?,
        })
    }
}

pub fn read(dirs: &Dirs, config: &Config, req: &ReadRequest) -> Result<Value> {
    let (id, name) = parse_ref(&req.skill)?;
    let cfg = config
        .global
        .skill_sources
        .get(id)
        .ok_or_else(|| Error::NotFound(format!("技能源 {id}")))?;
    let src = source(dirs, id, cfg)?;
    let bundle = Bundle::load(dirs, name, &req.skill, &src)?;
    let mut result = bundle.read(req)?;
    result["files"] = Value::Array(
        bundle
            .package
            .files
            .iter()
            .map(|(path, entry)| json!({"path":path,"size":entry.size}))
            .collect(),
    );
    result["updated_at"] = json!(bundle.updated_at);
    result["used_by"] = json!(used_by(config, std::slice::from_ref(&req.skill)));
    Ok(result)
}

/// 解析一次选用清单，预览与启动使用相同的已发布版本。缺包只影响选用它的角色。
#[derive(Default, Debug)]
pub(crate) struct Selection {
    bundles: BTreeMap<String, Bundle>,
    missing: Vec<String>,
    preload: Vec<String>,
    bindings: BTreeMap<String, String>,
}

impl Selection {
    pub fn resolve(dirs: &Dirs, config: &Config, team: &TeamConfig, member: &str) -> Result<Self> {
        let (selected, preload) = team.selected_skills(member);
        let mut sources = BTreeMap::new();
        let mut result = Self {
            preload: preload.to_vec(),
            ..Self::default()
        };
        for skill in selected {
            let (id, name) = parse_ref(skill)?;
            let Some(cfg) = config.global.skill_sources.get(id) else {
                result.missing.push(skill.clone());
                continue;
            };
            result.bindings.insert(id.into(), binding(cfg));
            if !sources.contains_key(id) {
                sources.insert(id, source(dirs, id, cfg)?);
            }
            match Bundle::load(dirs, name, skill, &sources[id]) {
                Ok(b) => {
                    result.bundles.insert(skill.clone(), b);
                }
                Err(Error::NotFound(_)) => result.missing.push(skill.clone()),
                Err(e) => return Err(e),
            }
        }
        Ok(result)
    }

    pub fn digest(&self, skill: &str) -> Option<&str> {
        self.bundles.get(skill).map(|b| b.package.digest.as_str())
    }

    pub fn identity(&self) -> Value {
        let digests = self
            .bundles
            .iter()
            .map(|(id, b)| (id, &b.package.digest))
            .collect::<BTreeMap<_, _>>();
        json!({"bindings":self.bindings,"digests":digests,"missing":self.missing})
    }

    pub fn check(&self) -> Result<()> {
        if !self.missing.is_empty() {
            return Err(Error::Config(format!(
                "以下技能尚未导入或已移除，请先导入、改选或移除：{}",
                self.missing.join("、")
            )));
        }
        Ok(())
    }

    /// 确认将要固定的每个文件仍可读且摘要一致，重载时先核对再停止原实例。
    pub fn verify_files(&self) -> Result<()> {
        self.check()?;
        for bundle in self.bundles.values() {
            for path in bundle.package.files.keys() {
                bundle.text(path)?;
            }
        }
        Ok(())
    }

    pub fn preview_preload(&self) -> Result<Vec<LoadedSkill>> {
        self.preload
            .iter()
            .filter_map(|id| self.bundles.get(id))
            .map(Bundle::preload)
            .collect()
    }

    pub fn pin(mut self, dirs: &Dirs, team: &TeamId, member: &MemberId) -> Result<Arc<Snapshot>> {
        self.check()?;
        if self.bundles.is_empty() {
            return Ok(Arc::new(Snapshot::default()));
        }
        let base = owned_dir(dirs, &dirs.member_skills(team, member), true)?;
        let mut snapshot = Snapshot {
            dir: Some(
                tempfile::Builder::new()
                    .prefix("snapshot-")
                    .tempdir_in(base)?,
            ),
            selection: Selection::default(),
        };
        let root = snapshot
            .dir
            .as_ref()
            .ok_or_else(|| Error::InvalidState("技能副本目录缺失".into()))?
            .path();
        let mut manifest = vec![];
        for bundle in self.bundles.values_mut() {
            let (_, name) = parse_ref(&bundle.skill)?;
            let dest = root.join(name);
            fs::create_dir(&dest)?;
            for path in bundle.package.files.keys() {
                let text = bundle.text(path)?;
                let file = dest.join(path);
                if let Some(dir) = file.parent() {
                    fs::create_dir_all(dir)?;
                }
                File::create_new(&file)?.write_all(text.as_bytes())?;
                fs::set_permissions(&file, fs::Permissions::from_mode(0o400))?;
            }
            manifest.push(json!({"skill":bundle.skill,"commit":bundle.commit,"digest":bundle.package.digest,"binding":bundle.binding}));
            bundle.root = dest;
            bundle.lease = None;
        }
        let file = root.join("manifest.json");
        fs::write(&file, serde_json::to_vec(&manifest)?)?;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o400))?;
        set_dir_mode(root, 0o500)?;
        snapshot.selection = self;
        Ok(Arc::new(snapshot))
    }
}

fn set_dir_mode(root: &Path, mode: u32) -> Result<()> {
    if !root.symlink_metadata()?.is_dir() {
        return Err(Error::Denied("技能目录已被替换".into()));
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            set_dir_mode(&entry.path(), mode)?;
        }
    }
    fs::set_permissions(root, fs::Permissions::from_mode(mode))?;
    Ok(())
}

/// 每次启动、在途读取和宿主各持有引用，最后一个引用退出后才回收该独立副本。
#[derive(Debug, Default)]
pub(crate) struct Snapshot {
    dir: Option<tempfile::TempDir>,
    selection: Selection,
}

impl Drop for Snapshot {
    fn drop(&mut self) {
        if let Some(dir) = self.dir.take()
            && set_dir_mode(dir.path(), 0o700).is_err()
        {
            // 无法确认目录归属时保留现场。
            let _ = dir.keep();
        }
    }
}

impl Snapshot {
    pub fn dirs(&self) -> Vec<PathBuf> {
        self.selection
            .bundles
            .values()
            .map(|b| b.root.clone())
            .collect()
    }

    fn authorised(
        &self,
        config: &Config,
        team: &TeamConfig,
        member: &str,
        skill: &str,
    ) -> Option<&Bundle> {
        let b = self.selection.bundles.get(skill)?;
        let (source, _) = parse_ref(skill).ok()?;
        let cfg = config.global.skill_sources.get(source)?;
        (team.selected_skills(member).0.iter().any(|s| s == skill) && b.binding == binding(cfg))
            .then_some(b)
    }

    pub fn read(
        &self,
        config: &Config,
        team: &TeamConfig,
        member: &str,
        req: &ReadRequest,
    ) -> Result<Value> {
        self.authorised(config, team, member, &req.skill)
            .ok_or_else(|| Error::Denied("技能不在本实例的有效授权内".into()))?
            .read(req)
    }

    pub fn preload(
        &self,
        config: &Config,
        team: &TeamConfig,
        member: &str,
    ) -> Result<Vec<LoadedSkill>> {
        let (_, current) = team.selected_skills(member);
        self.selection
            .preload
            .iter()
            .filter(|id| current.contains(id))
            .filter_map(|id| self.authorised(config, team, member, id))
            .map(Bundle::preload)
            .collect()
    }
}
