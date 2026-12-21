//! Skill 提议的审核、来源发布和配置迁移。

use super::*;
use crate::config::{Config, SkillSourceConfig, TeamEntry};
use crate::error::{Error, Result};
use crate::ids::{MemberId, TeamId};
use crate::skills;
use crate::store::events::{BusinessEvent, EventKind};
use crate::workspace::git;
use rusqlite::params;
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
    for entry in config.teams.values() {
        let TeamEntry::Ok(team) = entry else { continue };
        let path = &team.config_path;
        let text = std::fs::read_to_string(path)?;
        let Some(updated) = replace_config_refs(&text, old, new)? else {
            continue;
        };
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

fn skill_is_referenced(config: &Config, skill: &str) -> bool {
    config.teams.values().any(|entry| {
        let TeamEntry::Ok(team) = entry else {
            return false;
        };
        team.superagent.skills.iter().any(|item| item == skill)
            || team
                .members
                .iter()
                .any(|member| member.skills.iter().any(|item| item == skill))
    })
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

fn apply_migrations(changes: &[Value]) -> Result<()> {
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
        atomic_text(
            path,
            change["after_content"]
                .as_str()
                .ok_or_else(|| Error::InvalidState("Skill 发布意图缺少目标配置".into()))?,
        )?;
    }
    Ok(())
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
    if kind != "create" {
        let baseline = proposal["baseline"]
            .as_object()
            .ok_or_else(|| Error::InvalidState("非 create Skill 提议缺少 baseline".into()))?;
        if baseline["commit"].as_str() != Some(current_commit.as_str())
            || baseline["digest"].as_str() != current_digest.as_deref()
        {
            return Err(Error::InvalidState(
                "Skill 来源已变化，请重新读取当前版本后提交提议".into(),
            ));
        }
        if !old_path.is_dir() {
            return Err(Error::NotFound(format!("来源 Skill {skill}")));
        }
    } else if target_path.exists() {
        return Err(Error::InvalidState("目标 Skill 已存在".into()));
    }
    if kind == "rename" && target_path.exists() {
        return Err(Error::InvalidState("重命名目标 Skill 已存在".into()));
    }
    if kind != "delete" {
        skills::validate_bundle_path(bundle, &[root.to_path_buf()], target_name, limits)?;
    }

    let stage = tempfile::tempdir_in(&source_root)?;
    let staged = stage.path().join(target_name);
    if kind != "delete" {
        skills::copy_package(bundle, &staged, limits)?;
        skills::validate_bundle_path(
            &staged,
            std::slice::from_ref(&source_root),
            target_name,
            limits,
        )?;
    }
    let backup = source_root.join(format!(".banzi-backup-{}", proposal_field(proposal, "id")?));
    if old_path.exists() {
        std::fs::rename(&old_path, &backup)?;
    }
    let operation = (|| -> Result<()> {
        if kind != "delete" {
            std::fs::rename(&staged, &target_path)?;
        }
        if backup.exists() {
            std::fs::remove_dir_all(&backup)?;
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
    git::run_ok(checkout, &add_args).await?;
    let message = format!("Update Skill {source_name}/{target_name}");
    git::run_ok(
        checkout,
        &[
            "-c",
            "user.name=banzi",
            "-c",
            "user.email=banzi@localhost",
            "commit",
            "-m",
            &message,
        ],
    )
    .await?;
    Ok(git::run_ok(checkout, &["rev-parse", "HEAD"])
        .await?
        .trim()
        .into())
}

impl Orchestrator {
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
        let _publish = self.skill_publishing.lock().await;
        let (mut proposal, bundle) = read_proposal(&self.dirs, team, member, id)?;
        if proposal["status"].as_str() != Some("pending") {
            return Err(Error::InvalidState("Skill 提议已经处理".into()));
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
            return Ok(proposal);
        }
        let config = self.config.current();
        let skill = proposal_field(&proposal, "skill")?.to_owned();
        let (source_name, old_name) = skills::parse_skill_ref(&skill)?;
        let source_name = source_name.to_owned();
        let old_name = old_name.to_owned();
        let source = config
            .global
            .skill_sources
            .get(&source_name)
            .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source_name}")))?;
        let _source_lock = skills::lock_source(source).await;
        let target = proposal_field(&proposal, "target")?.to_owned();
        if proposal["kind"].as_str() == Some("delete") && skill_is_referenced(&config, &skill) {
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
        apply_migrations(&migrations)?;
        if !migrations.is_empty() {
            let outcome = self.reload_config()?;
            if !outcome.ok {
                return Err(Error::Config(
                    outcome.error.unwrap_or_else(|| "配置重载失败".into()),
                ));
            }
        }
        proposal_status(&mut proposal, "approved", reason);
        proposal["reviewed_by"] = json!(reviewer);
        proposal["commit"] = json!(&commit);
        proposal["pushed"] = json!(false);
        let mut push_error = None;
        if push {
            match git::run(
                &self.dirs.skill_source(&source_name),
                &["push", "origin", &source.branch],
            )
            .await
            {
                Ok(output) if output.success => {
                    proposal["pushed"] = json!(true);
                }
                Ok(output) => push_error = Some(output.stderr.trim().to_owned()),
                Err(error) => push_error = Some(error.to_string()),
            }
        }
        if let Some(error) = &push_error {
            proposal["push_error"] = json!(error);
        }
        atomic_json(&record_path, &proposal)?;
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
        let _publish = self.skill_publishing.lock().await;
        let (mut proposal, _) = read_proposal(&self.dirs, team, member, id)?;
        if proposal["status"].as_str() != Some("approved") {
            return Err(Error::InvalidState("只能推送已批准的 Skill 提议".into()));
        }
        let (source_name, _) = skills::parse_skill_ref(proposal_field(&proposal, "skill")?)?;
        let config = self.config.current();
        let source = config
            .global
            .skill_sources
            .get(source_name)
            .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source_name}")))?;
        let _source_lock = skills::lock_source(source).await;
        let checkout = self.dirs.skill_source(source_name);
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
        if current_commit != expected_commit {
            return Err(Error::InvalidState(
                "Skill 提议记录的本地 commit 与来源 checkout 不一致".into(),
            ));
        }
        let path = proposal_paths(&self.dirs, team, member, id)?.0;
        match git::run(&checkout, &["push", "origin", &source.branch]).await {
            Ok(output) if output.success => {}
            Ok(output) => {
                let error = output.stderr.trim().to_owned();
                proposal["push_error"] = json!(error);
                atomic_json(&path, &proposal)?;
                return Ok(json!({"pushed":false,"push_error":error,"commit":proposal["commit"]}));
            }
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
        Ok(json!({"pushed":true,"commit":proposal["commit"]}))
    }

    pub(super) async fn reconcile_skill_publish_intent(
        &self,
        intent: i64,
        data: &Value,
    ) -> Result<()> {
        if data["phase"].as_str() != Some("source_committed") {
            return Err(Error::InvalidState("Skill 发布意图尚未确认来源提交".into()));
        }
        let team = TeamId::from(proposal_field(data, "team")?);
        let member = MemberId::from(proposal_field(data, "member")?);
        let id = proposal_field(data, "proposal")?;
        let (mut proposal, _) = read_proposal(&self.dirs, &team, &member, id)?;
        let source_name = proposal_field(data, "source")?;
        let config = self.config.current();
        let source = config
            .global
            .skill_sources
            .get(source_name)
            .ok_or_else(|| Error::Config(format!("不存在的 Skill 来源 {source_name}")))?;
        let _source_lock = skills::lock_source(source).await;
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
        apply_migrations(&migrations)?;
        if !migrations.is_empty() {
            let outcome = self.reload_config()?;
            if !outcome.ok {
                return Err(Error::Config(
                    outcome.error.unwrap_or_else(|| "配置重载失败".into()),
                ));
            }
        }
        proposal_status(&mut proposal, "approved", None);
        proposal["commit"] = data["commit"].clone();
        proposal["pushed"] = json!(false);
        let path = proposal_paths(&self.dirs, &team, &member, id)?.0;
        atomic_json(&path, &proposal)?;
        self.intent_done(intent)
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
}
