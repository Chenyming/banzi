//! 在工作目录里执行登记过的命令(方案 4.3)。命令工具和合并后的 `check` 共用。
//! 由系统直接执行,不经过模型;执行期间没有新的 agent 进程(R-TOOL-2)。

use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandSpec {
    /// 完整命令行(登记的命令 + 转义后的参数),交给 `sh -c`。
    pub command_line: String,
    /// 调用方的工作目录:worktree,或直接写入路径。
    pub cwd: PathBuf,
    /// 调用方实例的 `cache_env`(已替换 `{cache}`)和 `BANZI_*` 变量。
    pub env: BTreeMap<String, String>,
    /// 完整输出写到这里(任务 `records/tools/<请求>.log`,调用方可读)。
    pub log_path: PathBuf,
    pub tail_lines: u32,
    pub timeout: Option<Duration>,
}

/// 交回给调用方的结构化结果(R-TOOL-3)。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResult {
    /// 超时或被取消时为 None。
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// 输出的最后 `tail_lines` 行(stdout 和 stderr 按到达顺序合并)。
    pub tail: String,
    pub log_path: PathBuf,
    pub duration_ms: u64,
}

/// 执行并等待结束。取消通过丢弃返回的 future 实现(实现时要保证子进程组被结束)。
pub async fn run(_spec: CommandSpec) -> Result<CommandResult> {
    use std::os::unix::fs::OpenOptionsExt;
    let started = std::time::Instant::now();
    if let Some(parent) = _spec.log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let log = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&_spec.log_path)?;
    let mut command = tokio::process::Command::new("sh");
    command
        .arg("-c")
        .arg(&_spec.command_line)
        .current_dir(&_spec.cwd)
        .envs(&_spec.env)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .process_group(0);
    let mut child = command.spawn()?;
    let group = ProcessGroup(child.id());
    let status = if let Some(timeout) = _spec.timeout {
        match tokio::time::timeout(timeout, child.wait()).await {
            Ok(status) => Some(status?),
            Err(_) => {
                drop(group);
                let _ = child.wait().await;
                return command_result(&_spec, started, None, true).await;
            }
        }
    } else {
        Some(child.wait().await?)
    };
    drop(group);
    command_result(&_spec, started, status.and_then(|s| s.code()), false).await
}

/// 把校验过的参数按 `args_template` 拼到登记命令末尾,每个值做 shell 转义(方案 4.3)。
///
/// `{name}` 替换为参数 `name` 的值;参数缺省时替换为空并去掉多余空白。
/// 只支持字符串、数字、布尔值;其他类型报错。
pub fn render_command(
    registered: &str,
    args_template: Option<&str>,
    args: &serde_json::Map<String, serde_json::Value>,
) -> Result<String> {
    let Some(template) = args_template else {
        return Ok(registered.to_owned());
    };
    let mut rendered = Vec::new();
    for token in template.split_whitespace() {
        let Some(name) = token
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
        else {
            rendered.push(shell_quote(token));
            continue;
        };
        let value = match args.get(name) {
            None | Some(serde_json::Value::Null) => continue,
            Some(serde_json::Value::String(text)) => text.clone(),
            Some(serde_json::Value::Number(number)) => number.to_string(),
            Some(serde_json::Value::Bool(flag)) => flag.to_string(),
            Some(_) => {
                return Err(Error::InvalidParams(format!(
                    "参数 {name} 的类型不能拼进命令行"
                )));
            }
        };
        rendered.push(shell_quote(&value));
    }
    if rendered.is_empty() {
        Ok(registered.to_owned())
    } else {
        Ok(format!("{registered} {}", rendered.join(" ")))
    }
}

/// POSIX 单引号转义。
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', r"'\''"))
}

/// 仅管理本次 spawn 创建的新进程组;future 被丢弃时也结束后台后代。
struct ProcessGroup(Option<u32>);
impl Drop for ProcessGroup {
    fn drop(&mut self) {
        if let Some(pid) = self.0 {
            crate::engine::process::kill_process_group(pid);
        }
    }
}
async fn command_result(
    spec: &CommandSpec,
    started: std::time::Instant,
    exit_code: Option<i32>,
    timed_out: bool,
) -> Result<CommandResult> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt, SeekFrom};
    let mut file = tokio::fs::File::open(&spec.log_path).await?;
    let length = file.metadata().await?.len();
    let offset = length.saturating_sub(256 * 1024);
    file.seek(SeekFrom::Start(offset.saturating_sub(1))).await?;
    let mut bytes = Vec::new();
    file.take(256 * 1024 + 1).read_to_end(&mut bytes).await?;
    let start = if offset == 0 {
        0
    } else {
        bytes
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| i + 1)
    };
    let text = String::from_utf8_lossy(&bytes[start..]);
    let lines: Vec<_> = text.lines().collect();
    let tail = lines[lines
        .len()
        .saturating_sub(spec.tail_lines.min(10000) as usize)..]
        .join("\n");
    Ok(CommandResult {
        exit_code,
        timed_out,
        tail,
        log_path: spec.log_path.clone(),
        duration_ms: started.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn tail_skips_split_utf8_and_preserves_full_lines() {
        let dir = tempfile::tempdir().unwrap();
        let spec = CommandSpec {
            command_line: String::new(),
            cwd: dir.path().into(),
            env: Default::default(),
            log_path: dir.path().join("cmd.log"),
            tail_lines: 10,
            timeout: None,
        };
        let mut bytes = "界".repeat(90_000);
        bytes.push_str("\n完整一行\n末行");
        std::fs::write(&spec.log_path, bytes).unwrap();
        let result = command_result(&spec, std::time::Instant::now(), Some(0), false)
            .await
            .unwrap();
        assert_eq!(result.tail, "完整一行\n末行");
    }

    #[test]
    fn arguments_are_shell_quoted() {
        let args = serde_json::json!({ "filter": "router'; rm -rf /" });
        let line = render_command(
            "cargo test -p acp_mux",
            Some("{filter}"),
            args.as_object().unwrap(),
        )
        .unwrap();
        assert_eq!(line, r"cargo test -p acp_mux 'router'\''; rm -rf /'");

        let empty = serde_json::Map::new();
        assert_eq!(
            render_command("./script/clippy", Some("{filter}"), &empty).unwrap(),
            "./script/clippy"
        );
    }
}
