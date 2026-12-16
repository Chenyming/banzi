//! 通知(R-NTF-1;阶段 2b)。通过 ntfy 推送,每类事件各通知一次,带点击链接。
//!
//! 迁移来源:acp-mux `notify.rs`(去抖、发送函数注入的写法可以直接沿用)。
//! 发送失败只记日志,不重试,不影响主流程。

use crate::config::NotifyConfig;
use crate::ids::{AttentionId, SessionId, TaskId};

#[derive(Debug, Clone)]
pub enum Notice {
    /// 新的待处理项:权限请求、升级给我的问题、卡片待派发、合并待确认、记忆提议。
    Attention {
        id: AttentionId,
        title: String,
        body: String,
    },
    /// 任务转“等待我”(限额超出、中断等)。
    TaskWaiting {
        task: TaskId,
        reason: String,
    },
    /// 熔断。
    BreakerOpened {
        target: String,
        reason: String,
    },
    /// 重启后有中断任务。
    Recovered {
        interrupted_tasks: usize,
    },
    RecordingFailed {
        session: SessionId,
        reason: String,
    },
}

#[derive(Clone)]
pub struct Notifier {
    ntfy_url: std::sync::Arc<std::sync::RwLock<Option<String>>>,
}

impl Notifier {
    pub fn new(config: &NotifyConfig) -> Self {
        Self {
            ntfy_url: std::sync::Arc::new(std::sync::RwLock::new(config.ntfy_url.clone())),
        }
    }

    pub fn reload(&self, config: &NotifyConfig) {
        *self
            .ntfy_url
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config.ntfy_url.clone();
    }

    /// 每个通知仅尝试一次;失败只记日志,不阻塞业务。
    pub fn send(&self, notice: Notice) {
        let Some(url) = self
            .ntfy_url
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        else {
            return;
        };
        let (title, body, click) = match notice {
            Notice::Attention { id, title, body } => {
                (title, body, format!("banzi://attention/{id}"))
            }
            Notice::TaskWaiting { task, reason } => (
                format!("任务 {task} 等待处理"),
                reason,
                format!("banzi://task/{task}"),
            ),
            Notice::BreakerOpened { target, reason } => {
                (format!("熔断:{target}"), reason, "banzi://attention".into())
            }
            Notice::Recovered { interrupted_tasks } => (
                "banzi 已重启".into(),
                format!("{interrupted_tasks} 个任务等待恢复"),
                "banzi://attention".into(),
            ),
            Notice::RecordingFailed { session, reason } => (
                format!("会话 {session} 原始记录停止"),
                reason,
                format!("banzi://session/{session}"),
            ),
        };
        tokio::spawn(async move {
            let result = async {
                let client = reqwest::Client::builder()
                    .timeout(std::time::Duration::from_secs(10))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()?;
                client
                    .post(&url)
                    .header("Title", "banzi")
                    .header("Click", click)
                    .body(format!("{title}\n{body}"))
                    .send()
                    .await?
                    .error_for_status()?;
                Ok::<(), reqwest::Error>(())
            }
            .await;
            if let Err(error) = result {
                tracing::warn!(error=%error.without_url(),"通知发送失败");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn notices_send_one_ntfy_request_with_the_expected_click_target() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let notifier = Notifier::new(&NotifyConfig {
            ntfy_url: Some(format!("http://{}/probe", listener.local_addr().unwrap())),
        });
        let cases = [
            (
                Notice::Attention {
                    id: "n_1".into(),
                    title: "权限请求".into(),
                    body: "等待确认".into(),
                },
                "banzi://attention/n_1",
                "权限请求\n等待确认",
            ),
            (
                Notice::TaskWaiting {
                    task: "t_1".into(),
                    reason: "任务中断".into(),
                },
                "banzi://task/t_1",
                "任务 t_1 等待处理\n任务中断",
            ),
            (
                Notice::BreakerOpened {
                    target: "check".into(),
                    reason: "连续失败".into(),
                },
                "banzi://attention",
                "熔断:check\n连续失败",
            ),
            (
                Notice::Recovered {
                    interrupted_tasks: 2,
                },
                "banzi://attention",
                "banzi 已重启\n2 个任务等待恢复",
            ),
            (
                Notice::RecordingFailed {
                    session: "s_1".into(),
                    reason: "测试卷写满".into(),
                },
                "banzi://session/s_1",
                "会话 s_1 原始记录停止\n测试卷写满",
            ),
        ];
        let mut expected: HashMap<_, _> = cases
            .into_iter()
            .map(|(notice, click, body)| {
                notifier.send(notice);
                (body.to_owned(), click.to_owned())
            })
            .collect();

        tokio::time::timeout(Duration::from_secs(5), async {
            while !expected.is_empty() {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                assert_eq!(line.trim_end(), "POST /probe HTTP/1.1");
                let mut headers = HashMap::new();
                loop {
                    line.clear();
                    assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
                }
                let mut body = vec![0; headers["content-length"].parse().unwrap()];
                socket.read_exact(&mut body).await.unwrap();
                let body = String::from_utf8(body).unwrap();
                assert_eq!(headers["title"], "banzi");
                assert_eq!(Some(&headers["click"]), expected.remove(&body).as_ref());
                socket
                    .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                    .await
                    .unwrap();
            }
        })
        .await
        .expect("等待本地通知超时");
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err()
        );
    }
}
