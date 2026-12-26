//! Codex 0.156.0 app-server;控制消息与内带工具均经同一条官方 stdio 通道。
mod translate;
mod transport;
use super::*;
use crate::error::{Error, Result};
use crate::event::{EngineEvent, Settings};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(super) struct CodexAppServer {
    command: String,
    version: Option<String>,
}
impl CodexAppServer {
    pub(super) fn new(config: &EngineConfig) -> Self {
        Self {
            command: config.command.clone().unwrap_or_else(|| "codex".into()),
            version: config.version.clone(),
        }
    }
}
#[async_trait]
impl EngineAdapter for CodexAppServer {
    fn kind(&self) -> AdapterKind {
        AdapterKind::CodexAppServer
    }
    fn declared_capabilities(&self) -> Option<Capabilities> {
        Some(Capabilities {
            permission_requests: true,
            questions: true,
            cancel: true,
            set_model: true,
            set_mode: true,
            set_thinking: true,
            resume: true,
            fork: false,
            external_mcp: true,
            native_skills: true,
            banzi_tools: ToolDelivery::InBand,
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
                        vec!["已安装版本不符合固定版本配置".into()]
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
                problems: vec!["Codex 版本自检超时".into()],
            },
        }
    }
    async fn list_models(&self, query: &ModelQuery) -> Result<Vec<ModelInfo>> {
        let temp = tempfile::tempdir()?;
        let auth_home = query
            .auth_home
            .clone()
            .unwrap_or_else(|| crate::paths::expand_tilde("~/.codex"));
        self.prepare_home(&HomeSpec {
            home: temp.path().to_path_buf(),
            auth_home,
            isolate_native_memory: true,
            skill_dirs: Vec::new(),
        })?;
        let spec = SessionSpec {
            cwd: temp.path().to_path_buf(),
            home: temp.path().to_path_buf(),
            ..SessionSpec::default()
        };
        let (events, _rx) = mpsc::unbounded_channel();
        let (link, _pid, stop) = transport::spawn(&self.command, &spec, events).await?;
        let result = tokio::time::timeout(Duration::from_secs(15), async {
            link.rpc(
                "initialize",
                json!({
                    "clientInfo": { "name": "banzi", "version": env!("CARGO_PKG_VERSION") },
                    "capabilities": { "experimentalApi": true }
                }),
            )
            .await?;
            link.send(json!({ "method": "initialized" }))?;
            let mut models = Vec::new();
            let mut cursor: Option<String> = None;
            for _ in 0..10 {
                let mut params = json!({ "limit": 100, "includeHidden": false });
                if let Some(next) = &cursor {
                    params["cursor"] = json!(next);
                }
                let page = link.rpc("model/list", params).await?;
                let (items, next) = parse_model_list(&page);
                models.extend(items);
                match next {
                    Some(next) if !next.is_empty() => cursor = Some(next),
                    _ => break,
                }
            }
            Ok::<_, Error>(models)
        })
        .await;
        link.close();
        let _ = stop.send(());
        match result {
            Ok(inner) => inner,
            Err(_) => Err(Error::Other(anyhow::anyhow!("Codex model/list 查询超时"))),
        }
    }

    fn prepare_home(&self, spec: &HomeSpec) -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        std::fs::create_dir_all(&spec.home)?;
        std::fs::set_permissions(&spec.home, std::fs::Permissions::from_mode(0o700))?;
        let auth = spec.home.join("auth.json");
        let source = spec.auth_home.join("auth.json");
        if source.exists() && !auth.exists() {
            symlink(&source, &auth)?;
        }
        super::link_private_skills(&spec.home.join("skills"), &spec.skill_dirs)?;
        let config = json!({"features":{"memories":!spec.isolate_native_memory},"skills":{"bundled":{"enabled":false}},"memories":{"generate_memories":!spec.isolate_native_memory,"use_memories":!spec.isolate_native_memory}});
        let config: toml::Value = serde_json::from_value(config)?;
        std::fs::write(
            spec.home.join("config.toml"),
            toml::to_string(&config).map_err(|e| Error::Other(e.into()))?,
        )?;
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
                "此版 Codex 未验证引擎工具白名单;请使用 deny_actions 或权限策略".into(),
            ));
        }
        if spec.resume.as_ref().is_some_and(|r| r.fork) {
            return Err(Error::InvalidParams("Codex fork 未验证".into()));
        }
        if !spec.home.is_dir() {
            return Err(Error::Config("Codex 运行目录尚未生成".into()));
        }
        // MCP 凭据只写私有配置文件,不进入原始 RPC 录制。
        let config_path = spec.home.join("config.toml");
        let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&config_path)?)
            .map_err(|e| Error::Config(e.to_string()))?;
        let mut overrides = serde_json::Map::from_iter(spec.options.clone());
        enforce_memory_isolation(&mut overrides, &config)?;
        enforce_role_restrictions(&mut overrides, &spec)?;
        let forced_read = spec.deny_actions.contains(&ActionKind::Edit);
        let root = config
            .as_table_mut()
            .ok_or_else(|| Error::Config("Codex 配置应为 TOML 表".into()))?;
        if let Some(model) = &spec.model {
            root.insert("model".into(), toml::Value::String(model.clone()));
        }
        if let Some(effort) = &spec.thinking {
            root.insert(
                "model_reasoning_effort".into(),
                toml::Value::String(effort.clone()),
            );
        }
        let mut table = toml::map::Map::new();
        for (name, server) in &spec.mcp_servers {
            table.insert(
                name.clone(),
                toml::Value::try_from(
                    json!({"command":server.command,"args":server.args,"env":server.env}),
                )
                .map_err(|e| Error::Other(e.into()))?,
            );
        }
        config
            .as_table_mut()
            .ok_or_else(|| Error::Config("Codex 配置应为 TOML 表".into()))?
            .insert("mcp_servers".into(), toml::Value::Table(table));
        std::fs::write(
            &config_path,
            toml::to_string(&config).map_err(|e| Error::Other(e.into()))?,
        )?;
        let (link, pid, stop) = transport::spawn(&self.command, &spec, events.clone()).await?;
        link.rpc("initialize",json!({"clientInfo":{"name":"banzi","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})).await?;
        link.send(json!({"method":"initialized"}))?;
        let listing = link
            .rpc("skills/list", json!({"cwds":[spec.cwd],"forceReload":true}))
            .await?;
        let allowed: Vec<_> = spec
            .skills
            .dirs
            .iter()
            .map(std::fs::canonicalize)
            .collect::<std::io::Result<_>>()?;
        if let Some(groups) = listing["data"].as_array() {
            for group in groups {
                if let Some(skills) = group["skills"].as_array() {
                    for skill in skills {
                        if let Some(path) = skill["path"].as_str() {
                            let enabled = std::fs::canonicalize(path)
                                .is_ok_and(|p| allowed.iter().any(|root| p.starts_with(root)));
                            link.rpc(
                                "skills/config/write",
                                json!({"path":path,"enabled":enabled}),
                            )
                            .await?;
                        }
                    }
                }
            }
        }
        let mode = spec
            .permission_mode
            .clone()
            .unwrap_or_else(|| "danger-full-access".into());
        let mode = if mode == "full-access" {
            "danger-full-access"
        } else {
            &mode
        };
        let sandbox = if forced_read {
            "read-only"
        } else {
            match mode {
                "read-only" | "workspace-write" | "danger-full-access" => mode,
                _ => return Err(Error::Config(format!("不支持的 Codex 权限模式 {mode}"))),
            }
        };
        let tools:Vec<_>=spec.banzi_tools.tools.iter().map(|t|json!({"type":"function","name":t.name,"description":t.description,"inputSchema":t.input_schema})).collect();
        let mut params = json!({"cwd":spec.cwd,"model":spec.model,"approvalPolicy":approval_policy(sandbox),"approvalsReviewer":"user","sandbox":sandbox,"developerInstructions":spec.system_prompt,"config":overrides});
        let method = if let Some(resume) = &spec.resume {
            params["threadId"] = json!(resume.engine_session_id);
            "thread/resume"
        } else {
            params["dynamicTools"] = json!(tools);
            params["allowProviderModelFallback"] = json!(false);
            "thread/start"
        };
        let response = link.rpc(method, params).await?;
        let actual_sandbox = response["sandbox"]["type"]
            .as_str()
            .and_then(|mode| match mode {
                "dangerFullAccess" => Some("danger-full-access"),
                "workspaceWrite" => Some("workspace-write"),
                "readOnly" => Some("read-only"),
                _ => None,
            })
            .unwrap_or(sandbox);
        let mode_reason = if forced_read {
            Some("当前岗位只读".to_owned())
        } else if actual_sandbox != sandbox {
            Some("引擎返回了不同的实际权限模式".to_owned())
        } else {
            None
        };
        let thread = response["thread"]["id"]
            .as_str()
            .ok_or_else(|| Error::InvalidState("Codex 未返回 thread.id".into()))?
            .to_owned();
        let _ = events.send(EngineEvent::EngineSessionId(thread.clone()));
        let roots = std::iter::once(spec.cwd.clone())
            .chain(
                spec.add_dirs
                    .iter()
                    .filter(|d| d.writable)
                    .map(|d| d.path.clone()),
            )
            .collect();
        Ok(Box::new(Session {
            link,
            thread,
            pid,
            stop: Some(stop),
            model: spec.model,
            thinking: spec.thinking,
            mode: actual_sandbox.into(),
            mode_reason,
            forced_read,
            roots,
            tools: spec.banzi_tools.tools,
        }))
    }
}

/// 启动与恢复使用相同约束。两种表示都核对，避免依赖上游合并整张表与点分键的顺序。
fn require_option(
    options: &mut serde_json::Map<String, Value>,
    path: &str,
    required: Value,
) -> Result<()> {
    let conflict = || Error::Config(format!("options.{path} 不能覆盖系统约束"));
    if options.get(path).is_some_and(|v| v != &required) {
        return Err(conflict());
    }
    if let Some((table, key)) = path.split_once('.')
        && let Some(value) = options.get_mut(table)
    {
        let nested = value.as_object_mut().ok_or_else(conflict)?;
        if nested.get(key).is_some_and(|v| v != &required) {
            return Err(conflict());
        }
        nested.insert(key.to_owned(), required.clone());
    }
    options.insert(path.into(), required);
    Ok(())
}

fn enforce_role_restrictions(
    options: &mut serde_json::Map<String, Value>,
    spec: &SessionSpec,
) -> Result<()> {
    let denied = |kind| spec.deny_actions.contains(&kind);
    if spec
        .deny_tools
        .iter()
        .any(|s| !matches!(s.as_str(), "shell" | "exec_command" | "shell_command"))
    {
        return Err(Error::Config(
            "此版 Codex 只支持禁用 Shell 工具，请核对 deny_tools".into(),
        ));
    }
    let no_shell = denied(ActionKind::Execute) || !spec.deny_tools.is_empty();
    if denied(ActionKind::Delegate) {
        require_option(options, "features.multi_agent", json!(false))?;
    }
    if denied(ActionKind::Edit) || no_shell {
        require_option(options, "features.code_mode", json!(false))?;
        require_option(options, "features.plugins", json!(false))?;
    }
    if no_shell {
        require_option(options, "features.shell_tool", json!(false))?;
    }
    if denied(ActionKind::Read) {
        require_option(options, "web_search", json!("disabled"))?;
    }
    Ok(())
}

fn enforce_memory_isolation(
    options: &mut serde_json::Map<String, Value>,
    config: &toml::Value,
) -> Result<()> {
    if config
        .get("features")
        .and_then(|v| v.get("memories"))
        .and_then(toml::Value::as_bool)
        == Some(false)
    {
        for key in [
            "features.memories",
            "memories.use_memories",
            "memories.generate_memories",
        ] {
            require_option(options, key, json!(false))?;
        }
    }
    Ok(())
}

fn approval_policy(mode: &str) -> &'static str {
    if mode == "danger-full-access" {
        "never"
    } else {
        "untrusted"
    }
}

struct Session {
    link: Arc<transport::Link>,
    thread: String,
    pid: u32,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    model: Option<String>,
    thinking: Option<String>,
    mode: String,
    mode_reason: Option<String>,
    forced_read: bool,
    roots: Vec<PathBuf>,
    tools: Vec<ToolSpec>,
}
const SESSION_MODES: [&str; 3] = ["read-only", "workspace-write", "danger-full-access"];

impl Session {
    fn sandbox(&self) -> Value {
        match self.mode.as_str() {
            "workspace-write" => {
                json!({"type":"workspaceWrite","writableRoots":self.roots,"networkAccess":false,"excludeTmpdirEnvVar":true,"excludeSlashTmp":true})
            }
            "danger-full-access" => json!({"type":"dangerFullAccess"}),
            _ => json!({"type":"readOnly"}),
        }
    }
}
#[async_trait]
impl EngineSession for Session {
    fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }
    fn permission_modes(&self) -> Option<Vec<String>> {
        Some(if self.forced_read {
            Vec::new()
        } else {
            SESSION_MODES.into_iter().map(str::to_owned).collect()
        })
    }
    fn effective_mode(&self) -> Option<(String, Option<String>)> {
        Some((self.mode.clone(), self.mode_reason.clone()))
    }
    async fn prompt(&mut self, prompt: Prompt) -> Result<()> {
        let mut input = Vec::new();
        for block in prompt.content {
            match block {
                crate::event::PromptBlock::Text { text } => {
                    input.push(json!({"type":"text","text":text}))
                }
                crate::event::PromptBlock::Attachment(a)
                    if a.kind == crate::event::AttachmentKind::Image =>
                {
                    let path = a
                        .path
                        .ok_or_else(|| Error::InvalidParams("图片缺少路径".into()))?;
                    if path.starts_with("data:")
                        || path.starts_with("https://")
                        || path.starts_with("http://")
                    {
                        input.push(json!({"type":"image","url":path}));
                    } else {
                        input.push(json!({"type":"localImage","path":path}));
                    }
                }
                _ => return Err(Error::InvalidParams("Codex 仅接收文本和图片".into())),
            }
        }
        self.link.rpc("turn/start",json!({"threadId":self.thread,"input":input,"model":self.model,"effort":self.thinking,"sandboxPolicy":self.sandbox()})).await?;
        Ok(())
    }
    async fn cancel(&mut self) -> Result<()> {
        let turn = self
            .link
            .turn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(turn) = turn {
            self.link
                .rpc(
                    "turn/interrupt",
                    json!({"threadId":self.thread,"turnId":turn}),
                )
                .await?;
        }
        Ok(())
    }
    async fn set_model(&mut self, model: &str) -> Result<Settings> {
        self.link
            .rpc(
                "thread/settings/update",
                json!({"threadId":self.thread,"model":model}),
            )
            .await?;
        self.model = Some(model.into());
        Ok(Settings::default())
    }
    async fn set_mode(&mut self, mode: &str) -> Result<Settings> {
        let mode = if mode == "full-access" {
            "danger-full-access"
        } else {
            mode
        };
        if !SESSION_MODES.contains(&mode) || self.forced_read && mode != "read-only" {
            return Err(Error::Denied("该会话不能切换到此权限模式".into()));
        }
        let old = std::mem::replace(&mut self.mode, mode.into());
        if let Err(e) = self
            .link
            .rpc(
                "thread/settings/update",
                json!({"threadId":self.thread,"sandboxPolicy":self.sandbox(),"approvalPolicy":approval_policy(&self.mode)}),
            )
            .await
        {
            self.mode = old;
            return Err(e);
        }
        self.mode_reason = None;
        Ok(Settings {
            mode: Some(self.mode.clone()),
            ..Settings::default()
        })
    }
    async fn set_thinking(&mut self, level: &str) -> Result<Settings> {
        self.link
            .rpc(
                "thread/settings/update",
                json!({"threadId":self.thread,"effort":level}),
            )
            .await?;
        self.thinking = Some(level.into());
        Ok(Settings::default())
    }
    async fn set_tools(&mut self, tools: Vec<ToolSpec>) -> Result<()> {
        if tools == self.tools {
            Ok(())
        } else {
            Err(Error::InvalidState("Codex 工具表变化需要新建线程".into()))
        }
    }
    async fn shutdown(&mut self) -> Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let wait = async {
            while !self.link.exited.load(Ordering::Acquire) {
                let notified = self.link.exit.notified();
                if self.link.exited.load(Ordering::Acquire) {
                    break;
                }
                notified.await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), wait)
            .await
            .map_err(|_| Error::Other(anyhow::anyhow!("Codex 退出超时")))?;
        Ok(())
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

fn parse_model_list(value: &Value) -> (Vec<ModelInfo>, Option<String>) {
    let mut models = Vec::new();
    if let Some(items) = value.get("data").and_then(Value::as_array) {
        for item in items {
            if item.get("hidden").and_then(Value::as_bool).unwrap_or(false) {
                continue;
            }
            let Some(id) = item
                .get("model")
                .and_then(Value::as_str)
                .or_else(|| item.get("id").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let label = item
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != id)
                .map(str::to_owned);
            let thinking_levels = item
                .get("supportedReasoningEfforts")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    let levels: Vec<_> = arr
                        .iter()
                        .filter_map(|e| e.get("reasoningEffort").and_then(Value::as_str))
                        .filter(|level| !level.trim().is_empty())
                        .map(str::to_owned)
                        .collect();
                    // 只有原始空数组才能确认模型不支持推理。
                    (arr.is_empty() || !levels.is_empty()).then_some(levels)
                });
            models.push(ModelInfo {
                id: id.to_owned(),
                label,
                thinking_levels,
                context_window: None,
                max_output_tokens: None,
            });
        }
    }
    let next = value
        .get("nextCursor")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    (models, next)
}

fn matches_version(pinned: &str, actual: &str) -> bool {
    let mut actual = actual.split('.');
    pinned.split('.').all(|want| {
        actual
            .next()
            .is_some_and(|have| matches!(want, "x" | "*") || want == have)
    })
}
#[cfg(test)]
mod version_tests {
    use super::*;
    #[test]
    fn pin_is_component_based_not_substring() {
        assert!(matches_version("0.156.0", "0.156.0"));
        assert!(matches_version("0.156.x", "0.156.2"));
        assert!(!matches_version("0.156.0", "0.156.01"));
        assert!(!matches_version("0.156.x", "10.156.0"));
    }

    #[test]
    fn native_memory_isolation_rejects_flat_and_nested_overrides() {
        let config = toml::from_str("[features]\nmemories = false\n").unwrap();
        for value in [
            json!({"features.memories":true}),
            json!({"memories.use_memories":true}),
            json!({"memories.generate_memories":true}),
            json!({"features":{"memories":true}}),
            json!({"memories":{"use_memories":true}}),
            json!({"memories":{"generate_memories":true}}),
        ] {
            assert!(
                enforce_memory_isolation(&mut value.as_object().unwrap().clone(), &config).is_err()
            );
        }
        let mut options = json!({"memories.version":"v2","features.shell_tool":false})
            .as_object()
            .unwrap()
            .clone();
        enforce_memory_isolation(&mut options, &config).unwrap();
        assert_eq!(options["memories.version"], "v2");
        assert_eq!(options["features.memories"], false);
        assert_eq!(options["memories.use_memories"], false);
        assert_eq!(options["memories.generate_memories"], false);
    }

    #[test]
    fn restricted_options_are_unambiguous_in_both_forms() {
        for (kind, key) in [
            (ActionKind::Edit, "code_mode"),
            (ActionKind::Edit, "plugins"),
            (ActionKind::Delegate, "multi_agent"),
            (ActionKind::Execute, "shell_tool"),
        ] {
            let spec = SessionSpec {
                deny_actions: vec![kind],
                ..Default::default()
            };
            let flat = format!("features.{key}");
            for value in [
                json!({(flat.clone()):true}),
                json!({"features":{(key):true}}),
                json!({"features":{(key):true},(flat.clone()):false}),
                json!({"features":"无效的表"}),
            ] {
                let mut options = value.as_object().unwrap().clone();
                assert!(
                    enforce_role_restrictions(&mut options, &spec).is_err(),
                    "{value}"
                );
            }
            let mut options = json!({"features":{"other":true}})
                .as_object()
                .unwrap()
                .clone();
            enforce_role_restrictions(&mut options, &spec).unwrap();
            assert_eq!(options[&flat], false);
            assert_eq!(options["features"][key], false);
            assert_eq!(options["features"]["other"], true);
        }
        let mut options = json!({"web_search":"live"}).as_object().unwrap().clone();
        let spec = SessionSpec {
            deny_actions: vec![ActionKind::Read],
            ..Default::default()
        };
        assert!(enforce_role_restrictions(&mut options, &spec).is_err());
        let unsupported = SessionSpec {
            deny_tools: vec!["unknown".into()],
            ..Default::default()
        };
        assert!(enforce_role_restrictions(&mut serde_json::Map::new(), &unsupported).is_err());
        for tool in ["shell", "shell_command", "exec_command"] {
            let spec = SessionSpec {
                deny_tools: vec![tool.into()],
                ..Default::default()
            };
            let mut options = json!({"features":{"shell_tool":true}})
                .as_object()
                .unwrap()
                .clone();
            assert!(enforce_role_restrictions(&mut options, &spec).is_err());
            enforce_role_restrictions(&mut options, &SessionSpec::default()).unwrap();
            assert_eq!(options["features"]["shell_tool"], true);
        }
    }

    #[test]
    fn distinguishes_empty_and_unknown_efforts() {
        let (models, _) = parse_model_list(&json!({"data":[
            {"id":"missing"}, {"id":"null","supportedReasoningEfforts":null},
            {"id":"invalid","supportedReasoningEfforts":[{}]},
            {"id":"plain","supportedReasoningEfforts":[]}
        ]}));
        assert_eq!(
            models
                .into_iter()
                .map(|m| m.thinking_levels)
                .collect::<Vec<_>>(),
            vec![None, None, None, Some(vec![])]
        );
    }

    #[test]
    fn parses_codex_model_list_response() {
        let resp = json!({
            "data": [
                {
                    "id": "gpt-5.6-luna",
                    "model": "gpt-5.6-luna",
                    "displayName": "GPT-5.6 Luna",
                    "hidden": false,
                    "supportedReasoningEfforts": [
                        {"reasoningEffort": "low", "description": ""},
                        {"reasoningEffort": "high", "description": ""}
                    ]
                },
                {
                    "id": "internal-hidden",
                    "model": "internal-hidden",
                    "displayName": "Hidden",
                    "hidden": true,
                    "supportedReasoningEfforts": []
                }
            ],
            "nextCursor": "c2"
        });
        let (models, next) = parse_model_list(&resp);
        assert_eq!(next.as_deref(), Some("c2"));
        assert_eq!(
            models,
            vec![ModelInfo {
                id: "gpt-5.6-luna".into(),
                label: Some("GPT-5.6 Luna".into()),
                thinking_levels: Some(vec!["low".into(), "high".into()]),
                context_window: None,
                max_output_tokens: None,
            }]
        );
    }
}
