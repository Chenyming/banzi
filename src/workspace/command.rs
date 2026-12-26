//! 在显式授权的工作目录里执行登记过的命令。
//! 由系统直接执行,不经过模型;执行期间没有新的 agent 进程(R-TOOL-2)。

use crate::{
    config::OutputFormat,
    error::{Error, Result},
    records::redact,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

/// 只在内存里保存，不派生 Debug 或 Serialize，避免把环境变量写入日志和数据库。
#[derive(Clone)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    pub sensitive_values: Vec<String>,
    pub output_format: OutputFormat,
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
    pub error: Option<String>,
    pub result: Option<Value>,
    /// 文本模式按到达顺序返回尾部。JSON 模式成功时由编排器替换为经交付校验的结果。
    pub tail: String,
    pub log_path: PathBuf,
    pub duration_ms: u64,
    /// 只供编排器和请求终态一起持久化。不会作为工具返回值传给成员。
    #[serde(skip)]
    pub(crate) checked_output: String,
}

pub(crate) const INCOMPLETE: &str = "[已脱敏] 命令被取消、超时或输出不完整，无法核对完整内容。\n";
const OVERSIZE: &str = "[已脱敏] 命令输出超过检查上限或不是 UTF-8 文本。\n";
async fn read_pipe(mut reader: tokio::net::UnixStream) -> std::io::Result<Option<Vec<u8>>> {
    use tokio::io::AsyncReadExt;
    let mut data = Some(Vec::new());
    let mut buf = [0; 16384];
    loop {
        let n = reader.read(&mut buf).await?;
        if n == 0 {
            return Ok(data);
        }
        if let Some(bytes) = &mut data {
            if bytes.len() + n > redact::MAX_STREAM {
                data = None
            } else {
                bytes.extend_from_slice(&buf[..n])
            }
        }
    }
}

fn pipe() -> std::io::Result<(tokio::net::UnixStream, std::os::fd::OwnedFd)> {
    let (reader, writer) = std::os::unix::net::UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    Ok((tokio::net::UnixStream::from_std(reader)?, writer.into()))
}

fn structured(stdout: &str) -> Result<Value> {
    if stdout.len() > 64 * 1024 {
        return Err(Error::InvalidParams("JSON 结果超过 64 KiB".into()));
    }
    let bad = || {
        Error::InvalidParams(
            "标准输出必须为单个 JSON 对象，只接受 message 字符串、artifacts 字符串数组和 data"
                .into(),
        )
    };
    let value: Value = serde_json::from_str(stdout).map_err(|_| bad())?;
    for (key, field) in value.as_object().ok_or_else(bad)? {
        match key.as_str() {
            "message" if field.is_string() => (),
            "artifacts"
                if field
                    .as_array()
                    .is_some_and(|a| a.iter().all(Value::is_string)) => {}
            "data" => (),
            _ => return Err(bad()),
        }
    }
    Ok(value)
}

fn environment_dump(text: &str, env: &BTreeMap<String, String>) -> bool {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(name, value)| env.get(*name).is_some_and(|actual| actual == value))
        .nth(1)
        .is_some()
}

/// JSON 转义可能使按字节检查无法识别带换行或引号的引用值。
fn contains_private_value(value: &Value, values: &[String]) -> bool {
    let contains = |s: &str| values.iter().any(|v| !v.is_empty() && s.contains(v));
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(k, v)| contains(k) || contains_private_value(v, values)),
        Value::Array(list) => list.iter().any(|v| contains_private_value(v, values)),
        Value::String(s) => contains(s),
        _ => false,
    }
}

/// 文本模式共用一个输出端保留写入顺序。JSON 模式独立读完两个流，再核对完整结果。
pub async fn run(spec: CommandSpec) -> Result<CommandResult> {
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
    let (reader, writer) = pipe()?;
    let (diag, stderr) = if spec.output_format == OutputFormat::Json {
        let (r, w) = pipe()?;
        (Some(r), w)
    } else {
        (None, writer.try_clone()?)
    };
    let mut child = tokio::process::Command::new(&spec.program)
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(std::process::Stdio::null())
        .stdout(writer)
        .stderr(stderr)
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
        let (out, err) = tokio::try_join!(read_pipe(reader), async move {
            match diag {
                Some(r) => read_pipe(r).await,
                None => Ok(Some(Vec::new())),
            }
        })?;
        Ok::<_, std::io::Error>(
            out.zip(err)
                .filter(|(a, b)| a.len() + b.len() <= redact::MAX_STREAM),
        )
    };
    tokio::pin!(wait, read);
    // 等到写端全部关闭。脱离进程组的后代仍占用写端时，不能当作已收到完整输出。
    let (status, bytes) = tokio::select! {
        status=&mut wait => (status?,tokio::time::timeout(Duration::from_secs(1),read).await.ok().transpose()?),
        bytes=&mut read => (wait.await?,Some(bytes?))
    };
    let timed_out = status.is_none();
    let code = status.and_then(|s| s.code());
    let mut result = None;
    let mut error = match code {
        None if timed_out => Some("执行超时".to_owned()),
        None => Some("进程异常退出".to_owned()),
        Some(0) => None,
        Some(n) => Some(format!("程序退出码 {n}")),
    };
    let raw = bytes
        .flatten()
        .and_then(|(a, b)| String::from_utf8(a).ok().zip(String::from_utf8(b).ok()));
    let secret = |text: &str| {
        redact::sensitive(text)
            || spec
                .sensitive_values
                .iter()
                .any(|s| !s.is_empty() && text.contains(s))
    };
    let mut masked = false;
    let mut text = match raw {
        _ if code.is_none() => INCOMPLETE.to_owned(),
        Some((stdout, stderr)) if !stdout.contains('\0') && !stderr.contains('\0') => {
            let mut log = stdout;
            let boundary = log.len();
            log.push_str(&stderr);
            // 先连起来检查跨流内容，再为诊断信息补换行。避免回显整个子进程环境。
            masked = secret(&log) || environment_dump(&log, &spec.env);
            if spec.output_format == OutputFormat::Json && !masked {
                match structured(&log[..boundary]) {
                    Ok(mut data) => {
                        masked = redact::fields(&mut data)
                            || contains_private_value(&data, &spec.sensitive_values)
                            || secret(&data.to_string());
                        if !masked && error.is_none() {
                            result = Some(data)
                        }
                    }
                    Err(e) if error.is_none() => error = Some(e.to_string()),
                    Err(_) => {}
                }
            }
            if !stderr.is_empty() && boundary > 0 && !log[..boundary].ends_with('\n') {
                log.insert(boundary, '\n');
            }
            log
        }
        _ => {
            if spec.output_format == OutputFormat::Json {
                error = Some("JSON 输出不完整、超限或不是 UTF-8".into())
            }
            OVERSIZE.to_owned()
        }
    };
    if masked {
        text = format!("{} 命令输出含疑似凭据，已整体遮盖。\n", redact::MASK);
        if spec.output_format == OutputFormat::Json {
            error = Some("JSON 输出含敏感内容".into())
        }
    }
    let mut outcome = command_result(&spec, started, code, timed_out, text);
    outcome.error = error;
    outcome.result = result;
    Ok(outcome)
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
        result: None,
        error: None,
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
            program: "/bin/sh".into(),
            args: vec![],
            sensitive_values: vec![],
            output_format: OutputFormat::Text,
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
            program: "/bin/sh".into(),
            args: vec![],
            sensitive_values: vec![],
            output_format: OutputFormat::Text,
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
                args: vec!["-c".into(), line.into()],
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

    #[tokio::test]
    async fn json_separates_diagnostics_and_rejects_unsafe_results() {
        let dir = tempfile::tempdir().unwrap();
        let run_json = |arg: &str| {
            run(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    r#"printf %s "$1"; echo diagnostic >&2"#.into(),
                    "test".into(),
                    arg.into(),
                ],
                cwd: dir.path().into(),
                env: Default::default(),
                log_path: dir.path().join("r.log"),
                tail_lines: 1,
                timeout: None,
                sensitive_values: vec!["private-fixture".into(), "encoded\nfixture".into()],
                output_format: OutputFormat::Json,
            })
        };
        let good = run_json(r#"{"message":"中文","artifacts":["shared/x"],"data":[4]}"#)
            .await
            .unwrap();
        assert_eq!(good.result.unwrap()["data"][0], 4);
        assert!(good.checked_output.ends_with("}\ndiagnostic\n"));
        for value in [
            "[]",
            "{} {}",
            r#"{"artifacts":["x",null]}"#,
            r#"{"message":null}"#,
            r#"{"extra":true}"#,
            r#"{"message":"private-fixture"}"#,
            r#"{"message":"encoded\nfixture"}"#,
            r#"{"data":{"password":"private-fixture"}}"#,
        ] {
            let bad = run_json(value).await.unwrap();
            assert!(bad.error.is_some() && bad.result.is_none());
            assert!(!bad.checked_output.contains("private-fixture"));
        }
        assert!(structured(&format!(r#"{{"message":"{}"}}"#, "a".repeat(65536))).is_err());
    }
}
