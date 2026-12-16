//! 提交和旧版提交意图核查。
use super::assignment::AssignmentState as AS;
use super::db::{id, name};
use super::*;
use crate::Error;
use crate::router::attention::AttentionKind as AK;
use crate::store::events::EventKind as EK;
use crate::workspace::git;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

impl Orchestrator {
    fn commit_notice(
        &self,
        task: &TaskInfo,
        aid: &AssignmentId,
        intent: i64,
        reason: &str,
    ) -> Result<()> {
        if !self
            .router
            .attention
            .open_items()?
            .iter()
            .any(|i| i.payload["commit_intent"] == intent)
        {
            self.task_attention(
                task,
                AK::TaskWaiting,
                reason,
                json!({"assignment":aid,"commit_intent":intent}),
                &[("confirm_commit", "已手动核对，按原报告结算")],
            )?;
        }
        Ok(())
    }

    pub(super) async fn confirm_commit(&self, intent: i64) -> Result<()> {
        let _launch = self.launching.lock().await;
        let data: Value = self.store.conn().query_row(
            "SELECT data FROM intents WHERE id=? AND kind='auto_commit'",
            [intent],
            |r| db::decode(r.get(0)?),
        )?;
        let task: TaskId = serde_json::from_value(data["task"].clone())?;
        if !self
            .check_commit(&self.task_info(&task)?, intent, &data, true)
            .await?
        {
            return Err(Error::InvalidState(
                "无法核对该提交，请检查成员工作树和当前卡片".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn check_commit(
        &self,
        task: &TaskInfo,
        intent: i64,
        data: &Value,
        manual: bool,
    ) -> Result<bool> {
        let aid: AssignmentId = serde_json::from_value(data["assignment"].clone())?;
        let a = self.assignment_info(&aid)?;
        let card = self
            .board_plan(&task.id)?
            .published
            .into_iter()
            .find(|c| c.assignment.as_ref() == Some(&aid));
        let current = card.as_ref().is_some_and(|c| {
            data.get("version")
                .is_none_or(|v| v == c.version && data["card"] == c.card.key)
        });
        if !current
            || task.state.is_terminal()
            || !matches!(
                a.state,
                AS::Running | AS::Waiting | AS::Blocked | AS::Interrupted
            )
        {
            if manual {
                return Err(Error::InvalidState("提交意图已失效".into()));
            }
            return Ok(true);
        }
        let report: ReportParams = serde_json::from_value(data["report"].clone())?;
        let state: AS = serde_json::from_value(data["state"].clone())?;
        if !matches!(
            (state, &report.status),
            (AS::Done, ReportStatus::Done) | (AS::Failed, ReportStatus::Failed)
        ) || report.request_id != a.request
            || a.task != task.id
        {
            return Err(Error::InvalidState("待核对报告与分派不匹配".into()));
        }
        let proof = async {
            let cwd = self.assignment_cwd(&a)?;
            if a.branch.as_deref() != Some(git::current_branch(&cwd).await?.as_str())
                || !git::is_clean(&cwd).await?
            {
                return Err(Error::InvalidState("工作树尚有改动或分支已变化".into()));
            }
            if let Some(req) = &a.request
                && !matches!(
                    super::delegation::request_on(&self.store.conn(), req)?.state,
                    DelegationState::Assigned | DelegationState::Interrupted
                )
            {
                return Err(Error::InvalidState("协助请求已结束".into()));
            }
            let log = git::run_ok(&cwd, &["log", "-1", "--format=%H%x00%P%x00%B"]).await?;
            let mut fields = log.splitn(3, '\0');
            let commit = fields.next().unwrap_or_default();
            let parent = fields.next().unwrap_or_default();
            let message = fields.next().unwrap_or_default();
            let expected = decision::commit_message(
                &task.id,
                &a,
                card.as_ref()
                    .ok_or_else(|| Error::InvalidState("提交来源已失效".into()))?,
                &report,
                &name(&state)?,
            );
            if !manual
                && !(data.get("version").is_some()
                    && expected == message.trim_end()
                    && a.session.as_ref().is_some_and(|s| {
                        data["session"] == s.as_str()
                            && data["generation"]
                                .as_i64()
                                .is_some_and(|g| self.router.is_current_generation(s, g))
                    })
                    && data["branch"] == json!(a.branch)
                    && data["before"] == parent
                    && data["message"] == message.trim_end())
            {
                return Err(Error::InvalidState("无法确认 Git 提交归属".into()));
            }
            Ok((data["before"] != commit).then(|| commit.to_owned()))
        }
        .await;
        let commit = match proof {
            Ok(hash) => hash,
            Err(e) if manual => return Err(e),
            Err(e) => {
                self.commit_notice(
                    task,
                    &aid,
                    intent,
                    &format!("请核对原报告和提交，重启不会代为提交。{e}"),
                )?;
                return Ok(false);
            }
        };
        let seq = id(aid.as_str(), "a_")?;
        self.mutate(self.event(&Caller::System,task,Some(aid.clone()),EK::AssignmentReported,
            json!({"report":report,"state":state,"commit":commit,"recovered":true,"manual":manual,"generation":data["generation"]})),|tx|{
            if tx.execute("UPDATE assignments SET report=?,state=?,commit_sha=?,ended_at=?,wait_reason=NULL WHERE id=? AND state=? AND EXISTS(SELECT 1 FROM board_cards WHERE current=1 AND assignment_id=assignments.id) AND EXISTS(SELECT 1 FROM intents WHERE id=?)",
                params![serde_json::to_string(&report)?,name(&state)?,commit,chrono::Utc::now().to_rfc3339(),seq,name(&a.state)?,intent])?!=1 {
                return Err(Error::InvalidState("待确认分派已变化".into()));
            }
            tx.execute("DELETE FROM intents WHERE id=?",[intent])?;
            if state==AS::Done {
                tx.execute("UPDATE task_boards SET hold=NULL,reason=NULL,revision=revision+1 WHERE task_id=? AND hold='interrupted' AND NOT EXISTS(SELECT 1 FROM current_interruptions i WHERE i.task_id=task_boards.task_id)",[id(task.id.as_str(),"t_")?])?;
            }
            Ok(())
        })?;
        Ok(true)
    }
}

impl Orchestrator {
    fn worktree_target(
        &self,
        assignment: &AssignmentId,
    ) -> Result<(AssignmentInfo, TaskInfo, PathBuf)> {
        let a = self.assignment_info(assignment)?;
        let task = self.task_info(&a.task)?;
        if a.branch.is_none() || a.mode != Some(crate::config::WriteMode::Worktree) {
            return Err(Error::InvalidState("需要成员的业务工作树".into()));
        }
        let cwd = self.assignment_cwd(&a)?;
        if !cwd.is_dir() {
            return Err(Error::InvalidState("工作树已清理".into()));
        }
        Ok((a, task, cwd))
    }

    pub(super) fn index_scratch(&self) -> PathBuf {
        self.dirs.data.join("tmp/worktree-index")
    }

    async fn worktree_view(
        &self,
        a: &AssignmentInfo,
        cwd: &Path,
        paths: &[String],
    ) -> Result<Value> {
        self.preview_tree(
            cwd,
            a.branch
                .as_deref()
                .ok_or_else(|| Error::InvalidState("缺少分支".into()))?,
            paths,
            false,
        )
        .await
    }

    async fn preview_tree(
        &self,
        cwd: &Path,
        branch: &str,
        paths: &[String],
        meta: bool,
    ) -> Result<Value> {
        use sha2::{Digest, Sha256};
        if branch != git::current_branch(cwd).await? {
            return Err(Error::InvalidState("工作树分支已变化".into()));
        }
        let head = git::run_ok(cwd, &["rev-parse", "HEAD"])
            .await?
            .trim()
            .to_owned();
        let raw = git::run_ok(
            cwd,
            &[
                "status",
                "--porcelain=v1",
                "--no-renames",
                "-z",
                "--untracked-files=all",
            ],
        )
        .await?;
        let mut files = worktree_files(&raw)?;
        if meta {
            files.retain(|f| {
                f["path"].as_str().is_some_and(|path| {
                    !path
                        .split('/')
                        .next()
                        .is_some_and(|first| first.eq_ignore_ascii_case("memory"))
                })
            });
        }
        let all: Vec<String> = files
            .iter()
            .filter_map(|f| f["path"].as_str().map(String::from))
            .collect();
        let selected = if paths.is_empty() { &all[..] } else { paths };
        if selected.is_empty() {
            return Ok(empty_preview(&head));
        }
        if files.iter().any(|f| {
            matches!(f["index"].as_str(), Some("U"))
                || matches!(f["worktree"].as_str(), Some("U"))
                || f["index"] == "A" && f["worktree"] == "A"
                || f["index"] == "D" && f["worktree"] == "D"
        }) {
            return Err(Error::InvalidState("请先解决工作树中的 Git 冲突".into()));
        }
        for path in selected {
            if !files.iter().any(|file| file["path"] == path.as_str()) {
                return Err(Error::InvalidParams(format!(
                    "该路径没有可提交的改动：{path}"
                )));
            }
        }
        use crate::workspace::worktree;
        let (tree, selected) = if meta {
            let tree = worktree::capture_tree(cwd, &self.index_scratch(), &head, selected).await?;
            (tree, selected.to_vec())
        } else {
            let (tree, excluded) =
                worktree::capture_text_tree(cwd, &self.index_scratch(), &head, selected).await?;
            if let Some(path) = paths.iter().find(|path| excluded.contains(*path)) {
                return Err(Error::InvalidParams(format!(
                    "成员工作树提交已排除非文本文件：{path}"
                )));
            }
            files.retain(|f| {
                f["path"]
                    .as_str()
                    .is_some_and(|path| !excluded.contains(path))
            });
            let selected: Vec<_> = selected
                .iter()
                .filter(|path| !excluded.contains(*path))
                .cloned()
                .collect();
            if selected.is_empty() {
                return Ok(empty_preview(&head));
            }
            (tree, selected)
        };
        let diff = git::run_ok(
            cwd,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--binary",
                &head,
                &tree,
                "--",
            ],
        )
        .await?;
        let preview = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&(
                branch, &head, &tree, &selected, &files
            ))?)
        );
        Ok(
            json!({"head":head,"tree":tree,"paths":selected,"files":files,"diff":diff,"preview":preview}),
        )
    }

    pub async fn worktree_changes(&self, caller: Caller, p: WorktreeSelection) -> Result<Value> {
        Self::require_me(&caller)?;
        let (a, _, cwd) = self.worktree_target(&p.assignment)?;
        self.worktree_view(&a, &cwd, &p.paths).await
    }

    pub async fn commit_worktree(&self, caller: Caller, p: CommitWorktree) -> Result<Value> {
        Self::require_me(&caller)?;
        if p.paths.is_empty() || p.message.trim().is_empty() {
            return Err(Error::InvalidParams("请选择文件并填写提交信息".into()));
        }
        let _schedule = self.scheduling.lock().await;
        let _launch = self.launching.lock().await;
        let (a, task, cwd) = self.worktree_target(&p.assignment)?;
        let existing: Option<String> = {
            self.store.conn().query_row("SELECT json_extract(data,'$.commit') FROM events WHERE task_id=? AND kind='worktree_committed'
                AND json_extract(data,'$.preview')=? AND json_extract(data,'$.branch')=?",
                params![id(task.id.as_str(),"t_")?,p.preview,a.branch], |r| r.get(0)).optional()?
        };
        if let Some(commit) = existing {
            return Ok(json!({"commit":commit}));
        }
        let sessions = self
            .router
            .list_sessions(None, Some(&task.id))?
            .into_iter()
            .filter(|s| s.cwd == cwd)
            .map(|s| self.router.operation(&s.id))
            .collect::<Vec<_>>();
        let mut operations = Vec::with_capacity(sessions.len());
        for session in &sessions {
            operations.push(session.lock().await);
        }
        if self
            .router
            .list_sessions(None, Some(&task.id))?
            .iter()
            .any(|s| s.cwd == cwd && s.turn != crate::router::TurnState::Idle)
            || self.task_assignments(&task.id)?.iter().any(|b| {
                b.member == a.member
                    && (matches!(
                        b.state,
                        AS::Running | AS::Waiting | AS::Blocked | AS::Interrupted
                    ) || b.state == AS::Queued
                        && (b.session.is_some() || self.worktree_setup_active(&b.id)))
            })
        {
            return Err(Error::InvalidState("成员工作树仍在使用".into()));
        }
        if self.store.conn().query_row(
            "SELECT merging FROM task_boards WHERE task_id=?",
            [id(task.id.as_str(), "t_")?],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::InvalidState("任务正在合并".into()));
        }
        let view = self.worktree_view(&a, &cwd, &p.paths).await?;
        if view["preview"] != p.preview || view["diff"].as_str().is_none_or(str::is_empty) {
            return Err(Error::InvalidState("改动已变化或为空，请重新预览".into()));
        }
        let head = view["head"]
            .as_str()
            .ok_or_else(|| Error::InvalidState("缺少分支头".into()))?;
        let tree = view["tree"]
            .as_str()
            .ok_or_else(|| Error::InvalidState("缺少源码树".into()))?;
        let mut data = json!({"assignment":a.id,"task":task.id,"branch":a.branch,"head":head,"tree":tree,"paths":p.paths,
            "message":p.message,"preview":p.preview});
        let unresolved: bool = self.store.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM intents WHERE kind='worktree_commit'
            AND json_extract(data,'$.branch')=?)",
            [&a.branch],
            |r| r.get(0),
        )?;
        if unresolved {
            return Err(Error::InvalidState("上次手动提交结果待核对".into()));
        }
        let intent = self.intent("worktree_commit", data.clone())?;
        let branch = a
            .branch
            .as_deref()
            .ok_or_else(|| Error::InvalidState("缺少分支".into()))?;
        let commit = match crate::workspace::worktree::commit_tree(
            &cwd,
            branch,
            head,
            tree,
            p.message.trim(),
        )
        .await
        {
            Ok(commit) => commit,
            Err(e) => {
                if git::run_ok(&cwd, &["rev-parse", "HEAD"])
                    .await
                    .is_ok_and(|current| current.trim() == head)
                {
                    self.intent_done(intent)?;
                }
                return Err(e);
            }
        };
        let proof = git::run_ok(&cwd, &["show", "-s", "--format=%P %T", &commit]).await?;
        if proof.trim() != format!("{head} {tree}") {
            return Err(Error::InvalidState(format!(
                "已写入 {commit}，提交内容或父版本有变化，请核对"
            )));
        }
        crate::workspace::worktree::reset_committed_paths(&cwd, &p.paths)
            .await
            .map_err(|e| {
                Error::InvalidState(format!("已写入 {commit}，更新所选文件的索引失败：{e}"))
            })?;
        data["commit"] = json!(&commit);
        self.mutate(
            self.event(
                &caller,
                &task,
                Some(a.id.clone()),
                EK::WorktreeCommitted,
                data,
            ),
            |tx| {
                tx.execute(
                    "UPDATE assignments SET commit_sha=? WHERE id=?",
                    params![commit, id(a.id.as_str(), "a_")?],
                )?;
                tx.execute("DELETE FROM intents WHERE id=?", [intent])?;
                Ok(())
            },
        )?;
        Ok(json!({"commit":commit}))
    }
}

fn empty_preview(head: &str) -> Value {
    json!({"head":head,"paths":[],"files":[],"diff":"","preview":"","tree":""})
}

fn worktree_files(raw: &str) -> Result<Vec<Value>> {
    raw.split_terminator('\0')
        .map(|line| {
            let path = line
                .get(3..)
                .filter(|path| !path.is_empty() && !path.contains('\u{fffd}'))
                .ok_or_else(|| Error::InvalidState("存在无法表示的 Git 路径".into()))?;
            Ok(json!({"path":path,"index":line.get(..1),"worktree":line.get(1..2)}))
        })
        .collect()
}

impl Orchestrator {
    pub(super) async fn check_manual_commit(
        &self,
        task: &TaskInfo,
        intent: i64,
        data: &Value,
    ) -> Result<bool> {
        let aid: AssignmentId = serde_json::from_value(data["assignment"].clone())?;
        let (a, _, cwd) = self.worktree_target(&aid)?;
        let branch = git::current_branch(&cwd).await?;
        let tip = git::run_ok(&cwd, &["rev-parse", "HEAD"]).await?;
        if data["branch"] != branch {
            return Ok(false);
        }
        if data["head"] == tip.trim() {
            return Ok(true);
        }
        let metadata = git::run_ok(&cwd, &["log", "-1", "--format=%P%x00%T%x00%B"]).await?;
        let mut parts = metadata.splitn(3, '\0');
        let paths: Vec<String> = serde_json::from_value(data["paths"].clone())?;
        let mut index_diff = vec![
            "--literal-pathspecs",
            "diff",
            "--cached",
            "--quiet",
            "HEAD",
            "--",
        ];
        index_diff.extend(paths.iter().map(String::as_str));
        if data["head"] == parts.next().unwrap_or_default()
            && data["tree"] == parts.next().unwrap_or_default()
            && data["message"].as_str().map(str::trim) == parts.next().map(str::trim)
            && git::run(&cwd, &index_diff).await?.success
        {
            self.mutate(self.event(&Caller::System,task,Some(aid),EK::WorktreeCommitted,
                json!({"commit":tip.trim(),"preview":data["preview"],"branch":a.branch,"recovered":true})),|tx|{
                tx.execute("UPDATE assignments SET commit_sha=? WHERE id=?",params![tip.trim(),id(a.id.as_str(),"a_")?])?;
                tx.execute("DELETE FROM intents WHERE id=?",[intent])?;
                Ok(())
            })?;
            return Ok(true);
        }
        self.task_attention(
            task,
            AK::TaskWaiting,
            "手动提交结果待核对",
            json!({"assignment":a.id,"commit":tip.trim(),"manual_commit_intent":intent}),
            &[("ack", "已读")],
        )?;
        Ok(false)
    }
}

impl Orchestrator {
    /// 以工作树为单位，同一成员的多张卡只产生一份预览。
    pub async fn preview_all(&self, caller: Caller, p: TaskRef) -> Result<Value> {
        Self::require_me(&caller)?;
        let task = self.task_info(&p.task)?;
        let assignments = self.task_assignments(&task.id)?;
        let mut seen = std::collections::HashSet::new();
        let mut rows = Vec::new();
        for a in assignments.iter().rev().filter(|a| a.branch.is_some()) {
            if !seen.insert(&a.member) {
                continue;
            }
            let mut row = json!({"member":a.member,"assignment":a.id,"branch":a.branch});
            let busy = assignments.iter().any(|item| {
                item.member == a.member
                    && (!item.state.is_terminal()
                        && (item.state != AS::Queued
                            || item.session.is_some()
                            || self.worktree_setup_active(&item.id))
                        || item.session.as_ref().is_some_and(|s| {
                            self.router.turn_state(s) != crate::router::TurnState::Idle
                        }))
            });
            if busy {
                row["error"] = json!("工作树仍在使用，暂不提交");
            } else {
                match self
                    .worktree_changes(
                        caller.clone(),
                        WorktreeSelection {
                            assignment: a.id.clone(),
                            paths: vec![],
                        },
                    )
                    .await
                {
                    Ok(view) => {
                        if view["diff"] == "" {
                            continue;
                        }
                        let branch = a.branch.as_deref().unwrap_or_default();
                        let (last,sha):(i64,Option<String>)=self.store.conn().query_row(
                            "SELECT coalesce(max(seq),0),json_extract(data,'$.commit') FROM events WHERE task_id=? AND kind='worktree_committed' AND json_extract(data,'$.branch')=?",
                            params![id(task.id.as_str(),"t_")?,branch],|r|Ok((r.get(0)?,r.get(1)?)))?;
                        let expected = match sha {
                            Some(s) => s,
                            None => self.base(&task, crate::config::MANAGED_REPO)?.1,
                        };
                        row["external"] = json!(view["head"] != expected);
                        let summaries = {
                            let conn = self.store.conn();
                            let mut stmt=conn.prepare("SELECT DISTINCT a.id,coalesce(json_extract(a.report,'$.summary'),json_extract(a.params,'$.brief')) FROM assignments a JOIN events e ON e.assignment_id=a.id WHERE a.task_id=? AND a.member=? AND e.kind='assignment_reported' AND e.seq>? AND a.state='done' ORDER BY a.id")?;
                            stmt.query_map(
                                params![id(task.id.as_str(), "t_")?, a.member.as_str(), last],
                                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
                            )?
                            .collect::<rusqlite::Result<Vec<_>>>()?
                        };
                        let mut message = format!(
                            "{}: {} 的工作\n",
                            task.title.lines().next().unwrap_or_default(),
                            a.member
                        );
                        for (_, text) in &summaries {
                            message.push_str(&format!(
                                "\n- {}",
                                text.lines().next().unwrap_or_default()
                            ));
                        }
                        message.push_str(&format!("\n\nTask: {}\nMember: {}", task.id, a.member));
                        if !summaries.is_empty() {
                            message.push_str(&format!(
                                "\nAssignments: {}",
                                summaries
                                    .iter()
                                    .map(|(n, _)| format!("a_{n}"))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ));
                        }
                        row["message"] = json!(message);
                        row["view"] = view;
                    }
                    Err(e) => row["error"] = json!(e.to_string()),
                }
            }
            rows.push(row);
        }
        Ok(json!(rows))
    }

    pub async fn commit_all(&self, caller: Caller, p: CommitBatch) -> Result<Value> {
        Self::require_me(&caller)?;
        if p.items.is_empty() {
            return Err(Error::InvalidParams("请选择要提交的工作树".into()));
        }
        let mut members = std::collections::HashSet::new();
        for item in &p.items {
            let a = self.assignment_info(&item.assignment)?;
            if a.task != p.task || !members.insert(a.member) {
                return Err(Error::InvalidParams("工作树重复或不属于当前任务".into()));
            }
        }
        let mut rows = Vec::new();
        for item in p.items {
            let aid = item.assignment.clone();
            let mut row = self
                .commit_worktree(caller.clone(), item)
                .await
                .unwrap_or_else(|e| json!({"error":e.to_string()}));
            row["assignment"] = json!(aid);
            rows.push(row);
        }
        Ok(json!(rows))
    }

    pub async fn meta_changes(&self, caller: Caller, p: MetaSelection) -> Result<Value> {
        Self::require_me(&caller)?;
        let branch = self
            .config
            .current()
            .team(&p.team)?
            .repo
            .meta_branch
            .clone();
        crate::workspace::managed::verify_meta(&self.dirs, &p.team, &branch)?;
        let mut view = self
            .preview_tree(&self.dirs.team_meta(&p.team), &branch, &p.paths, true)
            .await?;
        let groups = view["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|path| path.as_str()?.split('/').next())
            .map(|key| match key {
                "rules.md" => "rules",
                "skills" => "skills",
                _ => "resources",
            })
            .collect::<std::collections::BTreeSet<_>>();
        view["message"] = json!(format!(
            "Update project {}",
            groups.into_iter().collect::<Vec<_>>().join(", ")
        ));
        view["branch"] = json!(branch);
        Ok(view)
    }

    pub async fn commit_meta(&self, caller: Caller, p: CommitMeta) -> Result<Value> {
        Self::require_me(&caller)?;
        if p.paths.is_empty() || p.message.trim().is_empty() || p.preview.is_empty() {
            return Err(Error::InvalidParams("请选择资料文件并填写提交信息".into()));
        }
        let _guard = self.memory_decisions.lock().await;
        let existing:Option<String>=self.store.conn().query_row("SELECT json_extract(data,'$.commit') FROM events WHERE kind='meta_committed' AND team=? AND json_extract(data,'$.preview')=? LIMIT 1",params![p.team.as_str(),p.preview],|r|r.get(0)).optional()?;
        if let Some(commit) = existing {
            return Ok(json!({"commit":commit}));
        }
        let view = self
            .meta_changes(
                caller.clone(),
                MetaSelection {
                    team: p.team.clone(),
                    paths: p.paths.clone(),
                },
            )
            .await?;
        if view["preview"] != p.preview || view["diff"] == "" {
            return Err(Error::InvalidState("资料已变化或为空，请重新预览".into()));
        }
        let cwd = self.dirs.team_meta(&p.team);
        let field = |key: &str| {
            view[key]
                .as_str()
                .ok_or_else(|| Error::InvalidState("缺少预览信息".into()))
        };
        let commit = crate::workspace::worktree::commit_tree(
            &cwd,
            field("branch")?,
            field("head")?,
            field("tree")?,
            p.message.trim(),
        )
        .await?;
        let mut event =
            crate::store::events::BusinessEvent::new(EK::MetaCommitted, db::actor(&caller));
        event.team = Some(p.team);
        event.data =
            json!({"commit":commit,"paths":p.paths,"preview":p.preview,"branch":view["branch"]});
        self.mutate(event, |_| Ok(()))?;
        crate::workspace::worktree::reset_committed_paths(&cwd, &p.paths)
            .await
            .map_err(|e| Error::InvalidState(format!("已提交 {commit}，请核对索引：{e}")))?;
        Ok(json!({"commit":commit}))
    }
}
