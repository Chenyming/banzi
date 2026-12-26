//! 在线和独立编辑器共用的只读预览。只让草稿提供角色字段，资源只能从受信配置取得。
use super::{
    AssignParams, AssignmentId, Caller, MemberId, Orchestrator, TaskId, TaskInfo, TeamId, prompts,
};
use crate::{
    Error, Result,
    config::{Config, MemberConfig, TeamConfig},
    engine::{self, AddDir, Capabilities, ToolDelivery, ToolSpec},
    host::{SessionRole, spec},
    paths::Dirs,
    skills::Selection,
    workspace::{access, shared, worktree},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;

pub type ToolCatalog = fn(SessionRole, &TeamConfig, Option<&MemberConfig>) -> Vec<ToolSpec>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewRequest {
    team: TeamId,
    member: MemberId,
    scenario: SessionRole,
    draft: Option<Draft>,
    task: Option<TaskId>,
    assignment: Option<AssignmentId>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    text: String,
}

impl PreviewRequest {
    fn validate(&self) -> Result<()> {
        let lead = self.scenario == SessionRole::Superagent;
        let curator = self.scenario == SessionRole::MemoryCurator;
        if lead != (self.member.as_str() == MemberId::SUPERAGENT)
            || curator != (self.member.as_str() == MemberId::CURATOR)
            || self.assignment.is_some()
                && (self.scenario != SessionRole::Member || self.task.is_none())
            || self.task.is_some() && (curator || self.scenario == SessionRole::Direct)
        {
            return Err(Error::InvalidParams("角色、场景、任务或分派不匹配".into()));
        }
        Ok(())
    }

    fn roles(&self, config: &Config) -> Result<TeamConfig> {
        let saved = config.team(&self.team)?;
        let Some(draft) = &self.draft else {
            return Ok(saved.as_ref().clone());
        };
        let proposed: TeamConfig = toml::from_str(&draft.text)
            .map_err(|_| Error::Config("无法解析项目角色草稿，请检查完整 TOML".into()))?;
        if proposed.name != self.team.as_str() {
            return Err(Error::InvalidParams("草稿的项目名与预览项目不一致".into()));
        }
        let mut team = saved.as_ref().clone();
        team.superagent = proposed.superagent;
        team.members = proposed.members;
        team.memory_curator = proposed.memory_curator;
        // 模板不参与提示词预览，移除阻塞在保存时校验。
        team.templates.clear();
        let errors = crate::config::validate_team(&config.global, &team, false);
        if !errors.is_empty() {
            return Err(Error::Config(errors.join("、")));
        }
        Ok(team)
    }
}

impl Orchestrator {
    pub fn preview_prompt(
        &self,
        caller: Caller,
        request: PreviewRequest,
        tools: ToolCatalog,
    ) -> Result<Value> {
        Self::require_me(&caller)?;
        request.validate()?;
        let config = self.config.current();
        let team = request.roles(&config)?;
        let task = request
            .task
            .as_ref()
            .map(|id| self.task_info(id))
            .transpose()?;
        if task.as_ref().is_some_and(|task| task.team != request.team) {
            return Err(Error::InvalidParams("任务不属于当前项目".into()));
        }
        let message = match (&task, &request.assignment) {
            (Some(task), Some(id)) => {
                let a = self.assignment_info(id)?;
                if a.task != task.id || a.cycle != task.cycle || a.member != request.member {
                    return Err(Error::InvalidParams(
                        "分派不属于当前任务轮次及所选成员".into(),
                    ));
                }
                Some(self.assignment_message(task, &self.assignment_params(id)?)?)
            }
            (Some(task), None) if request.scenario == SessionRole::Superagent => {
                Some(self.lead_first_message(task)?)
            }
            _ => None,
        };
        let context = Context {
            dirs: &self.dirs,
            config: &config,
            request: &request,
            tools,
            task: task.as_ref(),
            overview: request
                .task
                .as_ref()
                .map(|id| self.task_overview(id))
                .transpose()?,
            message,
            host: Some(&self.host),
        };
        context.render(&team)
    }
}

pub fn offline(dirs: &Dirs, request: PreviewRequest, tools: ToolCatalog) -> Result<Value> {
    request.validate()?;
    if request.task.is_some() {
        return Err(Error::InvalidParams(
            "独立编辑器不读取运行中的任务或分派".into(),
        ));
    }
    let config = Config::load(dirs, false)?;
    let mut team = request.roles(&config)?;
    if dirs.team_meta(&request.team).try_exists()? {
        crate::workspace::managed::verify_meta(dirs, &request.team, &team.repo.meta_branch)?;
        let path = config.prompt_path(
            dirs,
            crate::config::PromptScope::Team,
            request.team.as_str(),
        )?;
        match crate::config::read_rule_text(&path) {
            Ok(text) => team.rules_text = text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Context {
        dirs,
        config: &config,
        request: &request,
        tools,
        task: None,
        overview: None,
        message: None,
        host: None,
    }
    .render(&team)
}

struct Context<'a> {
    dirs: &'a Dirs,
    config: &'a Config,
    request: &'a PreviewRequest,
    tools: ToolCatalog,
    task: Option<&'a TaskInfo>,
    overview: Option<String>,
    message: Option<String>,
    host: Option<&'a crate::host::Host>,
}

pub(super) fn issue(code: &str, message: &str, field: &str) -> Value {
    json!({"code":code,"message":message,"field":field})
}

pub(super) fn capabilities_for(
    host: Option<&crate::host::Host>,
    config: &Config,
    name: &str,
) -> Option<Capabilities> {
    let engine = config.global.engines.get(name)?;
    engine::build_adapter(engine)
        .declared_capabilities()
        .or_else(|| host?.known_capabilities(name, engine))
}

/// 草稿及实例检查只能指出角色的配置键，不暴露引用名和宿主变量内容。
pub(super) fn environment_issues(role: &crate::config::RoleConfig) -> Vec<Value> {
    role.env
        .iter()
        .filter_map(|(key, value)| {
            let name = crate::config::reference(value)?;
            std::env::var(name).is_err().then(|| {
                issue(
                    "precheck_failed",
                    &format!("角色环境变量 {key} 引用的宿主变量不存在或无法读取"),
                    &format!("env.{key}"),
                )
            })
        })
        .collect()
}

pub(super) fn capability_issues(
    role: SessionRole,
    caps: Option<Capabilities>,
    mcp: bool,
) -> Vec<Value> {
    let Some(caps) = caps else {
        return vec![issue(
            "capability_unknown",
            "尚未确认引擎能力，预览只列出已知可用项",
            "engine",
        )];
    };
    let mut issues = vec![];
    if caps.banzi_tools == ToolDelivery::None && role != SessionRole::Direct {
        issues.push(issue(
            "capability_conflict",
            "此位置需要引擎支持 banzi 工具",
            "engine",
        ));
    }
    if mcp && !caps.external_mcp {
        issues.push(issue(
            "capability_conflict",
            "引擎不支持所选外部 MCP 服务",
            "mcp",
        ));
    }
    issues
}

pub(super) fn skill_details(
    team: &TeamConfig,
    member: &str,
    selection: &Selection,
    caps: Option<Capabilities>,
    issues: &mut Vec<Value>,
) -> Vec<Value> {
    let (selected, preload) = team.selected_skills(member);
    selected
        .iter()
        .map(|id| {
            let digest = selection.digest(id);
            let mut channels = vec![];
            if digest.is_none() {
                issues.push(issue(
                    "skill_missing",
                    &format!("技能 {id} 未导入或已移除"),
                    "skills",
                ));
            } else {
                if caps.is_some_and(|c| c.native_skills) {
                    channels.push("skill_dirs");
                }
                if caps.is_some_and(|c| c.banzi_tools != ToolDelivery::None) {
                    channels.push("skill_read");
                }
                if channels.is_empty() {
                    issues.push(issue(
                        "skill_on_demand_unavailable",
                        &format!("{id} 暂无可用的按需读取通道，预加载只能提供入口正文"),
                        "skills",
                    ));
                }
                if preload.contains(id) {
                    channels.push("preload");
                }
            }
            json!({"skill":id,"digest":digest,"channels":channels})
        })
        .collect()
}

fn placeholder(list: &mut Vec<Value>, name: &str, token: &str) -> String {
    list.push(json!({"name":name,"token":token}));
    token.into()
}

fn sample_assignment(
    request: &PreviewRequest,
    task: &TaskId,
    dir: &str,
    overview: &str,
    fields: &mut Vec<Value>,
) -> String {
    let p = AssignParams {
        task: Some(task.clone()),
        member: request.member.clone(),
        brief: placeholder(fields, "brief", "<分派说明>"),
        done_criteria: Some(placeholder(fields, "done_criteria", "<完成标准>")),
        request: None,
        max_turns: None,
        continue_of: None,
        review_of: None,
        idempotency_key: None,
        memory_refs: vec![],
    };
    prompts::assignment_first_prompt(&prompts::FirstPrompt {
        params: &p,
        task_id: task.as_str(),
        task_dir: dir,
        overview,
        previous_result: None,
    })
}

impl Context<'_> {
    fn directories(
        &self,
        team: &TeamConfig,
        member: &MemberConfig,
        root: Option<&std::path::Path>,
    ) -> Result<Vec<AddDir>> {
        if self.request.task.is_some() || root.is_none() && self.host.is_some() {
            return access::session_dirs(self.dirs, team, member, self.request.task.as_ref());
        }
        let mut dirs = vec![];
        if let Some(root) = root {
            dirs.push(AddDir {
                path: root.join("shared"),
                writable: true,
            });
        }
        let public = self.dirs.public(&self.request.team);
        let planned = self.host.is_none() && !public.try_exists()?;
        dirs.push(AddDir {
            path: if planned {
                public
            } else {
                access::check_public(self.dirs, &self.request.team)?
            },
            writable: false,
        });
        if planned {
            for (name, grant) in &member.add_dirs {
                if let Some(root) = team.roots.get(name) {
                    dirs.push(AddDir {
                        path: crate::paths::expand_tilde(&root.path),
                        writable: *grant == crate::config::Access::Write,
                    });
                }
            }
        } else {
            dirs.extend(access::external_dirs(self.dirs, team, member)?);
        }
        Ok(dirs)
    }

    fn render(self, team: &TeamConfig) -> Result<Value> {
        let req = self.request;
        let who = req.member.as_str();
        let role = team.role(who)?;
        let member = team.member(who);
        let ordinary = || member.ok_or_else(|| Error::InvalidParams("场景需要普通成员".into()));
        let caps = capabilities_for(self.host, self.config, &role.engine);
        let mut issues = capability_issues(
            req.scenario,
            caps,
            member.is_some_and(|m| !m.mcp.is_empty()),
        );
        issues.extend(environment_issues(role));
        let selection = Selection::resolve(self.dirs, self.config, team, who)?;
        let skills = skill_details(team, who, &selection, caps, &mut issues);
        let preload = selection.preview_preload()?;
        let mut fields = vec![];
        let mut first = self.message.clone();
        let mut workspace = String::new();
        let mut add_dirs = vec![];
        let instructions = match req.scenario {
            SessionRole::Member | SessionRole::Superagent => {
                let (task, root, overview) =
                    if let (Some(task), Some(overview)) = (self.task, &self.overview) {
                        (
                            task.id.clone(),
                            worktree::task_root(self.dirs, &req.team, &task.id)?,
                            overview.clone(),
                        )
                    } else {
                        (
                            TaskId::from(placeholder(&mut fields, "task", "<任务 ID>")),
                            PathBuf::from(placeholder(&mut fields, "task_dir", "<任务目录>")),
                            placeholder(&mut fields, "overview", "<任务全览>"),
                        )
                    };
                let cwd = if member.is_some() {
                    root.join("homes").join(who)
                } else {
                    root.clone()
                };
                workspace = if self.task.is_some() {
                    shared::task_instructions(&root, &task, &req.member, &cwd)?
                } else {
                    shared::workspace_text(&root, &task, &req.member, &cwd)
                };
                let dir = root.to_string_lossy();
                if req.scenario == SessionRole::Superagent {
                    first.get_or_insert_with(|| {
                        format!(
                            "{}\n分派轨迹：{}\n待分派请求：{}",
                            prompts::superagent_first_prompt(&overview, &dir),
                            placeholder(&mut fields, "assignments", "<分派轨迹>"),
                            placeholder(&mut fields, "requests", "<待分派请求>")
                        )
                    });
                    prompts::superagent_task_system_prompt(team, task.as_str(), &overview)
                } else {
                    let m = ordinary()?;
                    first.get_or_insert_with(|| {
                        sample_assignment(req, &task, &dir, &overview, &mut fields)
                    });
                    add_dirs = self.directories(team, m, Some(&root))?;
                    prompts::member_system_prompt(team, m)
                }
            }
            SessionRole::Direct => {
                add_dirs = self.directories(team, ordinary()?, None)?;
                prompts::direct_system_prompt(team, ordinary()?)
            }
            SessionRole::MemoryCurator => prompts::curator_system_prompt(),
        };
        if let Some(ref mut message) = first {
            for skill in &preload {
                message.push_str(&skill.prompt());
            }
        }
        let sections = spec::compose(
            role,
            &instructions,
            &workspace,
            &add_dirs,
            if req.scenario == SessionRole::Direct {
                &preload
            } else {
                &[]
            },
        );
        let tools = if caps.is_some_and(|c| c.banzi_tools != ToolDelivery::None) {
            (self.tools)(req.scenario, team, member)
                .into_iter()
                .map(|t| t.name)
                .collect::<Vec<_>>()
        } else {
            vec![]
        };
        let mcp = member
            .filter(|_| caps.is_some_and(|c| c.external_mcp))
            .map(|m| m.mcp.as_slice())
            .unwrap_or_default();
        let memory = team
            .mounted_memory()
            .into_iter()
            .filter(|block| {
                role.memory_blocks
                    .as_ref()
                    .is_none_or(|scope| scope.contains(block))
            })
            .filter(|block| {
                self.task
                    .and_then(|t| t.memory.as_ref())
                    .and_then(|m| m.blocks.as_ref())
                    .is_none_or(|scope| scope.contains(block))
            })
            .collect::<Vec<_>>();
        let options = role
            .options
            .keys()
            .map(|key| (key.clone(), json!("已隐藏")))
            .collect::<serde_json::Map<_, _>>();
        let dirs = add_dirs
            .iter()
            .map(|dir| json!({"path":dir.path,"access":if dir.writable{"write"}else{"read"}}))
            .collect::<Vec<_>>();
        Ok(json!({
            "system_prompt":spec::full_text(&sections), "sections":sections,
            "first_message":first.map(|text|json!({"text":text})),
            "capabilities":{
                "engine":role.engine,"model":role.model,"mode":spec::mode(role,req.scenario),
                "env_keys":role.env.keys().collect::<Vec<_>>(),
                "hooks":member.filter(|_|req.scenario==SessionRole::Member).map(|m|m.hooks.as_slice()).unwrap_or_default(),
                "thinking":role.thinking,"options":options,"tools":tools,"deny_actions":spec::deny_actions(req.scenario),
                "mcp":mcp,"skills":skills,"add_dirs":dirs,"memory_blocks":memory
            },
            "placeholders":fields,"issues":issues
        }))
    }
}
