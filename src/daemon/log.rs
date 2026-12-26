//! daemon 诊断日志。文件只收白名单字段，终端沿用可读格式。写盘不能阻塞业务线程。
use serde_json::{Map, Value};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender, TrySendError},
    },
    thread,
};
use tracing::{
    Event, Subscriber,
    field::{Field, Visit},
};
use tracing_subscriber::{Layer, layer::Context, prelude::*, registry::LookupSpan};

const LIMIT: u64 = 20 * 1024 * 1024;
const BACKUPS: usize = 4;

struct FileLog {
    path: PathBuf,
    file: File,
    size: u64,
    limit: u64,
}

impl FileLog {
    fn open(path: &Path, limit: u64) -> io::Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        let mut size = file.metadata()?.len();
        // 强杀可能留下半行，保留此前的完整记录。
        let mut buf = [0u8; 4096];
        while size > 0 {
            let n = size.min(buf.len() as u64) as usize;
            size -= n as u64;
            file.seek(SeekFrom::Start(size))?;
            file.read_exact(&mut buf[..n])?;
            if let Some(end) = buf[..n].iter().rposition(|&b| b == b'\n') {
                size += end as u64 + 1;
                break;
            }
        }
        if file.metadata()?.len() != size {
            file.set_len(size)?;
        }
        Ok(Self {
            path: path.to_owned(),
            file,
            size,
            limit,
        })
    }

    fn line(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.size > 0 && self.size + bytes.len() as u64 > self.limit {
            let backup = |i| self.path.with_extension(format!("log.{i}"));
            for i in (1..BACKUPS).rev() {
                match fs::rename(backup(i), backup(i + 1)) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    other => other?,
                }
            }
            fs::rename(&self.path, backup(1))?;
            *self = Self::open(&self.path, self.limit)?;
        }
        self.file.write_all(bytes)?;
        self.size += bytes.len() as u64;
        Ok(())
    }
}

#[derive(Default)]
struct Fields(Map<String, Value>);
impl Fields {
    fn put(&mut self, field: &Field, value: impl Into<Value>) {
        let key = match field.name() {
            "session" => "session_id",
            "assignment" => "assignment_id",
            key @ ("event" | "message" | "request_id" | "team" | "member" | "task_id"
            | "assignment_id" | "session_id" | "turn_id" | "delivery_id" | "generation"
            | "stage" | "reason_code" | "dependency_id" | "card_id" | "elapsed_ms"
            | "elapsed" | "start_seq" | "seq" | "error_code" | "operation"
            | "attention_id" | "exit_code" | "rpc_method" | "origin" | "ok" | "version"
            | "protocol" | "broken_teams" | "engine" | "state" | "status" | "source"
            | "cycle" | "new_session" | "previous_commit" | "commit" | "retained"
            | "added" | "updated" | "removed" | "skipped" | "pid" | "adapter"
            | "recovered" | "files") => key,
            _ => return,
        };
        let value = value.into();
        if value.as_str().is_some_and(|s| s.len() > 512) {
            return;
        }
        self.0.insert(key.to_string(), value);
    }
}
impl Visit for Fields {
    fn record_str(&mut self, f: &Field, s: &str) {
        self.put(f, s);
    }
    fn record_bool(&mut self, f: &Field, b: bool) {
        self.put(f, b);
    }
    fn record_u64(&mut self, f: &Field, n: u64) {
        self.put(f, n);
    }
    fn record_i64(&mut self, f: &Field, n: i64) {
        self.put(f, n);
    }
    fn record_debug(&mut self, f: &Field, v: &dyn std::fmt::Debug) {
        // 不格式化可能含原文的大对象。
        if matches!(
            f.name(),
            "error" | "problems" | "params" | "path" | "method"
        ) {
            return;
        }
        self.put(f, format!("{v:?}"));
    }
}

type Queue = SyncSender<Option<Vec<u8>>>;
struct FileLayer {
    tx: Queue,
    boot: String,
    dropped: Arc<AtomicU64>,
}
impl<S: Subscriber + for<'a> LookupSpan<'a>> Layer<S> for FileLayer {
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::Id,
        ctx: Context<'_, S>,
    ) {
        if attrs.metadata().name() == "rpc"
            && let Some(span) = ctx.span(id)
        {
            let mut fields = Fields::default();
            attrs.record(&mut fields);
            span.extensions_mut().insert(fields);
        }
    }
    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let meta = event.metadata();
        if !meta.target().starts_with("banzi::") {
            return;
        }
        let mut fields = Fields::default();
        if let Some(scope) = ctx.event_scope(event) {
            for span in scope.from_root() {
                if let Some(parent) = span.extensions().get::<Fields>() {
                    fields.0.extend(parent.0.clone());
                }
            }
        }
        event.record(&mut fields);
        let mut row = fields.0;
        row.insert("ts".into(), chrono::Utc::now().to_rfc3339().into());
        row.insert("boot_id".into(), self.boot.as_str().into());
        row.insert("level".into(), meta.level().as_str().into());
        row.insert("target".into(), meta.target().into());
        let Ok(mut bytes) = serde_json::to_vec(&row) else {
            return;
        };
        bytes.push(b'\n');
        if let Err(TrySendError::Full(_)) = self.tx.try_send(Some(bytes))
            && self.dropped.fetch_add(1, Ordering::Relaxed) == 0
        {
            let _ = writeln!(io::stderr(), "banzi: 诊断日志队列已满，部分记录丢失");
        }
    }
}

pub(super) struct Guard(Queue, Option<thread::JoinHandle<()>>);
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = self.0.send(None);
        // 等待已入队的日志写完，尤其是启动失败和退出记录。
        if let Some(worker) = self.1.take() {
            let _ = worker.join();
        }
    }
}

fn writer(path: &Path) -> io::Result<(FileLayer, Guard)> {
    let mut file = FileLog::open(path, LIMIT)?;
    let (tx, rx) = mpsc::sync_channel::<Option<Vec<u8>>>(2048);
    let boot = format!(
        "{}-{}",
        chrono::Utc::now().timestamp_micros(),
        std::process::id()
    );
    let dropped = Arc::new(AtomicU64::new(0));
    let layer = FileLayer {
        tx: tx.clone(),
        boot: boot.clone(),
        dropped: dropped.clone(),
    };
    let worker = thread::Builder::new().name("banzi-log".into()).spawn(move || {
        while let Ok(next) = rx.recv() {
            let lost = dropped.swap(0,Ordering::Relaxed);
            if lost != 0 {
                let row = serde_json::json!({"ts":chrono::Utc::now(),"level":"WARN","boot_id":boot,"event":"log.dropped","skipped":lost});
                if let Err(error) = file.line(format!("{row}\n").as_bytes()) {
                    let _ = writeln!(io::stderr(),"banzi: 诊断日志写入失败，继续使用标准错误（{error}）");
                    break;
                }
            }
            let Some(line) = next else { break };
            if let Err(error) = file.line(&line) {
                let _ = writeln!(io::stderr(),"banzi: 诊断日志写入失败，继续使用标准错误（{error}）");
                break;
            }
        }
    })?;
    Ok((layer, Guard(tx, Some(worker))))
}

pub(super) fn init(path: &Path) -> Option<Guard> {
    let (layer, guard) = match writer(path) {
        Ok((layer, guard)) => (Some(layer), Some(guard)),
        Err(error) => {
            let _ = writeln!(
                io::stderr(),
                "banzi: 无法打开 {}，继续使用标准错误（{error}）",
                path.display()
            );
            (None, None)
        }
    };
    let level = std::env::var("BANZI_LOG")
        .ok()
        .and_then(|s| s.parse::<tracing::Level>().ok())
        .unwrap_or(tracing::Level::INFO);
    let _ = tracing_subscriber::registry()
        .with(tracing::level_filters::LevelFilter::from_level(level))
        .with(tracing_subscriber::fmt::layer().with_writer(io::stderr))
        .with(layer)
        .try_init();
    guard
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_keeps_whole_private_records_and_fixes_a_partial_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("banzi.log");
        fs::write(&path, b"{}\n{\"unfinished").unwrap();
        let mut file = FileLog::open(&path, 8).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{}\n");
        for i in 1..=7 {
            file.line(format!("{{\"n\":{i}}}\n").as_bytes()).unwrap();
        }
        for n in 0..=BACKUPS {
            let name = if n == 0 {
                path.clone()
            } else {
                path.with_extension(format!("log.{n}"))
            };
            assert_eq!(
                fs::metadata(&name).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::read_to_string(name).unwrap(),
                format!("{{\"n\":{}}}\n", 7 - n)
            );
        }
        assert!(!path.with_extension("log.5").exists());
    }

    #[test]
    fn skill_and_reload_diagnostics_keep_counts_and_identifiers_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("banzi.log");
        let (layer, guard) = writer(&path).unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            let span =
                tracing::info_span!("rpc", request_id = 11u64, rpc_method = "skills/refresh");
            span.in_scope(|| {
                tracing::info!(
                    event = "skills.refresh",
                    source = "docs",
                    previous_commit = Some("before"),
                    commit = Some("after"),
                    added = 1,
                    updated = 2,
                    removed = 3,
                    retained = false,
                    url = "PRIVATE",
                    content = "PRIVATE"
                )
            });
            tracing::info!(
                event = "role.reload",
                stage = "complete",
                team = "demo",
                member = "dev",
                session_id = "s_1",
                task_id = Some("t_1"),
                cycle = Some(2u32),
                new_session = Some("s_2"),
                status = "reloaded",
                expected = "PRIVATE",
                options = "PRIVATE"
            );
        });
        drop(guard);
        let data = fs::read_to_string(path).unwrap();
        assert!(!data.contains("PRIVATE"));
        let rows: Vec<Value> = data
            .lines()
            .map(|row| serde_json::from_str(row).unwrap())
            .collect();
        assert_eq!(rows[0]["rpc_method"], "skills/refresh");
        assert_eq!(rows[0]["previous_commit"], "before");
        assert_eq!(rows[0]["commit"], "after");
        assert_eq!(rows[0]["added"], 1);
        assert_eq!(rows[0]["updated"], 2);
        assert_eq!(rows[0]["removed"], 3);
        assert_eq!(rows[0]["retained"], false);
        assert_eq!(rows[1]["new_session"], "s_2");
        assert_eq!(rows[1]["task_id"], "t_1");
        assert_eq!(rows[1]["cycle"], 2);
    }

    #[test]
    fn log_filters_private_fields_and_flushes_on_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("banzi.log");
        let (layer, guard) = writer(&path).unwrap();
        tracing::subscriber::with_default(tracing_subscriber::registry().with(layer), || {
            let span = tracing::info_span!("rpc", request_id = 8u64, params = "PRIVATE");
            let _scope = span.enter();
            tracing::warn!(
                event = "rpc.failed",
                error_code = -3,
                error = "PRIVATE",
                token = "PRIVATE",
                prompt = "PRIVATE",
                method = "PRIVATE",
                input = "PRIVATE",
                path = "PRIVATE"
            );
        });
        drop(guard);
        let data = fs::read_to_string(path).unwrap();
        assert!(!data.contains("PRIVATE"));
        let row: Value = serde_json::from_str(&data).unwrap();
        assert!(row["boot_id"].is_string());
        assert_eq!(row["request_id"], 8);
        assert_eq!(row["error_code"], -3);
        assert_eq!(row["event"], "rpc.failed");
    }
}
