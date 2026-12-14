//! 授权策略(方案 4.7;R-AUTH-1、2;R-ENG-6)。
//!
//! 顺序:**写入模式的默认策略 → 成员的覆盖规则 → 我**。superagent 不能批准。
//! 目标是“一个典型的实现分派全程不需要我批准”,同时拦住推送、网络写操作和越界删除。
//! 这里只防误操作,不是安全边界(方向 1.3:隔离级别如实说明)。
//!
//! 分三步,后两步是这里的纯函数:
//! 0. 适配器把引擎的工具名和输入归一成 `event::ToolAction`(命令全文、路径)。
//!    **这里不出现任何引擎的工具名**,新增引擎不用改本文件。
//! 1. [`classify`]:把 `ToolAction` 结合工作目录和登记命令归到一个 [`Category`]。
//! 2. [`decide`]:按 `[policies.<模式>]`、成员的 `auto_approve` / `auto_approve_commands` 判定。
//!
//! 不发权限请求的引擎(`Capabilities::permission_requests == false`)不会走到这里:
//! 那种引擎的成员只能靠工具白名单、工作目录和沙箱约束,这里不为它做任何事。

use crate::config::{MemberConfig, PolicyConfig};
use crate::event::ToolAction;
use std::path::Path;

/// 策略里的类别名(配置里 `allow` / `ask` 的取值)。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Category {
    /// 读文件。
    Read,
    /// 搜索(grep、glob、列目录)。
    Search,
    /// 改工作目录内的文件。
    Edit,
    /// 路径 `commands` 中登记的命令(命令全文以登记的命令为前缀)。
    RegisteredCommand,
    /// `git push`。
    GitPush,
    /// 网络写操作(curl -X POST、gh pr create…),靠命令前缀匹配。
    NetworkWrite,
    /// 越出工作目录的删除或写入,靠路径匹配。
    OutsideWorkdir,
    /// banzi 自己的工具(report、命令工具、memory_*…):总是放行,由编排逻辑约束。
    BanziTool,
    /// 其余命令和工具。
    Other,
}

impl Category {
    /// 配置里的名字。
    pub fn config_name(&self) -> &'static str {
        match self {
            Category::Read => "read",
            Category::Search => "search",
            Category::Edit => "edit",
            Category::RegisteredCommand => "registered_commands",
            Category::GitPush => "git push",
            Category::NetworkWrite => "network_write",
            Category::OutsideWorkdir => "delete_outside_workdir",
            Category::BanziTool => "banzi",
            Category::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Allow,
    /// 交给我;`reason` 显示在待处理项里。
    AskMe {
        reason: String,
    },
}

/// 判定所需的上下文。
pub struct PolicyContext<'a> {
    pub policy: &'a PolicyConfig,
    pub member: Option<&'a MemberConfig>,
    /// 会话的工作目录(worktree 或源码路径)。
    pub workdir: &'a Path,
    /// 允许写入的附加目录。
    pub writable_dirs: &'a [std::path::PathBuf],
    /// 登记的工作区命令。
    pub commands: Option<&'a std::collections::BTreeMap<String, String>>,
}

/// 规则文件不是可审批的记忆写入目标。此处只约束归一后的文件动作,不解析任意 shell。
pub fn edits_rule_file(action: &ToolAction, workdir: &Path) -> bool {
    let ToolAction::Edit { paths } = action else {
        return false;
    };
    let protected = |path: &Path| {
        path.file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|name| {
                name.eq_ignore_ascii_case("AGENTS.md") || name.eq_ignore_ascii_case("CLAUDE.md")
            })
    };
    paths.iter().any(|path| {
        let path = workdir.join(path);
        protected(&path) || path.canonicalize().is_ok_and(|path| protected(&path))
    })
}

/// 归类:明确的只读命令子集、登记命令和路径范围按规则判断;未知操作交给我。
pub fn classify(action: &ToolAction, _context: &PolicyContext<'_>) -> Category {
    match action {
        ToolAction::Read { .. } | ToolAction::Fetch => Category::Read,
        ToolAction::Search => Category::Search,
        ToolAction::BanziTool => Category::BanziTool,
        ToolAction::Edit { paths } => {
            if paths.is_empty() {
                return Category::Other;
            }
            if paths.iter().all(|p| {
                let path = _context.workdir.join(p);
                path_inside(&path, _context.workdir)
                    || _context
                        .writable_dirs
                        .iter()
                        .any(|dir| path_inside(&path, dir))
            }) {
                Category::Edit
            } else {
                Category::OutsideWorkdir
            }
        }
        ToolAction::Execute { command } => {
            if readonly_command(command) {
                return Category::Read;
            }
            let words: Vec<_> = command.split_whitespace().collect();
            if words.first() == Some(&"git") && words.contains(&"push") {
                return Category::GitPush;
            }
            if words
                .first()
                .is_some_and(|w| matches!(*w, "curl" | "wget" | "gh" | "ssh" | "scp" | "rsync"))
            {
                return Category::NetworkWrite;
            }
            if _context.commands.is_some_and(|commands| {
                commands
                    .values()
                    .any(|registered| safe_command_prefix(command, registered))
            }) {
                Category::RegisteredCommand
            } else {
                Category::Other
            }
        }
        ToolAction::Other => Category::Other,
    }
}

/// 判定。阶段 1 没有成员和策略的直接对话,调用方直接走“交给我”,不经过这里。
pub fn decide(category: &Category, command: Option<&str>, context: &PolicyContext<'_>) -> Decision {
    if *category == Category::BanziTool {
        return Decision::Allow;
    }
    let name = category.config_name();
    let allowed_by_mode = context.policy.allow.iter().any(|item| item == name);
    let allowed_by_member = context.member.is_some_and(|member| {
        member.auto_approve.iter().any(|item| item == name)
            || command.is_some_and(|command| {
                member
                    .auto_approve_commands
                    .iter()
                    .any(|prefix| safe_command_prefix(command, prefix))
            })
    });
    if allowed_by_mode || allowed_by_member {
        Decision::Allow
    } else {
        Decision::AskMe {
            reason: format!("类别 `{name}` 不在放行范围内"),
        }
    }
}

/// 相对路径按工作目录解析,存在的祖先规范化后检查符号链接是否越界。
fn path_inside(path: &Path, workdir: &Path) -> bool {
    if path
        .components()
        .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return false;
    }
    let root = workdir
        .canonicalize()
        .unwrap_or_else(|_| workdir.to_path_buf());
    path.starts_with(workdir) && resolved_under(path, &root)
}

/// 检查原始路径和实际目标，覆盖指向只读目录的符号链接与不存在的文件。
pub fn edits_directory(action: &ToolAction, workdir: &Path, root: &Path) -> bool {
    let ToolAction::Edit { paths } = action else {
        return false;
    };
    paths.iter().any(|p| {
        let path = workdir.join(p);
        path.starts_with(root) || resolved_under(&path, root)
    })
}

fn resolved_under(path: &Path, root: &Path) -> bool {
    let mut ancestor = path;
    while !ancestor.exists() {
        let Some(parent) = ancestor.parent() else {
            return false;
        };
        ancestor = parent;
    }
    let Ok(resolved) = ancestor.canonicalize() else {
        return false;
    };
    resolved.starts_with(root)
}
fn safe_command_prefix(command: &str, prefix: &str) -> bool {
    if command == prefix {
        return true;
    }
    if command.contains(['\n', '\r', ';', '&', '|', '`', '$', '<', '>', '(', ')']) {
        return false;
    }
    command
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

/// 只接受小型、无展开的只读 shell 子集。解析失败或任一段未知都交给我。
/// 不尝试解释完整 shell 语法,尤其拒绝重定向、命令替换、转义及后台执行。
fn readonly_command(command: &str) -> bool {
    if command.contains(['$', '`', '\\', '<', '>', '(', ')', '\n', '\r']) {
        return false;
    }
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = command.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                word.push(ch);
            }
            continue;
        }
        match ch {
            '*' | '?' | '[' | ']' | '{' | '}' => return false,
            '\'' | '"' => quote = Some(ch),
            '&' | '|' | ';' => {
                if ch == '&' && chars.next() != Some('&') {
                    return false;
                }
                if ch == '|' && chars.peek() == Some(&'|') {
                    chars.next();
                }
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                if !readonly_words(&words) {
                    return false;
                }
                words.clear();
            }
            c if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(ch),
        }
    }
    if quote.is_some() {
        return false;
    }
    if !word.is_empty() {
        words.push(word);
    }
    readonly_words(&words)
}

fn readonly_words(words: &[String]) -> bool {
    match words.first().map(String::as_str) {
        Some("pwd") => words[1..].iter().all(|s| matches!(s.as_str(), "-L" | "-P")),
        Some("cat") => words.len() > 1 && words[1..].iter().all(|s| !s.starts_with('-')),
        Some("sed") if words.len() >= 4 && words[1] == "-n" => {
            let Some(range) = words[2].strip_suffix('p') else {
                return false;
            };
            let parts: Vec<_> = range.split(',').collect();
            (1..=2).contains(&parts.len())
                && parts
                    .iter()
                    .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                && words[3..].iter().all(|s| !s.starts_with('-'))
        }
        Some("rg") if words.get(1).is_some_and(|s| s == "--files") => {
            let mut args = words[2..].iter();
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "-g" | "--glob" | "--iglob" => {
                        if args.next().is_none() {
                            return false;
                        }
                    }
                    "--hidden" | "--no-ignore" | "--no-ignore-vcs" | "--follow" => {}
                    "--" => return true,
                    _ if arg.starts_with('-') => return false,
                    _ => {}
                }
            }
            true
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PoliciesConfig;

    #[test]
    fn rule_file_edits_include_nested_paths_and_symlink_targets() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "规则").unwrap();
        std::os::unix::fs::symlink(dir.path().join("AGENTS.md"), dir.path().join("alias.txt"))
            .unwrap();
        for path in [
            "AGENTS.md",
            "nested/CLAUDE.md",
            "new/agents.MD",
            "alias.txt",
        ] {
            assert!(edits_rule_file(
                &ToolAction::Edit {
                    paths: vec![path.into()]
                },
                dir.path()
            ));
        }
        assert!(!edits_rule_file(
            &ToolAction::Edit {
                paths: vec!["src/main.rs".into()]
            },
            dir.path()
        ));
        assert!(!edits_rule_file(
            &ToolAction::Read {
                paths: vec!["AGENTS.md".into()]
            },
            dir.path()
        ));
    }

    #[test]
    fn readonly_shell_subset_rejects_hidden_side_effects() {
        for command in [
            "pwd && sed -n '1,200p' initial.txt",
            "cat 'a b.txt'",
            "pwd; cat a | sed -n '1p' a",
            "pwd && sed -n '1,160p' PLAN.md && rg --files -g '*'",
        ] {
            assert!(readonly_command(command), "{command}");
        }
        for command in [
            "pwd && rm a",
            "sed -n '1p' *",
            "sed -n '1p' {a,-i}",
            "rg --files --pre touch",
            "rg --files -g",
            "cat a > b",
            "cat $(touch a)",
            "sed -n '1e touch a' a",
            "sed -n '1p' -i a",
            "pwd & cat a",
            "pwd &&",
            "pwd\nrm a",
            "cat `whoami`",
            "cat a;",
            "'pwd",
            "cat a || curl x",
            "cat a\\;rm b",
        ] {
            assert!(!readonly_command(command), "{command}");
        }
    }

    #[test]
    fn worktree_defaults_allow_edits_but_ask_for_push() {
        let policies = PoliciesConfig::default();
        let context = PolicyContext {
            policy: &policies.worktree,
            member: None,
            workdir: Path::new("/w"),
            writable_dirs: &[],
            commands: None,
        };
        assert_eq!(decide(&Category::Edit, None, &context), Decision::Allow);
        assert_eq!(
            decide(&Category::RegisteredCommand, None, &context),
            Decision::Allow
        );
        assert!(matches!(
            decide(&Category::GitPush, None, &context),
            Decision::AskMe { .. }
        ));
        assert!(matches!(
            decide(&Category::Other, None, &context),
            Decision::AskMe { .. }
        ));

        let read_context = PolicyContext {
            policy: &policies.read,
            ..context
        };
        assert!(matches!(
            decide(&Category::Edit, None, &read_context),
            Decision::AskMe { .. }
        ));
    }

    /// 策略只看归一后的动作:同一个动作不管来自哪种引擎,结论相同。
    #[test]
    fn classification_is_engine_neutral() {
        let policies = PoliciesConfig::default();
        let context = PolicyContext {
            policy: &policies.read,
            member: None,
            workdir: Path::new("/w"),
            writable_dirs: &[],
            commands: None,
        };
        let read = ToolAction::Read {
            paths: vec!["/w/a.rs".into()],
        };
        assert_eq!(classify(&read, &context), Category::Read);
        assert_eq!(
            classify(&ToolAction::BanziTool, &context),
            Category::BanziTool
        );
        // 还没细分的动作先归 Other,也就是交给我。
        let run = ToolAction::Execute {
            command: "cargo test".into(),
        };
        assert_eq!(classify(&run, &context), Category::Other);
        assert_eq!(
            decide(&Category::BanziTool, None, &context),
            Decision::Allow
        );
    }
}
