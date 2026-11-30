//! 外置适配器一致性检查。场景提示词由使用者提供,未触发的能力不能算通过。
use crate::{
    Error, Result,
    config::EngineConfig,
    engine::{self, EngineSession, SessionSpec, ToolDelivery, ToolSpec},
    event::{
        EngineEvent, EventPayload, PermissionDecision, Prompt, Source, StopReason, ToolCallResult,
    },
};
use serde_json::json;
use std::{path::PathBuf, time::Duration};
use tokio::sync::mpsc;

#[derive(Debug, clap::Args)]
pub struct Args {
    /// 可选测试配置 JSON:cwd、home、model、thinking、permission_mode、env、options。
    #[arg(long)]
    spec: Option<PathBuf>,
    #[arg(long, default_value = "请只回复 42。")]
    prompt: String,
    /// 能可靠触发权限请求的提示词;同一场景分别允许和拒绝。
    #[arg(long)]
    permission_prompt: Option<String>,
    /// 能触发名为 probe 的内带工具的提示词。
    #[arg(long)]
    tool_prompt: Option<String>,
    /// 能可靠触发提问的提示词;检查器回答 Blue。
    #[arg(long)]
    question_prompt: Option<String>,
    /// 能维持活动轮次的提示词;100ms 后请求取消。
    #[arg(long)]
    cancel_prompt: Option<String>,
    #[arg(long, default_value_t=60, value_parser=clap::value_parser!(u64).range(1..=600))]
    timeout: u64,
    /// 程序及其参数,放在 -- 后。
    #[arg(required = true, trailing_var_arg = true)]
    command: Vec<String>,
}
#[derive(Default)]
struct Observed {
    text: String,
    permissions: usize,
    tools: usize,
    questions: usize,
}
#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct CheckSpec {
    cwd: Option<PathBuf>,
    home: Option<PathBuf>,
    model: Option<String>,
    thinking: Option<String>,
    permission_mode: Option<String>,
    env: std::collections::BTreeMap<String, String>,
    options: std::collections::BTreeMap<String, serde_json::Value>,
}
async fn collect(
    events: &mut mpsc::UnboundedReceiver<EngineEvent>,
    allow: bool,
    cancelled: bool,
) -> Result<Observed> {
    let mut observed = Observed::default();
    while let Some(event) = events.recv().await {
        match event {
            EngineEvent::Event(EventPayload::AssistantDelta { text }) => {
                observed.text.push_str(&text)
            }
            EngineEvent::Permission(request) => {
                observed.permissions += 1;
                let _ = request.responder.send(if allow {
                    PermissionDecision::Allow {
                        updated_input: None,
                    }
                } else {
                    PermissionDecision::Deny {
                        message: "一致性检查拒绝分支".into(),
                    }
                });
            }
            EngineEvent::Question(request) => {
                observed.questions += 1;
                let _ = request.responder.send("Blue".into());
            }
            EngineEvent::ToolCall(request) => {
                if request.name != "probe" {
                    return Err(Error::InvalidState(format!(
                        "调用了未登记的测试工具:{}",
                        request.name
                    )));
                }
                observed.tools += 1;
                let _ = request.responder.send(ToolCallResult {
                    text: "42".into(),
                    is_error: false,
                });
            }
            EngineEvent::TurnEnded {
                error: Some(error), ..
            } => return Err(Error::InvalidState(error)),
            EngineEvent::TurnEnded { stop_reason, .. } => {
                if cancelled && stop_reason != StopReason::Cancelled {
                    return Err(Error::InvalidState("取消没有产生 cancelled 终态".into()));
                }
                return Ok(observed);
            }
            EngineEvent::Exited { code } => {
                return Err(Error::InvalidState(format!("轮次结束前进程退出:{code:?}")));
            }
            _ => {}
        }
    }
    Err(Error::InvalidState("适配器事件流提前关闭".into()))
}
async fn scenario(
    session: &mut dyn EngineSession,
    events: &mut mpsc::UnboundedReceiver<EngineEvent>,
    prompt: &str,
    kind: &str,
    timeout: u64,
) -> Result<()> {
    let result = tokio::time::timeout(Duration::from_secs(timeout), async {
        session.prompt(Prompt::text(Source::Me, prompt)).await?;
        if kind == "cancel" {
            tokio::time::sleep(Duration::from_millis(100)).await;
            session.cancel().await?;
        }
        let got = collect(events, kind == "permission_allow", kind == "cancel").await?;
        let valid = match kind {
            "permission_allow" | "permission_deny" => got.permissions > 0,
            "tool" => got.tools > 0 && got.text.contains("42"),
            "question" => got.questions > 0 && got.text.contains("Blue"),
            "cancel" => true,
            _ => !got.text.is_empty(),
        };
        if !valid {
            return Err(Error::InvalidState(format!(
                "未观察到 {kind} 的预期请求/结果,不能记为通过"
            )));
        }
        Ok(())
    })
    .await;
    result.map_err(|_| Error::InvalidState(format!("{kind} 超时")))?
}
pub async fn run(args: Args) -> Result<()> {
    let config: EngineConfig = serde_json::from_value(
        json!({"adapter":"external","command":args.command[0],"args":args.command[1..]}),
    )?;
    let adapter = engine::build_adapter(&config);
    let health = adapter.self_check().await;
    if !health.ok {
        return Err(Error::Config(health.problems.join(";")));
    }
    let capabilities = adapter.capabilities().await?;
    let input: CheckSpec = if let Some(path) = args.spec {
        serde_json::from_slice(&std::fs::read(path)?)?
    } else {
        CheckSpec::default()
    };
    let scratch = std::env::current_dir()?.join("tmp").join(format!(
        "adapter-check-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    std::fs::create_dir_all(&scratch)?;
    let mut spec = SessionSpec {
        cwd: input.cwd.unwrap_or_else(|| scratch.clone()),
        home: input.home.unwrap_or_else(|| scratch.join("home")),
        model: input.model,
        thinking: input.thinking,
        permission_mode: input.permission_mode,
        env: input.env,
        options: input.options,
        ..Default::default()
    };
    std::fs::create_dir_all(&spec.home)?;
    spec.stderr_log = Some(scratch.join("stderr.log"));
    if capabilities.banzi_tools == ToolDelivery::InBand {
        spec.banzi_tools.tools = vec![ToolSpec {
            name: "probe".into(),
            description: "一致性检查,返回计算结果42".into(),
            input_schema: json!({"type":"object","properties":{},"additionalProperties":false}),
        }];
    }
    let (sender, mut events) = mpsc::unbounded_channel();
    let mut session = adapter.start(spec, sender).await?;
    let mut checks = vec![json!({"name":"initialize/start","status":"passed"})];
    let mut failed = false;
    let scenarios = [
        ("prompt", true, Some(args.prompt.as_str())),
        (
            "permission_allow",
            capabilities.permission_requests,
            args.permission_prompt.as_deref(),
        ),
        (
            "permission_deny",
            capabilities.permission_requests,
            args.permission_prompt.as_deref(),
        ),
        (
            "tool",
            capabilities.banzi_tools == ToolDelivery::InBand,
            args.tool_prompt.as_deref(),
        ),
        (
            "question",
            capabilities.questions,
            args.question_prompt.as_deref(),
        ),
        ("cancel", capabilities.cancel, args.cancel_prompt.as_deref()),
    ];
    for (name, supported, prompt) in scenarios {
        if failed || !supported || prompt.is_none() {
            checks.push(json!({"name":name,"status":"skipped","reason":if failed{"此前场景失败"}else if !supported{"未声明能力"}else{"未提供触发场景"}}));
            continue;
        }
        match scenario(
            session.as_mut(),
            &mut events,
            prompt.unwrap_or_default(),
            name,
            args.timeout,
        )
        .await
        {
            Ok(()) => checks.push(json!({"name":name,"status":"passed"})),
            Err(error) => {
                failed = true;
                checks.push(json!({"name":name,"status":"failed","error":error.to_string()}));
            }
        }
    }
    match session.shutdown().await {
        Ok(()) => checks.push(json!({"name":"shutdown","status":"passed"})),
        Err(error) => {
            failed = true;
            checks.push(json!({"name":"shutdown","status":"failed","error":error.to_string()}));
        }
    }
    let report = json!({"protocol":engine::ADAPTER_PROTOCOL_VERSION,"capabilities":capabilities,"checks":checks,"artifacts":scratch});
    std::fs::write(
        scratch.join("report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    if failed {
        let problems = checks
            .iter()
            .filter(|c| c["status"] == "failed")
            .map(|c| format!("{}: {}", c["name"], c["error"]))
            .collect::<Vec<_>>();
        Err(Error::InvalidState(problems.join("；")))
    } else {
        Ok(())
    }
}
