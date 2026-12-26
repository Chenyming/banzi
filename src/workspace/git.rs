//! 调 git 的唯一出口。用命令行 git,不引入 libgit2:要和我手动执行的行为完全一致
//! (hooks、submodule、worktree 元数据)。

use crate::error::{Error, Result};
use std::path::Path;
use std::process::{Output, Stdio};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

#[derive(Debug)]
pub struct GitOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// 在 `dir` 中执行 `git <args…>`,不把非零退出当错误(合并冲突这类情况要调用方自己判断)。
pub async fn run(dir: &Path, args: &[&str]) -> Result<GitOutput> {
    let output = command(dir, args).output().await?;
    Ok(GitOutput {
        success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

/// 只在已确认符号分支且引用确实不存在时报告尚无提交。
pub(crate) async fn branch_commit(dir: &Path, branch: &str) -> Result<Option<(String, String)>> {
    let reference = format!("refs/heads/{branch}");
    let out = command(dir, &["show-ref", "--verify", "--quiet", &reference])
        .output()
        .await?;
    if out.status.code() == Some(1) && out.stderr.is_empty() {
        return Ok(None);
    }
    if !out.status.success() {
        return Err(Error::InvalidState("无法核对分支引用".into()));
    }
    let raw = read_utf8(
        dir,
        &[
            "log",
            "-1",
            "--no-show-signature",
            "--format=%H %cI",
            &reference,
            "--",
        ],
    )
    .await?;
    let (head, date) = raw
        .trim()
        .split_once(' ')
        .ok_or_else(|| Error::InvalidState("无法读取提交信息".into()))?;
    Ok(Some((head.into(), date.into())))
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

/// 记忆正文与文件名参与逐字节版本核对，不能用替代字符掩盖 Git 对象的编码错误。
pub(crate) async fn read_utf8(dir: &Path, args: &[&str]) -> Result<String> {
    let output = command(dir, args).output().await?;
    if !output.status.success() {
        return Err(Error::InvalidState("无法读取 Git 对象".into()));
    }
    String::from_utf8(output.stdout)
        .map_err(|_| Error::InvalidState("Git 对象不是有效的 UTF-8 文本".into()))
}

/// 首次提交前也能取得符号分支名。
pub async fn current_branch(repo: &Path) -> Result<String> {
    Ok(run_ok(repo, &["symbolic-ref", "--short", "HEAD"])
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

/// 汇总差异看不到先加入再删除的内容。流式核查待推送的每一笔提交，避免把整段历史读入内存。
pub(crate) async fn sensitive_history(dir: &Path, range: &str) -> Result<bool> {
    let mut child = command(
        dir,
        &[
            "log",
            "--root",
            // 每行提交说明前留一个空格，和新增行一起检查，跳过远端已有的删除行。
            "--format=%w(0,1,1)%B",
            "--patch",
            "--diff-merges=first-parent",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--no-renames",
            "--output-indicator-new=+",
            "-U0",
            range,
            "--",
        ],
    )
    .env("LC_ALL", "C")
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .spawn()?;
    let out = child
        .stdout
        .take()
        .ok_or_else(|| Error::InvalidState("无法核对推送内容".into()))?;
    let mut reader = tokio::io::BufReader::new(out);
    let mut line = Vec::new();
    const MAX_LINE: usize = 1024 * 1024;
    let mut complete = true;
    loop {
        line.clear();
        let n = (&mut reader)
            .take(MAX_LINE as u64)
            .read_until(b'\n', &mut line)
            .await?;
        if n == 0 {
            break;
        }
        if (n == MAX_LINE && !line.ends_with(b"\n")) || line.starts_with(b"Binary files ") {
            complete = false;
        }
        if matches!(line.first(), Some(b'+' | b' '))
            && crate::records::redact::sensitive(&String::from_utf8_lossy(&line[1..]))
        {
            let _ = child.kill().await;
            return Ok(true);
        }
    }
    if !child.wait().await?.success() || !complete {
        return Err(Error::InvalidState("无法核对推送内容".into()));
    }
    Ok(false)
}

use crate::paths::isolated_git as isolated_command;

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::from(isolated_command(dir, args));
    cmd.kill_on_drop(true);
    cmd
}

/// 比较工作目录里的两份审核快照。git diff --no-index 用退出码 1 表示存在差异。
pub(crate) async fn review_diff(dir: &Path, limit: usize) -> Result<(String, bool)> {
    bounded_diff(
        command(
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
        ),
        limit,
        true,
    )
    .await
}

pub(super) async fn tree_diff(
    dir: &Path,
    before: &str,
    after: &str,
    env: &[(String, String)],
) -> Result<(String, bool)> {
    let mut cmd = command(
        dir,
        &[
            "diff",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            before,
            after,
            "--",
        ],
    );
    cmd.envs(env.iter().cloned());
    bounded_diff(cmd, 1024 * 1024, false).await
}

async fn bounded_diff(mut cmd: Command, limit: usize, no_index: bool) -> Result<(String, bool)> {
    let mut child = cmd.stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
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
    } else {
        let status = child.wait().await?;
        if !(status.success() || no_index && status.code() == Some(1)) {
            return Err(Error::InvalidState("Git 无法生成差异".into()));
        }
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

/// 只把已确认树的新对象导入受管库。沿管道传输二进制 pack，不缓存整个工作树。
pub(super) async fn import_tree(
    cwd: &Path,
    env: &[(String, String)],
    tree: &str,
    head: &str,
) -> Result<()> {
    let mut pack = command(
        cwd,
        &["pack-objects", "--stdout", "--local", "--revs", "--quiet"],
    )
    .envs(env.iter().cloned())
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()?;
    let mut input = pack.stdin.take().ok_or_else(missing_pipe)?;
    let mut output = pack.stdout.take().ok_or_else(missing_pipe)?;
    let mut unpack = command(cwd, &["unpack-objects", "-q"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    input.write_all(format!("{tree}\n").as_bytes()).await?;
    if !head.is_empty() {
        input.write_all(format!("^{head}\n").as_bytes()).await?;
    }
    drop(input);
    let mut sink = unpack.stdin.take().ok_or_else(missing_pipe)?;
    let (packed, unpacked, copy) = tokio::join!(
        pack.wait_with_output(),
        unpack.wait_with_output(),
        async move { tokio::io::copy(&mut output, &mut sink).await }
    );
    env_output(packed?)?;
    env_output(unpacked?)?;
    copy?;
    Ok(())
}

pub(crate) async fn update_index(
    dir: &Path,
    env: &[(String, String)],
    entries: &[u8],
) -> Result<()> {
    with_input(dir, &["update-index", "-z", "--index-info"], env, entries).await?;
    Ok(())
}

pub(crate) async fn with_input(
    dir: &Path,
    args: &[&str],
    env: &[(String, String)],
    entries: &[u8],
) -> Result<String> {
    let mut child = command(dir, args)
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
    let output = env_output(output?)?;
    write?;
    Ok(output)
}

fn env_output(output: Output) -> Result<String> {
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(Error::Other(anyhow::anyhow!(
            "Git 操作失败：{}",
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

fn missing_pipe() -> Error {
    Error::InvalidState("缺少 Git 进程管道".into())
}

/// 启动和手动重载配置时使用的同步 Git 调用。
fn sync_output(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    Ok(isolated_command(dir, args)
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
    use super::{diff_preview, run_ok, sensitive_history};

    #[tokio::test]
    async fn history_checks_messages_and_new_lines_and_reports_incomplete_scans() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        for args in [
            &["init", "-b", "main"][..],
            &["config", "user.name", "Test"],
            &["config", "user.email", "test@example.invalid"],
        ] {
            run_ok(repo, args).await.unwrap();
        }
        let file = repo.join("note.md");
        std::fs::write(&file, "password: example\n").unwrap();
        run_ok(repo, &["add", "note.md"]).await.unwrap();
        run_ok(repo, &["commit", "-m", "Initial"]).await.unwrap();
        assert!(sensitive_history(repo, "HEAD").await.unwrap());
        std::fs::write(&file, "正文\n").unwrap();
        run_ok(repo, &["commit", "-am", "Remove example"])
            .await
            .unwrap();
        assert!(!sensitive_history(repo, "HEAD^..HEAD").await.unwrap());
        run_ok(
            repo,
            &["commit", "--allow-empty", "-m", "Message\n\ntoken: example"],
        )
        .await
        .unwrap();
        assert!(sensitive_history(repo, "HEAD^..HEAD").await.unwrap());
        std::fs::write(file, b"\0binary").unwrap();
        run_ok(repo, &["commit", "-am", "Binary"]).await.unwrap();
        assert!(sensitive_history(repo, "HEAD^..HEAD").await.is_err());
    }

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
