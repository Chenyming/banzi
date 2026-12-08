//! 从二进制中的 Vite 构建产物提供 Web 页面和静态资源。
use crate::error::{Error, Result};
use include_dir::{Dir, include_dir};
use tokio::{io::AsyncWriteExt, net::TcpStream};

static DIST: Dir<'_> = include_dir!("$OUT_DIR/web");

pub(crate) fn asset(name: &str) -> Option<(&'static str, &'static [u8])> {
    let file = DIST.get_file(name)?;
    let mime = mime_guess::from_path(file.path())
        .first_raw()
        .unwrap_or("application/octet-stream");
    Some((mime, file.contents()))
}

pub(super) struct Response {
    header: String,
    body: &'static [u8],
}

impl Response {
    pub(super) async fn send(self, stream: &mut TcpStream) -> std::io::Result<()> {
        stream.write_all(self.header.as_bytes()).await?;
        stream.write_all(self.body).await
    }
}

/// 构造普通 HTTP 应答，升级请求交回原有的 WebSocket 握手和设备认证。
pub(super) fn response(header: &[u8]) -> Result<Option<Response>> {
    let mut headers = [httparse::EMPTY_HEADER; 124];
    let mut request = httparse::Request::new(&mut headers);
    if request
        .parse(header)
        .map_err(|e| Error::InvalidParams(e.to_string()))?
        .is_partial()
    {
        return Err(Error::InvalidParams("HTTP 请求头不完整".into()));
    }
    let target = request.path.unwrap_or_default();
    let path = target.split_once('?').map_or(target, |(path, _)| path);
    if path != "/health"
        && request.headers.iter().any(|h| {
            h.name.eq_ignore_ascii_case("upgrade") && h.value.eq_ignore_ascii_case(b"websocket")
        })
    {
        return Ok(None);
    }

    let method = request.method.unwrap_or_default();
    let (status, mime, body, extra): (_, _, &[u8], _) = match (method, path) {
        ("GET" | "HEAD", "/health") => ("200 OK", "text/plain", b"ok", ""),
        ("GET" | "HEAD", "/ws") => (
            "426 Upgrade Required",
            "text/plain",
            b"",
            "Upgrade: websocket\r\n",
        ),
        ("GET" | "HEAD", path) => {
            let name = if path == "/" {
                "index.html"
            } else {
                path.strip_prefix('/').unwrap_or("")
            };
            match (name != "config.html").then(|| asset(name)).flatten() {
                Some((mime, contents)) => ("200 OK", mime, contents, ""),
                None => ("404 Not Found", "text/plain", b"", ""),
            }
        }
        _ => (
            "405 Method Not Allowed",
            "text/plain",
            b"",
            "Allow: GET, HEAD\r\n",
        ),
    };
    let cache = if status == "200 OK" && path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: {cache}\r\nX-Content-Type-Options: nosniff\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    );
    Ok(Some(Response {
        header,
        body: if method == "HEAD" { &[] } else { body },
    }))
}
