//! 唤醒(方案 4.5;R-TASK-4、13;R-AUTH-5)。异步 + 唤醒:superagent 和调用工具的成员都不阻塞等待。
//!
//! - 被唤醒方空闲时立即投递一条标注为“系统”的消息;正在运行时排队,轮次结束后**合并成一条**投递;
//! - 每个事件只投递一次;投递结果不明时不重发,标记为待确认;
//! - 每个任务的唤醒次数有上限(`default_task_max_wakeups`),达到后任务转“等待我”;
//!   计数按“投递的消息条数”算(合并后的一条算一次),只计发给 superagent 的;
//! - 驱动方为我时没有 superagent 可唤醒:改为待处理项和通知。
//!
//! 机制:唤醒先进 `Runtime` 里按会话分的队列。目标会话空闲(`router.turn_state`)时立即把
//! 队列里的全部唤醒用 [`merge`] 合成一条,经 `router.prompt`(`Source::System`)投递;
//! 会话忙时留在队列里,等 `on_engine_event(TurnEnded)` 时再合并投递。
//! router 自己的排队发送队列只管我发的消息,两个队列不需要协调:router.prompt 在会话忙时
//! 本来就会排队,最坏情况是一条唤醒排在我的一条消息后面。

use crate::ids::{AssignmentId, ToolRequestId};

/// 一次唤醒的内容。
#[derive(Debug, Clone)]
pub enum Wake {
    /// 分派进入终态(给 superagent)。
    AssignmentEnded {
        assignment: AssignmentId,
        member: String,
        state: String,
        summary: String,
    },
    /// 成员受阻或提问(给 superagent)。
    AssignmentBlocked {
        assignment: AssignmentId,
        member: String,
        question: String,
    },
    /// 命令工具完成、失败或超时(给调用方成员)。
    ToolResult {
        request: ToolRequestId,
        tool: String,
        exit_code: Option<i32>,
        state: super::assignment::ToolRequestState,
        tail: String,
        log_path: String,
    },
    /// 命令工具多次失败(给 superagent,R-TOOL-6)。
    ToolFailing {
        member: String,
        tool: String,
        failures: u32,
    },
    /// `ask_me` 得到回答(给 superagent)。
    Answer { question: String, answer: String },
    /// 协作时我做了一个编排操作(给 superagent,R-TASK-13),如“我分派了 reviewer 审查 …”。
    MyAction { description: String },
    /// 我对某个成员说了话(给 superagent,R-AUTH-5)。
    MyMessage { member: String, content: String },
    /// 计划被批准或退回、合并的结果、熔断、接管后交还的摘要等一次性通告。
    Notice { text: String },
}

impl Wake {
    /// 单条唤醒的文字。措辞是给模型看的:说清楚发生了什么、对象是谁、它可以用哪个工具跟进。
    pub fn render(&self) -> String {
        match self {
            Wake::AssignmentEnded {
                assignment,
                member,
                state,
                summary,
            } => {
                format!(
                    "分派 {assignment}({member})已结束,状态:{state}。总结:{summary}。可用 get_result 查看结构化结果。"
                )
            }
            Wake::AssignmentBlocked {
                assignment,
                member,
                question,
            } => {
                format!(
                    "分派 {assignment}({member})受阻,需要回答:{question}。用 send_message 回答,判断不了时用 ask_me。"
                )
            }
            Wake::ToolResult {
                request,
                tool,
                exit_code,
                state,
                tail,
                log_path,
            } => {
                let status = match state {
                    super::assignment::ToolRequestState::Cancelled => "已取消".to_owned(),
                    super::assignment::ToolRequestState::TimedOut => "超时".to_owned(),
                    _ => exit_code
                        .map(|code| format!("退出码 {code}"))
                        .unwrap_or_else(|| "执行失败".into()),
                };
                format!(
                    "工具 {tool}(请求 {request}){status}。完整日志:{log_path}\n输出尾部:\n{tail}"
                )
            }
            Wake::ToolFailing {
                member,
                tool,
                failures,
            } => {
                format!(
                    "{member} 调用工具 {tool} 在当前统计窗口内失败 {failures} 次,已熔断;需要我重置后才能继续调用。"
                )
            }
            Wake::Answer { question, answer } => {
                format!("我对你的问题“{question}”的回答:{answer}")
            }
            Wake::MyAction { description } => format!("我{description}。"),
            Wake::MyMessage { member, content } => format!("我对 {member} 说了:{content}"),
            Wake::Notice { text } => text.clone(),
        }
    }
}

/// 把排队的多条唤醒合并成一条系统消息(R-TASK-4:两个成员同时完成时 superagent 只收到一条)。
pub fn merge(wakes: &[Wake]) -> String {
    match wakes {
        [] => String::new(),
        [single] => format!("[系统] {}", single.render()),
        many => {
            let mut text = format!("[系统] 在你工作期间发生了 {} 件事:", many.len());
            for (index, wake) in many.iter().enumerate() {
                text.push_str(&format!("\n{}. {}", index + 1, wake.render()));
            }
            text
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_completions_merge_into_one_message() {
        let wakes = [
            Wake::AssignmentEnded {
                assignment: AssignmentId::from_seq(1),
                member: "server-dev".into(),
                state: "done".into(),
                summary: "实现了广播".into(),
            },
            Wake::AssignmentEnded {
                assignment: AssignmentId::from_seq(2),
                member: "android-dev".into(),
                state: "done".into(),
                summary: "客户端已同步".into(),
            },
        ];
        let text = merge(&wakes);
        assert!(text.starts_with("[系统] 在你工作期间发生了 2 件事"));
        assert!(text.contains("1. 分派 a_1") && text.contains("2. 分派 a_2"));
        assert!(merge(&wakes[..1]).starts_with("[系统] 分派 a_1"));
    }
}
