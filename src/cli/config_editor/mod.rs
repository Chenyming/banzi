//! 独立配置编辑器。只读写磁盘文件，生命周期由前台 CLI 管理。
mod document;
mod files;

use crate::{
    Error, Result,
    config::{EngineConfig, GlobalConfig, TeamConfig, TemplateConfig},
    engine::ModelQuery,
    paths::Dirs,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::Read,
    process::{Command, Stdio},
    sync::Arc,
};
use tiny_http::{Header, Method, Request, Response, Server};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Operation {
    Index,
    Schema,
    Check,
    Models {
        engine: EngineConfig,
        auth_home: Option<String>,
    },
    Read {
        file: String,
    },
    Render {
        text: String,
        changes: Vec<document::Change>,
    },
    Save {
        file: String,
        previous: Option<String>,
        text: String,
        changes: Vec<document::Change>,
    },
}

fn execute(dirs: &Dirs, runtime: &tokio::runtime::Handle, op: Operation) -> Result<Value> {
    match op {
        Operation::Index => Ok(serde_json::to_value(files::index(dirs)?)?),
        Operation::Schema => Ok(json!({
            "global":schemars::schema_for!(GlobalConfig),
            "team":schemars::schema_for!(TeamConfig),
            "template":schemars::schema_for!(TemplateConfig)
        })),
        Operation::Models { engine, auth_home } => {
            let adapter = crate::engine::build_adapter_in(&engine, Some(dirs));
            let query = ModelQuery {
                auth_home: auth_home
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(crate::paths::expand_tilde),
            };
            let (supported, models) = runtime.block_on(async {
                let models = adapter.list_models(&query).await?;
                let supported = adapter.capabilities().await?.list_models;
                Ok::<_, Error>((supported, models))
            })?;
            Ok(json!({ "supported": supported, "models": models }))
        }
        Operation::Read { file } => files::read(dirs, &file),
        Operation::Render { text, changes } => {
            Ok(document::preview(document::render(&text, changes)?))
        }
        Operation::Save {
            file,
            previous,
            text,
            changes,
        } => {
            let text = document::render(&text, changes)?;
            files::save(dirs, &file, previous.as_deref(), &text)?;
            let mut reply = document::preview(text);
            reply["check"] = files::check(dirs);
            Ok(reply)
        }
        Operation::Check => Ok(files::check(dirs)),
    }
}

fn header<'a>(request: &'a Request, key: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(key))
        .map(|h| h.value.as_str())
}

fn respond(req: Request, status: u16, mime: &str, body: Vec<u8>) -> std::io::Result<()> {
    let mut response = Response::from_data(body).with_status_code(status);
    for (k, v) in [
        ("Content-Type", mime),
        ("Cache-Control", "no-store"),
        ("Referrer-Policy", "no-referrer"),
        ("X-Content-Type-Options", "nosniff"),
        (
            "Content-Security-Policy",
            "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    ] {
        if let Ok(h) = Header::from_bytes(k, v) {
            response.add_header(h);
        }
    }
    req.respond(response)
}

fn handle(
    dirs: &Dirs,
    runtime: &tokio::runtime::Handle,
    auth: &str,
    mut req: Request,
) -> std::io::Result<()> {
    if req.method() == &Method::Get {
        let raw_path = req.url().split_once('?').map_or(req.url(), |(p, _)| p);
        let name = if raw_path == "/" {
            "config.html"
        } else {
            raw_path.strip_prefix('/').unwrap_or("")
        };
        if matches!(name, "index.html" | "manifest.webmanifest") {
            return respond(req, 404, "text/plain", vec![]);
        }
        let Some((mime, content)) = crate::gateway::web::asset(name) else {
            return respond(req, 404, "text/plain", vec![]);
        };
        return respond(req, 200, mime, content.to_vec());
    }
    if req.method() != &Method::Post || req.url() != "/api" {
        return respond(req, 404, "text/plain", vec![]);
    }
    let origin_ok = header(&req, "Origin").is_none_or(|origin| {
        header(&req, "Host").is_some_and(|host| origin.strip_prefix("http://") == Some(host))
    });
    if !origin_ok || header(&req, "Authorization") != Some(auth) {
        return respond(
            req,
            403,
            "application/json",
            br#"{"error":"Forbidden"}"#.to_vec(),
        );
    }
    const LIMIT: u64 = 16 * 1024 * 1024;
    let mut bytes = Vec::new();
    req.as_reader().take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return respond(
            req,
            413,
            "application/json",
            br#"{"error":"Request too large"}"#.to_vec(),
        );
    }
    let result = serde_json::from_slice(&bytes)
        .map_err(Error::from)
        .and_then(|op| execute(dirs, runtime, op));
    let (status, data) = match result {
        Ok(data) => (200, data),
        Err(e @ Error::InvalidState(_)) => (409, json!({"error":e.to_string()})),
        Err(e) => (400, json!({"error":e.to_string()})),
    };
    respond(
        req,
        status,
        "application/json",
        data.to_string().into_bytes(),
    )
}

pub(super) fn serve(dirs: Dirs, port: u16, no_open: bool) -> Result<()> {
    let server = Server::http(("127.0.0.1", port))
        .map_err(|e| Error::Other(anyhow::anyhow!("无法启动配置编辑器: {e}")))?;
    let token = crate::store::devices::random_token()?;
    let url = format!("http://{}/#{token}", server.server_addr());
    println!("{url}");
    eprintln!("配置目录 {}。按 Ctrl-C 关闭编辑器。", dirs.config.display());
    if !no_open {
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        if let Ok(mut child) = Command::new(opener)
            .arg(&url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let state = Arc::new((dirs, format!("Bearer {token}"), runtime));
    for req in server.incoming_requests() {
        let state = state.clone();
        std::thread::spawn(move || {
            if let Err(e) = handle(&state.0, state.2.handle(), &state.1, req) {
                tracing::debug!(%e,"配置编辑器连接断开");
            }
        });
    }
    Ok(())
}
