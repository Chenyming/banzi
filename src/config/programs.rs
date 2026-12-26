//! 角色、项目工具和分派钩子共用的参数及环境模板。校验和执行使用同一个解析器。
use crate::{Error, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CommandToolConfig {
    pub name: String,
    pub description: String,
    #[serde(flatten)]
    pub run: ProgramConfig,
    #[serde(default = "empty_object_schema")]
    pub input_schema: Value,
    #[serde(default = "default_max_calls")]
    pub max_calls_per_task: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HookConfig {
    pub name: String,
    pub description: Option<String>,
    pub trigger: HookTrigger,
    #[serde(flatten)]
    pub run: ProgramConfig,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, JsonSchema, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum HookTrigger {
    BeforeAssignmentStart,
    BeforeAssignmentDone,
    AfterAssignmentDone,
    AfterAssignmentFailed,
    AfterAssignmentCancelled,
}

impl HookTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BeforeAssignmentStart => "before_assignment_start",
            Self::BeforeAssignmentDone => "before_assignment_done",
            Self::AfterAssignmentDone => "after_assignment_done",
            Self::AfterAssignmentFailed => "after_assignment_failed",
            Self::AfterAssignmentCancelled => "after_assignment_cancelled",
        }
    }
    pub fn blocking(self) -> bool {
        matches!(
            self,
            Self::BeforeAssignmentStart | Self::BeforeAssignmentDone
        )
    }
}

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    #[default]
    Text,
    Json,
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProgramConfig {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default = "default_tool_workdir")]
    pub workdir: String,
    #[serde(default = "default_tail_lines")]
    pub tail_lines: u32,
    pub timeout_seconds: Option<u32>,
    #[serde(default)]
    pub output_format: OutputFormat,
}

fn default_tool_workdir() -> String {
    "home".into()
}
fn empty_object_schema() -> Value {
    serde_json::json!({"type":"object","properties":{}})
}
fn default_tail_lines() -> u32 {
    200
}
fn default_max_calls() -> u32 {
    20
}

const ROLE_CONTEXT: &[&str] = &["team", "member", "session_id", "home", "cache"];
const EXEC_CONTEXT: &[&str] = &[
    "task_id",
    "assignment_id",
    "cycle",
    "request_id",
    "worktree",
    "shared",
    "tools",
    "cwd",
    "trigger",
];

fn env_name(key: &str) -> bool {
    !key.is_empty()
        && !key.as_bytes()[0].is_ascii_digit()
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(crate) fn reference(value: &str) -> Option<&str> {
    value
        .strip_prefix("{env.")?
        .strip_suffix('}')
        .filter(|name| env_name(name))
}

/// 返回 None 只表示整项为一个未传入的可选参数，空字符串保留。
fn expand(
    template: &str,
    mut resolve: impl FnMut(&str) -> Result<Option<String>>,
) -> Result<Option<String>> {
    let mut text = String::new();
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        text.push_str(&rest[..i]);
        rest = &rest[i..];
        if rest.starts_with("{{") || rest.starts_with("}}") {
            text.push_str(&rest[..1]);
            rest = &rest[2..];
            continue;
        }
        let (key, tail) = rest
            .strip_prefix('{')
            .and_then(|s| s.split_once('}'))
            .ok_or_else(|| Error::Config("占位符未闭合或字面括号未转义".into()))?;
        match resolve(key)? {
            Some(value) => text.push_str(&value),
            None if rest.len() == template.len() && tail.is_empty() => return Ok(None),
            None => return Err(Error::InvalidParams(format!("缺少参数 {key}"))),
        }
        rest = tail;
    }
    text.push_str(rest);
    if text.contains('\0') {
        return Err(Error::InvalidParams("参数和环境变量不能含 NUL".into()));
    }
    Ok(Some(text))
}

/// 返回是否引用调用者提供的参数。转义的字面量不会被误判为动态输入。
fn validate_template(template: &str, role: bool, schema: Option<&Value>) -> Result<bool> {
    let mut dynamic = false;
    expand(template, |key| {
        if key
            .strip_prefix("ctx.")
            .is_some_and(|k| ROLE_CONTEXT.contains(&k) || !role && EXEC_CONTEXT.contains(&k))
        {
            return Ok(Some(String::new()));
        }
        if let Some(name) = key.strip_prefix("args.")
            && !name.is_empty()
            && !name.contains(['{', '}'])
            && let Some(property) = schema.and_then(|s| s["properties"].get(name))
            && match &property["type"] {
                Value::String(t) => scalar(t),
                Value::Array(list) => list.iter().any(|v| v.as_str().is_some_and(scalar)),
                _ => !matches!(property, Value::Bool(false)),
            }
        {
            dynamic = true;
            return Ok(Some(String::new()));
        }
        Err(Error::Config(format!(
            "此处不能引用占位符 {{{key}}}，请核对上下文和参数声明"
        )))
    })?;
    Ok(dynamic)
}

fn scalar(kind: &str) -> bool {
    matches!(kind, "string" | "integer" | "number" | "boolean")
}

pub(super) fn validate_env(
    env: &BTreeMap<String, String>,
    role: bool,
    schema: Option<&Value>,
) -> Result<()> {
    for (key, value) in env {
        if !env_name(key) || key.starts_with("BANZI_") || matches!(key.as_str(), "PATH" | "HOME") {
            return Err(Error::Config(format!(
                "env 中的 {key} 名称无效或为保留名称"
            )));
        }
        if reference(value).is_none() {
            validate_template(value, role, schema)
                .map_err(|e| Error::Config(format!("env.{key} 无效，{e}")))?;
        }
    }
    Ok(())
}

impl ProgramConfig {
    pub(super) fn validate(&self, schema: Option<&Value>) -> Result<()> {
        let name = self.program.as_str();
        if name.trim().is_empty()
            || name.contains(['{', '}'])
            || name.chars().any(char::is_control)
            || !std::path::Path::new(name).is_absolute()
                && (name.contains(['/', '\\']) || name.starts_with('.'))
            || name.split('/').any(|part| matches!(part, "." | ".."))
        {
            return Err(Error::Config("program 必须为固定程序名或绝对路径".into()));
        }
        if self.timeout_seconds == Some(0) {
            return Err(Error::Config("timeout_seconds 必须大于零".into()));
        }
        // 已知 Shell 的脚本名或 -c 命令必须固定。动态值可以作为后续位置参数传入。
        let mut shell_input = std::path::Path::new(name)
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| {
                matches!(
                    s,
                    "sh" | "bash" | "dash" | "zsh" | "ksh" | "ash" | "fish" | "csh" | "tcsh"
                )
            });
        let mut next_is_command = false;
        for arg in &self.args {
            let dynamic = validate_template(arg, false, schema)?;
            if shell_input {
                if dynamic {
                    return Err(Error::Config(
                        "不能用调用参数拼接 Shell 命令或选择脚本，请使用固定程序并单独传参".into(),
                    ));
                }
                if next_is_command || !arg.starts_with('-') {
                    shell_input = false;
                } else {
                    next_is_command = arg == "--command"
                        || arg == "--"
                        || !arg.starts_with("--") && arg.contains('c');
                }
            }
        }
        validate_env(&self.env, false, schema)
    }
}

/// 按实际会话和请求构造，每项同时提供模板和一个只读的 BANZI_* 变量。
#[derive(Default)]
pub struct ProgramContext(BTreeMap<String, String>);

impl ProgramContext {
    pub fn set(&mut self, name: &str, value: impl ToString) {
        self.0.insert(
            format!("BANZI_{}", name.to_ascii_uppercase()),
            value.to_string(),
        );
    }

    fn render(&self, template: &str, args: &Value) -> Result<Option<String>> {
        expand(template, |key| {
            if let Some(k) = key.strip_prefix("ctx.") {
                return self
                    .0
                    .get(&format!("BANZI_{}", k.to_ascii_uppercase()))
                    .cloned()
                    .map(Some)
                    .ok_or_else(|| Error::Config(format!("缺少上下文 {key}")));
            }
            let Some(name) = key.strip_prefix("args.") else {
                return Err(Error::Config(format!("无效的占位符 {key}")));
            };
            match &args[name] {
                Value::Null => Ok(None),
                Value::String(s) => Ok(Some(s.clone())),
                v @ (Value::Number(_) | Value::Bool(_)) => Ok(Some(v.to_string())),
                _ => Err(Error::InvalidParams(format!(
                    "参数 {name} 必须是字符串、数字或布尔值"
                ))),
            }
        })
    }

    pub fn argv(&self, templates: &[String], args: &Value) -> Result<Vec<String>> {
        templates
            .iter()
            .filter_map(|t| self.render(t, args).transpose())
            .collect()
    }

    pub fn env(
        &self,
        role: &BTreeMap<String, String>,
        program: Option<&ProgramConfig>,
        args: &Value,
    ) -> Result<BTreeMap<String, String>> {
        let mut env = self.0.clone();
        for (key, value) in role.iter().chain(program.into_iter().flat_map(|p| &p.env)) {
            let actual = if let Some(name) = reference(value) {
                std::env::var(name)
                    .map_err(|_| Error::Config(format!("宿主环境变量 {name} 不存在或不是 UTF-8")))?
            } else {
                self.render(value, args)?
                    .ok_or_else(|| Error::InvalidParams(format!("环境变量 {key} 缺少参数")))?
            };
            env.insert(key.clone(), actual);
        }
        Ok(env)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn arguments_are_expanded_once_and_preserve_boundaries() {
        let mut ctx = ProgramContext::default();
        ctx.set("home", "/a b");
        let templates = [
            "{{{ctx.home}}}",
            "{args.x}",
            "{args.absent}",
            "{args.n}",
            "y={args.b}",
            "",
        ]
        .map(String::from);
        let args = json!({"x":"中文 '{ctx.home}'\n\"","n":5,"b":false});
        assert_eq!(
            ctx.argv(&templates, &args).unwrap(),
            ["{/a b}", "中文 '{ctx.home}'\n\"", "5", "y=false", ""]
        );
        for value in [json!({}), json!({"x":[]}), json!({"x":"\u{0}"})] {
            assert!(ctx.argv(&["a{args.x}".into()], &value).is_err());
        }
    }

    #[test]
    fn shell_inputs_must_be_static_but_arguments_can_be_dynamic() {
        let schema = json!({"properties":{"name":{"type":["null","string"]},"items":{"type":["array","null"]}}});
        let valid = |args: &[&str]| {
            let config: ProgramConfig =
                serde_json::from_value(json!({"program":"/bin/sh","args":args})).unwrap();
            config.validate(Some(&schema)).is_ok()
        };
        assert!(!valid(&["-c", "echo {args.name}"]));
        assert!(!valid(&["-ec", "{args.name}"]));
        assert!(!valid(&["{args.name}"]));
        assert!(!valid(&["{ctx.tools}/run.sh", "{args.items}"]));
        assert!(valid(&["{ctx.tools}/run.sh", "{args.name}"]));
        assert!(valid(&["-c", r#"echo "$1""#, "print", "{args.name}"]));
        assert!(valid(&["-c", "echo {{args.name}}"]));
    }

    #[test]
    fn placeholders_and_environment_are_scoped() {
        let schema = json!({"properties":{"x":{"type":"string"}}});
        assert!(validate_template("{args.x} {ctx.tools}", false, Some(&schema)).is_ok());
        for t in ["{args.y}", "{env.HOME}", "{ctx.abc}", "}", "{ctx.home"] {
            assert!(validate_template(t, false, Some(&schema)).is_err());
        }
        for (k, v) in [
            ("PATH", "1"),
            ("HOME", "x"),
            ("BANZI_MEMBER", "xx"),
            ("A-B", ""),
            ("0", ""),
            ("K", "{ctx.task_id}"),
            ("A", "abc{env.K}"),
        ] {
            assert!(validate_env(&BTreeMap::from([(k.into(), v.into())]), true, None).is_err());
        }
        let role = BTreeMap::from([("K".into(), "{env.BANZI_TEST_NO_SUCH_VAR_8234}".into())]);
        assert!(validate_env(&role, true, None).is_ok());
        assert!(
            ProgramContext::default()
                .env(&role, None, &Value::Null)
                .is_err()
        );
    }
}
