//! 有界 NDJSON 输入。未结束的一行也受限,取消读取不会丢失已消费的片段。
use std::io;
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// 单帧最多 16MiB UTF-8 字节,不含 LF;CRLF 中的 CR 计入限制。
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

pub struct Lines<R> {
    reader: R,
    partial: Vec<u8>,
    failed: bool,
    limit: usize,
}
impl<R: AsyncBufRead + Unpin> Lines<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            partial: Vec::new(),
            failed: false,
            limit: MAX_FRAME_BYTES,
        }
    }

    /// 可用于 select!:所有已读取字节保存在 self,唯一 await 是不消费输入的 fill_buf。
    /// 错误后不再解析后续字节,调用方必须关闭连接。
    pub async fn next_line(&mut self) -> io::Result<Option<String>> {
        if self.failed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "协议输入已失效,请关闭连接",
            ));
        }
        loop {
            let bytes = match self.reader.fill_buf().await {
                Ok(bytes) => bytes,
                Err(error) => {
                    self.failed = true;
                    self.partial.clear();
                    return Err(error);
                }
            };
            let end = bytes.iter().position(|b| *b == b'\n');
            let count = end.unwrap_or(bytes.len());
            if count > self.limit - self.partial.len() {
                self.failed = true;
                self.partial.clear();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("协议帧超过 {} 字节上限", self.limit),
                ));
            }
            let eof = bytes.is_empty();
            self.partial.extend_from_slice(&bytes[..count]);
            self.reader.consume(count + usize::from(end.is_some()));
            if eof && self.partial.is_empty() {
                return Ok(None);
            }
            if eof || end.is_some() {
                let mut line = std::mem::take(&mut self.partial);
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return match String::from_utf8(line) {
                    Ok(line) => Ok(Some(line)),
                    Err(_) => {
                        self.failed = true;
                        Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "协议帧不是有效 UTF-8",
                        ))
                    }
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn boundaries_utf8_eof_and_fail_closed() {
        let mut lines = Lines::new(BufReader::with_capacity(2, &b"abc\n\r\nlast"[..]));
        lines.limit = 4;
        for expected in ["abc", "", "last"] {
            assert_eq!(lines.next_line().await.unwrap().as_deref(), Some(expected));
        }
        assert!(lines.next_line().await.unwrap().is_none());
        for input in [&b"abcde\nvalid\n"[..], &b"abcde"[..], &b"\xff\nvalid\n"[..]] {
            let mut lines = Lines::new(BufReader::with_capacity(2, input));
            lines.limit = 4;
            assert_eq!(
                lines.next_line().await.unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert!(lines.next_line().await.is_err(), "出错后不得解析后续帧");
        }
        let mut lines = Lines::new(&b"1234\n"[..]);
        lines.limit = 4;
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("1234"));
    }

    #[tokio::test]
    async fn cancelled_reads_preserve_partial_utf8() {
        let (mut writer, reader) = tokio::io::duplex(32);
        let mut lines = Lines::new(BufReader::with_capacity(2, reader));
        let text = "取消读取后保留".as_bytes();
        writer.write_all(&text[..2]).await.unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), lines.next_line())
                .await
                .is_err()
        );
        writer.write_all(&text[2..]).await.unwrap();
        writer.write_all(b"\nnext\n").await.unwrap();
        assert_eq!(
            lines.next_line().await.unwrap().as_deref(),
            Some("取消读取后保留")
        );
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("next"));
    }

    #[tokio::test]
    async fn oversize_without_newline_fails_without_waiting_for_eof() {
        let (mut writer, reader) = tokio::io::duplex(32);
        let mut lines = Lines::new(BufReader::new(reader));
        lines.limit = 4;
        writer.write_all(b"12345").await.unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(1), lines.next_line())
            .await
            .unwrap();
        assert!(result.is_err());
    }
}
