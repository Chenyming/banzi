//! 调 git 的唯一出口。用命令行 git,不引入 libgit2:要和我手动执行的行为完全一致
//! (hooks、submodule、worktree 元数据)。

use crate::error::{Error, Result};
use std::path::Path;
use tokio::process::Command;

#[derive(Debug)]
pub struct GitOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// 运行 `git -C <dir> <args…>`,不把非零退出当错误(合并冲突这类情况要调用方自己判断)。
pub async fn run(dir: &Path, args: &[&str]) -> Result<GitOutput> {
    let output = Command::new("git")
        .kill_on_drop(true)
        .arg("-C")
        .arg(dir)
        .args(args)
        // 不读我的交互式配置,不弹编辑器、不问凭据。
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .output()
        .await?;
    Ok(GitOutput {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// 同 [`run`],非零退出转成错误。
pub async fn run_ok(dir: &Path, args: &[&str]) -> Result<String> {
    let output = run(dir, args).await?;
    if output.success {
        Ok(output.stdout)
    } else {
        Err(Error::Other(anyhow::anyhow!(
            "git {} 失败:{}",
            args.join(" "),
            output.stderr.trim()
        )))
    }
}

/// 路径当前检出的分支;任务创建时记录为基准分支,整个任务固定不变(方案 5.3)。
pub async fn current_branch(repo: &Path) -> Result<String> {
    Ok(run_ok(repo, &["rev-parse", "--abbrev-ref", "HEAD"])
        .await?
        .trim()
        .to_owned())
}

pub async fn is_clean(repo: &Path) -> Result<bool> {
    Ok(run_ok(repo, &["status", "--porcelain"])
        .await?
        .trim()
        .is_empty())
}

/// 检查点专用环境覆盖,仍由本模块集中执行 Git。
pub async fn run_env(dir: &Path, args: &[&str], env: &[(String, String)]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .envs(env.iter().cloned())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .kill_on_drop(true)
        .output()
        .await?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(Error::Other(anyhow::anyhow!(
            "Git 检查点失败:{}",
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

/// 启动和手动重载配置时使用的同步 Git 调用。
fn sync_output(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    Ok(std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .output()?)
}

/// Git 布尔查询约定退出码 0 为是，1 为否。
pub(super) fn query(dir: &Path, args: &[&str]) -> Result<bool> {
    let out = sync_output(dir, args)?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(Error::Config(
            String::from_utf8_lossy(&out.stderr).trim().to_owned(),
        )),
    }
}

pub(super) fn sync(dir: &Path, args: &[&str]) -> Result<String> {
    let output = sync_output(dir, args)?;
    if !output.status.success() {
        return Err(Error::Config(format!(
            "Git 命令失败：{}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
