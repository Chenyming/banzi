//! 在显式授权的工作目录里执行登记过的命令。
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
    /// 由服务端核对并解析的命令工作目录。
    pub cwd: PathBuf,
    /// 调用方实例的 `cache_env`(已替换 `{cache}`)和 `BANZI_*` 变量。
    pub env: BTreeMap<String, String>,
    /// 完整输出关闭并检查后才能写入的系统日志。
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
    /// 只供编排器和请求终态一起持久化。不会作为工具返回值传给成员。
    #[serde(skip)]
    pub(crate) checked_output: String,
}

pub(crate) const INCOMPLETE: &str = "[已脱敏] 命令被取消、超时或输出不完整，无法核对完整内容。\n";
const OVERSIZE: &str = "[已脱敏] 命令输出超过检查上限或不是 UTF-8 文本。\n";
/// 合并并检查完整输出。只有被事务接纳的结果才能通过档案投影写入工作区。
pub async fn run(spec: CommandSpec) -> Result<CommandResult> {
    use crate::records::redact;
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    use tokio::io::AsyncReadExt;
    let started = std::time::Instant::now();
    // 开始前检查磁盘目标，尚未关闭的输出只能存在于内存。
    match spec.log_path.symlink_metadata() {
        Ok(_) => return Err(Error::InvalidState("工具日志目标已存在，请先核对".into())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let parent = spec
        .log_path
        .parent()
        .ok_or_else(|| Error::InvalidParams("缺少命令日志目录".into()))?;
    tempfile::NamedTempFile::new_in(parent)?.close()?;
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    let mut reader = tokio::net::UnixStream::from_std(reader)?;
    let writer = OwnedFd::from(writer);
    let mut child = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(&spec.command_line)
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(std::process::Stdio::null())
        .stdout(writer.try_clone()?)
        .stderr(writer)
        .kill_on_drop(true)
        .process_group(0)
        .spawn()?;
    let group = ProcessGroup(child.id());
    let wait = async move {
        let result = if let Some(timeout) = spec.timeout {
            tokio::time::timeout(timeout, child.wait())
                .await
                .ok()
                .transpose()?
        } else {
            Some(child.wait().await?)
        };
        drop(group);
        if result.is_none() {
            let _ = child.wait().await;
        }
        Ok::<_, Error>(result)
    };
    let read = async move {
        let mut data = Vec::new();
        let mut buf = [0; 16384];
        let mut overflow = false;
        loop {
            let n = reader.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            if data.len() + n > redact::MAX_STREAM {
                overflow = true;
                data.clear();
            }
            if !overflow {
                data.extend_from_slice(&buf[..n]);
            }
        }
        Ok::<_, std::io::Error>((!overflow).then_some(data))
    };
    tokio::pin!(wait, read);
    // 等到写端全部关闭。脱离进程组的后代仍占用写端时，不能当作已收到完整输出。
    let (status, bytes) = tokio::select! {
        status=&mut wait => (status?,tokio::time::timeout(Duration::from_secs(1),read).await.ok().transpose()?),
        bytes=&mut read => (wait.await?,Some(bytes?))
    };
    let timed_out = status.is_none();
    let code = status.and_then(|s| s.code());
    let text = match bytes {
        _ if code.is_none() => INCOMPLETE.to_owned(),
        None => INCOMPLETE.to_owned(),
        Some(bytes) => match bytes.and_then(|b| String::from_utf8(b).ok()) {
            Some(text) if redact::sensitive(&text) => {
                format!("{} 命令输出含疑似凭据，已整体遮盖。\n", redact::MASK)
            }
            Some(text) if !text.contains('\0') => text,
            _ => OVERSIZE.to_owned(),
        },
    };
    Ok(command_result(&spec, started, code, timed_out, text))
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
fn command_result(
    spec: &CommandSpec,
    started: std::time::Instant,
    exit_code: Option<i32>,
    timed_out: bool,
    checked_output: String,
) -> CommandResult {
    let bytes = checked_output.as_bytes();
    let offset = bytes.len().saturating_sub(256 * 1024);
    let start = if offset == 0 {
        0
    } else {
        bytes[offset - 1..]
            .iter()
            .position(|b| *b == b'\n')
            .map_or(bytes.len(), |i| offset + i)
    };
    let text = &checked_output[start..];
    let lines: Vec<_> = text.lines().collect();
    let tail = lines[lines
        .len()
        .saturating_sub(spec.tail_lines.min(10000) as usize)..]
        .join("\n");
    CommandResult {
        checked_output,
        exit_code,
        timed_out,
        tail,
        log_path: spec.log_path.clone(),
        duration_ms: started.elapsed().as_millis() as u64,
    }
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
        let result = command_result(&spec, std::time::Instant::now(), Some(0), false, bytes);
        assert_eq!(result.tail, "完整一行\n末行");
    }

    #[tokio::test]
    async fn checked_output_handles_split_secrets_binary_overflow_and_timeouts() {
        let dir = tempfile::tempdir().unwrap();
        let spec = CommandSpec {
            cwd: dir.path().into(),
            env: Default::default(),
            command_line: String::new(),
            log_path: dir.path().join("r.log"),
            timeout: None,
            tail_lines: 10,
        };
        for line in [
            "printf sk-; printf proj- >&2; printf fixture",
            "printf '\\377\\000'",
            "head -c 1048577 /dev/zero | tr '\\000' 'x'",
            "printf 'prefix'; sleep 2",
        ] {
            let timeout = line.contains("sleep").then_some(Duration::from_millis(80));
            let result = run(CommandSpec {
                command_line: line.into(),
                timeout,
                ..spec.clone()
            })
            .await
            .unwrap();
            assert_eq!(result.timed_out, timeout.is_some());
            assert!(result.tail.starts_with("[已脱敏]"), "{}", result.tail);
            assert!(!result.tail.contains("fixture") && !result.checked_output.contains("prefix"));
            assert!(!spec.log_path.exists());
        }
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
