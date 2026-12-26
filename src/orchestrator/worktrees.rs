//! 只读项目总览。路径来自配置和任务登记，逐行核对，绝不修复或准备工作树。
use super::{Caller, Orchestrator, TaskId, TeamId, commit};
use crate::{
    config::TeamConfig,
    error::{Error, Result},
    paths::task_branch,
    workspace::{access, git, managed, programs, worktree},
};
use futures_util::{StreamExt, stream};
use rusqlite::params;
use serde_json::{Value, json};

enum Tree {
    Main,
    Meta,
    Task(TaskId, String, String),
}

impl Orchestrator {
    /// 阻塞文件读写与 Git 归属核对在工作线程执行。调用方按需持有工作区锁。
    pub(super) async fn with_project_tools<T: Send + 'static>(
        &self,
        id: &TeamId,
        operation: impl FnOnce(&crate::paths::Dirs, &TeamId) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let dirs = self.dirs.clone();
        let team = self.config.current().team(id)?.clone();
        let id = id.clone();
        tokio::task::spawn_blocking(move || {
            managed::verify_main(&dirs, &team)?;
            operation(&dirs, &id)
        })
        .await
        .map_err(anyhow::Error::from)?
    }

    pub async fn team_tools(&self, caller: Caller, team: TeamId) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        self.with_project_tools(&team, programs::list).await
    }
    pub async fn team_tool_read(
        &self,
        caller: Caller,
        team: TeamId,
        path: String,
    ) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        self.with_project_tools(&team, move |dirs, id| programs::read(dirs, id, &path))
            .await
    }
    pub async fn team_tool_write(&self, caller: Caller, req: programs::WriteTool) -> Result<Value> {
        Self::require_me(&caller)?;
        let _workspace = self.workspace_ops.lock().await;
        self.with_project_tools(&req.team.clone(), move |dirs, _| programs::write(dirs, req))
            .await
    }

    pub async fn team_worktrees(
        &self,
        caller: Caller,
        team: TeamId,
        limit: u32,
        before: Option<i64>,
    ) -> Result<Value> {
        Self::require_me(&caller)?;
        if !(1..=500).contains(&limit) || before.is_some_and(|id| id <= 0) {
            return Err(Error::InvalidParams("工作树分页范围无效".into()));
        }
        let config = self.config.current();
        let project = config.team(&team)?;
        let mut rows = Vec::new();
        if before.is_none() {
            rows.extend([Tree::Main, Tree::Meta]);
        }
        let mut result = json!({"team":team});
        {
            let conn = self.store.conn();
            let mut query = conn.prepare(
                "SELECT id,title,state FROM tasks WHERE team=? AND id<=? ORDER BY id DESC LIMIT ?",
            )?;
            let mut tasks = query.query(params![
                team.as_str(),
                before.map_or(i64::MAX, |id| id - 1),
                limit + 1
            ])?;
            while let Some(row) = tasks.next()? {
                rows.push(Tree::Task(
                    TaskId::from_seq(row.get(0)?),
                    row.get(1)?,
                    row.get(2)?,
                ));
            }
            if rows.len() > limit as usize + if before.is_none() { 2 } else { 0 } {
                rows.pop();
                if let Some(Tree::Task(id, ..)) = rows.last() {
                    result["next_before"] = json!(id);
                }
            }
        }
        // 限制并行 Git 进程数，同时保留任务分页顺序。
        let items = stream::iter(
            rows.into_iter()
                .map(|row| self.tree_summary(&team, project, row)),
        )
        .buffered(4)
        .collect::<Vec<_>>()
        .await;
        if !std::sync::Arc::ptr_eq(project, self.config.current().team(&team)?) {
            return Err(Error::InvalidState("项目配置已更新，请刷新工作树".into()));
        }
        result["items"] = Value::Array(items);
        Ok(result)
    }

    async fn tree_summary(&self, team: &TeamId, project: &TeamConfig, tree: Tree) -> Value {
        let dirs = &self.dirs;
        let (mut row, path, branch) = match &tree {
            Tree::Main => (
                json!({"kind":"main"}),
                dirs.team_repo(team),
                project.repo.branch.clone(),
            ),
            Tree::Meta => (
                json!({"kind":"meta"}),
                dirs.team_meta(team),
                project.repo.meta_branch.clone(),
            ),
            Tree::Task(task, title, status) => (
                json!({"kind":"task","task":task,"title":title,"status":status}),
                dirs.task(team, task),
                task_branch(task),
            ),
        };
        let error = |code: &str, message: &str| json!({"code":code,"message":message});
        if path
            .symlink_metadata()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            row["error"] = error("worktree_missing", "登记的工作树不存在");
            return row;
        }
        let owned = match &tree {
            Tree::Main => managed::verify_main(dirs, project),
            Tree::Meta => managed::verify_meta(dirs, team, &branch),
            Tree::Task(task, ..) => worktree::verify_task(dirs, team, task).await.map(|_| ()),
        };
        if owned.is_err() {
            row["error"] = error("worktree_mismatch", "工作树路径、仓库归属或分支与登记不符");
            return row;
        }
        row["path"] = json!(path.canonicalize().unwrap_or_else(|_| path.clone()));
        row["branch"] = json!(branch);
        let status_failed = error("status_failed", "无法读取工作树状态");
        match git::branch_commit(&path, &branch).await {
            Ok(Some((head, time))) => {
                row["head"] = json!(head);
                row["committed_at"] = json!(time);
                row["unborn"] = json!(false);
            }
            Ok(None) => {
                row["head"] = json!("");
                row["unborn"] = json!(true);
            }
            Err(_) => {
                row["error"] = status_failed;
                return row;
            }
        }
        let files = match tree {
            Tree::Main => {
                let tools = async {
                    let root = programs::checked_root(dirs, team)?;
                    let count = commit::main_changes(&path, "tools/").await?.len();
                    Ok::<_, Error>((root, count))
                }
                .await;
                match tools {
                    Ok((root, count)) => {
                        row["tools_path"] = json!(root);
                        row["tools_changed"] = json!(count)
                    }
                    Err(e) => row["tools_error"] = json!(e.to_string()),
                }
                if access::check_public(dirs, team).is_err() {
                    row["error"] = error("public_missing", "公共资料目录缺失或不安全");
                    return row;
                }
                commit::public_changes(&path).await
            }
            Tree::Meta => commit::changed_files(&path, false).await.map(|mut files| {
                commit::exclude_memory(&mut files);
                files
            }),
            Tree::Task(..) => commit::changed_files(&path, true).await,
        };
        match files {
            Ok(files) => row["changed"] = json!(files.iter().filter(|f| f["index"] != "!").count()),
            Err(_) => row["error"] = status_failed,
        }
        row
    }
}
