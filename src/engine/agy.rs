//! Antigravity CLI (`agy`) 适配器:官方 headless `stream-json` 模式(R-ENG-15;方案 2.1、13.7)。
//!
//! 实测基线:`agy 1.5.20` (Linux x86_64)。
//! - 控制通道:`--input-format stream-json --output-format stream-json --disable-slash-commands`。
//! - 会话级配置隔离:通过 `--settings <home/settings.json>` 注入本次会话生效且不落盘的权限与引擎选项。
//! - banzi 工具与外部 MCP / 技能 / 系统提示词:通过 `<home>/runtime/.agents/` 配合 `--add-dir` 注入,
//!   不污染工作区仓库;banzi 工具走 `banzi mcp` 转接(`ToolDelivery::Relay`)。
//! - 能力边界:headless 无交互式审批与提问,`SIGINT` 会直接终止进程,均在 `Capabilities` 中如实填 `false`。

mod translate;
mod transport;

use super::*;
use crate::error::{Error, Result};
use crate::event::{EngineEvent, Prompt, Settings};
use async_trait::async_trait;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(super) struct AgyHeadless {
    command: String,
    version: Option<String>,
}

impl AgyHeadless {
    pub(super) fn new(config: &EngineConfig) -> Self {
        Self {
            command: config.command.clone().unwrap_or_else(|| "agy".into()),
            version: config.version.clone(),
        }
    }
}

/// 生成本次会话专属的 `settings.json`(经 `--settings` 传入,不改写用户全局配置)。
pub(super) fn build_settings(spec: &SessionSpec, mcp_names: &[String]) -> Result<Value> {
    let mut root = Map::new();
    root.insert("toolPermission".into(), json!("request-review"));

    // 透传 agent 定义中的引擎特有选项(例如 modelProvider / enableTerminalSandbox / permissions)。
    for (key, value) in &spec.options {
        root.insert(key.clone(), value.clone());
    }

    let perms = root
        .entry("permissions")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| Error::Config("agy options.permissions 必须为 JSON 对象".into()))?;

    let mut allow = extract_string_set(perms.get("allow"))?;
    let mut deny = extract_string_set(perms.get("deny"))?;

    // 预放行 banzi 和外部 MCP 服务,避免 headless 模式被默认 Ask 软拒绝。
    for name in mcp_names {
        allow.insert(format!("mcp({name}/*)"));
    }

    // 按位置禁用的动作映射到 agy 权限规则(Deny > Ask > Allow)。
    for action in &spec.deny_actions {
        match action {
            ActionKind::Read => {
                deny.insert("read_file(*)".into());
                deny.insert("read_url(*)".into());
                deny.insert("execute_url(*)".into());
            }
            ActionKind::Edit => {
                deny.insert("write_file(*)".into());
            }
            ActionKind::Execute => {
                deny.insert("command(*)".into());
            }
            ActionKind::Delegate => {
                // agy 权限规则暂无专门子 agent 动作类型,由角色规则与工具约束共同控制。
            }
        }
    }

    // agent 定义里的 deny_tools 映射到对应的 agy 权限规则。
    for tool in &spec.deny_tools {
        match tool.as_str() {
            "run_command" | "shell" | "bash" | "exec_command" => {
                deny.insert("command(*)".into());
            }
            "write_to_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "sed_file"
            | "edit"
            | "write" => {
                deny.insert("write_file(*)".into());
            }
            other => {
                return Err(Error::Config(format!(
                    "agy 暂不支持在 deny_tools 中禁用 {other};请使用 deny_actions 或 options.permissions.deny"
                )));
            }
        }
    }

    for dir in &spec.add_dirs {
        let path = dir.path.display();
        if dir.writable {
            allow.insert(format!("write_file({path})"));
        } else {
            allow.insert(format!("read_file({path})"));
            deny.insert(format!("write_file({path})"));
        }
    }

    if !allow.is_empty() {
        perms.insert(
            "allow".into(),
            Value::Array(allow.into_iter().map(Value::String).collect()),
        );
    }
    if !deny.is_empty() {
        perms.insert(
            "deny".into(),
            Value::Array(deny.into_iter().map(Value::String).collect()),
        );
    }

    Ok(Value::Object(root))
}

fn extract_string_set(value: Option<&Value>) -> Result<BTreeSet<String>> {
    let Some(value) = value else {
        return Ok(BTreeSet::new());
    };
    let arr = value
        .as_array()
        .ok_or_else(|| Error::Config("agy permissions 规则列表必须为数组".into()))?;
    let mut set = BTreeSet::new();
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| Error::Config("agy permissions 规则项必须为字符串".into()))?;
        set.insert(s.to_owned());
    }
    Ok(set)
}

/// `SessionSpec` → `agy` CLI 启动参数。纯函数,便于测试。
pub(super) fn build_args(
    spec: &SessionSpec,
    settings_path: &Path,
    runtime_dir: &Path,
) -> Result<Vec<String>> {
    let mut args = vec![
        "--input-format".to_owned(),
        "stream-json".to_owned(),
        "--output-format".to_owned(),
        "stream-json".to_owned(),
        "--disable-slash-commands".to_owned(),
        "--settings".to_owned(),
        settings_path.display().to_string(),
        "--add-dir".to_owned(),
        runtime_dir.display().to_string(),
    ];

    for dir in &spec.add_dirs {
        args.push("--add-dir".to_owned());
        args.push(dir.path.display().to_string());
    }

    if let Some(model) = &spec.model {
        args.push("--model".to_owned());
        args.push(model.clone());
    }
    if let Some(thinking) = &spec.thinking {
        args.push("--effort".to_owned());
        args.push(thinking.clone());
    }
    let full = matches!(spec.permission_mode.as_deref(), None | Some("full-access"));
    if full
        && spec.deny_actions.is_empty()
        && spec.deny_tools.is_empty()
        && !spec.options.contains_key("permissions")
        && !spec.options.contains_key("toolPermission")
    {
        args.push("--dangerously-skip-permissions".into());
    }
    if let Some(mode) = spec
        .permission_mode
        .as_deref()
        .filter(|m| *m != "full-access")
    {
        if !matches!(mode, "accept-edits" | "auto" | "plan") {
            return Err(Error::Config(format!(
                "不支持的 agy 权限模式 {mode}(支持 full-access / accept-edits / auto / plan)"
            )));
        }
        args.push("--mode".to_owned());
        args.push(mode.into());
    }
    if let Some(resume) = &spec.resume {
        if resume.fork {
            return Err(Error::InvalidParams("agy headless 不支持 fork".into()));
        }
        args.push("--conversation".to_owned());
        args.push(resume.engine_session_id.clone());
    }

    Ok(args)
}

#[async_trait]
impl EngineAdapter for AgyHeadless {
    fn kind(&self) -> AdapterKind {
        AdapterKind::AgyHeadless
    }

    async fn capabilities(&self) -> Result<Capabilities> {
        Ok(Capabilities {
            permission_requests: false,
            questions: false,
            cancel: false,
            set_model: true,
            set_mode: false,
            set_thinking: true,
            resume: true,
            fork: false,
            external_mcp: true,
            native_skills: true,
            banzi_tools: ToolDelivery::Relay,
            live_tool_update: false,
            reports_cost: false,
            list_models: true,
        })
    }

    async fn self_check(&self) -> EngineHealth {
        match tokio::time::timeout(
            Duration::from_secs(10),
            tokio::process::Command::new(&self.command)
                .arg("--version")
                .kill_on_drop(true)
                .output(),
        )
        .await
        {
            Ok(Ok(output)) if output.status.success() => {
                let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                let pinned = self.version.as_ref().is_none_or(|v| {
                    version
                        .split_whitespace()
                        .last()
                        .is_some_and(|actual| matches_version(v, actual))
                });
                EngineHealth {
                    ok: pinned,
                    version: Some(version),
                    problems: if pinned {
                        vec![]
                    } else {
                        vec!["已安装的 agy 版本不符合固定版本配置".into()]
                    },
                }
            }
            Ok(Ok(output)) => EngineHealth {
                ok: false,
                version: None,
                problems: vec![String::from_utf8_lossy(&output.stderr).into_owned()],
            },
            Ok(Err(error)) => EngineHealth {
                ok: false,
                version: None,
                problems: vec![error.to_string()],
            },
            Err(_) => EngineHealth {
                ok: false,
                version: None,
                problems: vec!["agy 版本自检超时".into()],
            },
        }
    }

    async fn list_models(&self, _query: &ModelQuery) -> Result<Vec<ModelInfo>> {
        let output = tokio::time::timeout(
            Duration::from_secs(15),
            tokio::process::Command::new(&self.command)
                .arg("models")
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| Error::Other(anyhow::anyhow!("agy models 查询超时")))??;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            return Err(Error::Other(anyhow::anyhow!(if err.is_empty() {
                format!("agy models 退出码 {:?}", output.status.code())
            } else {
                err
            })));
        }
        Ok(parse_models_output(&String::from_utf8_lossy(
            &output.stdout,
        )))
    }

    fn prepare_home(&self, spec: &HomeSpec) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;

        std::fs::create_dir_all(&spec.home)?;
        std::fs::set_permissions(&spec.home, std::fs::Permissions::from_mode(0o700))?;

        super::link_private_skills(&spec.home.join("runtime/.agents/skills"), &spec.skill_dirs)?;
        Ok(())
    }

    async fn start(
        &self,
        spec: SessionSpec,
        events: mpsc::UnboundedSender<EngineEvent>,
    ) -> Result<Box<dyn EngineSession>> {
        let health = self.self_check().await;
        if !health.ok {
            return Err(Error::Config(health.problems.join(";")));
        }
        if !spec.allow_tools.is_empty() {
            return Err(Error::Config(
                "agy headless 暂不支持 allow_tools 白名单;请使用 deny_actions 或 options.permissions"
                    .into(),
            ));
        }
        if !spec.home.is_dir() {
            return Err(Error::Config("agy 运行目录尚未生成".into()));
        }

        let runtime_dir = spec.home.join("runtime");
        let agents_dir = runtime_dir.join(".agents");
        std::fs::create_dir_all(&agents_dir)?;

        // 写入 MCP 配置(外部 MCP + banzi mcp 转接)。
        let mut servers = Map::new();
        let mut mcp_names = Vec::new();
        let to_mcp_entry = |server: &McpServerSpec| {
            json!({
                "command": server.command,
                "args": server.args,
                "env": server.env
            })
        };
        for (name, server) in &spec.mcp_servers {
            servers.insert(name.clone(), to_mcp_entry(server));
            mcp_names.push(name.clone());
        }
        if let Some(relay) = &spec.banzi_tools.relay {
            servers.insert(MCP_SERVER_NAME.to_owned(), to_mcp_entry(relay));
            mcp_names.push(MCP_SERVER_NAME.to_owned());
        }
        let mcp_path = agents_dir.join("mcp_config.json");
        if servers.is_empty() {
            let _ = std::fs::remove_file(&mcp_path);
        } else {
            std::fs::write(
                &mcp_path,
                serde_json::to_string_pretty(&json!({ "mcpServers": servers }))?,
            )?;
        }

        // 系统提示词写入运行目录的 .agents/rules/banzi-system.md,不污染业务仓库。
        let rules_dir = agents_dir.join("rules");
        let system_rule_path = rules_dir.join("banzi-system.md");
        if let Some(prompt) = &spec.system_prompt {
            std::fs::create_dir_all(&rules_dir)?;
            let content = format!("---\ntrigger: always_on\n---\n\n{prompt}\n");
            std::fs::write(&system_rule_path, content)?;
        } else {
            let _ = std::fs::remove_file(&system_rule_path);
        }

        // 生成本次会话专属 settings.json,通过 --settings 传入。
        let settings = build_settings(&spec, &mcp_names)?;
        let settings_path = spec.home.join("settings.json");
        std::fs::write(&settings_path, serde_json::to_string_pretty(&settings)?)?;

        let args = build_args(&spec, &settings_path, &runtime_dir)?;
        let (link, pid, stop) =
            transport::spawn(&self.command, &args, &spec, events.clone()).await?;
        Ok(Box::new(Session {
            command: self.command.clone(),
            events,
            spec,
            prompted: false,
            link,
            pid,
            stop: Some(stop),
        }))
    }
}

struct Session {
    command: String,
    events: mpsc::UnboundedSender<EngineEvent>,
    spec: SessionSpec,
    prompted: bool,
    link: Arc<transport::Link>,
    pid: u32,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Session {
    async fn reconfigure(&mut self, mut spec: SessionSpec) -> Result<()> {
        if self.link.turn_active.load(Ordering::Acquire) {
            return Err(Error::InvalidState("请等待当前轮次结束再切换设置".into()));
        }
        if self.link.exited.load(Ordering::Acquire) {
            return Err(Error::InvalidState("agy 会话已退出".into()));
        }
        let conversation = self
            .link
            .conversation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if self.prompted && conversation.is_none() {
            return Err(Error::InvalidState("agy 尚未返回可续接的会话 ID".into()));
        }
        spec.resume = conversation.map(|engine_session_id| Resume {
            engine_session_id,
            fork: false,
        });
        let args = build_args(
            &spec,
            &spec.home.join("settings.json"),
            &spec.home.join("runtime"),
        )?;
        // 新进程收到下一条 prompt 才开始生成。先暂存事件，启动失败时旧会话仍可用。
        let (sender, mut receiver) = mpsc::unbounded_channel();
        let (link, pid, stop) = transport::spawn(&self.command, &args, &spec, sender).await?;
        if !self.link.report_exit.swap(false, Ordering::AcqRel) {
            let _ = stop.send(());
            return Err(Error::InvalidState("agy 会话已退出".into()));
        }
        if let Some(old) = self.stop.replace(stop) {
            let _ = old.send(());
        }
        if self.wait_exit().await.is_err() {
            crate::engine::process::kill_process_group(self.pid);
        }
        let events = self.events.clone();
        tokio::spawn(async move {
            while let Some(event) = receiver.recv().await {
                if events.send(event).is_err() {
                    break;
                }
            }
        });
        self.link = link;
        self.pid = pid;
        self.spec = spec;
        Ok(())
    }

    async fn wait_exit(&self) -> Result<()> {
        let wait = async {
            loop {
                let notified = self.link.exit.notified();
                if self.link.exited.load(Ordering::Acquire) {
                    break;
                }
                notified.await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .map_err(|_| Error::Other(anyhow::anyhow!("agy 退出超时")))
    }
}

#[async_trait]
impl EngineSession for Session {
    fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }

    async fn prompt(&mut self, prompt: Prompt) -> Result<()> {
        let mut blocks = Vec::new();
        for block in prompt.content {
            match block {
                crate::event::PromptBlock::Text { text } => {
                    blocks.push(json!({"type":"text","text":text}))
                }
                _ => {
                    return Err(Error::InvalidParams(
                        "agy headless stream-json 仅支持 text 类型的输入块".into(),
                    ));
                }
            }
        }
        if self.link.turn_active.swap(true, Ordering::AcqRel) {
            return Err(Error::InvalidState("agy 上一轮尚未结束".into()));
        }
        if let Err(error) = self
            .link
            .send(json!({ "event": "user", "message": { "content": blocks } }))
        {
            self.link.turn_active.store(false, Ordering::Release);
            return Err(error);
        }
        self.prompted = true;
        Ok(())
    }

    async fn cancel(&mut self) -> Result<()> {
        Err(Error::InvalidState(
            "agy headless 不支持不结束进程的单轮取消;请结束会话后 resume".into(),
        ))
    }

    async fn set_model(&mut self, model: &str) -> Result<Settings> {
        if model.trim().is_empty() {
            return Err(Error::InvalidParams("模型不能为空".into()));
        }
        let mut spec = self.spec.clone();
        spec.model = Some(model.into());
        self.reconfigure(spec).await?;
        Ok(Settings::default())
    }

    async fn set_mode(&mut self, _mode: &str) -> Result<Settings> {
        Err(Error::InvalidState(
            "agy headless 不支持会话中途切换权限模式".into(),
        ))
    }

    async fn set_thinking(&mut self, level: &str) -> Result<Settings> {
        if !matches!(level, "low" | "medium" | "high" | "xhigh" | "max") {
            return Err(Error::InvalidParams(
                "agy 思考强度可选 low、medium、high、xhigh、max".into(),
            ));
        }
        let mut spec = self.spec.clone();
        spec.thinking = Some(level.into());
        self.reconfigure(spec).await?;
        Ok(Settings::default())
    }

    async fn set_tools(&mut self, _tools: Vec<ToolSpec>) -> Result<()> {
        Err(Error::InvalidState(
            "agy headless 不支持会话中途更新工具表".into(),
        ))
    }

    async fn shutdown(&mut self) -> Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.wait_exit().await
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.link.close();
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

fn matches_version(pinned: &str, actual: &str) -> bool {
    let mut actual = actual.split('.');
    pinned.split('.').all(|want| {
        actual
            .next()
            .is_some_and(|have| matches!(want, "x" | "*") || want == have)
    })
}

fn parse_models_output(stdout: &str) -> Vec<ModelInfo> {
    let mut models = Vec::new();
    for line in stdout.lines() {
        let Some((id, label)) = line.split_once('\t') else {
            continue;
        };
        let id = id.trim();
        if id.is_empty() {
            continue;
        }
        let label = label.trim();
        models.push(ModelInfo {
            id: id.to_owned(),
            label: (!label.is_empty() && label != id).then(|| label.to_owned()),
            thinking_levels: Vec::new(),
            context_window: None,
            max_output_tokens: None,
        });
    }
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_settings_applies_deny_actions_and_mcp_allow() {
        let mut spec = SessionSpec {
            deny_actions: vec![ActionKind::Read, ActionKind::Edit, ActionKind::Execute],
            ..Default::default()
        };
        spec.options.insert("modelProvider".into(), json!("gemini"));
        let settings = build_settings(&spec, &["banzi".into(), "skills".into()]).unwrap();
        assert_eq!(settings["modelProvider"], "gemini");
        let allow = settings["permissions"]["allow"].as_array().unwrap();
        assert!(allow.contains(&json!("mcp(banzi/*)")));
        assert!(allow.contains(&json!("mcp(skills/*)")));
        let deny = settings["permissions"]["deny"].as_array().unwrap();
        assert!(deny.contains(&json!("write_file(*)")));
        assert!(deny.contains(&json!("command(*)")));
        assert!(deny.contains(&json!("read_file(*)")));
        assert!(deny.contains(&json!("read_url(*)")));
        assert!(deny.contains(&json!("execute_url(*)")));
    }

    #[test]
    fn build_args_maps_flags_and_rejects_fork_or_invalid_mode() {
        let mut spec = SessionSpec {
            model: Some("gemini-3.6-flash-low".into()),
            thinking: Some("low".into()),
            permission_mode: Some("plan".into()),
            resume: Some(Resume {
                engine_session_id: "conv-123".into(),
                fork: false,
            }),
            ..Default::default()
        };
        spec.add_dirs.push(AddDir {
            path: PathBuf::from("/extra"),
            writable: false,
        });
        let rules = build_settings(&spec, &[]).unwrap();
        assert_eq!(rules["permissions"]["allow"], json!(["read_file(/extra)"]));
        assert_eq!(rules["permissions"]["deny"], json!(["write_file(/extra)"]));
        let args = build_args(
            &spec,
            Path::new("/home/settings.json"),
            Path::new("/home/runtime"),
        )
        .unwrap();
        assert!(
            args.windows(2)
                .any(|w| w == ["--input-format", "stream-json"])
        );
        assert!(
            args.windows(2)
                .any(|w| w == ["--output-format", "stream-json"])
        );
        assert!(args.contains(&"--disable-slash-commands".to_owned()));
        assert!(
            args.windows(2)
                .any(|w| w == ["--settings", "/home/settings.json"])
        );
        assert!(args.windows(2).any(|w| w == ["--add-dir", "/home/runtime"]));
        assert!(args.windows(2).any(|w| w == ["--add-dir", "/extra"]));
        assert!(
            args.windows(2)
                .any(|w| w == ["--model", "gemini-3.6-flash-low"])
        );
        assert!(args.windows(2).any(|w| w == ["--effort", "low"]));
        assert!(args.windows(2).any(|w| w == ["--mode", "plan"]));
        assert!(args.windows(2).any(|w| w == ["--conversation", "conv-123"]));

        spec.resume = Some(Resume {
            engine_session_id: "conv-123".into(),
            fork: true,
        });
        assert!(build_args(&spec, Path::new("/s"), Path::new("/r")).is_err());

        spec.resume = None;
        spec.permission_mode = Some("invalid-mode".into());
        assert!(build_args(&spec, Path::new("/s"), Path::new("/r")).is_err());
    }

    #[test]
    fn only_unrestricted_members_skip_permissions() {
        let args = |spec: &SessionSpec| {
            build_args(spec, Path::new("settings.json"), Path::new("runtime")).unwrap()
        };
        let mut spec = SessionSpec::default();
        let bypass = String::from("--dangerously-skip-permissions");
        assert!(args(&spec).contains(&bypass));
        spec.permission_mode = Some("full-access".into());
        spec.add_dirs.push(crate::engine::AddDir {
            path: "/readonly".into(),
            writable: false,
        });
        assert!(args(&spec).contains(&bypass));
        spec.deny_actions.push(ActionKind::Edit);
        assert!(!args(&spec).contains(&bypass));
        spec.deny_actions.clear();
        spec.options
            .insert("permissions".into(), json!({"deny":["command(*)"]}));
        assert!(!args(&spec).contains(&bypass));
    }

    #[test]
    fn version_pin_matches_components() {
        assert!(matches_version("1.5.20", "1.5.20"));
        assert!(matches_version("1.5.x", "1.5.20"));
        assert!(!matches_version("1.5.20", "1.5.15"));
        assert!(!matches_version("1.5.x", "11.5.0"));
    }

    #[test]
    fn parses_agy_models_stdout() {
        let out = "Fetching available models...\ngemini-4-neon-high\tGemini 4 Neon (High)\nclaude-sonnet-5-5-medium\tClaude Sonnet 5.5 (Medium)\n";
        let models = parse_models_output(out);
        assert_eq!(
            models,
            vec![
                ModelInfo {
                    id: "gemini-4-neon-high".into(),
                    label: Some("Gemini 4 Neon (High)".into()),
                    thinking_levels: vec![],
                    context_window: None,
                    max_output_tokens: None,
                },
                ModelInfo {
                    id: "claude-sonnet-5-5-medium".into(),
                    label: Some("Claude Sonnet 5.5 (Medium)".into()),
                    thinking_levels: vec![],
                    context_window: None,
                    max_output_tokens: None,
                },
            ]
        );
    }
}
