//! 编排(方案第 4 节):任务 / 分派 / 工具请求状态机、唤醒、限额、授权与问题路由、
//! 控制权、熔断。**全部是确定性逻辑,不调用模型、不做判断。**
//!
//! # 一套接口,三种入口
//!
//! [`Orchestrator`] 的每个公开方法就是一个编排操作,第一个参数是 [`ops::Caller`]。
//! `api::dispatch`(我:CLI / App / 桥接)和 `tools`(superagent、成员)都只是把各自的格式
//! 解成 `ops` 里的参数类型后调过来。权限检查、事件记录、协作时告知 superagent 都在这里做,
//! 入口层不做,这样 R-TASK-12 的验收(两种入口的事件记录除来源外相同)天然成立。
//!
//! # 并发模型
//!
//! 可变状态以 SQLite 为准(方向第 2 节);内存里只放派生的运行时数据([`Runtime`]):
//! 待回答的权限请求和提问的 oneshot、唤醒队列、工具执行队列、定时器句柄。
//! 每个操作按三步写:
//!
//! 1. **锁内**(`self.runtime` 的同步锁 + 一个 SQLite 事务):读状态 → 校验调用方和限额 →
//!    状态机迁移 → 写新状态、业务事件、意图(`intents`)→ 收集要做的副作用;
//! 2. **锁外**:执行副作用(启动进程、git、发 prompt、跑命令),不持锁 await;
//! 3. 副作用的结果通过 `on_*` 方法重新进锁,做下一次迁移,并删除对应的意图。
//!
//! 同步锁的守卫不是 `Send`,持锁 await 编译不过,规则由编译器保证。
//! 崩溃恢复(方案第 9 节)就是:重启后 `intents` 里剩下的条目逐个核对。
//!
//! # 子模块
//!
//! | 模块 | 内容 |
//! |---|---|
//! | [`ops`] | 接口的参数、返回、任务树类型 |
//! | [`task`]、[`assignment`] | 状态机(纯函数,已实现) |
//! | [`policy`] | 授权:写入模式默认策略 → 成员覆盖 → 我(方案 4.7) |
//! | [`wake`] | 唤醒消息的生成与合并(方案 4.5) |
//! | [`limits`] | 限额检查(方案 4.6) |
//! | [`prompts`] | 首条 prompt、系统提示词、恢复说明的拼装(方案 6.1) |
//! | [`breaker`] | 熔断(方案第 10 节,2b) |
//! | [`template`] | 模板渲染、从任务生成模板(方案 4.9,2b) |
//! | [`recovery`] | 重启后的恢复步骤(方案第 9 节,2b) |

mod archive;
mod assign_flow;
pub mod assignment;
mod board;
pub mod breaker;
mod commands;
mod commit;
mod conversations;
mod curation;
mod db;
mod decision;
mod delegation;
mod devices;
mod inspection;
pub mod limits;
mod member_chat;
pub mod memory_desk;
mod memory_flow;
mod memory_review;
mod memory_tools;
pub mod ops;
pub mod policy;
pub mod prompts;
mod publish;
pub mod recovery;
mod reopen;
mod schedule_log;
mod sessions;
mod skills_flow;
pub mod task;
mod task_flow;
pub mod template;
mod wait_graph;
pub mod wake;
mod wake_flow;

use crate::config::watch::ConfigHandle;
use crate::error::Result;
use crate::event::{EngineEvent, PermissionRequest, QuestionRequest};
use crate::host::Host;
use crate::ids::{AssignmentId, AttentionId, MemberId, SessionId, TaskId, TeamId};
use crate::memory::Memory;
use crate::notify::Notifier;
use crate::paths::Dirs;
use crate::records::trace::TaskTrace;
use crate::router::attention::{Answer, AttentionItem};
use crate::router::{HistoryPage, Router};
use crate::store::Store;
use ops::*;
use std::sync::{Arc, Mutex};

/// 内存里的运行时数据。全部可以从 SQLite 重建或在重启后合理地丢弃
/// (待回答的权限请求随 agent 进程一起失效)。
#[derive(Default)]
pub struct Runtime {
    commands_stopping: bool,
    skill_syncs: std::collections::HashMap<(TeamId, MemberId), Arc<tokio::sync::Mutex<()>>>,
    pending_permissions: std::collections::HashMap<
        AttentionId,
        (
            SessionId,
            tokio::sync::oneshot::Sender<crate::event::PermissionDecision>,
        ),
    >,
    pending_questions:
        std::collections::HashMap<AttentionId, (SessionId, tokio::sync::oneshot::Sender<String>)>,
    tool_workers: std::collections::HashMap<SessionId, tokio::task::AbortHandle>,
    command_cancellations: std::collections::HashMap<
        crate::ids::ToolRequestId,
        tokio::sync::oneshot::Sender<tokio::sync::oneshot::Sender<()>>,
    >,
    // tool_queues:         HashMap<(TeamId, InstanceId), VecDeque<ToolRequestId>>,
}

pub struct Orchestrator {
    pub dirs: Dirs,
    pub config: ConfigHandle,
    pub store: Store,
    pub host: Arc<Host>,
    pub router: Arc<Router>,
    pub memory: Arc<Memory>,
    pub notifier: Notifier,
    reloading: std::sync::Mutex<()>,
    runtime: Mutex<Runtime>,
    pub(crate) self_ref: std::sync::OnceLock<std::sync::Weak<Self>>,
    flushing_wakes: tokio::sync::Mutex<()>,
    scheduling: tokio::sync::Mutex<schedule_log::ScheduleLog>,
    launching: tokio::sync::Mutex<()>,
    workspace_ops: tokio::sync::Mutex<()>,
    recording: Mutex<()>,
    curators: Mutex<std::collections::HashMap<SessionId, curation::State>>,
    memory_decisions: tokio::sync::Mutex<()>,
    skill_migrations: tokio::sync::Mutex<()>,
    restarting_direct: tokio::sync::Mutex<()>,
    last_cleanup: tokio::sync::Mutex<Option<std::time::Instant>>,
}

impl Orchestrator {
    pub fn preview_prompt(&self, team: &TeamId, member: &MemberId) -> Result<String> {
        let config = self.config.current();
        let team = config.team(team)?;
        let (_, agent) = config.global.agent_for(team, member.as_str())?;
        let instructions = match team.member(member.as_str()) {
            None if member.as_str() == MemberId::CURATOR => {
                return Ok(prompts::MEMORY_CURATOR_PROMPT.into());
            }
            Some(m) => prompts::member_system_prompt(
                team,
                m,
                config.global.description_of(m),
                &team.rules_text,
            ),
            None => prompts::superagent_task_system_prompt(team, "<任务 ID>", "<任务目标>"),
        };
        Ok(agent.system_prompt(&instructions).unwrap_or_default())
    }
    pub fn prompt_file(&self, scope: crate::config::PromptScope, target: &str) -> Result<String> {
        let path = self
            .config
            .current()
            .prompt_path(&self.dirs, scope, target)?;
        match std::fs::read_to_string(path) {
            Err(e)
                if matches!(scope, crate::config::PromptScope::Team)
                    && e.kind() == std::io::ErrorKind::NotFound =>
            {
                Ok(String::new())
            }
            other => Ok(other?),
        }
    }

    pub fn save_prompt(
        &self,
        scope: crate::config::PromptScope,
        target: &str,
        previous: &str,
        content: &str,
    ) -> Result<()> {
        use std::io::Write;
        let _guard = self
            .reloading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let config = self.config.current();
        let managed_rule = match scope {
            crate::config::PromptScope::Team => {
                let team = TeamId::from(target);
                crate::workspace::managed::verify_meta(
                    &self.dirs,
                    &team,
                    &config.team(&team)?.repo.meta_branch,
                )?;
                Some(self.dirs.team_meta(&team).join("rules.md"))
            }
            crate::config::PromptScope::Agent => None,
        };
        let path = config.prompt_path(&self.dirs, scope, target)?;
        if managed_rule.as_ref() == Some(&path) && !path.try_exists()? && previous.is_empty() {
            let mut new = tempfile::NamedTempFile::new_in(
                path.parent()
                    .ok_or_else(|| crate::Error::Config("缺少规则目录".into()))?,
            )?;
            new.write_all(content.as_bytes())?;
            new.persist_noclobber(path).map_err(|e| e.error)?;
            return Ok(());
        }
        let path = path.canonicalize()?;
        if std::fs::read_to_string(&path)? != previous {
            return Err(crate::Error::InvalidState(
                "规则已被修改，请重新读取后保存".into(),
            ));
        }
        let mut file = tempfile::NamedTempFile::new_in(
            path.parent()
                .ok_or_else(|| crate::Error::Config("规则文件缺少父目录".into()))?,
        )?;
        file.as_file()
            .set_permissions(path.metadata()?.permissions())?;
        file.write_all(content.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
    pub fn reload_config(&self) -> Result<crate::config::watch::ReloadOutcome> {
        let _guard = self
            .reloading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let outcome = self
            .config
            .publish(crate::workspace::managed::load(&self.dirs));
        tracing::info!(
            event = "config.reload",
            generation = outcome.generation,
            ok = outcome.ok,
            broken_teams = outcome.broken_teams.len()
        );
        if outcome.ok {
            self.notifier.reload(&self.config.current().global.notify);
            self.refresh_rosters()?;
        }
        let mut event = crate::store::events::BusinessEvent::new(
            crate::store::events::EventKind::ConfigChanged,
            crate::store::events::Actor::System,
        );
        event.data = serde_json::to_value(&outcome)?;
        self.mutate(event, |_| Ok(()))?;
        self.router
            .push(crate::router::Push::ConfigChanged(Arc::new(
                outcome.clone(),
            )));
        Ok(outcome)
    }

    pub fn new(
        dirs: Dirs,
        config: ConfigHandle,
        store: Store,
        host: Arc<Host>,
        router: Arc<Router>,
        memory: Arc<Memory>,
        notifier: Notifier,
    ) -> Self {
        let _ = router.delivery_recorder.set(Self::record_delivery);
        Self {
            dirs,
            config,
            store,
            host,
            router,
            memory,
            notifier,
            runtime: Mutex::new(Runtime::default()),
            self_ref: std::sync::OnceLock::new(),
            flushing_wakes: Default::default(),
            scheduling: Default::default(),
            reloading: std::sync::Mutex::new(()),
            launching: tokio::sync::Mutex::new(()),
            workspace_ops: tokio::sync::Mutex::new(()),
            recording: Mutex::new(()),
            curators: Default::default(),
            memory_decisions: tokio::sync::Mutex::new(()),
            skill_migrations: tokio::sync::Mutex::new(()),
            restarting_direct: tokio::sync::Mutex::new(()),
            last_cleanup: tokio::sync::Mutex::new(None),
        }
    }

    // =====================================================================
    // 任务管理(只给我)
    // =====================================================================

    /// R-TASK-1、9、11。按参数、模板、默认值确定驱动方。在 New 阶段登记意图，
    /// 为整个任务建立独立分支与工作树、写入入口和档案，再交调度器启动。
    pub async fn create_task(
        &self,
        _caller: Caller,
        _params: CreateTaskParams,
    ) -> Result<TaskInfo> {
        self.create_task_flow(_caller, _params).await
    }

    pub async fn list_tasks(
        &self,
        _team: Option<TeamId>,
        _include_ended: bool,
    ) -> Result<Vec<TaskInfo>> {
        self.list_task_rows(_team, _include_ended)
    }

    /// 我随时可以取消(R-TASK-6):取消所有非终态分派和工具请求,结束 superagent 会话,清理。
    pub async fn cancel_task(
        &self,
        _caller: Caller,
        _task: TaskId,
        expected_cycle: u32,
    ) -> Result<TaskInfo> {
        self.end_task_flow(
            _caller,
            _task,
            expected_cycle,
            task::TaskEvent::Cancelled,
            "已取消".into(),
        )
        .await
    }

    /// 切换驱动方(R-TASK-14;方案 4.8)。我和 superagent 是对等的编排者,驱动方就是一个可变的字段。
    ///
    /// `take_over` 切回手动。superagent 保持在线，仅在用户发起的对话轮次执行编排。
    pub async fn take_over_task(&self, _caller: Caller, _task: TaskId) -> Result<TaskInfo> {
        self.switch_driver(_caller, _task, task::Driver::Me).await
    }

    /// `hand_over` 开启自动唤醒，并把手动期间的事件摘要发给常驻会话。
    /// 恢复缺失的实例时使用完整任务快照初始化会话。
    pub async fn hand_over_task(
        &self,
        _caller: Caller,
        _params: HandOverParams,
    ) -> Result<TaskInfo> {
        if !_params.driver.auto_wake() {
            return Err(crate::Error::InvalidParams(
                "交还必须指定 collab 或 superagent".into(),
            ));
        }
        self.switch_driver(_caller, _params.task, _params.driver)
            .await
    }

    /// 见 [`template::save_from_task`]。返回生成的草案文件路径。
    pub async fn save_template(
        &self,
        _caller: Caller,
        _params: SaveTemplateParams,
    ) -> Result<String> {
        Self::require_me(&_caller)?;
        let task = self.task_info(&_params.task)?;
        template::save_from_task(
            &self.store,
            &task.id,
            &_params.id,
            &self.dirs.team_templates_dir(&task.team),
        )
    }

    pub async fn trace(&self, _task: TaskId) -> Result<TaskTrace> {
        self.task_info(&_task)?;
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || crate::records::trace::task_trace(&store, &_task))
            .await
            .map_err(anyhow::Error::from)?
    }

    /// 重启后恢复被中断的任务(R-REC0-4)。
    pub async fn recover_task(&self, _caller: Caller, _task: TaskId) -> Result<TaskInfo> {
        self.recover_task_flow(_caller, _task, false).await
    }

    // =====================================================================
    // 编排(我和 superagent 共用;方案 4.2 的表)
    // =====================================================================

    /// 每个编排操作开头都要做的检查,实现时抽成一个函数:
    /// - 调用方是成员 → `Denied`(R-LIM-6;正常情况下成员的工具列表里也没有这些工具);
    /// - 调用方是 superagent 而驱动方是我 → `Denied("任务现在由我驱动")`(R-TASK-14);
    /// - 调用方是 superagent 且操作对象属于别的任务 → `Denied`。
    ///
    /// 操作成功后:调用方是我且驱动方为 collab → 给 superagent 排一条系统消息
    /// (R-TASK-13,[`wake::Wake::MyAction`])。
    ///
    /// `assign`(R-TASK-2、3、5;R-LIM-1、2):
    /// 1. 任务状态必须 `accepts_assignments`;成员在名单内;工具和技能由配置决定;
    ///    成员目录由系统分配;`max_turns` 不能超过任务设置;
    /// 2. 检查任务的卡片总数上限;`continue_of` 必须指向本任务同一成员的、可续接状态的分派;
    /// 3. 写 `assignments` 行(Queued)和 `AssignmentCreated`(data 里存 params 原文),立即返回;
    /// 4. 调度([`Self::schedule`]):本任务成员可用时启动,否则留在 Queued 并写明 `wait_reason`。
    pub async fn assign(&self, _caller: Caller, _params: AssignParams) -> Result<AssignResult> {
        self.assign_flow(_caller, _params).await
    }

    /// 调度排队中的分派和任务。在成员可能空闲时调用:分派进入终态、实例退出、任务结束、
    /// 熔断重置、配置热加载。同任务同成员串行。
    ///
    /// 分派前核对原工作树和成员目录，只复用本次工作的会话。
    /// 对新实例记录启动意图，投递分派后迁移到 Running。
    pub async fn schedule(&self) -> Result<()> {
        self.schedule_flow().await
    }

    /// 补充说明或回答成员的问题。会话被我接管时 superagent 调用返回 `Denied`(R-AUTH-6)。
    /// 分派处于 Blocked 时视为回答(→ Running),并关闭对应的 `Question` 待处理项(先到者生效)。
    pub async fn send_message(
        &self,
        _caller: Caller,
        _params: SendMessageParams,
    ) -> Result<String> {
        Self::require_me(&_caller)?;
        self.send_message_flow(_caller, _params).await
    }

    pub async fn cancel_assignment(
        &self,
        _caller: Caller,
        _params: AssignmentRef,
    ) -> Result<AssignmentInfo> {
        Self::require_me(&_caller)?;
        self.cancel_assignment_flow(_caller, _params.assignment)
            .await
    }

    /// 任务树。superagent 的 `status` 能看到我创建的分派(R-TASK-13)。
    pub async fn status(&self, _caller: Caller, _params: TaskRef) -> Result<TaskTree> {
        self.task_tree(_caller, _params.task)
    }

    /// 分派最后一次 report 的结构化结果。superagent 不读成员全文(R-TASK-10)。
    pub async fn get_result(
        &self,
        _caller: Caller,
        _params: AssignmentRef,
    ) -> Result<AssignmentInfo> {
        let a = self.assignment_info(&_params.assignment)?;
        let task = self.task_info(&a.task)?;
        self.authorize_task_lookup(&_caller, &task)?;
        Ok(a)
    }

    /// 读成员会话快照的一段(`router.history`),条目数有上限。
    pub async fn read_transcript(
        &self,
        _caller: Caller,
        _params: ReadTranscriptParams,
    ) -> Result<HistoryPage> {
        self.assignment_transcript(_caller, _params)
    }

    /// 结束任务时保留现场和历次结论，关闭本轮会话。
    pub async fn finish(&self, _caller: Caller, _params: FinishParams) -> Result<TaskInfo> {
        Self::require_me(&_caller)?;
        self.end_task_flow(
            _caller,
            _params
                .task
                .ok_or_else(|| crate::Error::InvalidParams("缺少 task".into()))?,
            _params.expected_cycle,
            task::TaskEvent::Finished,
            _params.summary,
        )
        .await
    }

    pub async fn fail(&self, _caller: Caller, _params: FailParams) -> Result<TaskInfo> {
        Self::require_me(&_caller)?;
        self.end_task_flow(
            _caller,
            _params
                .task
                .ok_or_else(|| crate::Error::InvalidParams("缺少 task".into()))?,
            _params.expected_cycle,
            task::TaskEvent::Failed,
            _params.reason,
        )
        .await
    }

    /// 只给 superagent(R-AUTH-3):新建 `Question` 待处理项,立即返回;
    /// 我回答后以唤醒消息([`wake::Wake::Answer`])送达。
    pub async fn ask_me(&self, _caller: Caller, _params: AskMeParams) -> Result<AttentionId> {
        self.ask_me_flow(_caller, _params).await
    }

    /// 只给 superagent。仅记录 `AccessRequested` 事件，
    /// 返回固定文字“需要我在配置中登记并热加载”(方向第 6 节第 4 条)。
    pub async fn request_access(
        &self,
        _caller: Caller,
        _params: RequestAccessParams,
    ) -> Result<String> {
        self.request_access_flow(_caller, _params)
    }

    // =====================================================================
    // 成员
    // =====================================================================

    /// 成员唯一的上报途径(R-TASK-7)。
    /// - progress:只写事件、更新任务树;
    /// - blocked:分派 → Blocked;有 superagent 可唤醒时排唤醒,否则新建 `Question` 待处理项;
    /// - done / failed 时校验 `shared/` 交付引用，再向来源回送报告和相对路径。
    ///   同次工作内可以继续复用该成员的实例。
    pub async fn report(&self, _caller: Caller, _params: ReportParams) -> Result<ReportReceipt> {
        let Caller::Member { session, .. } = &_caller else {
            return Err(crate::Error::Denied("只有成员可以上报".into()));
        };
        let generation = self.router.generation(session)?;
        self.report_at(_caller, generation, _params).await
    }

    pub(crate) async fn report_at(
        &self,
        caller: Caller,
        generation: i64,
        report: ReportParams,
    ) -> Result<ReportReceipt> {
        let result = self
            .report_flow(caller.clone(), generation, report.clone())
            .await;
        if let Err(reason) = &result
            && let Caller::Member {
                task,
                assignment,
                session,
            } = &caller
            && self.router.is_current_generation(session, generation)
            && !self.task_info(task)?.state.is_terminal()
        {
            self.mutate(self.event(&caller,&self.task_info(task)?,Some(assignment.clone()),
                crate::store::events::EventKind::ReportRejected,serde_json::json!({"generation":generation,"request_id":report.request_id,"reason":reason.to_string()})),|_|Ok(()))?;
        }
        result
    }

    pub async fn team_info(&self, _caller: Caller) -> Result<TeamInfo> {
        let Caller::Member {
            session,
            task,
            assignment,
        } = _caller
        else {
            return Err(crate::Error::Denied("仅限普通成员".into()));
        };
        let info = self.member_team_info(&session)?;
        if info.task != task || info.assignment.as_ref() != Some(&assignment) {
            return Err(crate::Error::Denied("当前分派已经变化".into()));
        }
        Ok(info)
    }

    /// 命令工具(方案 4.3)。校验:工具在本次分派可用、参数符合 `input_schema`、
    /// `max_calls_per_task` 未超、工具未熔断 → 写 `tool_requests` 行(Queued)和事件 → 立即返回。
    /// 同一实例串行执行(R-TOOL-4)。完成后:写结果、唤醒调用方([`wake::Wake::ToolResult`]);
    /// 调用方本轮已结束时分派从 Waiting 回到 Running。失败计入熔断;多次失败才唤醒 superagent。
    pub async fn call_tool(
        &self,
        _caller: Caller,
        _tool: &str,
        _args: serde_json::Value,
    ) -> Result<ToolAccepted> {
        let Caller::Member { session, .. } = &_caller else {
            return Err(crate::Error::Denied("只有普通成员能调用命令工具".into()));
        };
        let generation = self.router.generation(session)?;
        let turn = self.router.active_turn(session)?;
        self.enqueue_command(_caller, _tool, _args, generation, turn)
            .await
    }

    // =====================================================================
    // 引擎事件、授权、问题
    // =====================================================================

    /// `daemon` 的事件接线把需要编排处理的引擎事件送到这里:
    /// - `TurnEnded`:轮次计数(超限 → 分派 Failed,R-LIM-3)、费用累计(R-LIM-5)、
    ///   有未完成工具请求则分派 → Waiting、投递排队的唤醒;
    ///   成员没调 `report done` 就结束了本轮:分派保持 Running,不算完成(R-TASK-7),
    ///   按“空转”提醒一次驱动方;
    /// - `Exited`:分派 → Interrupted,唤醒 superagent,计入熔断(R-REC0-6、R-BRK-1);
    /// - `Permission` / `Question`:转给 [`Self::authorize`] / [`Self::question`]。
    ///
    /// `Update` 和 `Raw` 不经过这里(直接去 router 和 records);`ToolCall` 去 `tools`,
    /// 再由它调回这里的编排操作。
    pub async fn on_engine_event(&self, _session: &SessionId, _event: EngineEvent) -> Result<()> {
        let turn = self.router.active_turn(_session)?;
        self.handle_session_event(_session, _event, turn).await
    }

    /// 权限请求(方案 4.7;R-AUTH-1、2)。所有引擎的权限请求都是适配器事件,从
    /// [`Self::on_engine_event`] 到这里(R-ENG-9),这里不区分引擎。
    /// superagent 位置上的会话:改文件、执行命令的请求直接拒绝,不问我(R-TEAM-9;
    /// 这是 `SessionSpec::deny_actions` 之外的第二层,给禁不掉工具的引擎兜底)。
    /// 流程:[`policy::classify`](按 `request.action`)→ [`policy::decide`] → 放行则直接回 `responder`;
    /// 否则新建 `Permission` 待处理项(载荷带完整工具输入)、通知我、把 `responder` 存进
    /// [`Runtime`],等 [`Self::answer_attention`]。superagent 不参与(它的会话里收不到)。
    /// 禁止修改规则文件的约束优先;其他直接对话权限请求交给我。
    pub async fn authorize(&self, _session: &SessionId, _request: PermissionRequest) -> Result<()> {
        self.session_permission(_session, _request).await
    }

    /// 成员的提问(R-AUTH-3):有 superagent 可唤醒 → 唤醒它回答(它可以 `ask_me` 升级);
    /// 否则(驱动方为我、直接对话)→ `Question` 待处理项。
    /// 我随时可以在成员会话里直接回答,先回答的生效。
    pub async fn question(&self, _session: &SessionId, _request: QuestionRequest) -> Result<()> {
        self.session_question(_session, _request).await
    }

    /// 待处理项的统一应答入口(R-API-5)。外部操作先占用，成功后结清。
    /// Permission → 回 `responder`;Question → 回 `responder` 或唤醒 superagent;
    /// TaskWaiting → Resumed / 取消 / recover;
    /// 其余 → 仅确认已读。全部写事件(N-SEC-3)。
    pub async fn answer_attention(
        &self,
        _caller: Caller,
        _id: AttentionId,
        _answer: Answer,
    ) -> Result<AttentionItem> {
        self.answer_session_attention(_caller, _id, _answer).await
    }

    /// 我在会话里发消息(`sessions/prompt`)。直接对话:原样交给 router。
    /// 任务内的成员会话:这是插话(R-AUTH-5),照常送达,同时唤醒 superagent 告知;
    /// 分派处于 Blocked 时视为回答。
    pub async fn user_prompt(
        &self,
        _caller: Caller,
        _session: SessionId,
        _content: Vec<crate::event::PromptBlock>,
    ) -> Result<()> {
        self.prompt_with_context(_caller, _session, _content, false, None)
            .await
    }
    pub async fn prompt_with_context(
        &self,
        _caller: Caller,
        _session: SessionId,
        _content: Vec<crate::event::PromptBlock>,
        allow_fresh: bool,
        expected_assignment: Option<String>,
    ) -> Result<()> {
        Self::require_me(&_caller)?;
        let info = self.router.get_session(&_session)?;
        if let Some(task) = &info.task {
            let task = self.task_info(task)?;
            if info.cycle != Some(task.cycle)
                || task.state.is_terminal()
                || info.role == crate::host::SessionRole::Direct
            {
                return Err(crate::Error::InvalidState(
                    "旧会话和整理会话仅供查阅".into(),
                ));
            }
        }
        if self.session_was_closed(&_session)? {
            return Err(crate::Error::InvalidState(
                "该会话已关闭，请使用新会话".into(),
            ));
        }
        if info.role == crate::host::SessionRole::Direct
            && info.task.is_none()
            && !self.host.is_running(&_session)
        {
            self.restart_direct(&info).await?;
        }
        let member_chat = if info.role == crate::host::SessionRole::Member {
            // 在快捷回答用户问题之前核对消息归属，防止旧输入答到新卡。
            if let Some(reason) = &info.input_blocked {
                return Err(crate::Error::InvalidState(reason.clone()));
            }
            let active = info
                .assignment
                .as_ref()
                .map(|a| self.assignment_info(a))
                .transpose()?
                .filter(|a| !a.state.is_terminal());
            if expected_assignment
                .as_deref()
                .is_some_and(|s| s != active.as_ref().map_or("", |a| a.id.as_str()))
                || (allow_fresh && active.is_some())
            {
                return Err(crate::Error::InvalidState(
                    "成员分派已变化，请重新核对消息".into(),
                ));
            }
            active.is_none()
        } else {
            false
        };
        let blocks: Option<Vec<_>> = _content
            .iter()
            .map(|block| match block {
                crate::event::PromptBlock::Text { text } => Some(text.as_str()),
                crate::event::PromptBlock::Attachment(_) => None,
            })
            .collect();
        let text_only = blocks.is_some();
        let text = blocks.unwrap_or_default().join("\n");
        let questions = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .filter(|i| {
                i.session.as_ref() == Some(&_session)
                    && i.kind == crate::router::attention::AttentionKind::Question
            })
            .collect::<Vec<_>>();
        if text_only && questions.len() == 1 {
            self.answer_attention(
                _caller,
                questions[0].id.clone(),
                Answer {
                    option: None,
                    text: Some(text),
                    updated_input: None,
                },
            )
            .await?;
            return Ok(());
        }
        if let Some(task) = &info.task
            && self.task_info(task)?.state.is_terminal()
        {
            return Err(crate::Error::InvalidState(
                "任务已结束，会话仅供回看".into(),
            ));
        }
        if member_chat {
            return self.member_chat(&info, _content, allow_fresh).await;
        }
        if text_only
            && let Some(assignment) = info.assignment
            && !self.assignment_info(&assignment)?.state.is_terminal()
        {
            return self
                .send_message(
                    _caller,
                    SendMessageParams {
                        idempotency_key: None,
                        assignment,
                        content: text,
                    },
                )
                .await
                .map(|_| ());
        }
        self.router
            .prompt(
                &_session,
                crate::event::Prompt {
                    source: crate::event::Source::Me,
                    content: _content,
                },
            )
            .await
    }

    // =====================================================================
    // 会话(直接对话、会话级接管)
    // =====================================================================

    /// 不属于任务的直接对话(阶段 1 的主路径,替代 acp-mux 的 session/new):
    /// 校验成员 → `router.create_session`(role = direct)→ `host.launch`
    /// (cwd = 成员工作目录的源码路径;权限请求从适配器事件上来,不需要额外注入什么)。
    pub async fn create_session(
        &self,
        _caller: Caller,
        _params: CreateSessionParams,
    ) -> Result<crate::router::SessionInfo> {
        self.create_direct_session(_caller, _params).await
    }

    /// 会话级接管 / 交还(R-AUTH-6):标记会话,期间 superagent 对它的 send_message、cancel
    /// 返回错误;交还后唤醒 superagent。与任务级接管独立。
    pub async fn take_over_session(&self, _caller: Caller, _session: SessionId) -> Result<()> {
        self.session_control(_caller, _session, true).await
    }

    pub async fn hand_back_session(&self, _caller: Caller, _session: SessionId) -> Result<()> {
        self.session_control(_caller, _session, false).await
    }

    // =====================================================================
    // 总览与熔断
    // =====================================================================

    pub async fn board(&self) -> Result<Board> {
        self.board_view()
    }

    pub async fn breakers(&self) -> Result<Vec<breaker::BreakerInfo>> {
        let conn = self.store.conn();
        let mut stmt =
            conn.prepare("SELECT target,reason,opened_at FROM breakers ORDER BY opened_at")?;
        Ok(stmt
            .query_map([], |r| {
                Ok(breaker::BreakerInfo {
                    target: r.get(0)?,
                    reason: r.get(1)?,
                    opened_at: r.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub async fn reset_breaker(&self, _caller: Caller, _target: String) -> Result<()> {
        Self::require_me(&_caller)?;
        let pending: Vec<_> = self
            .router
            .attention
            .open_items()?
            .into_iter()
            .filter(|item| {
                item.kind == crate::router::attention::AttentionKind::BreakerOpened
                    && item.payload["target"] == _target
            })
            .collect();
        let event = {
            let mut event = crate::store::events::BusinessEvent::new(
                crate::store::events::EventKind::BreakerReset,
                db::actor(&_caller),
            );
            event.data = serde_json::json!({"target":_target});
            event
        };
        self.mutate(event, |tx| {
            if tx.execute("DELETE FROM breakers WHERE target=?", [&_target])? == 0 {
                return Err(crate::Error::NotFound(format!("熔断对象 {_target}")));
            }
            Ok(())
        })?;
        self.resolve_notices(&_caller, &pending, "reset")?;
        self.schedule().await
    }

    /// 快捷 API 和待处理项入口共享效果;跨端旧提示也应关闭。
    pub(super) fn resolve_notices(
        &self,
        caller: &Caller,
        items: &[AttentionItem],
        option: &str,
    ) -> Result<()> {
        let by = match caller {
            Caller::Me { device } => device.as_str(),
            Caller::Superagent { .. } => "superagent",
            _ => "system",
        };
        for item in items {
            let result = self.router.attention.resolve_with(
                &item.id,
                by,
                Answer {
                    option: Some(option.into()),
                    text: None,
                    updated_input: None,
                },
                |tx, resolved| {
                    let mut event = crate::store::events::BusinessEvent::new(
                        crate::store::events::EventKind::AttentionResolved,
                        db::actor(caller),
                    );
                    event.team = resolved.team.clone();
                    event.task = resolved.task.clone();
                    event.data = serde_json::json!({"item":resolved});
                    Store::append_event_on(tx, &event)?;
                    Ok(())
                },
            );
            match result {
                Ok(_) | Err(crate::Error::InvalidState(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}
