//! 动态工具和自动钩子共用的执行上下文。请求只保存配置指纹，不保存展开的输入。
use super::{assignment::AssignmentState as AS, *};
use crate::{
    Error,
    config::{Access, HookConfig, HookTrigger, MemberConfig, ProgramConfig, TeamConfig},
    ids::{InstanceId, ToolRequestId},
    workspace::{
        access,
        archive::digest,
        command::{self, CommandResult, CommandSpec},
        programs, shared, worktree,
    },
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub(super) struct Prepared {
    pub spec: CommandSpec,
    pub definition: String,
    pub sha256: String,
    pub limit: u32,
}

impl Prepared {
    pub fn fingerprint(&self) -> Result<String> {
        Ok(digest(&serde_json::to_vec(&(
            &self.definition,
            &self.spec.cwd,
            &self.spec.program,
            &self.sha256,
        ))?))
    }
}

pub(super) fn hook_definition(
    team: &TeamConfig,
    member: &MemberConfig,
    hook: &HookConfig,
) -> Result<String> {
    definition(team, member, &hook.run, hook)
}

fn definition(
    team: &TeamConfig,
    member: &MemberConfig,
    run: &ProgramConfig,
    program: &impl serde::Serialize,
) -> Result<String> {
    let external = run
        .workdir
        .strip_prefix("root:")
        .map(|name| (team.roots.get(name), member.add_dirs.get(name)));
    Ok(digest(&serde_json::to_vec(&(
        program,
        &member.role.env,
        &team.repo,
        external,
    ))?))
}

/// 配置重读后只比较本次执行实际引用的字段，其他项目和角色的修改不影响当前操作。
struct Selected<'a> {
    member: &'a MemberConfig,
    run: &'a ProgramConfig,
    definition: String,
    tool: Option<&'a crate::config::CommandToolConfig>,
}

fn selected<'a>(
    team: &'a TeamConfig,
    member: &MemberId,
    name: &str,
    trigger: Option<HookTrigger>,
) -> Result<Selected<'a>> {
    let member = team
        .member(member.as_str())
        .ok_or_else(|| Error::Config("成员已被删除".into()))?;
    if let Some(trigger) = trigger {
        let hook = team
            .hook(name)
            .filter(|h| h.trigger == trigger && member.hooks.contains(&h.name))
            .ok_or_else(|| Error::Denied("钩子已被移除或触发条件已变更".into()))?;
        Ok(Selected {
            member,
            run: &hook.run,
            definition: hook_definition(team, member, hook)?,
            tool: None,
        })
    } else {
        let tool = team
            .tool(name)
            .filter(|t| member.tools.contains(&t.name))
            .ok_or_else(|| Error::Denied("该成员未配置此命令工具".into()))?;
        Ok(Selected {
            member,
            run: &tool.run,
            definition: definition(team, member, &tool.run, tool)?,
            tool: Some(tool),
        })
    }
}

struct Locations {
    root: PathBuf,
    home: PathBuf,
    shared: PathBuf,
    cwd: PathBuf,
    entry: programs::Entry,
}

/// 检查整个执行目录可能涉及许多文件。与 Git 归属、程序摘要一起交给阻塞线程。
fn locations(
    dirs: &crate::paths::Dirs,
    team: &TeamConfig,
    task: &TaskId,
    instance: &InstanceId,
    run: &ProgramConfig,
) -> Result<Locations> {
    let id: TeamId = team.name.as_str().into();
    let member = team
        .member(instance.member.as_str())
        .ok_or_else(|| Error::Config("成员已被删除".into()))?;
    let root = worktree::task_root(dirs, &id, task)?;
    let home = access::owned_dir(dirs, &dirs.task_home(&id, task, &instance.member), false)?;
    let shared = access::owned_dir(dirs, &dirs.shared(&id, task), false)?;
    let cwd = match run.workdir.as_str() {
        "home" => {
            access::check_tree(&home)?;
            home.clone()
        }
        "shared" => access::check_shared(dirs, &id, task)?,
        reference => {
            let name = reference
                .strip_prefix("root:")
                .ok_or_else(|| Error::Config("工具工作目录无效".into()))?;
            let root = team
                .roots
                .get(name)
                .ok_or_else(|| Error::Config("外部目录未登记".into()))?;
            let path = crate::paths::expand_tilde(&root.path).canonicalize()?;
            if member.add_dirs.get(name) != Some(&Access::Write)
                || !access::external_dirs(dirs, team, member)?
                    .iter()
                    .any(|d| d.path == path && d.writable)
            {
                return Err(Error::Denied(format!(
                    "成员 {} 无权在外部目录 {name} 执行命令",
                    instance.member
                )));
            }
            path
        }
    };
    // 启动钩子先于引擎，缓存目录也需在此阶段可用。
    access::owned_dir(dirs, &dirs.instance_cache(&id, instance, Some(task)), true)?;
    let entry = programs::resolve(dirs, team, &run.program)?;
    Ok(Locations {
        root,
        home,
        shared,
        cwd,
        entry,
    })
}

impl Orchestrator {
    pub(super) async fn prepare_program(
        &self,
        task: &TaskInfo,
        a: &AssignmentInfo,
        name: &str,
        args: &Value,
        trigger: Option<HookTrigger>,
        request: Option<&ToolRequestId>,
    ) -> Result<Prepared> {
        let session = a
            .session
            .as_ref()
            .ok_or_else(|| Error::Denied("分派未绑定会话".into()))?;
        if task.id != a.task
            || task.cycle != a.cycle
            || trigger.is_none()
                && (task.state.is_terminal()
                    || !matches!(a.state, AS::Running | AS::Waiting)
                    || !self.host.is_running(session))
        {
            return Err(Error::InvalidState("命令原执行或会话已失效".into()));
        }
        let config = self.config.current();
        let team = config.team(&task.team)?;
        let Selected {
            member,
            run,
            definition,
            tool,
        } = selected(team, &a.member, name, trigger)?;
        if let Some(tool) = tool {
            jsonschema::validator_for(&tool.input_schema)
                .map_err(|e| Error::Config(format!("工具参数 schema 无效，{e}")))?
                .validate(args)
                .map_err(|e| Error::InvalidParams(format!("工具参数不符合 schema，{e}")))?;
        }
        let instance = InstanceId {
            member: a.member.clone(),
            index: 1,
        };
        let Locations {
            root,
            home,
            shared,
            cwd,
            entry,
        } = {
            let (dirs, team, task, instance, run) = (
                self.dirs.clone(),
                team.clone(),
                task.id.clone(),
                instance.clone(),
                run.clone(),
            );
            tokio::task::spawn_blocking(move || locations(&dirs, &team, &task, &instance, &run))
                .await
                .map_err(anyhow::Error::from)??
        };
        if a.cwd.as_deref().map(Path::new) != Some(home.as_path())
            || self.router.get_session(session)?.cwd != home
        {
            return Err(Error::Denied("分派的实际成员目录不一致".into()));
        }
        let mut ctx = crate::host::instance_context(
            &self.dirs,
            &task.team,
            Some(&task.id),
            &instance,
            session,
            &home,
        );
        if let Ok(slot) = self.host.port_slot(session) {
            ctx.set("port_base", crate::host::port_base(slot));
        }
        ctx.set("task_id", &task.id);
        ctx.set("assignment_id", &a.id);
        ctx.set("cycle", task.cycle);
        ctx.set("request_id", request.map_or("", |r| r.as_str()));
        ctx.set("worktree", root.display());
        ctx.set("shared", shared.display());
        ctx.set("tools", entry.tools.display());
        ctx.set("cwd", cwd.display());
        ctx.set("trigger", trigger.map_or("tool", HookTrigger::as_str));
        let mut env = ctx.env(&member.role.env, Some(run), args)?;
        env.insert("PATH".into(), entry.search);
        let sensitive_values = member
            .role
            .env
            .iter()
            .chain(&run.env)
            .filter(|(k, v)| {
                crate::config::reference(v).is_some() || crate::records::redact::protected_key(k)
            })
            .filter_map(|(k, _)| env.get(k).filter(|v| !v.is_empty()).cloned())
            .collect();
        let log_path = if let Some(request) = request {
            let log = self.dirs.tool_log(&task.team, &task.id, request);
            access::owned_dir(
                &self.dirs,
                log.parent()
                    .ok_or_else(|| Error::InvalidState("工具日志目录无效".into()))?,
                false,
            )?;
            log
        } else {
            Default::default()
        };
        let spec = CommandSpec {
            program: entry.path,
            args: ctx.argv(&run.args, args)?,
            env,
            cwd,
            log_path,
            output_format: run.output_format,
            sensitive_values,
            tail_lines: run.tail_lines,
            timeout: run
                .timeout_seconds
                .or(trigger.map(|_| 60))
                .map(|n| Duration::from_secs(n.into())),
        };
        let latest = self.config.current();
        if !Arc::ptr_eq(&config, &latest)
            && selected(latest.team(&task.team)?, &a.member, name, trigger)?.definition
                != definition
        {
            return Err(Error::InvalidState(
                "程序解析期间配置或授权已变化，请重新核对".into(),
            ));
        }
        Ok(Prepared {
            spec,
            definition,
            sha256: entry.sha256,
            limit: tool.map_or(0, |t| t.max_calls_per_task),
        })
    }

    pub(super) async fn execute_program(
        &self,
        task: &TaskInfo,
        spec: CommandSpec,
    ) -> Result<CommandResult> {
        let mut run = command::run(spec).await?;
        if let Some(result) = &run.result {
            let checked = (|| -> Result<()> {
                let root = worktree::task_root(&self.dirs, &task.team, &task.id)?;
                for artifact in artifacts(result) {
                    shared::delivery(&root, Path::new(artifact))?;
                }
                Ok(())
            })();
            if let Err(e) = checked {
                run.error = Some(format!("无效的交付路径，{e}"));
                run.result = None;
            } else {
                run.tail = result.to_string();
            }
        }
        Ok(run)
    }
}

pub(super) fn artifacts(result: &Value) -> impl Iterator<Item = &str> {
    result["artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

pub(super) fn failure_text(run: &CommandResult) -> Option<String> {
    let error = run.error.as_ref()?;
    let detail = run.tail.trim();
    Some(if detail.is_empty() {
        error.clone()
    } else {
        format!("{error}，{}", detail.chars().take(1500).collect::<String>())
    })
}
