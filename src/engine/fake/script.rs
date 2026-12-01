//! fake 的本地脚本格式;版本独立于客户端协议,详见 docs/api/06-fake.md。
use crate::error::{Error, Result};
use crate::event::{EventPayload, StopReason, ToolAction};
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Script {
    version: u32,
    pub turns: Vec<Turn>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Turn {
    pub contains: Option<String>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
#[allow(clippy::large_enum_variant)]
pub(super) enum Step {
    Message {
        text: String,
    },
    Thought {
        text: String,
    },
    Update {
        event: EventPayload,
    },
    Delay {
        ms: u64,
    },
    Wait,
    Exit {
        code: Option<i32>,
    },
    End {
        #[serde(default = "end_turn")]
        stop_reason: StopReason,
        cost_usd: Option<f64>,
        error: Option<String>,
    },
    Permission {
        action: ToolAction,
        tool_name: String,
        input: serde_json::Value,
        tool_call_id: Option<String>,
        #[serde(default)]
        proposed_diff: Vec<crate::event::FileDiff>,
        #[serde(default)]
        on_allow: Vec<Step>,
        #[serde(default)]
        on_deny: Vec<Step>,
    },
    Question {
        question: String,
        #[serde(default)]
        options: Vec<crate::event::QuestionOption>,
        #[serde(default)]
        answers: BTreeMap<String, Vec<Step>>,
        #[serde(default)]
        otherwise: Vec<Step>,
    },
    Tool {
        name: String,
        arguments: serde_json::Value,
        #[serde(default)]
        echo_result: bool,
        #[serde(default)]
        on_success: Vec<Step>,
        #[serde(default)]
        on_error: Vec<Step>,
    },
}

fn end_turn() -> StopReason {
    StopReason::EndTurn
}

impl Script {
    pub fn load(path: &str) -> Result<Self> {
        let text = std::fs::read_to_string(crate::paths::expand_tilde(path))
            .map_err(|e| Error::Config(format!("读取 fake 脚本 {path} 失败:{e}")))?;
        let script: Self = serde_json::from_str(&text)
            .map_err(|e| Error::Config(format!("fake 脚本 {path} 格式错误:{e}")))?;
        if script.version != 2 {
            return Err(Error::Config(format!(
                "fake 脚本版本 {} 不支持,需要 2",
                script.version
            )));
        }
        for turn in &script.turns {
            validate_steps(&turn.steps)?;
        }
        Ok(script)
    }

    pub fn steps(&self, index: usize, text: &str) -> Result<Vec<Step>> {
        let turn = self.turns.get(index).ok_or_else(|| {
            Error::InvalidState(format!("fake 脚本已耗尽:没有第 {} 轮", index + 1))
        })?;
        if let Some(expected) = &turn.contains
            && !text.contains(expected)
        {
            return Err(Error::InvalidParams(format!(
                "fake 第 {} 轮要求 prompt 包含 {expected:?}",
                index + 1
            )));
        }
        Ok(turn.steps.clone())
    }
}

fn validate_steps(steps: &[Step]) -> Result<()> {
    for step in steps {
        match step {
            Step::Update { event } if !event.is_engine_update() => {
                return Err(Error::Config("fake update 只支持引擎输出事件".into()));
            }
            Step::End {
                cost_usd: Some(cost),
                ..
            } if !cost.is_finite() || *cost < 0.0 => {
                return Err(Error::Config("fake cost_usd 必须是非负有限数".into()));
            }
            Step::Permission {
                on_allow, on_deny, ..
            } => {
                validate_steps(on_allow)?;
                validate_steps(on_deny)?;
            }
            Step::Question {
                answers, otherwise, ..
            } => {
                for branch in answers.values() {
                    validate_steps(branch)?;
                }
                validate_steps(otherwise)?;
            }
            Step::Tool {
                on_success,
                on_error,
                ..
            } => {
                validate_steps(on_success)?;
                validate_steps(on_error)?;
            }
            _ => {}
        }
    }
    Ok(())
}
