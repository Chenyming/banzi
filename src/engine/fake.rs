//! fake 适配器(R-ENG-4、N-TEST-1):按本地脚本驱动真实 EngineEvent/responder 通道。
//! 未配置脚本时保留回声模式。每次 prompt 启动可取消的独立任务,不占住 host 的会话锁。
mod script;

use super::{
    Capabilities, EngineAdapter, EngineHealth, EngineSession, HomeSpec, SessionSpec, ToolDelivery,
    ToolSpec,
};
use crate::config::{AdapterKind, EngineConfig};
use crate::error::{Error, Result};
use crate::event::{
    EngineEvent, EventPayload, PermissionDecision, PermissionRequest, Prompt, PromptBlock,
    QuestionRequest, Settings, StopReason, ToolCallRequest,
};
use async_trait::async_trait;
use script::{Script, Step};
use std::collections::VecDeque;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use tokio::sync::{Mutex, RwLock, mpsc, oneshot};
use tokio::task::JoinHandle;

pub struct FakeAdapter {
    script: Option<String>,
}

impl FakeAdapter {
    pub fn new(config: &EngineConfig) -> Self {
        Self {
            script: config.script.clone(),
        }
    }
    fn load(&self) -> Result<Option<Script>> {
        self.script.as_deref().map(Script::load).transpose()
    }
}

#[async_trait]
impl EngineAdapter for FakeAdapter {
    fn kind(&self) -> AdapterKind {
        AdapterKind::Fake
    }
    fn declared_capabilities(&self) -> Option<Capabilities> {
        Some(Capabilities {
            permission_requests: true,
            questions: true,
            cancel: true,
            set_model: true,
            set_mode: true,
            set_thinking: true,
            resume: false,
            fork: false,
            external_mcp: false,
            native_skills: false,
            banzi_tools: ToolDelivery::InBand,
            live_tool_update: true,
            reports_cost: true,
            list_models: true,
        })
    }
    async fn list_models(&self, _query: &super::ModelQuery) -> Result<Vec<super::ModelInfo>> {
        Ok(
            ["test-model", "fake-reasoning", "fake-plain", "fake-unknown"]
                .into_iter()
                .map(|id| super::ModelInfo {
                    id: id.into(),
                    label: None,
                    thinking_levels: match id {
                        "test-model" => Some(vec!["low".into(), "medium".into()]),
                        "fake-reasoning" => Some(vec!["medium".into(), "high".into()]),
                        "fake-plain" => Some(vec![]),
                        _ => None,
                    },
                    context_window: None,
                    max_output_tokens: None,
                })
                .collect(),
        )
    }
    async fn self_check(&self) -> EngineHealth {
        let problems = self
            .load()
            .err()
            .map(|e| vec![e.to_string()])
            .unwrap_or_default();
        EngineHealth {
            ok: problems.is_empty(),
            version: Some("fake-script-1".into()),
            problems,
        }
    }
    fn prepare_home(&self, spec: &HomeSpec) -> Result<()> {
        std::fs::create_dir_all(&spec.home)?;
        Ok(())
    }
    async fn start(
        &self,
        spec: SessionSpec,
        events: mpsc::UnboundedSender<EngineEvent>,
    ) -> Result<Box<dyn EngineSession>> {
        if spec.resume.is_some() {
            return Err(Error::InvalidParams("fake 不支持 resume 或 fork".into()));
        }
        let script = self.load()?;
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        emit(
            &events,
            EngineEvent::EngineSessionId(format!(
                "fake-{}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            )),
        )?;
        Ok(Box::new(FakeSession {
            events,
            script,
            next_turn: 0,
            task: None,
            state: Arc::new(Mutex::new(State::Idle)),
            tools: Arc::new(RwLock::new(spec.banzi_tools.tools)),
        }))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Running,
    Exited,
}

struct FakeSession {
    events: mpsc::UnboundedSender<EngineEvent>,
    script: Option<Script>,
    next_turn: usize,
    task: Option<JoinHandle<()>>,
    state: Arc<Mutex<State>>,
    tools: Arc<RwLock<Vec<ToolSpec>>>,
}

impl FakeSession {
    async fn alive(&self) -> Result<()> {
        if *self.state.lock().await == State::Exited {
            Err(Error::InvalidState("fake 会话已退出".into()))
        } else {
            Ok(())
        }
    }
    async fn abort(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
            // 等任务被丢弃,确保 responder 已失效,取消后不会再发旧轮次事件。
            let _ = task.await;
        }
    }
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[async_trait]
impl EngineSession for FakeSession {
    fn permission_modes(&self) -> Option<Vec<String>> {
        Some(vec!["default".into(), "strict".into(), "plan".into()])
    }
    fn pid(&self) -> Option<u32> {
        None
    }
    async fn prompt(&mut self, prompt: Prompt) -> Result<()> {
        self.alive().await?;
        if *self.state.lock().await == State::Running {
            return Err(Error::InvalidState(
                "fake 会话正忙,请等待或取消当前轮次".into(),
            ));
        }
        let text: String = prompt
            .content
            .iter()
            .filter_map(|b| match b {
                PromptBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let steps = match &self.script {
            Some(script) => script.steps(self.next_turn, &text)?,
            None => vec![Step::Message {
                text: format!("fake: {text}"),
            }],
        };
        self.abort().await;
        *self.state.lock().await = State::Running;
        self.next_turn += 1;
        let (events, state, tools) = (self.events.clone(), self.state.clone(), self.tools.clone());
        self.task = Some(tokio::spawn(async move {
            let outcome = run(steps, &events, &tools).await;
            let mut state = state.lock().await;
            let event = match outcome {
                Ok(event @ EngineEvent::Exited { .. }) => {
                    *state = State::Exited;
                    event
                }
                Ok(event) => {
                    *state = State::Idle;
                    event
                }
                Err(error) => {
                    *state = State::Idle;
                    EngineEvent::TurnEnded {
                        stop_reason: StopReason::Error,
                        cost_usd: None,
                        error: Some(error.to_string()),
                    }
                }
            };
            // 终态与事件在同一把锁内提交,避免自然结束和取消各发一次终态。
            let _ = events.send(event);
        }));
        Ok(())
    }
    async fn cancel(&mut self) -> Result<()> {
        self.alive().await?;
        self.abort().await;
        let mut state = self.state.lock().await;
        if *state == State::Running {
            *state = State::Idle;
            emit(
                &self.events,
                EngineEvent::TurnEnded {
                    stop_reason: StopReason::Cancelled,
                    cost_usd: None,
                    error: None,
                },
            )?;
        }
        Ok(())
    }
    // fake 不调用模型,这些控制只模拟成功应答,不会影响脚本或消费轮次。
    async fn set_model(&mut self, model: &str) -> Result<Settings> {
        self.alive().await?;
        Ok(Settings {
            thinking: (model == "fake-plain").then_some(None),
            ..Settings::default()
        })
    }
    async fn set_mode(&mut self, _mode: &str) -> Result<Settings> {
        self.alive().await?;
        Ok(Settings::default())
    }
    async fn set_thinking(&mut self, _level: &str) -> Result<Settings> {
        self.alive().await?;
        Ok(Settings::default())
    }
    async fn set_tools(&mut self, tools: Vec<ToolSpec>) -> Result<()> {
        self.alive().await?;
        *self.tools.write().await = tools;
        Ok(())
    }
    async fn shutdown(&mut self) -> Result<()> {
        self.abort().await;
        let mut state = self.state.lock().await;
        if *state != State::Exited {
            *state = State::Exited;
            emit(&self.events, EngineEvent::Exited { code: Some(0) })?;
        }
        Ok(())
    }
}

fn emit(events: &mpsc::UnboundedSender<EngineEvent>, event: EngineEvent) -> Result<()> {
    events
        .send(event)
        .map_err(|_| Error::InvalidState("fake 事件接收端已关闭".into()))
}
fn message(text: String) -> EngineEvent {
    EngineEvent::Event(EventPayload::AssistantDelta { text })
}
fn prepend(queue: &mut VecDeque<Step>, steps: Vec<Step>) {
    for step in steps.into_iter().rev() {
        queue.push_front(step);
    }
}

async fn run(
    steps: Vec<Step>,
    events: &mpsc::UnboundedSender<EngineEvent>,
    tools: &RwLock<Vec<ToolSpec>>,
) -> Result<EngineEvent> {
    let mut queue = VecDeque::from(steps);
    while let Some(step) = queue.pop_front() {
        // 连续输出也给取消和其他会话让出执行机会。
        tokio::task::yield_now().await;
        match step {
            Step::Message { text } => emit(events, message(text))?,
            Step::Thought { text } => emit(
                events,
                EngineEvent::Event(EventPayload::ThoughtDelta { text }),
            )?,
            Step::Update { event } => emit(events, EngineEvent::Event(event))?,
            Step::Delay { ms } => tokio::time::sleep(std::time::Duration::from_millis(ms)).await,
            Step::Wait => std::future::pending::<()>().await,
            Step::Exit { code } => return Ok(EngineEvent::Exited { code }),
            Step::End {
                stop_reason,
                cost_usd,
                error,
            } => {
                return Ok(EngineEvent::TurnEnded {
                    stop_reason,
                    cost_usd,
                    error,
                });
            }
            Step::Permission {
                action,
                tool_name,
                input,
                tool_call_id,
                proposed_diff,
                on_allow,
                on_deny,
            } => {
                let (responder, answer) = oneshot::channel();
                emit(
                    events,
                    EngineEvent::Permission(PermissionRequest {
                        action,
                        tool_name,
                        input,
                        tool_call_id,
                        proposed_diff,
                        responder,
                    }),
                )?;
                let decision = answer
                    .await
                    .map_err(|_| Error::InvalidState("fake 权限回答通道已关闭".into()))?;
                // 只模拟分支,绝不执行 input 内的命令或文件操作。
                prepend(
                    &mut queue,
                    match decision {
                        PermissionDecision::Allow { .. } => on_allow,
                        PermissionDecision::Deny { .. } => on_deny,
                    },
                );
            }
            Step::Question {
                question,
                options,
                mut answers,
                otherwise,
            } => {
                let (responder, answer) = oneshot::channel();
                emit(
                    events,
                    EngineEvent::Question(QuestionRequest {
                        question,
                        options,
                        responder,
                    }),
                )?;
                let answer = answer
                    .await
                    .map_err(|_| Error::InvalidState("fake 提问回答通道已关闭".into()))?;
                prepend(&mut queue, answers.remove(&answer).unwrap_or(otherwise));
            }
            Step::Tool {
                name,
                arguments,
                echo_result,
                on_success,
                on_error,
            } => {
                if !tools.read().await.iter().any(|t| t.name == name) {
                    return Err(Error::Denied(format!(
                        "fake 工具 {name} 不在当前会话工具表中"
                    )));
                }
                let (responder, answer) = oneshot::channel();
                emit(
                    events,
                    EngineEvent::ToolCall(ToolCallRequest {
                        name,
                        arguments,
                        responder,
                    }),
                )?;
                let result = answer
                    .await
                    .map_err(|_| Error::InvalidState("fake 工具结果通道已关闭".into()))?;
                if echo_result {
                    emit(events, message(result.text))?;
                }
                prepend(
                    &mut queue,
                    if result.is_error {
                        on_error
                    } else {
                        on_success
                    },
                );
            }
        }
    }
    Ok(EngineEvent::TurnEnded {
        stop_reason: StopReason::EndTurn,
        cost_usd: None,
        error: None,
    })
}
