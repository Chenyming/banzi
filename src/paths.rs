//! 配置目录和数据目录的布局(方案 3、5.1)。所有路径拼接都放在这里,
//! 其他模块不自己拼目录名,目录结构变化时只改这一个文件。
//!
//! ```text
//! <配置目录>  ~/.config/banzi/            agent 不可写(R-TEAM-5)
//! ├─ config.toml
//! ├─ teams/<项目组>.toml
//! ├─ teams/<项目组>.templates.d/<模板>.toml   tasks save-template 生成(方案 4.9)
//! └─ team-templates/                    项目组模板
//!
//! <数据目录>  ~/.local/share/banzi/
//! ├─ skill-sources/<来源>/             已导入的只读技能库
//! ├─ state.sqlite
//! ├─ memory/                             全局记忆(Git 仓库)
//! ├─ sessions/<会话>/                    不属于任何任务的会话记录
//! ├─ logs/banzi.log
//! └─ teams/<项目组>/
//!    ├─ memory/{inbox,archived,decisions,conversations}/   本组私有资料
//!    ├─ meta/memory/                     项目组记忆
//!    ├─ main/public/                      项目公共资料
//!    ├─ main/tools/                       由用户管理的项目程序
//!    ├─ direct-workspaces/session-*/       直接对话
//!    ├─ runtime/<成员>/<任务>/              成员引擎运行环境
//!    ├─ runtime/<成员>/curation/<会话>/work/ 记忆整理与复核
//!    ├─ logs/agents/<成员>-<会话>.log         带队人进程日志
//!    ├─ logs/sessions/<任务>/<会话>.ndjson   任务内诊断帧，普通成员限协议定位
//!    ├─ cache/<成员>/<任务>/     构建缓存,同一任务内复用
//!    └─ tasks/<任务>/
//!       ├─ AGENTS.md
//!       ├─ homes/<成员>/
//!       ├─ shared/
//!       └─ .banzi/{task.json,events.ndjson,conversations/,tools/}
//! ```

use crate::ids::{InstanceId, MemberId, SessionId, TaskId, TeamId, ToolRequestId};
use std::path::{Path, PathBuf};

pub const ENV_CONFIG_DIR: &str = "BANZI_CONFIG_DIR";
pub const ENV_DATA_DIR: &str = "BANZI_DATA_DIR";

/// 进程启动时确定一次,之后到处传引用。
#[derive(Clone, Debug)]
pub struct Dirs {
    pub config: PathBuf,
    pub data: PathBuf,
}

impl Dirs {
    /// 优先级:命令行参数 → 环境变量 → 默认值。
    /// 默认值在 Linux 和 macOS 上都用 `~/.config/banzi`、`~/.local/share/banzi`(文档写死的路径,
    /// 不跟随 macOS 的 `~/Library`)。
    pub fn resolve(config: Option<PathBuf>, data: Option<PathBuf>) -> Self {
        let home = home_dir();
        let config = config
            .or_else(|| std::env::var_os(ENV_CONFIG_DIR).map(PathBuf::from))
            .unwrap_or_else(|| home.join(".config/banzi"));
        let data = data
            .or_else(|| std::env::var_os(ENV_DATA_DIR).map(PathBuf::from))
            .unwrap_or_else(|| home.join(".local/share/banzi"));
        Self { config, data }
    }

    // ---- 配置目录 ----

    pub fn global_config(&self) -> PathBuf {
        self.config.join("config.toml")
    }
    pub fn teams_config_dir(&self) -> PathBuf {
        self.config.join("teams")
    }
    pub fn team_blueprints_dir(&self) -> PathBuf {
        self.config.join("team-templates")
    }
    pub fn team_templates_dir(&self, team: &TeamId) -> PathBuf {
        self.teams_config_dir().join(format!("{team}.templates.d"))
    }

    // ---- 数据目录:全局 ----

    pub fn pi_runtime_cache(&self) -> PathBuf {
        self.data.join("runtime/pi")
    }
    pub fn sqlite(&self) -> PathBuf {
        self.data.join("state.sqlite")
    }
    pub fn global_memory(&self) -> PathBuf {
        self.data.join("memory")
    }
    pub fn skill_source(&self, source: &str) -> PathBuf {
        self.data.join("skill-sources").join(source)
    }
    pub fn skill_sources(&self) -> PathBuf {
        self.data.join("skill-sources")
    }
    pub fn direct_session(&self, session: &SessionId) -> PathBuf {
        self.data.join("sessions").join(session.as_str())
    }
    pub fn daemon_lock(&self) -> PathBuf {
        self.data.join("daemon.lock")
    }
    pub fn daemon_log(&self) -> PathBuf {
        self.data.join("logs/banzi.log")
    }
    pub fn agent_log(&self, team: &TeamId, instance: &InstanceId) -> PathBuf {
        self.team(team).join(format!("logs/agents/{instance}.log"))
    }

    // ---- 数据目录:项目组 ----

    pub fn team(&self, team: &TeamId) -> PathBuf {
        self.data.join("teams").join(team.as_str())
    }
    pub fn team_repo(&self, team: &TeamId) -> PathBuf {
        self.team(team).join("main")
    }
    pub fn public(&self, team: &TeamId) -> PathBuf {
        self.team_repo(team).join("public")
    }
    pub fn tools(&self, team: &TeamId) -> PathBuf {
        self.team_repo(team).join("tools")
    }
    pub fn direct_workspaces(&self, team: &TeamId) -> PathBuf {
        self.team(team).join("direct-workspaces")
    }
    pub fn curation_work(&self, team: &TeamId, member: &MemberId, session: &SessionId) -> PathBuf {
        self.member_home(team, member)
            .join("curation")
            .join(session.as_str())
            .join("work")
    }
    pub fn team_meta(&self, team: &TeamId) -> PathBuf {
        self.team(team).join("meta")
    }
    pub fn team_memory(&self, team: &TeamId) -> PathBuf {
        self.team_meta(team).join("memory")
    }
    pub fn private_memory(&self, team: &TeamId) -> PathBuf {
        self.team(team).join("memory")
    }
    pub fn memory_inbox(&self, team: &TeamId) -> PathBuf {
        self.private_memory(team).join("inbox")
    }
    pub fn memory_archive(&self, team: &TeamId) -> PathBuf {
        self.private_memory(team).join("archived")
    }
    pub fn memory_decisions(&self, team: &TeamId) -> PathBuf {
        self.private_memory(team).join("decisions")
    }
    pub fn curator_conversation(&self, team: &TeamId, session: &SessionId) -> PathBuf {
        self.private_memory(team)
            .join("conversations")
            .join(format!("{session}.ndjson"))
    }
    pub fn direct_conversation(&self, session: &SessionId) -> PathBuf {
        self.direct_session(session).join("conversation.ndjson")
    }
    pub fn member_home(&self, team: &TeamId, member: &MemberId) -> PathBuf {
        self.team(team).join("runtime").join(member.as_str())
    }
    pub fn member_skills(&self, team: &TeamId, member: &MemberId) -> PathBuf {
        self.member_home(team, member).join("synced-skills")
    }
    pub fn instance_cache(
        &self,
        team: &TeamId,
        instance: &InstanceId,
        task: Option<&TaskId>,
    ) -> PathBuf {
        let base = self.team(team).join("cache").join(instance.member.as_str());
        match task {
            Some(id) => base.join(id.as_str()),
            None => base.join("direct"),
        }
    }

    // ---- 数据目录:任务 ----

    pub fn task(&self, team: &TeamId, task: &TaskId) -> PathBuf {
        self.team(team).join("tasks").join(task.as_str())
    }
    pub fn task_home(&self, team: &TeamId, task: &TaskId, member: &MemberId) -> PathBuf {
        self.task(team, task).join("homes").join(member.as_str())
    }
    pub fn shared(&self, team: &TeamId, task: &TaskId) -> PathBuf {
        self.task(team, task).join("shared")
    }
    pub fn task_records(&self, team: &TeamId, task: &TaskId) -> PathBuf {
        self.task(team, task).join(".banzi")
    }
    pub fn raw_sessions(&self, team: &TeamId, task: &TaskId) -> PathBuf {
        self.team(team).join("logs/sessions").join(task.as_str())
    }
    pub fn raw_session_log(&self, team: &TeamId, task: &TaskId, session: &SessionId) -> PathBuf {
        self.raw_sessions(team, task)
            .join(format!("{session}.ndjson"))
    }
    pub fn tool_log(&self, team: &TeamId, task: &TaskId, request: &ToolRequestId) -> PathBuf {
        self.task_records(team, task)
            .join(format!("tools/{request}.log"))
    }
}

pub fn task_branch(task: &TaskId) -> String {
    format!("task/{task}")
}

/// 展开配置里的 `~/`。配置中的相对路径相对配置目录,由调用方拼接。
pub fn expand_tilde(path: &str) -> PathBuf {
    match path.strip_prefix("~/") {
        Some(rest) => home_dir().join(rest),
        None if path == "~" => home_dir(),
        None => PathBuf::from(path),
    }
}

/// 沿已有祖先解析目录，尚未创建的普通目录名保留原顺序。无效链接等错误不得忽略。
pub(crate) fn canonicalize_planned_dir(path: &Path) -> std::io::Result<PathBuf> {
    let path = std::path::absolute(path)?;
    let mut ancestor = path.as_path();
    loop {
        match ancestor.symlink_metadata() {
            Ok(_) => {
                let resolved = ancestor.canonicalize()?;
                if !resolved.metadata()?.is_dir() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::NotADirectory,
                        ancestor.display().to_string(),
                    ));
                }
                let suffix = path.strip_prefix(ancestor).map_err(std::io::Error::other)?;
                return Ok(resolved.join(suffix));
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound && ancestor.file_name().is_some() =>
            {
                ancestor = ancestor.parent().ok_or(e)?;
            }
            Err(e) => return Err(e),
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new("/").to_path_buf())
}

/// daemon 可能由另一个 Git 工作树内的工具启动。`-C` 不会清除它继承的仓库、索引和对象库位置。
pub(crate) fn isolated_git(dir: &Path, args: &[&str]) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    for key in [
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "GIT_OBJECT_DIRECTORY",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_IMPLICIT_WORK_TREE",
        "GIT_GRAFT_FILE",
        "GIT_INDEX_FILE",
        "GIT_REPLACE_REF_BASE",
        "GIT_PREFIX",
        "GIT_SHALLOW_FILE",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_QUARANTINE_PATH",
    ] {
        cmd.env_remove(key);
    }
    cmd.current_dir(dir)
        .args(args)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true");
    cmd
}

/// 在已核对的目录中发布文件。创建时禁止覆盖，替换前必须再次核对原件。
pub(crate) fn publish_at(
    dir: &std::fs::File,
    name: &std::ffi::OsStr,
    data: &[u8],
    permissions: Option<std::fs::Permissions>,
    replace: bool,
    check: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    use rustix::fs::{self, Mode, OFlags};
    use std::{
        fs::File,
        io::{self, Write},
    };
    let suffix = getrandom::u64().map_err(|_| io::Error::other("无法创建临时文件"))?;
    let temp = format!(".banzi-edit-{suffix:016x}");
    let flags = OFlags::WRONLY | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL;
    let mut file = File::from(fs::openat(
        dir,
        temp.as_str(),
        flags,
        Mode::RUSR | Mode::WUSR,
    )?);
    let result = (|| -> io::Result<()> {
        file.write_all(data)?;
        if let Some(mode) = permissions {
            file.set_permissions(mode)?;
        }
        file.sync_all()?;
        if replace {
            check()?;
            fs::renameat(dir, temp.as_str(), dir, name)?;
        } else {
            // 新建只允许发布到不存在的目录项。
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            fs::renameat_with(dir, temp.as_str(), dir, name, fs::RenameFlags::NOREPLACE)?;
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            {
                fs::linkat(dir, temp.as_str(), dir, name, fs::AtFlags::empty())?;
                fs::unlinkat(dir, temp.as_str(), fs::AtFlags::empty())?;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::unlinkat(dir, temp.as_str(), fs::AtFlags::empty());
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_design() {
        let dirs = Dirs {
            config: "/c".into(),
            data: "/d".into(),
        };
        let team = TeamId::from("zed");
        let task = TaskId::from_seq(3);
        let member = MemberId::from("server-dev");
        assert_eq!(
            dirs.task_home(&team, &task, &member),
            PathBuf::from("/d/teams/zed/tasks/t_3/homes/server-dev")
        );
        assert_eq!(
            dirs.member_home(&team, &member),
            PathBuf::from("/d/teams/zed/runtime/server-dev")
        );
        assert_eq!(
            dirs.public(&team),
            PathBuf::from("/d/teams/zed/main/public")
        );
        assert_eq!(task_branch(&task), "task/t_3");
    }
}
