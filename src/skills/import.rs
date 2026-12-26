//! 在一次性裸库中读取提交对象。没有工作区检出、属性过滤器、提交或推送。
use super::*;
use crate::paths::isolated_git;
use std::io::{BufRead, BufReader};
use std::process::Stdio;

fn git(repo: &Path, args: &[&str]) -> std::process::Command {
    let mut cmd = isolated_git(repo, args);
    cmd.env("GIT_ALLOW_PROTOCOL", "https:ssh")
        .env("GIT_CONFIG_COUNT", "3")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", "/dev/null")
        .env("GIT_CONFIG_KEY_1", "fetch.fsckObjects")
        .env("GIT_CONFIG_VALUE_1", "true")
        .env("GIT_CONFIG_KEY_2", "maintenance.auto")
        .env("GIT_CONFIG_VALUE_2", "false")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn run(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git(repo, args).output()?;
    if !out.status.success() {
        return Err(Error::InvalidState("无法读取 Git 分支或对象".into()));
    }
    Ok(out.stdout)
}

fn fetch(dirs: &Dirs, repo: &Path, source: &SkillSourceConfig) -> Result<String> {
    run(repo, &["init", "--bare", "--template="])?;
    let branch = format!("refs/heads/{}", source.branch);
    let local = source.verified_repo(dirs)?;
    let mut cmd = git(
        repo,
        &[
            "fetch",
            "--no-tags",
            "--no-recurse-submodules",
            "--depth=1",
            "--",
        ],
    );
    if let Some(path) = &local {
        cmd.env("GIT_ALLOW_PROTOCOL", "file")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .arg(path);
    } else {
        cmd.arg(&source.url);
    }
    if !cmd.arg(branch).output()?.status.success() || source.verified_repo(dirs)? != local {
        return Err(Error::InvalidState("无法核对技能源 Git 分支".into()));
    }
    let commit = String::from_utf8(run(
        repo,
        &["rev-parse", "--verify", "FETCH_HEAD^{commit}"],
    )?)
    .map_err(|_| Error::Config("无效的 Git 提交".into()))?;
    Ok(commit.trim().to_owned())
}

fn metadata(text: &str, name: &str) -> Result<String> {
    let mut lines = text.lines();
    let invalid = || Error::Config(format!("{name}/SKILL.md 缺少有效的 YAML frontmatter"));
    if lines.next() != Some("---") {
        return Err(invalid());
    }
    let mut yaml = String::new();
    for line in lines {
        if line == "---" {
            let front: Value = serde_yaml_ng::from_str(&yaml).map_err(|_| invalid())?;
            if front["name"].as_str() != Some(name) {
                return Err(Error::Config(format!(
                    "{name}/SKILL.md 的 name 与目录名不一致"
                )));
            }
            return Ok(front["description"]
                .as_str()
                .unwrap_or_default()
                .to_string());
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    Err(invalid())
}

struct Blob<'a> {
    name: &'a str,
    path: &'a str,
    oid: &'a str,
    size: u64,
}

fn list<'a>(tree: &'a str, limits: &crate::config::SkillsConfig) -> Result<Vec<Blob<'a>>> {
    let mut blobs = vec![];
    let mut totals = BTreeMap::new();
    let invalid = || Error::Config("技能树含无效的 Git 条目".into());
    for row in tree.split_terminator('\0') {
        let (info, path) = row.split_once('\t').ok_or_else(invalid)?;
        let mut fields = info.split_ascii_whitespace();
        if !matches!(fields.next(), Some("100644" | "100755")) || fields.next() != Some("blob") {
            return Err(Error::Config("技能树包含符号链接、子模块或特殊文件".into()));
        }
        let oid = fields
            .next()
            .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(invalid)?;
        let size = fields
            .next()
            .ok_or_else(invalid)?
            .parse::<u64>()
            .map_err(|_| invalid())?;
        check_path(path)?;
        // 根目录中的说明文件不属于任何包。
        let Some((name, path)) = path.split_once('/') else {
            continue;
        };
        if !valid_skill_name(name) {
            return Err(Error::Config("技能目录名无效".into()));
        }
        let total = totals.entry(name).or_insert(0_u64);
        *total = total.checked_add(size).ok_or_else(invalid)?;
        if size > limits.max_file_bytes || *total > limits.max_bundle_bytes {
            return Err(Error::Config(format!(
                "技能 {name} 超过单文件或整包大小上限"
            )));
        }
        blobs.push(Blob {
            name,
            path,
            oid,
            size,
        });
    }
    Ok(blobs)
}

/// 直接读 blob 字节，连同包内相对路径计算摘要。修改脚本或引用文件同样会改变版本。
fn bundles(
    repo: &Path,
    root: &str,
    commit: &str,
    dest: &Path,
    limits: &crate::config::SkillsConfig,
    was_published: bool,
) -> Result<BTreeMap<String, Package>> {
    let object = if root == "." {
        commit.to_owned()
    } else {
        format!("{commit}:{root}")
    };
    let tree = match run(repo, &["ls-tree", "-r", "-z", "-l", &object]) {
        Ok(t) => t,
        Err(e) => {
            // 删除最后一包也会从 Git 中移除整个空根。不能把链接或文件当作空根。
            if was_published
                && root != "."
                && run(
                    repo,
                    &["ls-tree", "-z", commit, "--", &format!(":(literal){root}")],
                )?
                .is_empty()
            {
                return Ok(BTreeMap::new());
            }
            return Err(e);
        }
    };
    let tree =
        std::str::from_utf8(&tree).map_err(|_| Error::Config("技能路径不是 UTF-8".into()))?;
    let blobs = list(tree, limits)?;
    let mut child = git(repo, &["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let invalid = || Error::InvalidState("无法校验技能包对象".into());
    let extract = || -> Result<BTreeMap<String, Package>> {
        let mut input = child.stdin.take().ok_or_else(invalid)?;
        let mut output = BufReader::new(child.stdout.take().ok_or_else(invalid)?);
        let mut packages = BTreeMap::<String, Package>::new();
        for Blob {
            name,
            path,
            oid,
            size,
        } in blobs
        {
            writeln!(input, "{oid}")?;
            let mut header = String::new();
            output.read_line(&mut header)?;
            if header != format!("{oid} blob {size}\n") {
                return Err(invalid());
            }
            let mut bytes = Vec::new();
            (&mut output).take(size).read_to_end(&mut bytes)?;
            let mut end = [0];
            output.read_exact(&mut end)?;
            if end[0] != b'\n' || bytes.len() as u64 != size {
                return Err(invalid());
            }
            let bad_text = || Error::Config(format!("技能 {name} 包含非 UTF-8 文本或二进制文件"));
            if bytes.contains(&0) {
                return Err(bad_text());
            }
            let text = std::str::from_utf8(&bytes).map_err(|_| bad_text())?;
            let pkg = packages.entry(name.into()).or_insert_with(|| Package {
                files: BTreeMap::new(),
                description: String::new(),
                digest: String::new(),
            });
            if path == "SKILL.md" {
                pkg.description = metadata(text, name)?;
            }
            let file = dest.join(name).join(path);
            fs::create_dir_all(file.parent().ok_or_else(invalid)?)?;
            File::create_new(&file)?.write_all(&bytes)?;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o400))?;
            pkg.files.insert(
                path.into(),
                Entry {
                    size,
                    digest: digest(bytes),
                },
            );
        }
        for (name, pkg) in &mut packages {
            if !pkg.files.contains_key("SKILL.md") {
                return Err(Error::Config(format!("技能 {name} 缺少 SKILL.md")));
            }
            pkg.digest = digest(serde_json::to_vec(&pkg.files)?);
        }
        Ok(packages)
    };
    let result = extract();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let packages = result?;
    if !status.success() {
        return Err(invalid());
    }
    Ok(packages)
}

fn failure(code: &str, message: &str) -> Value {
    json!({"code":code,"message":message})
}

fn prepare(
    dirs: &Dirs,
    base: &Path,
    cfg: &SkillSourceConfig,
    config: &Config,
    was_published: bool,
) -> std::result::Result<(tempfile::TempDir, Publication), Value> {
    let storage = |_| failure("import_failed", "无法建立技能快照，请检查数据目录");
    let repo = tempfile::Builder::new()
        .prefix("git-")
        .tempdir_in(base)
        .map_err(storage)?;
    let commit = fetch(dirs, repo.path(), cfg).map_err(|_| {
        failure(
            "fetch_failed",
            "无法获取已登记的 Git 分支，请检查仓库、分支和访问权限",
        )
    })?;
    let temp = tempfile::Builder::new()
        .prefix("version-")
        .rand_bytes(6)
        .tempdir_in(base)
        .map_err(storage)?;
    let skills = bundles(
        repo.path(),
        &cfg.root,
        &commit,
        temp.path(),
        &config.global.skills,
        was_published,
    )
    .map_err(|e| match e {
        Error::Io(_) => failure("import_failed", "快照写入失败，请检查文件名冲突和数据目录"),
        Error::Config(message) => failure("invalid_bundle", &message),
        _ => failure("invalid_bundle", "技能根目录或包内容无效"),
    })?;
    let published = Publication {
        binding: binding(cfg),
        version: temp
            .path()
            .file_name()
            .map(|s| s.to_string_lossy().into_owned()),
        commit: Some(commit),
        updated_at: Some(chrono::Utc::now().to_rfc3339()),
        skills,
        error: None,
    };
    Ok((temp, published))
}

/// 在来源独占锁内，先发布新目录索引，再回收已知的上个版本。
/// 发布前的共享读锁已全部退出。实例只引用自己的独立副本。
fn publish(base: &Path, next: &Publication, old: Option<&str>) -> Result<()> {
    next.save(base)?;
    if let Some(old) = old.filter(|v| Some(*v) != next.version.as_deref()) {
        let path = base.join(old);
        if path.symlink_metadata().is_ok_and(|m| m.is_dir()) && fs::remove_dir_all(path).is_err() {
            tracing::warn!(event = "skills.cleanup_failed", version = old);
        }
    }
    Ok(())
}

pub fn refresh(dirs: &Dirs, config: &Config, name: &str) -> Result<Value> {
    let cfg = config
        .global
        .skill_sources
        .get(name)
        .ok_or_else(|| Error::NotFound(format!("技能源 {name}")))?;
    let start = std::time::Instant::now();
    let mut previous_commit = None;
    let mut reply = json!({"source":name,"branch":cfg.branch,"commit":null,"updated_at":null,
        "added":[],"updated":[],"removed":[],"affected":[]});
    let mut attempt = |reply: &mut Value| -> Result<()> {
        let base = owned_dir(dirs, &dirs.skill_source(name), true)?;
        // 同一来源的导入串行，慢速拉取不阻塞浏览、实例读取或其他来源。
        let imports = owned_dir(dirs, &base.join("imports"), true)?;
        let importer = File::open(imports)?;
        importer.lock()?;
        let catalog = Publication::load(&base)?;
        let old = catalog.version.clone();
        let mut previous = catalog.for_source(cfg);
        previous_commit = previous.commit.clone();
        reply["commit"] = json!(previous.commit);
        reply["updated_at"] = json!(previous.updated_at);
        let result = prepare(dirs, &base, cfg, config, previous.version.is_some());
        let lock = File::open(&base)?;
        lock.lock()?;
        let (temp, next) = match result {
            Ok(v) => v,
            Err(error) => {
                previous.error = Some(error.clone());
                publish(&base, &previous, old.as_deref())?;
                reply["error"] = error;
                return Ok(());
            }
        };
        let mut added = vec![];
        let mut updated = vec![];
        let mut removed = vec![];
        for (id, package) in &next.skills {
            match previous.skills.get(id) {
                Some(old) if old.digest == package.digest => (),
                Some(_) => updated.push(format!("{name}/{id}")),
                None => added.push(format!("{name}/{id}")),
            }
        }
        for id in previous
            .skills
            .keys()
            .filter(|id| !next.skills.contains_key(*id))
        {
            removed.push(format!("{name}/{id}"));
        }
        publish(&base, &next, old.as_deref())?;
        let _ = temp.keep();
        let changes = [added.as_slice(), updated.as_slice(), removed.as_slice()].concat();
        reply["added"] = json!(added);
        reply["updated"] = json!(updated);
        reply["removed"] = json!(removed);
        reply["affected"] = json!(used_by(config, &changes));
        reply["commit"] = json!(next.commit);
        reply["updated_at"] = json!(next.updated_at);
        Ok(())
    };
    if attempt(&mut reply).is_err() {
        reply["error"] = failure(
            "import_failed",
            "无法读取或发布技能快照，请检查数据目录和权限",
        );
    }
    let count = |key: &str| reply[key].as_array().map_or(0, Vec::len);
    tracing::info!(
        event = "skills.refresh",
        source = name,
        previous_commit = previous_commit.as_deref(),
        commit = reply["commit"].as_str(),
        added = count("added"),
        updated = count("updated"),
        removed = count("removed"),
        elapsed_ms = start.elapsed().as_millis() as u64,
        ok = reply.get("error").is_none(),
        error_code = reply["error"]["code"].as_str(),
        retained = reply.get("error").is_some() && previous_commit.is_some(),
    );
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_metadata_files_and_paths() {
        assert_eq!(
            metadata("---\nname: demo\ndescription: 示例\n---\n", "demo").unwrap(),
            "示例"
        );
        assert!(metadata("---\nname: other\n---\n", "demo").is_err());
        for bad in [
            "",
            "/tmp",
            "foo//bar",
            "../x",
            "a/../b",
            ".git/config",
            "a\\b",
        ] {
            assert!(check_path(bad).is_err());
        }
        let limits = crate::config::SkillsConfig {
            max_file_bytes: 3,
            max_bundle_bytes: 4,
        };
        for tree in [
            "120000 blob abc 1\tdemo/SKILL.md\0",
            "100644 blob abc 4\tdemo/a\0",
            "100644 blob abc 2\tdemo/a\x00100644 blob def 3\tdemo/b\0",
        ] {
            assert!(list(tree, &limits).is_err());
        }
    }
}
