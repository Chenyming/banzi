//! 用户明确预览、确认的任务、资料和项目工具提交。任务分支提交不写业务事件。
use super::{db::id, *};
use crate::{
    Error,
    paths::task_branch,
    records::redact,
    store::events::EventKind as EK,
    workspace::{git, worktree},
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Copy, Clone)]
enum Scope<'a> {
    Task(&'a TaskInfo),
    Meta,
    Tools,
}

fn worktree_files(raw: &str) -> Result<Vec<Value>> {
    let mut files = Vec::<Value>::new();
    let mut positions = std::collections::HashMap::new();
    for line in raw.split_terminator('\0') {
        let path = line
            .get(3..)
            .filter(|path| !path.is_empty() && !path.contains('\u{fffd}'))
            .ok_or_else(|| Error::InvalidState("存在无法表示的 Git 路径".into()))?;
        let index = line.get(..1);
        let worktree = line.get(1..2);
        // 暂存删除后重新创建同名文件，Git 会给出 D 和 ??（或 !!）两条。
        // 保留两个状态，按暂存区与工作区不一致处理，仍允许提交其余文件。
        if let Some(&position) = positions.get(path) {
            let file: &mut Value = &mut files[position];
            if file["index"] == "D" && matches!(index, Some("?" | "!")) {
                file["worktree"] = json!(index);
            } else if index == Some("D") && matches!(file["index"].as_str(), Some("?" | "!")) {
                file["worktree"] = file["index"].take();
                file["index"] = json!("D");
            } else {
                return Err(Error::InvalidState("Git 返回重复路径，请核对工作区".into()));
            }
        } else {
            positions.insert(path, files.len());
            files.push(json!({"path":path,"index":index,"worktree":worktree}));
        }
    }
    Ok(files)
}

pub(super) async fn changed_files(cwd: &Path, task: bool) -> Result<Vec<Value>> {
    let raw = git::run_ok(
        cwd,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "--no-renames",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
        ],
    )
    .await?;
    let mut files = worktree_files(&raw)?;
    // 用户全局忽略或遗留的 info/exclude 可能折叠整个 .banzi/。
    // 只补回系统入口和档案，其余忽略文件继续单列，绝不当作可清理的空树。
    let system = |name: &str| name == "AGENTS.md" || name.starts_with(".banzi/");
    if task
        && files
            .iter()
            .any(|f| f["index"] == "!" && f["path"].as_str().is_some_and(system))
    {
        files.retain(|f| f["index"] != "!" || !f["path"].as_str().is_some_and(system));
        let untracked = git::run_ok(
            cwd,
            &["ls-files", "--others", "-z", "--", "AGENTS.md", ".banzi/"],
        )
        .await?;
        for name in untracked.split_terminator('\0') {
            if name.contains('\u{fffd}') || !system(name) {
                return Err(Error::InvalidState("无法确认任务档案文件名".into()));
            }
            if !files.iter().any(|file| file["path"] == name) {
                files.push(json!({"path":name,"index":"?","worktree":"?"}));
            }
        }
    }
    Ok(files)
}

pub(super) async fn public_changes(repo: &Path) -> Result<Vec<Value>> {
    main_changes(repo, "public/").await
}

pub(super) async fn main_changes(repo: &Path, prefix: &str) -> Result<Vec<Value>> {
    let mut args = vec!["--no-optional-locks"];
    if prefix == "tools/" {
        // 工具执行权限也是预览的一部分，不能依赖用户全局的 core.fileMode 设置。
        args.extend(["-c", "core.fileMode=true"]);
    }
    args.extend([
        "status",
        "--porcelain=v1",
        "--no-renames",
        "-z",
        "--untracked-files=all",
        "--",
        prefix,
    ]);
    let raw = git::run_ok(repo, &args).await?;
    worktree_files(&raw)
}

pub(super) fn exclude_memory(files: &mut Vec<Value>) {
    files.retain(|f| {
        f["path"].as_str().is_some_and(|name| {
            !name
                .split('/')
                .next()
                .is_some_and(|first| first.eq_ignore_ascii_case("memory"))
        })
    });
}

impl Orchestrator {
    /// 概览仅需要数量，避免每次状态变化都扫描文件内容并生成预览对象。
    pub async fn worktree_status(&self, caller: Caller, task: TaskId) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        let task = self.task_info(&task)?;
        let root = worktree::verify_task(&self.dirs, &task.team, &task.id).await?;
        let files = changed_files(&root, true).await?;
        let ignored = files.iter().filter(|f| f["index"] == "!").count();
        Ok(json!({"cycle":task.cycle,"changed":files.len()-ignored,"ignored":ignored}))
    }

    fn index_scratch(&self) -> Result<PathBuf> {
        crate::workspace::access::owned_dir(
            &self.dirs,
            &self.dirs.data.join("tmp/worktree-index"),
            true,
        )
    }

    async fn preview_tree(
        &self,
        cwd: &Path,
        branch: &str,
        paths: &[String],
        scope: Scope<'_>,
        confirm: Option<(&str, &mut worktree::PendingIndex)>,
    ) -> Result<Value> {
        use crate::workspace::archive::digest;
        let task = match scope {
            Scope::Task(t) => Some(t),
            _ => None,
        };
        if branch != git::current_branch(cwd).await? {
            return Err(Error::InvalidState("工作树分支已变化".into()));
        }
        let head = git::run(cwd, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).await?;
        let head = if head.success {
            head.stdout.trim().to_owned()
        } else {
            if task.is_none()
                || git::run(
                    cwd,
                    &[
                        "show-ref",
                        "--verify",
                        "--quiet",
                        &format!("refs/heads/{branch}"),
                    ],
                )
                .await?
                .success
            {
                return Err(Error::InvalidState("无法核对分支 HEAD".into()));
            }
            String::new()
        };
        let mut files = match scope {
            Scope::Tools => main_changes(cwd, "tools/").await?,
            _ => changed_files(cwd, task.is_some()).await?,
        };
        if matches!(scope, Scope::Meta) {
            exclude_memory(&mut files);
        }
        let ignored = files
            .iter()
            .filter(|f| f["index"] == "!")
            .map(|f| f["path"].clone())
            .collect::<Vec<_>>();
        files.retain(|f| f["index"] != "!");
        let selected = if paths.is_empty() {
            files
                .iter()
                .filter_map(|f| f["path"].as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        } else {
            paths.to_owned()
        };
        if selected
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            != selected.len()
        {
            return Err(Error::InvalidParams("所选路径重复".into()));
        }
        if files.iter().any(|f| {
            f["index"] == "U"
                || f["worktree"] == "U"
                || f["index"] == "A" && f["worktree"] == "A"
                || f["index"] == "D" && f["worktree"] == "D"
        }) {
            return Err(Error::InvalidState("请先解决工作树中的 Git 冲突".into()));
        }
        let mut view = json!({"branch":branch,"head":head,"unborn":head.is_empty(),"files":files,"ignored":ignored,
            "paths":selected,"preview":"","tree":"","diff":"","truncated":false});
        if selected.is_empty() {
            return Ok(view);
        }
        for name in &selected {
            let f = files
                .iter()
                .find(|f| f["path"] == name.as_str())
                .ok_or_else(|| Error::InvalidParams(format!("该路径没有可提交的改动：{name}")))?;
            if f["index"] != " " && f["index"] != "?" && f["worktree"] != " "
                || f["index"] == "D" && cwd.join(name).symlink_metadata().is_ok()
            {
                view["blocked"] = json!(format!(
                    "{name} 的暂存区与工作区内容不同，请先核对或取消选择"
                ));
                return Ok(view);
            }
        }
        let captured = match worktree::capture(cwd, &self.index_scratch()?, &head, &selected).await
        {
            Ok(captured) => captured,
            Err(Error::Denied(reason)) if confirm.is_none() => {
                view["blocked"] = json!(reason);
                return Ok(view);
            }
            Err(error) => return Err(error),
        };
        let preview = digest(&serde_json::to_vec(&(
            task.map(|t| (&t.id, t.cycle)),
            matches!(scope, Scope::Tools),
            branch,
            &head,
            &captured.tree,
            &selected,
        ))?);
        if let Some((expected, index)) = confirm {
            if expected != preview || captured.diff.is_empty() {
                return Err(Error::InvalidState(
                    "所选文件或工作树已变化，请重新预览".into(),
                ));
            }
            captured.install(cwd, &head, index).await?;
        }
        view["tree"] = json!(captured.tree);
        view["preview"] = json!(preview);
        view["diff"] = json!(captured.diff);
        view["truncated"] = json!(captured.truncated);
        Ok(view)
    }

    async fn task_view(&self, task: &TaskInfo, paths: &[String]) -> Result<Value> {
        let root = worktree::verify_task(&self.dirs, &task.team, &task.id).await?;
        let mut view = self
            .preview_tree(
                &root,
                &task_branch(&task.id),
                paths,
                Scope::Task(task),
                None,
            )
            .await?;
        view["cycle"] = json!(task.cycle);
        view["task"] = json!(task.id);
        view["archive"] = json!(task.archive);
        let publications=self.store.conn().prepare(
            "SELECT data FROM events WHERE task_id=? AND kind='outcome_published' ORDER BY seq DESC LIMIT 30")?
            .query_map([id(task.id.as_str(),"t_")?],|r|r.get::<_,String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        view["publications"] = Value::Array(
            publications
                .iter()
                .map(|s| serde_json::from_str(s))
                .collect::<serde_json::Result<_>>()?,
        );
        let public = crate::workspace::access::check_public(&self.dirs, &task.team);
        if public.is_ok() {
            view["public_changes"] = json!(public_changes(&self.dirs.team_repo(&task.team)).await?);
        } else {
            view["public_error"] = json!("请核对公共资料目录");
        }
        if view["head"] != "" {
            let log = git::run_ok(
                &root,
                &["log", "-30", "--format=%H%x00%cI%x00%s", "HEAD", "--"],
            )
            .await?;
            view["history"]=json!(log.lines().filter_map(|line|{
                let mut fields=line.splitn(3,'\0');
                let (oid,ts,message)=(fields.next()?,fields.next()?,fields.next()?);
                Some(json!({"commit":oid,"time":ts,"message":if redact::sensitive(message){redact::MASK}else{message}}))
            }).collect::<Vec<_>>());
        } else {
            view["history"] = json!([]);
        }
        Ok(view)
    }

    pub async fn worktree_changes(&self, caller: Caller, p: WorktreeSelection) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        self.task_view(&self.task_info(&p.task)?, &p.paths).await
    }

    pub async fn commit_worktree(&self, caller: Caller, p: CommitWorktree) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        let task = self.task_info(&p.task)?;
        task.check_cycle(p.expected_cycle)?;
        let tid = id(task.id.as_str(), "t_")?;
        if p.paths.is_empty()
            || p.preview.is_empty()
            || p.message.trim().is_empty()
            || redact::sensitive(&p.message)
        {
            return Err(Error::InvalidParams(
                "请选择预览过的文件并填写不含疑似凭据的提交信息".into(),
            ));
        }
        let paths = serde_json::to_string(&p.paths)?;
        let existing:Option<(String,String,String)>=self.store.conn().query_row(
            "SELECT oid,paths,message FROM task_commits WHERE task_id=? AND cycle=? AND preview=?",
            params![tid,p.expected_cycle,p.preview],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((commit, saved, message)) = existing {
            if saved != paths || message != p.message.trim() {
                return Err(Error::InvalidParams("已使用的预览与请求不一致".into()));
            }
            return Ok(json!({"commit":commit}));
        }
        self.verify_archive(&task)?;
        let cwd = worktree::verify_task(&self.dirs, &task.team, &task.id).await?;
        let mut index = worktree::PendingIndex::lock(&self.dirs, &task.team, &cwd).await?;
        let view = self
            .preview_tree(
                &cwd,
                &task_branch(&task.id),
                &p.paths,
                Scope::Task(&task),
                Some((&p.preview, &mut index)),
            )
            .await?;
        if view["preview"] != p.preview || view["diff"] == "" {
            return Err(Error::InvalidState("文件或工作树已变化，请重新预览".into()));
        }
        let field = |key: &str| {
            view[key]
                .as_str()
                .ok_or_else(|| Error::InvalidState("缺少预览信息".into()))
        };
        let root = worktree::verify_task(&self.dirs, &task.team, &task.id).await?;
        let commit = worktree::commit_tree(
            &root,
            field("branch")?,
            field("head")?,
            field("tree")?,
            p.message.trim(),
        )
        .await?;
        let recorded = self.store.conn().execute("INSERT INTO task_commits(task_id,cycle,preview,paths,message,oid,created_at) VALUES(?,?,?,?,?,?,?)",
            params![tid,p.expected_cycle,p.preview,paths,p.message.trim(),commit,chrono::Utc::now().to_rfc3339()])
            .map_err(|e|Error::InvalidState(format!("已提交 {commit}，请核对本机记录：{e}")));
        index.publish(&commit)?;
        recorded?;
        Ok(json!({"commit":commit}))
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
            .preview_tree(
                &self.dirs.team_meta(&p.team),
                &branch,
                &p.paths,
                Scope::Meta,
                None,
            )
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

    pub async fn tool_changes(&self, caller: Caller, p: MetaSelection) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        let (cwd, branch) = self.project_tree(&p.team, Scope::Tools).await?;
        let mut view = self
            .preview_tree(&cwd, &branch, &p.paths, Scope::Tools, None)
            .await?;
        view["message"] = json!("Update project tools");
        Ok(view)
    }

    pub async fn commit_tools(&self, caller: Caller, p: CommitMeta) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        self.commit_project(caller, p, Scope::Tools).await
    }

    pub async fn commit_meta(&self, caller: Caller, p: CommitMeta) -> Result<Value> {
        Self::require_me(&caller)?;
        let _guard = self.memory_decisions.lock().await;
        self.commit_project(caller, p, Scope::Meta).await
    }

    async fn project_tree(&self, team: &TeamId, scope: Scope<'_>) -> Result<(PathBuf, String)> {
        let cfg = self.config.current();
        let project = cfg.team(team)?;
        if matches!(scope, Scope::Tools) {
            self.with_project_tools(team, |dirs, id| {
                crate::workspace::programs::checked_root(dirs, id)
            })
            .await?;
            Ok((self.dirs.team_repo(team), project.repo.branch.clone()))
        } else {
            crate::workspace::managed::verify_meta(&self.dirs, team, &project.repo.meta_branch)?;
            Ok((self.dirs.team_meta(team), project.repo.meta_branch.clone()))
        }
    }

    async fn commit_project(
        &self,
        caller: Caller,
        p: CommitMeta,
        scope: Scope<'_>,
    ) -> Result<Value> {
        let kind = if matches!(scope, Scope::Tools) {
            EK::ToolsCommitted
        } else {
            EK::MetaCommitted
        };
        if redact::sensitive(&p.message)
            || p.paths.is_empty()
            || p.message.trim().is_empty()
            || p.preview.is_empty()
        {
            return Err(Error::InvalidParams("请选择项目文件并填写提交信息".into()));
        }
        let saved:Option<String>=self.store.conn().query_row("SELECT data FROM events WHERE kind=? AND team=? AND json_extract(data,'$.preview')=? LIMIT 1",params![kind.as_str(),p.team.as_str(),p.preview],|r|r.get(0)).optional()?;
        if let Some(saved) = saved {
            let event: Value = serde_json::from_str(&saved)?;
            if event["paths"] != json!(p.paths) {
                return Err(Error::InvalidParams("预览与所选路径不一致".into()));
            }
            return Ok(json!({"commit":event["commit"]}));
        }
        let (cwd, branch) = self.project_tree(&p.team, scope).await?;
        let mut index = worktree::PendingIndex::lock(&self.dirs, &p.team, &cwd).await?;
        let view = self
            .preview_tree(
                &cwd,
                &branch,
                &p.paths,
                scope,
                Some((&p.preview, &mut index)),
            )
            .await?;
        if view["preview"] != p.preview || view["diff"] == "" {
            return Err(Error::InvalidState(
                "所选文件已变化或为空，请重新预览".into(),
            ));
        }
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
        let mut event = crate::store::events::BusinessEvent::new(kind, db::actor(&caller));
        event.team = Some(p.team);
        event.data =
            json!({"commit":commit,"paths":p.paths,"preview":p.preview,"branch":view["branch"]});
        let recorded = self.mutate(event, |_| Ok(()));
        index.publish(&commit)?;
        recorded
            .map_err(|e| Error::InvalidState(format!("已提交 {commit}，请核对本机记录：{e}")))?;
        Ok(json!({"commit":commit}))
    }
}
