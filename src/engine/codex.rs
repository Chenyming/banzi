//! Codex 0.156.0 app-server;控制消息与内带工具均经同一条官方 stdio 通道。
mod translate;
mod transport;
use super::*;
use crate::error::{Error, Result};
use crate::event::EngineEvent;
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
    async fn capabilities(&self) -> Result<Capabilities> {
        Ok(Capabilities {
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
    fn prepare_home(&self, spec: &HomeSpec) -> Result<()> {
        use std::os::unix::fs::{PermissionsExt, symlink};
        std::fs::create_dir_all(&spec.home)?;
        std::fs::set_permissions(&spec.home, std::fs::Permissions::from_mode(0o700))?;
        let auth = spec.home.join("auth.json");
        let source = spec.auth_home.join("auth.json");
        if source.exists() && !auth.exists() {
            symlink(&source, &auth)?;
        }
        let skills = spec.home.join("skills");
        std::fs::create_dir_all(&skills)?;
        for path in &spec.skill_dirs {
            let path = std::fs::canonicalize(path)?;
            let name = path
                .file_name()
                .ok_or_else(|| Error::Config("技能目录没有名称".into()))?;
            let link = skills.join(name);
            if link.symlink_metadata().is_ok() {
                if std::fs::canonicalize(&link)? != path {
                    return Err(Error::Config(format!(
                        "技能目录名称冲突:{}",
                        name.to_string_lossy()
                    )));
                }
            } else {
                symlink(path, &link)?;
            }
        }
        let config = json!({"features":{"code_mode":false,"multi_agent":false,"plugins":false,"memories":!spec.isolate_native_memory},"skills":{"bundled":{"enabled":false}},"memories":{"generate_memories":!spec.isolate_native_memory,"use_memories":!spec.isolate_native_memory}});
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
        if spec
            .deny_tools
            .iter()
            .any(|s| !matches!(s.as_str(), "shell" | "exec_command" | "shell_command"))
        {
            return Err(Error::Config(
                "此版 Codex 只验证了 shell 类工具禁用;其余 deny_tools 不能默默忽略".into(),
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
        let mut servers = spec.mcp_servers.clone();
        if let Some(skills) = &spec.skills.mcp {
            servers.insert(SKILLS_MCP_NAME.into(), skills.clone());
        }
        let mut table = toml::map::Map::new();
        for (name, server) in servers {
            table.insert(
                name,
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
        let forced_read = spec.deny_actions.contains(&ActionKind::Edit);
        let no_shell = spec.deny_actions.contains(&ActionKind::Execute)
            || spec
                .deny_tools
                .iter()
                .any(|s| matches!(s.as_str(), "shell" | "exec_command" | "shell_command"));
        let mode = spec
            .permission_mode
            .clone()
            .unwrap_or_else(|| "read-only".into());
        let sandbox = if forced_read {
            "read-only"
        } else {
            match mode.as_str() {
                "read-only" | "workspace-write" | "danger-full-access" => &mode,
                _ => return Err(Error::Config(format!("不支持的 Codex 权限模式 {mode}"))),
            }
        };
        overrides.insert("features.multi_agent".into(), json!(false));
        overrides.insert("features.code_mode".into(), json!(false));
        if no_shell {
            overrides.insert("features.shell_tool".into(), json!(false));
        }
        let tools:Vec<_>=spec.banzi_tools.tools.iter().map(|t|json!({"type":"function","name":t.name,"description":t.description,"inputSchema":t.input_schema})).collect();
        let mut params = json!({"cwd":spec.cwd,"model":spec.model,"approvalPolicy":"untrusted","approvalsReviewer":"user","sandbox":sandbox,"developerInstructions":spec.system_prompt,"config":overrides});
        let method = if let Some(resume) = &spec.resume {
            params["threadId"] = json!(resume.engine_session_id);
            "thread/resume"
        } else {
            params["dynamicTools"] = json!(tools);
            params["allowProviderModelFallback"] = json!(false);
            "thread/start"
        };
        let response = link.rpc(method, params).await?;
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
            mode: sandbox.into(),
            forced_read,
            roots,
            tools: spec.banzi_tools.tools,
        }))
    }
}

/// prepare_home 的系统隔离约束优先于 agent 的任意配置,同时覆盖 start 和 resume。
fn enforce_memory_isolation(
    options: &mut serde_json::Map<String, Value>,
    config: &toml::Value,
) -> Result<()> {
    if config
        .get("features")
        .and_then(|v| v.get("memories"))
        .and_then(toml::Value::as_bool)
        != Some(false)
    {
        return Ok(());
    }
    for (table, key) in [
        ("features", "memories"),
        ("memories", "use_memories"),
        ("memories", "generate_memories"),
    ] {
        let dotted = format!("{table}.{key}");
        for value in [
            options.get(&dotted),
            options.get(table).and_then(|v| v.get(key)),
        ]
        .into_iter()
        .flatten()
        {
            if value != &json!(false) {
                return Err(Error::Config(format!(
                    "原生记忆隔离已启用,options.{dotted} 不能覆盖系统约束"
                )));
            }
        }
        options.insert(dotted, json!(false));
    }
    Ok(())
}
struct Session {
    link: Arc<transport::Link>,
    thread: String,
    pid: u32,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    model: Option<String>,
    thinking: Option<String>,
    mode: String,
    forced_read: bool,
    roots: Vec<PathBuf>,
    tools: Vec<ToolSpec>,
}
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
    async fn set_model(&mut self, model: &str) -> Result<()> {
        self.link
            .rpc(
                "thread/settings/update",
                json!({"threadId":self.thread,"model":model}),
            )
            .await?;
        self.model = Some(model.into());
        Ok(())
    }
    async fn set_mode(&mut self, mode: &str) -> Result<()> {
        if !matches!(mode, "read-only" | "workspace-write" | "danger-full-access")
            || self.forced_read && mode != "read-only"
        {
            return Err(Error::Denied("该会话不能切换到此权限模式".into()));
        }
        let old = std::mem::replace(&mut self.mode, mode.into());
        if let Err(e) = self
            .link
            .rpc(
                "thread/settings/update",
                json!({"threadId":self.thread,"sandboxPolicy":self.sandbox()}),
            )
            .await
        {
            self.mode = old;
            return Err(e);
        }
        Ok(())
    }
    async fn set_thinking(&mut self, level: &str) -> Result<()> {
        self.link
            .rpc(
                "thread/settings/update",
                json!({"threadId":self.thread,"effort":level}),
            )
            .await?;
        self.thinking = Some(level.into());
        Ok(())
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
}
