//! 调 git 的唯一出口。用命令行 git,不引入 libgit2:要和我手动执行的行为完全一致
//! (hooks、submodule、worktree 元数据)。

use crate::error::{Error, Result};
use std::collections::HashSet;
use std::path::Path;
use std::process::{Output, Stdio};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;

#[derive(Debug)]
pub struct GitOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// 运行 `git -C <dir> <args…>`,不把非零退出当错误(合并冲突这类情况要调用方自己判断)。
pub async fn run(dir: &Path, args: &[&str]) -> Result<GitOutput> {
    let output = command(dir, args).output().await?;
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

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .kill_on_drop(true);
    cmd
}

/// 比较工作目录里的两份审核快照。git diff --no-index 用退出码 1 表示存在差异。
pub(crate) async fn review_diff(dir: &Path, limit: usize) -> Result<(String, bool)> {
    let mut child = command(
        dir,
        &[
            "diff",
            "--no-index",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-prefix",
            "--",
            "before",
            "after",
        ],
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::InvalidState("无法读取 Git 差异".into()))?;
    let mut bytes = Vec::new();
    stdout
        .take((limit as u64).saturating_add(4))
        .read_to_end(&mut bytes)
        .await?;
    let truncated = bytes.len() > limit;
    if truncated {
        child.kill().await?;
    } else if !matches!(child.wait().await?.code(), Some(0 | 1)) {
        return Err(Error::InvalidState("Git 无法比较技能包".into()));
    }
    Ok(diff_preview(&bytes, limit))
}

// 读取时为跨界字符多留一个码点，在解码后按完整字符截断，非法字节的替换也计入上限。
fn diff_preview(bytes: &[u8], limit: usize) -> (String, bool) {
    let text = String::from_utf8_lossy(bytes);
    let end = text.floor_char_boundary(limit);
    (text[..end].to_owned(), end < text.len())
}

/// 用环境变量指定独立的 Git 索引。
pub async fn run_env(dir: &Path, args: &[&str], env: &[(String, String)]) -> Result<String> {
    let output = command(dir, args)
        .envs(env.iter().cloned())
        .output()
        .await?;
    env_output(output)
}

pub(super) async fn update_index(
    dir: &Path,
    env: &[(String, String)],
    entries: &[u8],
) -> Result<()> {
    let mut child = command(dir, &["update-index", "-z", "--index-info"])
        .envs(env.iter().cloned())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or_else(missing_pipe)?;
    let (write, output) = tokio::join!(
        async move { stdin.write_all(entries).await },
        child.wait_with_output()
    );
    env_output(output?)?;
    write?;
    Ok(())
}

fn env_output(output: Output) -> Result<String> {
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(Error::Other(anyhow::anyhow!(
            "Git 检查点失败:{}",
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

fn missing_pipe() -> Error {
    Error::InvalidState("缺少 Git 进程管道".into())
}

/// 读取 Git 实际暂存的内容。逐个请求对象，以固定大小的缓冲区检查整个 blob。
pub(super) async fn non_text_blobs<'a>(
    dir: &Path,
    objects: HashSet<&'a str>,
) -> Result<HashSet<&'a str>> {
    let mut excluded = HashSet::new();
    if objects.is_empty() {
        return Ok(excluded);
    }
    let mut child = command(dir, &["--no-replace-objects", "cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or_else(missing_pipe)?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or_else(missing_pipe)?);
    let invalid = || Error::InvalidState("无法读取 Git blob 内容".into());
    let mut header = String::new();
    for oid in objects {
        stdin.write_all(oid.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        header.clear();
        stdout.read_line(&mut header).await?;
        let size = header
            .trim_end()
            .strip_prefix(oid)
            .and_then(|rest| rest.strip_prefix(" blob "))
            .and_then(|size| size.parse::<u64>().ok())
            .ok_or_else(invalid)?;
        if !blob_is_text(&mut stdout, size).await? {
            excluded.insert(oid);
        }
        if stdout.read_u8().await? != b'\n' {
            return Err(invalid());
        }
    }
    drop(stdin);
    if !child.wait().await?.success() {
        return Err(invalid());
    }
    Ok(excluded)
}

async fn blob_is_text(reader: &mut (impl AsyncRead + Unpin), mut size: u64) -> Result<bool> {
    let mut buf = [0; 8192];
    let mut tail = 0;
    let mut text = true;
    while size > 0 {
        let len = size.min((buf.len() - tail) as u64) as usize;
        reader.read_exact(&mut buf[tail..tail + len]).await?;
        size -= len as u64;
        if text {
            match text_tail(&buf[..tail + len]) {
                Some(valid) => {
                    buf.copy_within(valid..tail + len, 0);
                    tail = tail + len - valid;
                }
                None => {
                    text = false;
                    tail = 0;
                }
            }
        }
    }
    Ok(text && tail == 0)
}

/// 返回完整文本的字节数。尾部不完整的 UTF-8 字符留到下一次读取。
fn text_tail(bytes: &[u8]) -> Option<usize> {
    if bytes
        .iter()
        .any(|b| b.is_ascii_control() && !matches!(b, b'\t' | b'\n' | b'\r' | b'\x0b' | b'\x0c'))
    {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s.len()),
        Err(e) if e.error_len().is_none() => Some(e.valid_up_to()),
        Err(_) => None,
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

#[cfg(test)]
mod tests {
    use super::diff_preview;

    #[test]
    fn preview_ends_on_a_character_boundary() {
        let text = "abc中🙂";
        for limit in 0..=text.len() {
            let read = &text.as_bytes()[..text.len().min(limit + 4)];
            let (preview, truncated) = diff_preview(read, limit);
            assert_eq!(preview, &text[..text.floor_char_boundary(limit)]);
            assert_eq!(truncated, limit < text.len());
        }
        assert_eq!(diff_preview(b"a\xffb", 4), ("a�".into(), true));
        assert_eq!(diff_preview(b"abc", 3), ("abc".into(), false));
    }
}
