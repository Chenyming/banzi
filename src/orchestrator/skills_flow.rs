//! Skill 提议的审核、来源发布和配置迁移。

use super::*;
use crate::config::{Config, SkillSourceConfig, TeamEntry};
use crate::error::{Error, Result};
use crate::ids::{MemberId, TeamId};
use crate::skills;
use crate::store::events::{BusinessEvent, EventKind};
use crate::workspace::git;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use toml_edit::{Item, TableLike};

fn valid_proposal_id(id: &str) -> bool {
    id.starts_with("p_")
        && id.len() > 2
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn proposal_paths(
    dirs: &crate::paths::Dirs,
    team: &TeamId,
    member: &MemberId,
    id: &str,
) -> Result<(PathBuf, PathBuf)> {
    if !valid_proposal_id(id) {
        return Err(Error::InvalidParams("无效 Skill 提议 ID".into()));
    }
    let root = dirs.skill_proposals(team, member);
    Ok((root.join(format!("{id}.json")), root.join(id)))
}

fn read_proposal(
    dirs: &crate::paths::Dirs,
    team: &TeamId,
    member: &MemberId,
    id: &str,
) -> Result<(Value, PathBuf)> {
    let (record_path, bundle_path) = proposal_paths(dirs, team, member, id)?;
    let record = serde_json::from_slice(&std::fs::read(&record_path)?)?;
    Ok((record, bundle_path))
}

fn atomic_json(path: &Path, value: &Value) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::Config("Skill 提议记录没有父目录".into()))?;
    std::fs::create_dir_all(parent)?;
    let mut file = NamedTempFile::new_in(parent)?;
    std::io::Write::write_all(&mut file, &serde_json::to_vec_pretty(value)?)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn digest_text(text: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text.as_bytes()))
}

fn replace_table_refs(table: &mut dyn TableLike, old: &str, new: &str) -> bool {
    let mut changed = false;
    for key in ["skills", "preload"] {
        let Some(array) = table.get_mut(key).and_then(Item::as_array_mut) else {
            continue;
        };
        for item in array.iter_mut() {
            if item.as_str() == Some(old) {
                *item = toml_edit::Value::from(new);
                changed = true;
            }
        }
    }
    changed
}

fn replace_config_refs(text: &str, old: &str, new: &str) -> Result<Option<String>> {
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| Error::Config(error.to_string()))?;
    let mut changed = false;
    if let Some(table) = document
        .get_mut("superagent")
        .and_then(Item::as_table_like_mut)
    {
        changed |= replace_table_refs(table, old, new);
    }
    if let Some(members) = document.get_mut("members") {
        if let Some(tables) = members.as_array_of_tables_mut() {
            for table in tables.iter_mut() {
                changed |= replace_table_refs(table, old, new);
            }
        } else if let Some(array) = members.as_array_mut() {
            for value in array.iter_mut() {
                if let Some(table) = value.as_inline_table_mut() {
                    changed |= replace_table_refs(table, old, new);
                }
            }
        }
    }
    Ok(changed.then(|| document.to_string()))
}

fn migration_plan(config: &Config, old: &str, new: &str) -> Result<Vec<Value>> {
    let mut changes = Vec::new();
    for (team_id, entry) in &config.teams {
        let TeamEntry::Ok(team) = entry else {
            return Err(Error::InvalidState(format!(
                "项目组 {team_id} 配置损坏，请先修复后再迁移 Skill"
            )));
        };
        let path = &team.config_path;
        let text = std::fs::read_to_string(path)?;
        let Some(updated) = replace_config_refs(&text, old, new)? else {
            continue;
        };
        let mut parsed: crate::config::TeamConfig =
            toml::from_str(&updated).map_err(|error| Error::Config(error.to_string()))?;
        parsed.config_path = path.clone();
        let errors = crate::config::validate_team(&config.global, &parsed, false);
        if !errors.is_empty() {
            return Err(Error::InvalidState(format!(
                "项目组 {team_id} 的 Skill 重命名迁移会产生非法配置: {}",
                errors.join("、")
            )));
        }
        changes.push(json!({
            "path": path,
            "before": digest_text(&text),
            "before_content": text,
            "after_content": updated,
            "after": digest_text(&updated),
        }));
    }
    Ok(changes)
}

fn skill_is_referenced(config: &Config, skill: &str) -> Result<bool> {
    for (team_id, entry) in &config.teams {
        let TeamEntry::Ok(team) = entry else {
            return Err(Error::InvalidState(format!(
                "项目组 {team_id} 配置损坏，请先修复后再删除 Skill"
            )));
        };
        if team.superagent.skills.iter().any(|item| item == skill)
            || team
                .members
                .iter()
                .any(|member| member.skills.iter().any(|item| item == skill))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn atomic_text(path: &Path, content: &str) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::Config("配置文件没有父目录".into()))?;
    let mut file = NamedTempFile::new_in(parent)?;
    if let Ok(metadata) = path.metadata() {
        file.as_file().set_permissions(metadata.permissions())?;
    }
    std::io::Write::write_all(&mut file, content.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn apply_migrations(changes: &[Value]) -> Result<Vec<(PathBuf, String)>> {
    let mut pending = Vec::new();
    for change in changes {
        let path = Path::new(
            change["path"]
                .as_str()
                .ok_or_else(|| Error::InvalidState("Skill 发布意图缺少配置路径".into()))?,
        );
        let current = std::fs::read_to_string(path)?;
        if current == change["after_content"] {
            continue;
        }
        if digest_text(&current) != change["before"] {
            return Err(Error::InvalidState(format!(
                "配置文件 {} 已被修改，无法完成 Skill 重命名迁移",
                path.display()
            )));
        }
        pending.push((
            path.to_owned(),
            current,
            change["after_content"]
                .as_str()
                .ok_or_else(|| Error::InvalidState("Skill 发布意图缺少目标配置".into()))?
                .to_owned(),
        ));
    }
    let mut written: Vec<(PathBuf, String)> = Vec::new();
    for (path, before, after) in pending {
        if let Err(error) = atomic_text(&path, &after) {
            for (old_path, old_content) in written.into_iter().rev() {
                let _ = atomic_text(&old_path, &old_content);
            }
            return Err(error);
        }
        written.push((path, before));
    }
    Ok(written)
}

fn rollback_migrations(written: &[(PathBuf, String)]) {
    for (path, content) in written.iter().rev() {
        let _ = atomic_text(path, content);
    }
}

fn proposal_status(record: &mut Value, status: &str, reason: Option<&str>) {
    record["status"] = json!(status);
    record["decided_at"] = json!(chrono::Utc::now().to_rfc3339());
    if let Some(reason) = reason {
        record["reason"] = json!(reason);
    }
}

fn proposal_field<'a>(record: &'a Value, field: &str) -> Result<&'a str> {
    record[field]
        .as_str()
        .ok_or_else(|| Error::InvalidState(format!("Skill 提议缺少 {field}")))
}

async fn push_source(checkout: &Path, branch: &str) -> Result<()> {
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(45),
        git::run(checkout, &["push", "--no-follow-tags", "origin", branch]),
    )
    .await
    .map_err(|_| Error::InvalidState("推送 Skill 来源超时，本地提交已保留".into()))??;
    if !result.success {
        return Err(Error::Config(format!(
            "推送 Skill 来源失败: {}",
            result.stderr.trim()
        )));
    }
    Ok(())
}

fn validate_proposal_context(record: &Value, team: &TeamId, member: &MemberId) -> Result<()> {
    if record["team"].as_str() != Some(team.as_str())
        || record["member"].as_str() != Some(member.as_str())
    {
        return Err(Error::InvalidState(
            "Skill 提议记录的 team/member 与请求路径不一致".into(),
        ));
    }
    Ok(())
}

fn check_digest(expected: &Value, actual: &str) -> Result<()> {
    if expected.as_str() != Some(actual) {
        return Err(Error::InvalidState(
            "技能包与提议记录不一致，请重新提交提议".into(),
        ));
    }
    Ok(())
}

// 预览核对本地快照，提交在刷新来源后用同一规则再次核对。
fn check_source(
    kind: &str,
    baseline: &Value,
    commit: &str,
    digest: Option<&str>,
    target_exists: bool,
) -> Result<()> {
    if kind != "create" {
        if !baseline.is_object() {
            return Err(Error::InvalidState(
                "非 create Skill 提议缺少 baseline".into(),
            ));
        }
        if baseline["commit"].as_str() != Some(commit)
            || digest.is_none()
            || baseline["digest"].as_str() != digest
        {
            return Err(Error::InvalidState(
                "Skill 来源已变化，请重新读取当前版本后提交提议".into(),
            ));
        }
    }
    if target_exists {
        match kind {
            "create" => return Err(Error::InvalidState("目标 Skill 已存在".into())),
            "rename" => return Err(Error::InvalidState("重命名目标 Skill 已存在".into())),
            _ => {}
        }
    }
    Ok(())
}

async fn commit_source(
    source: &SkillSourceConfig,
    checkout: &Path,
    root: &Path,
    proposal: &Value,
    bundle: &Path,
    limits: &crate::config::SkillsConfig,
) -> Result<String> {
    let kind = proposal_field(proposal, "kind")?;
    let skill = proposal_field(proposal, "skill")?;
    let (source_name, old_name) = skills::parse_skill_ref(skill)?;
    let target = proposal_field(proposal, "target")?;
    let (target_source, target_name) = skills::parse_skill_ref(target)?;
    if source_name != target_source {
        return Err(Error::InvalidState("Skill 提议来源不一致".into()));
    }
    let current_commit = skills::ensure_source_locked(source, checkout).await?;
    let source_root = checkout.join(&source.root);
    std::fs::create_dir_all(&source_root)?;
    let old_path = source_root.join(old_name);
    let target_path = source_root.join(target_name);
    let current_digest = if old_path.is_dir() {
        Some(skills::validate_package(&old_path, old_name, limits)?)
    } else {
        None
    };
    check_source(
        kind,
        &proposal["baseline"],
        &current_commit,
        current_digest.as_deref(),
        target_path.try_exists()?,
    )?;
    if kind != "delete" {
        skills::validate_bundle_path(bundle, &[root.to_path_buf()], target_name, limits)?;
    }

    let stage = tempfile::tempdir_in(root)?;
    let staged = stage.path().join(target_name);
    if kind != "delete" {
        skills::copy_package(bundle, &staged, limits)?;
        let digest = skills::validate_bundle_path(
            &staged,
            std::slice::from_ref(&root.to_path_buf()),
            target_name,
            limits,
        )?;
        check_digest(&proposal["bundle_digest"], &digest)?;
    }
    let backup = stage.path().join("backup");
    if old_path.exists() {
        std::fs::rename(&old_path, &backup)?;
    }
    let operation = (|| -> Result<()> {
        if kind != "delete" {
            std::fs::rename(&staged, &target_path)?;
        }
        Ok(())
    })();
    if let Err(error) = operation {
        if backup.exists() && !old_path.exists() {
            let _ = std::fs::rename(&backup, &old_path);
        }
        return Err(error);
    }
    let old_rel = format!("{}/{}", source.root, old_name);
    let target_rel = format!("{}/{}", source.root, target_name);
    let add_args = if kind == "rename" {
        vec!["add", "--all", "--", old_rel.as_str(), target_rel.as_str()]
    } else {
        vec!["add", "--all", "--", target_rel.as_str()]
    };
    if let Err(error) = git::run_ok(checkout, &add_args).await {
        if target_path.exists() {
            let _ = std::fs::remove_dir_all(&target_path);
        }
        if backup.exists() && !old_path.exists() {
            let _ = std::fs::rename(&backup, &old_path);
        }
        let _ = git::run(
            checkout,
            &["reset", "HEAD", "--", old_rel.as_str(), target_rel.as_str()],
        )
        .await;
        return Err(error);
    }
    let message = format!("Update Skill {source_name}/{target_name}");
    let commit_paths = if kind == "rename" {
        vec![old_rel.as_str(), target_rel.as_str()]
    } else {
        vec![target_rel.as_str()]
    };
    let mut commit_args = vec![
        "-c",
        "user.name=banzi",
        "-c",
        "user.email=banzi@localhost",
        "commit",
        "--only",
        "-m",
        &message,
        "--",
    ];
    commit_args.extend(commit_paths);
    if let Err(error) = git::run_ok(checkout, &commit_args).await {
        if target_path.exists() {
            let _ = std::fs::remove_dir_all(&target_path);
        }
        if backup.exists() && !old_path.exists() {
            let _ = std::fs::rename(&backup, &old_path);
        }
        let _ = git::run(
            checkout,
            &["reset", "HEAD", "--", old_rel.as_str(), target_rel.as_str()],
        )
        .await;
        return Err(error);
    }
    if backup.exists() {
        let _ = std::fs::remove_dir_all(&backup);
    }
    Ok(git::run_ok(checkout, &["rev-parse", "HEAD"])
        .await?
        .trim()
        .into())
}

impl Orchestrator {
    async fn mark_pushed_for_source(&self, source_name: &str, head: &str) -> Result<()> {
        let config = self.config.current();
        for team in config.teams.keys() {
            let root = self.dirs.team(team).join("skill-proposals");
            let Ok(members) = std::fs::read_dir(root) else {
                continue;
            };
            for member in members {
                let member = member?;
                if !member.file_type()?.is_dir() {
                    continue;
                }
                let Ok(records) = std::fs::read_dir(member.path()) else {
                    continue;
                };
                for entry in records {
                    let entry = entry?;
                    if entry.path().extension().is_none_or(|ext| ext != "json") {
                        continue;
                    }
                    let Ok(mut record) =
                        serde_json::from_slice::<Value>(&std::fs::read(entry.path())?)
                    else {
                        continue;
                    };
                    if record["status"].as_str() != Some("approved") {
                        continue;
                    }
                    if record["pushed"].as_bool() == Some(true) {
                        continue;
                    }
                    let Ok((source, _)) =
                        skills::parse_skill_ref(record["skill"].as_str().unwrap_or_default())
                    else {
                        continue;
                    };
                    if source != source_name {
                        continue;
                    }
                    let Some(commit) = record["commit"].as_str() else {
                        continue;
                    };
                    if git::run(
                        &self.dirs.skill_source(source_name),
                        &["merge-base", "--is-ancestor", commit, head],
                    )
                    .await?
                    .success
                    {
                        record["pushed"] = json!(true);
                        record["push_error"] = Value::Null;
                        atomic_json(&entry.path(), &record)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn skill_intent_data(&self, intent: i64) -> Result<Option<Value>> {
        self.store
            .conn()
            .query_row(
                "SELECT data FROM intents WHERE id=? AND kind='skill_publish'",
                [intent],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .map(|data| serde_json::from_str(&data).map_err(Error::from))
            .transpose()
    }

    fn pending_skill_intents_for_source(&self, source: &str) -> Result<Vec<(i64, Value)>> {
        self.store
            .conn()
            .prepare(
                "SELECT id,data FROM intents WHERE kind='skill_publish' AND json_extract(data,'$.source')=? ORDER BY id",
            )?
            .query_map([source], |row| {
                let id = row.get::<_, i64>(0)?;
                let data = row.get::<_, String>(1)?;
                let data = serde_json::from_str(&data).map_err(|error| {
                    rusqlite::Error::FromSqlConversionFailure(
                        1,
                        rusqlite::types::Type::Text,
                        Box::new(error),
                    )
                })?;
                Ok((id, data))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Error::from)
    }

    /// 差异只按需返回。先校验本地快照，不在审核时拉取或更改来源。
    pub async fn skill_proposal_diff(
        &self,
        caller: Caller,
        team: &TeamId,
        member: &MemberId,
        id: &str,
    ) -> Result<Value> {
        Self::require_me(&caller)?;
        let config = self.config.current();
        config
            .team(team)?
            .member(member.as_str())
            .ok_or_else(|| Error::NotFound(format!("成员 {member}")))?;
        let (record, bundle) = read_proposal(&self.dirs, team, member, id)?;
        validate_proposal_context(&record, team, member)?;
        if record["id"] != id || record["status"] != "pending" {
            return Err(Error::InvalidState("只能预览待审核的技能提议".into()));
        }
        let (source_name, old_name) = skills::parse_skill_ref(proposal_field(&record, "skill")?)?;
        let (target_source, target) = skills::parse_skill_ref(proposal_field(&record, "target")?)?;
        if source_name != target_source {
            return Err(Error::InvalidState("Skill 提议来源不一致".into()));
        }
        let source = config
            .global
            .skill_sources
            .get(source_name)
            .ok_or_else(|| Error::NotFound(format!("技能源 {source_name}")))?;
        let _lock = skills::lock_source(source).await;
        let limits = &config.global.skills;
        let root = self.dirs.skill_proposals(team, member);
        let stage = tempfile::tempdir_in(&root)?;
        let checkout = self.dirs.skill_source(source_name);
        let kind = proposal_field(&record, "kind")?;
        let source_root = checkout.join(&source.root);
        let before = stage.path().join("before");
        let after = stage.path().join("after");
        let mut commit = String::new();
        let mut digest = None;
        if kind == "create" {
            std::fs::create_dir(&before)?;
        } else {
            if !checkout.join(".git").exists() {
                return Err(Error::InvalidState("缺少本地 Skill 来源，请先同步".into()));
            }
            commit = git::run_ok(&checkout, &["rev-parse", "HEAD"]).await?;
            let original = source_root.join(old_name);
            if original.try_exists()? {
                skills::validate_bundle_path(&original, &[checkout], old_name, limits)?;
                skills::copy_package(&original, &before, limits)?;
                digest = Some(skills::validate_package(&before, old_name, limits)?);
            }
        }
        check_source(
            kind,
            &record["baseline"],
            commit.trim(),
            digest.as_deref(),
            source_root.join(target).try_exists()?,
        )?;
        if kind == "delete" {
            std::fs::create_dir(&after)?;
        } else {
            skills::validate_bundle_path(&bundle, &[root], target, limits)?;
            skills::copy_package(&bundle, &after, limits)?;
            let digest = skills::validate_package(&after, target, limits)?;
            check_digest(&record["bundle_digest"], &digest)?;
        }
        let (diff, truncated) = git::review_diff(stage.path(), 256 * 1024).await?;
        Ok(json!({"diff":diff, "truncated":truncated}))
    }

    pub fn skill_proposals(
        &self,
        caller: Caller,
        team: Option<&TeamId>,
        member: Option<&MemberId>,
    ) -> Result<Vec<Value>> {
        Self::require_me(&caller)?;
        if member.is_some() && team.is_none() {
            return Err(Error::InvalidParams("指定 member 时必须指定 team".into()));
        }
        let config = self.config.current();
        let teams: Vec<TeamId> = match team {
            Some(team) => {
                config.team(team)?;
                vec![team.clone()]
            }
            None => config.teams.keys().cloned().collect(),
        };
        let mut result = Vec::new();
        for team in teams {
            let root = self.dirs.team(&team).join("skill-proposals");
            let Ok(members) = std::fs::read_dir(root) else {
                continue;
            };
            for member_entry in members {
                let member_entry = member_entry?;
                if !member_entry.file_type()?.is_dir() {
                    continue;
                }
                let member_name =
                    MemberId::from(member_entry.file_name().to_string_lossy().to_string());
                if member.is_some_and(|wanted| wanted != &member_name) {
                    continue;
                }
                let Ok(records) = std::fs::read_dir(member_entry.path()) else {
                    continue;
                };
                for entry in records {
                    let entry = entry?;
                    if entry.path().extension().is_none_or(|ext| ext != "json") {
                        continue;
                    }
                    let Ok(mut record) =
                        serde_json::from_slice::<Value>(&std::fs::read(entry.path())?)
                    else {
                        continue;
                    };
                    record["team"] = json!(team);
                    record["member"] = json!(member_name);
                    result.push(record);
                }
            }
        }
        result.sort_by(|a, b| a["created_at"].as_str().cmp(&b["created_at"].as_str()));
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn decide_skill(
        &self,
        caller: Caller,
        team: &TeamId,
        member: &MemberId,
        id: &str,
        accept: bool,
        reason: Option<&str>,
        push: bool,
    ) -> Result<Value> {
        Self::require_me(&caller)?;
        let (initial, _) = read_proposal(&self.dirs, team, member, id)?;
        validate_proposal_context(&initial, team, member)?;
        let initial_skill = proposal_field(&initial, "skill")?.to_owned();
        let (source_name, _) = skills::parse_skill_ref(&initial_skill)?;
        let source_name = source_name.to_owned();
        let config = self.config.current();
        let source = config
            .global
            .skill_sources
            .get(&source_name)
            .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source_name}")))?;
        let _source_lock = skills::lock_source(source).await;
        for (intent, _) in self.pending_skill_intents_for_source(&source_name)? {
            self.reconcile_skill_publish_intent_locked(intent, &source_name, source)
                .await?;
        }
        let (mut proposal, bundle) = read_proposal(&self.dirs, team, member, id)?;
        validate_proposal_context(&proposal, team, member)?;
        if proposal["status"].as_str() != Some("pending") {
            return Ok(proposal);
        }
        let reviewer = match &caller {
            Caller::Me { device } => device.clone(),
            _ => "system".into(),
        };
        let record_path = proposal_paths(&self.dirs, team, member, id)?.0;
        if !accept {
            proposal_status(&mut proposal, "rejected", reason);
            proposal["reviewed_by"] = json!(reviewer);
            atomic_json(&record_path, &proposal)?;
            let mut event = BusinessEvent::new(
                EventKind::SkillProposalDecided,
                crate::store::events::Actor::Me,
            );
            event.team = Some(team.clone());
            event.data = json!({"proposal":id,"accept":false,"reason":reason});
            self.mutate(event, |_| Ok(()))?;
            return Ok(proposal);
        }
        let config = self.config.current();
        let skill = proposal_field(&proposal, "skill")?.to_owned();
        let (_, old_name) = skills::parse_skill_ref(&skill)?;
        let old_name = old_name.to_owned();
        let target = proposal_field(&proposal, "target")?.to_owned();
        if proposal["kind"].as_str() == Some("delete") && skill_is_referenced(&config, &skill)? {
            return Err(Error::InvalidState(
                "仍有成员位置引用该 Skill，不能删除".into(),
            ));
        }
        let migrations = if proposal["kind"].as_str() == Some("rename") {
            migration_plan(&config, &skill, &target)?
        } else {
            Vec::new()
        };
        let intent_data = json!({
            "team": team,
            "member": member,
            "proposal": id,
            "kind": proposal["kind"],
            "source": source_name,
            "old_name": old_name,
            "target": target,
            "migrations": migrations,
            "reviewed_by": reviewer,
            "reason": reason,
            "push": push,
            "phase": "prepared"
        });
        let intent = self.intent("skill_publish", intent_data.clone())?;
        let commit = match commit_source(
            source,
            &self.dirs.skill_source(&source_name),
            &self.dirs.skill_proposals(team, member),
            &proposal,
            &bundle,
            &config.global.skills,
        )
        .await
        {
            Ok(commit) => commit,
            Err(error) => {
                if matches!(
                    error,
                    Error::InvalidParams(_)
                        | Error::InvalidState(_)
                        | Error::Denied(_)
                        | Error::NotFound(_)
                        | Error::Config(_)
                ) {
                    self.intent_done(intent)?;
                }
                return Err(error);
            }
        };
        let mut committed = intent_data;
        committed["phase"] = json!("source_committed");
        committed["commit"] = json!(&commit);
        self.store.conn().execute(
            "UPDATE intents SET data=? WHERE id=?",
            params![committed.to_string(), intent],
        )?;
        {
            let _migration_lock = self.skill_migrations.lock().await;
            tokio::task::block_in_place(|| -> Result<()> {
                let _config_lock = crate::config::editor::lock(&self.dirs)?;
                let written = apply_migrations(&migrations)?;
                if !migrations.is_empty() {
                    let outcome = match self.reload_config() {
                        Ok(outcome) => outcome,
                        Err(error) => {
                            rollback_migrations(&written);
                            let _ = self.reload_config();
                            return Err(error);
                        }
                    };
                    if !outcome.ok {
                        rollback_migrations(&written);
                        let _ = self.reload_config();
                        return Err(Error::Config(
                            outcome.error.unwrap_or_else(|| "配置重载失败".into()),
                        ));
                    }
                }
                Ok(())
            })?;
        }
        proposal_status(&mut proposal, "approved", reason);
        proposal["reviewed_by"] = json!(reviewer);
        proposal["commit"] = json!(&commit);
        proposal["pushed"] = json!(false);
        let mut push_error = None;
        let mut pushed = false;
        if push {
            match push_source(&self.dirs.skill_source(&source_name), &source.branch).await {
                Ok(()) => {
                    pushed = true;
                    proposal["pushed"] = json!(true);
                }
                Err(error) => push_error = Some(error.to_string()),
            }
        }
        if let Some(error) = &push_error {
            proposal["push_error"] = json!(error);
        }
        atomic_json(&record_path, &proposal)?;
        if pushed {
            self.mark_pushed_for_source(&source_name, &commit).await?;
        }
        let mut event = BusinessEvent::new(
            EventKind::SkillProposalDecided,
            crate::store::events::Actor::Me,
        );
        event.team = Some(team.clone());
        event.data =
            json!({"proposal":id,"accept":true,"commit":commit,"pushed":proposal["pushed"]});
        self.mutate(event, |tx| {
            tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
            Ok(())
        })?;
        Ok(
            json!({"decided":true,"status":"approved","commit":commit,"pushed":proposal["pushed"],"push_error":push_error}),
        )
    }

    pub async fn push_skill(
        &self,
        caller: Caller,
        team: &TeamId,
        member: &MemberId,
        id: &str,
    ) -> Result<Value> {
        Self::require_me(&caller)?;
        let (mut proposal, _) = read_proposal(&self.dirs, team, member, id)?;
        validate_proposal_context(&proposal, team, member)?;
        if proposal["status"].as_str() != Some("approved") {
            return Err(Error::InvalidState("只能推送已批准的 Skill 提议".into()));
        }
        let (source_name, _) = skills::parse_skill_ref(proposal_field(&proposal, "skill")?)?;
        let source_name = source_name.to_owned();
        let config = self.config.current();
        let source = config
            .global
            .skill_sources
            .get(&source_name)
            .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source_name}")))?;
        let _source_lock = skills::lock_source(source).await;
        let checkout = self.dirs.skill_source(&source_name);
        let branch = git::run_ok(&checkout, &["branch", "--show-current"])
            .await?
            .trim()
            .to_owned();
        if branch != source.branch {
            return Err(Error::InvalidState(format!(
                "Skill 来源当前分支 {branch}，需要 {}",
                source.branch
            )));
        }
        let origin = git::run_ok(&checkout, &["config", "--get", "remote.origin.url"])
            .await?
            .trim()
            .to_owned();
        if origin != source.url {
            return Err(Error::InvalidState("Skill 来源 origin 已变更".into()));
        }
        if !git::is_clean(&checkout).await? {
            return Err(Error::InvalidState("Skill 来源工作树有未提交修改".into()));
        }
        let expected_commit = proposal_field(&proposal, "commit")?;
        let current_commit = git::run_ok(&checkout, &["rev-parse", "HEAD"])
            .await?
            .trim()
            .to_owned();
        if !git::run(
            &checkout,
            &[
                "merge-base",
                "--is-ancestor",
                expected_commit,
                &current_commit,
            ],
        )
        .await?
        .success
        {
            return Err(Error::InvalidState(
                "Skill 提议 commit 不在当前来源历史中".into(),
            ));
        }
        let path = proposal_paths(&self.dirs, team, member, id)?.0;
        match push_source(&checkout, &source.branch).await {
            Ok(()) => {}
            Err(error) => {
                let error = error.to_string();
                proposal["push_error"] = json!(error);
                atomic_json(&path, &proposal)?;
                return Ok(json!({"pushed":false,"push_error":error,"commit":proposal["commit"]}));
            }
        }
        proposal["pushed"] = json!(true);
        proposal["push_error"] = Value::Null;
        atomic_json(&path, &proposal)?;
        self.mark_pushed_for_source(&source_name, &current_commit)
            .await?;
        Ok(json!({"pushed":true,"commit":proposal["commit"]}))
    }

    async fn recover_prepared_skill_intent_locked(
        &self,
        data: &Value,
        source: &SkillSourceConfig,
    ) -> Result<Option<String>> {
        let team = TeamId::from(proposal_field(data, "team")?);
        let member = MemberId::from(proposal_field(data, "member")?);
        let id = proposal_field(data, "proposal")?;
        let (proposal, _) = read_proposal(&self.dirs, &team, &member, id)?;
        validate_proposal_context(&proposal, &team, &member)?;
        let source_name = proposal_field(data, "source")?;
        let config = self.config.current();
        let checkout = self.dirs.skill_source(source_name);
        if !git::is_clean(&checkout).await? {
            return Err(Error::InvalidState(
                "Skill 来源在未确认提交时已经变脏，请人工核对 checkout".into(),
            ));
        }
        let current_commit = git::run_ok(&checkout, &["rev-parse", "HEAD"])
            .await?
            .trim()
            .to_owned();
        let kind = proposal_field(&proposal, "kind")?;
        let skill = proposal_field(&proposal, "skill")?;
        let (_, old_name) = skills::parse_skill_ref(skill)?;
        let target = proposal_field(&proposal, "target")?;
        let (_, target_name) = skills::parse_skill_ref(target)?;
        let source_root = checkout.join(&source.root);
        let target_path = source_root.join(target_name);
        let landed = if kind == "delete" {
            !source_root.join(old_name).exists()
        } else {
            target_path.is_dir()
                && skills::validate_package(&target_path, target_name, &config.global.skills)?
                    == proposal["bundle_digest"].as_str().unwrap_or_default()
        };
        if !landed {
            return Ok(None);
        }
        if kind != "create"
            && proposal["baseline"]["commit"].as_str() == Some(current_commit.as_str())
        {
            return Ok(None);
        }
        Ok(Some(current_commit))
    }

    pub(super) async fn reconcile_skill_publish_intent(
        &self,
        intent: i64,
        _data: &Value,
    ) -> Result<()> {
        let Some(data) = self.skill_intent_data(intent)? else {
            return Ok(());
        };
        let source_name = proposal_field(&data, "source")?.to_owned();
        let config = self.config.current();
        let source = config
            .global
            .skill_sources
            .get(&source_name)
            .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source_name}")))?;
        let _source_lock = skills::lock_source(source).await;
        self.reconcile_skill_publish_intent_locked(intent, &source_name, source)
            .await
    }

    async fn reconcile_skill_publish_intent_locked(
        &self,
        intent: i64,
        source_name: &str,
        source: &SkillSourceConfig,
    ) -> Result<()> {
        let Some(mut data) = self.skill_intent_data(intent)? else {
            return Ok(());
        };
        if proposal_field(&data, "source")? != source_name {
            return Err(Error::InvalidState("Skill 发布意图来源与锁不一致".into()));
        }
        if data["phase"].as_str() == Some("prepared") {
            let Some(commit) = self
                .recover_prepared_skill_intent_locked(&data, source)
                .await?
            else {
                self.intent_done(intent)?;
                return Ok(());
            };
            data["phase"] = json!("source_committed");
            data["commit"] = json!(commit);
            self.store.conn().execute(
                "UPDATE intents SET data=? WHERE id=?",
                params![data.to_string(), intent],
            )?;
            let Some(updated) = self.skill_intent_data(intent)? else {
                return Ok(());
            };
            data = updated;
        }
        if data["phase"].as_str() != Some("source_committed") {
            return Err(Error::InvalidState("Skill 发布意图阶段无效".into()));
        }
        let team = TeamId::from(proposal_field(&data, "team")?);
        let member = MemberId::from(proposal_field(&data, "member")?);
        let id = proposal_field(&data, "proposal")?;
        let (mut proposal, _) = read_proposal(&self.dirs, &team, &member, id)?;
        validate_proposal_context(&proposal, &team, &member)?;
        let checkout = self.dirs.skill_source(source_name);
        let current_commit = git::run_ok(&checkout, &["rev-parse", "HEAD"])
            .await?
            .trim()
            .to_owned();
        if data["commit"].as_str() != Some(current_commit.as_str())
            || !git::is_clean(&checkout).await?
        {
            return Err(Error::InvalidState(
                "Skill 来源提交状态与发布意图不一致".into(),
            ));
        }
        let migrations = data["migrations"].as_array().cloned().unwrap_or_default();
        {
            let _migration_lock = self.skill_migrations.lock().await;
            tokio::task::block_in_place(|| -> Result<()> {
                let _config_lock = crate::config::editor::lock(&self.dirs)?;
                let written = apply_migrations(&migrations)?;
                if !migrations.is_empty() {
                    let outcome = match self.reload_config() {
                        Ok(outcome) => outcome,
                        Err(error) => {
                            rollback_migrations(&written);
                            let _ = self.reload_config();
                            return Err(error);
                        }
                    };
                    if !outcome.ok {
                        rollback_migrations(&written);
                        let _ = self.reload_config();
                        return Err(Error::Config(
                            outcome.error.unwrap_or_else(|| "配置重载失败".into()),
                        ));
                    }
                }
                Ok(())
            })?;
        }
        let was_approved = proposal["status"].as_str() == Some("approved");
        if !was_approved {
            proposal_status(&mut proposal, "approved", data["reason"].as_str());
            if let Some(reviewed_by) = data["reviewed_by"].as_str() {
                proposal["reviewed_by"] = json!(reviewed_by);
            }
            proposal["commit"] = data["commit"].clone();
            proposal["pushed"] = json!(false);
        } else {
            if proposal["commit"].as_str().is_none() {
                proposal["commit"] = data["commit"].clone();
            }
            if !proposal["pushed"].is_boolean() {
                proposal["pushed"] = json!(false);
            }
        }
        let path = proposal_paths(&self.dirs, &team, &member, id)?.0;
        atomic_json(&path, &proposal)?;
        let mut event = BusinessEvent::new(
            EventKind::SkillProposalDecided,
            crate::store::events::Actor::System,
        );
        event.team = Some(team);
        event.data = json!({
            "proposal": id,
            "accept": true,
            "commit": proposal["commit"],
            "pushed": proposal["pushed"],
            "recovered": true
        });
        self.mutate(event, |tx| {
            tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_migration_updates_skills_and_preload() {
        let before = r#"
name = "demo"
[repo]
url = "https://example.invalid/demo.git"
setup_hook = "true"
[superagent]
skills = ["common/old"]
preload = ["common/old"]
[[members]]
id = "dev"
agent = "dev"
skills = ["common/old", "common/keep"]
preload = ["common/old"]
"#;
        let after = replace_config_refs(before, "common/old", "common/new")
            .unwrap()
            .expect("应当产生迁移");
        assert!(!after.contains("common/old"));
        assert_eq!(after.matches("common/new").count(), 4);
    }

    #[test]
    fn migration_rejects_external_config_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("team.toml");
        let before = "skills = [\"common/old\"]\n";
        std::fs::write(&path, before).unwrap();
        let changes = vec![json!({
            "path": path,
            "before": digest_text(before),
            "before_content": before,
            "after_content": "skills = [\"common/new\"]\n",
            "after": digest_text("skills = [\"common/new\"]\n")
        })];
        std::fs::write(&path, "skills = [\"other/skill\"]\n").unwrap();
        assert!(apply_migrations(&changes).is_err());
    }

    #[test]
    fn migration_validates_all_files_before_writing_any() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.toml");
        let second = dir.path().join("second.toml");
        let first_before = "skills = [\"common/old\"]\n";
        let second_before = "skills = [\"common/old\"]\n";
        std::fs::write(&first, first_before).unwrap();
        std::fs::write(&second, "skills = [\"changed/elsewhere\"]\n").unwrap();
        let changes = vec![
            json!({
                "path": first,
                "before": digest_text(first_before),
                "after_content": "skills = [\"common/new\"]\n"
            }),
            json!({
                "path": second,
                "before": digest_text(second_before),
                "after_content": "skills = [\"common/new\"]\n"
            }),
        ];
        assert!(apply_migrations(&changes).is_err());
        assert_eq!(std::fs::read_to_string(&first).unwrap(), first_before);
    }

    #[test]
    fn review_distinguishes_source_changes_and_bundle_changes() {
        let base = json!({"commit":"head", "digest":"original"});
        check_source("update", &base, "head", Some("original"), true).unwrap();
        for (head, digest) in [
            ("new", Some("original")),
            ("head", Some("new")),
            ("head", None),
        ] {
            let error = check_source("update", &base, head, digest, true).unwrap_err();
            assert!(error.to_string().contains("来源已变化"));
        }
        assert!(check_source("rename", &base, "head", Some("original"), true).is_err());
        assert!(check_source("create", &Value::Null, "", None, true).is_err());
        assert!(
            check_digest(&json!("old"), "new")
                .unwrap_err()
                .to_string()
                .contains("技能包")
        );
    }

    #[tokio::test]
    async fn skill_review_diff_distinguishes_changes_and_truncation() {
        let dir = tempfile::tempdir().unwrap();
        for side in ["before", "after"] {
            std::fs::create_dir(dir.path().join(side)).unwrap();
        }
        let diff = |limit| git::review_diff(dir.path(), limit);
        assert_eq!(diff(512).await.unwrap(), (String::new(), false));
        std::fs::write(dir.path().join("before/SKILL.md"), "原内容").unwrap();
        std::fs::write(dir.path().join("after/SKILL.md"), "新内容").unwrap();
        let (patch, truncated) = diff(512).await.unwrap();
        assert!(!truncated && patch.contains("-原内容") && patch.contains("+新内容"));
        assert!(diff(16).await.unwrap().1);
        let offset = patch.find("新内容").unwrap();
        assert_eq!(
            diff(offset + 2).await.unwrap(),
            (patch[..offset].into(), true)
        );
    }

    #[tokio::test]
    async fn commit_source_accepts_staged_bundle_outside_source_root() {
        let dir = tempfile::tempdir().unwrap();
        let remote = dir.path().join("remote");
        std::fs::create_dir_all(&remote).unwrap();
        std::fs::write(remote.join("README"), "source").unwrap();

        async fn git(cwd: &Path, args: &[&str]) {
            let output = tokio::process::Command::new("git")
                .current_dir(cwd)
                .args(args)
                .output()
                .await
                .unwrap();
            assert!(
                output.status.success(),
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr)
            );
        }

        git(&remote, &["init", "-b", "main"]).await;
        git(&remote, &["config", "user.email", "banzi@example.invalid"]).await;
        git(&remote, &["config", "user.name", "banzi-test"]).await;
        git(&remote, &["add", "."]).await;
        git(&remote, &["commit", "-m", "initial"]).await;

        let checkout = dir.path().join("checkout");
        let checkout_parent = checkout.parent().unwrap();
        std::fs::create_dir_all(checkout_parent).unwrap();
        let clone_output = tokio::process::Command::new("git")
            .args([
                "clone",
                "--branch",
                "main",
                &remote.to_string_lossy(),
                &checkout.to_string_lossy(),
            ])
            .output()
            .await
            .unwrap();
        assert!(clone_output.status.success());

        let proposal_root = dir.path().join("proposals/member");
        let bundle = proposal_root.join("input/review");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(
            bundle.join("SKILL.md"),
            "---\nname: review\ndescription: demo\n---\nbody",
        )
        .unwrap();
        let proposal = json!({
            "id": "p_test",
            "kind": "create",
            "skill": "common/review",
            "target": "common/review",
            "bundle_digest": skills::validate_package(&bundle, "review", &crate::config::SkillsConfig::default()).unwrap()
        });
        let source = SkillSourceConfig {
            url: remote.to_string_lossy().into_owned(),
            branch: "main".into(),
            root: "skills".into(),
        };

        let commit = commit_source(
            &source,
            &checkout,
            &proposal_root,
            &proposal,
            &bundle,
            &crate::config::SkillsConfig::default(),
        )
        .await
        .unwrap();
        assert!(!commit.is_empty());
        assert!(checkout.join("skills/review/SKILL.md").is_file());
        assert!(
            git::run(&checkout, &["status", "--porcelain"])
                .await
                .unwrap()
                .stdout
                .trim()
                .is_empty()
        );
    }
}
