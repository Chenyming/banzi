//! 命令行(需求设计 3.1;迁移来源:acp-mux `control.rs`)。
//!
//! CLI 是开发期间的主要操作方式:App 能做的审批和查看、superagent 能做的编排操作,
//! 都有 CLI 等价物。除 `serve`、stdio 适配器、`adapter-check`、`config check` 和 `teams check` 外,每个子命令就是
//! 一次 banzi 协议调用(本机 socket),参数类型直接用 `api::types`。
//!
//! 常用查看命令默认输出可读文本;全局 `--json` 保留完整协议结果供脚本使用。

mod adapter_check;
pub mod client;
mod config_editor;
pub mod fake_agent;
mod output;
pub mod relay;

use crate::acp_bridge::AcpArgs;
use crate::api::methods as m;
use crate::api::types::*;
use crate::config::{Config, TeamEntry};
use crate::error::{Error, Result};
use crate::paths::Dirs;
use clap::{Parser, Subcommand};
use client::Client;
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "banzi", version, about = "自托管的智能体管理系统")]
pub struct Cli {
    /// 配置目录,默认 ~/.config/banzi(或环境变量 BANZI_CONFIG_DIR)。
    #[arg(long, global = true)]
    pub config_dir: Option<PathBuf>,
    /// 数据目录,默认 ~/.local/share/banzi(或环境变量 BANZI_DATA_DIR)。
    #[arg(long, global = true)]
    pub data_dir: Option<PathBuf>,
    /// 输出完整 JSON,供脚本处理;不改变 ACP/MCP/raw 日志格式。
    #[arg(long, global = true)]
    pub json: bool,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// 运行 daemon(由 systemd / launchd 拉起)。
    Serve,
    /// stdio 桥接:把 banzi 作为 ACP agent 提供给编辑器。
    Acp(AcpArgs),
    /// MCP 转接程序,由 agent 进程启动,不手动运行。
    #[command(hide = true)]
    Mcp(relay::McpArgs),
    /// 说适配器协议的示例 agent 程序(不调用模型):参考实现,也可配置成 external 引擎来测试。
    FakeAgent,
    /// 通过标准输入输出运行内置 Pi 适配器。
    Pi {
        /// 关闭工具的逐次审批转发。
        #[arg(long)]
        no_permissions: bool,
        /// 仅准备运行包，供宿主在握手前调用。
        #[arg(long, hide = true, conflicts_with = "no_permissions")]
        prepare: bool,
    },
    /// 外置适配器协议一致性检查,未提供触发提示词的能力标为 skipped。
    AdapterCheck(adapter_check::Args),
    /// 重启 daemon。
    Restart {
        /// 等所有 agent 空闲后再退出。
        #[arg(long)]
        drain: bool,
    },
    /// 让 daemon 重新读取配置。
    Reload,
    /// 打开独立的本地 Web 配置编辑器，或检查配置文件。
    Config {
        #[command(subcommand)]
        action: Option<ConfigCommand>,
        /// 指定编辑器的本地端口，默认由系统分配。
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// 只打印访问地址，由用户打开浏览器。
        #[arg(long)]
        no_open: bool,
    },
    /// 恢复一个被中断的任务。
    Recover {
        task: String,
        #[arg(long)]
        allow_fresh: bool,
    },
    /// 总览:运行中的任务、排队、待处理项。
    Status {
        #[arg(long)]
        watch: bool,
    },
    /// 设备令牌。
    #[command(subcommand)]
    Devices(DevicesCommand),
    /// 项目组。
    #[command(subcommand)]
    Teams(TeamsCommand),
    /// 任务看板与任务管理。
    #[command(subcommand)]
    Tasks(TasksCommand),
    /// 待处理项(需要我处理)。
    #[command(subcommand)]
    Attention(AttentionCommand),
    /// 会话。
    #[command(subcommand)]
    Sessions(SessionsCommand),
    /// 查询和主动重载已确认的运行实例。
    #[command(subcommand)]
    Roles(RolesCommand),
    /// 按使用场景预览完整提示词和有效能力。
    #[command(subcommand)]
    Prompts(PromptsCommand),
    /// 浏览和刷新只读 Git 技能库。
    #[command(subcommand)]
    Skills(SkillsCommand),
    /// 查阅记忆、审阅本组草稿、管理 Git 同步和管理员会话。
    #[command(subcommand)]
    Memory(MemoryCommand),
    /// 熔断。
    #[command(subcommand)]
    Breakers(BreakersCommand),
}

#[derive(Subcommand, Debug)]
pub enum DevicesCommand {
    /// 生成设备令牌和完整 banzi:// 连接链接。
    Add {
        name: String,
        /// App 可访问的地址;省略时使用 gateway.public_url。
        #[arg(long)]
        url: Option<String>,
    },
    /// 列出设备。
    List,
    /// 吊销设备令牌。
    Revoke { name: String },
}

#[derive(Subcommand, Debug)]
pub enum ConfigCommand {
    /// 校验磁盘上的全局和项目组配置，无需启动 daemon。
    Check,
}

#[derive(Subcommand, Debug)]
pub enum TeamsCommand {
    /// 查看主工作树、资料工作树与任务工作树的实际状态。
    Worktrees {
        team: String,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        before: Option<String>,
    },
    /// 查看主工作树中的项目工具和可执行位。
    Tools { team: String },
    /// 预览主工作树下的项目工具。
    ToolChanges {
        team: String,
        #[arg(long = "path")]
        paths: Vec<String>,
    },
    /// 根据预览提交选中的项目工具。
    CommitTools {
        team: String,
        #[arg(long = "path", required = true)]
        paths: Vec<String>,
        #[arg(long)]
        preview: String,
        #[arg(long)]
        message: String,
    },
    /// 预览项目资料，排除记忆。
    MetaChanges {
        team: String,
        #[arg(long = "path")]
        paths: Vec<String>,
    },
    /// 根据预览提交选中的项目资料。
    CommitMeta {
        team: String,
        #[arg(long = "path", required = true)]
        paths: Vec<String>,
        #[arg(long)]
        preview: String,
        #[arg(long)]
        message: String,
    },
    /// 校验配置;daemon 在运行时同时显示引擎自检结果。
    Check,
    /// 列出项目组和成员。
    List,
}

#[derive(Subcommand, Debug)]
pub enum TasksCommand {
    /// 预览任务工作树，默认选择全部未忽略的变更。
    WorktreeChanges {
        task: String,
        #[arg(long = "path")]
        paths: Vec<String>,
    },
    /// 提交预览中确认的文件。
    CommitWorktree {
        task: String,
        #[arg(long)]
        expected_cycle: u32,
        #[arg(long = "path", required = true)]
        paths: Vec<String>,
        #[arg(long)]
        message: String,
        #[arg(long)]
        preview: String,
    },
    /// 检查任务入口和档案，补齐缺失的完整记录。
    CheckArchive { task: String },
    /// 用原工作树重开已完成任务，等待新的用户操作。
    Reopen {
        task: String,
        #[arg(long)]
        expected_cycle: u32,
        #[arg(long)]
        reason: Option<String>,
    },
    /// 只记录新的要求，不发消息或派卡。
    AddRequirement {
        task: String,
        text: String,
        #[arg(long)]
        expected_cycle: u32,
        #[arg(long)]
        done_criteria: Option<String>,
    },
    /// 按任务和成员发消息。重复发送同一请求时沿用相同的幂等键。
    PromptMember {
        task: String,
        member: String,
        text: String,
        #[arg(long)]
        expected_cycle: u32,
        #[arg(long)]
        idempotency_key: String,
    },
    /// 将 shared/ 下的文件发布到公共区。首次不带 --preview 只预览。
    Publish {
        task: String,
        source: String,
        target: String,
        #[arg(long)]
        expected_cycle: u32,
        #[arg(long)]
        preview: Option<String>,
    },
    // ---- 任务管理 ----
    /// 发起任务。
    Create {
        #[arg(long)]
        max_turns: Option<u32>,
        #[arg(long)]
        max_cards: Option<u32>,
        #[arg(long,num_args=0..=1,default_missing_value="true",require_equals=true)]
        hint_dispatch: Option<bool>,
        #[arg(long)]
        team: String,
        /// me | collab | superagent。不写:用模板时按模板的,否则由我驱动。
        #[arg(long)]
        driver: Option<String>,
        #[arg(long)]
        template: Option<String>,
        /// 模板参数,可重复:--arg 版本=v0.2
        #[arg(long = "arg", value_parser = parse_key_value)]
        args: Vec<(String, String)>,
        /// 任务说明;用模板时可省略。
        prompt: Option<String>,
    },
    /// 修改任务的轮次、卡片上限和自动派发开关。
    Settings {
        task: String,
        #[arg(long)]
        max_turns: Option<u32>,
        #[arg(long)]
        max_cards: Option<u32>,
        #[arg(long)]
        hint_dispatch: Option<bool>,
    },
    /// 列出任务。
    List {
        #[arg(long)]
        team: Option<String>,
        /// 包含已结束的任务。
        #[arg(long)]
        all: bool,
        /// 单页条数（1–500）。省略分页参数时读取全部记录。
        #[arg(long)]
        limit: Option<u32>,
        /// 读取此 ID 之前的记录。
        #[arg(long)]
        before: Option<String>,
    },
    /// 时间线和统计。
    Trace { task: String },
    /// 取消任务。
    Cancel {
        task: String,
        #[arg(long, default_value_t = 1)]
        expected_cycle: u32,
    },
    /// 归档任务目录。
    Archive { task: String },
    /// 导出任务的记录。
    Export { task: String },
    /// 我来驱动，superagent 仅响应直接对话。
    TakeOver { task: String },
    /// 让 superagent 接入:它之前没参与这个任务就启动它,参与过就把这段时间的摘要发给它。
    HandOver {
        task: String,
        /// collab(它驱动,我随时介入)| superagent(完全交给它)
        #[arg(long, default_value = "collab")]
        driver: String,
    },
    /// 从任务生成模板草案。
    SaveTemplate {
        task: String,
        #[arg(long)]
        id: String,
    },

    // ---- 任务看板与执行操作----
    /// 分派给成员。
    Assign {
        task: String,
        #[arg(long, default_value_t = 1)]
        expected_cycle: u32,
        /// 成员 ID(项目组配置里 `[[members]]` 的 id)。
        member: String,
        #[arg(long)]
        brief: String,
        #[arg(long)]
        done: Option<String>,
        /// 要承接的委派请求。
        #[arg(long)]
        request_id: Option<String>,
        #[arg(long)]
        idempotency_key: Option<String>,
        /// 同成员已结束的分派 ID。
        #[arg(long)]
        continue_of: Option<String>,
        /// 已完成的分派 ID，可重复。
        #[arg(long = "review")]
        review_of: Vec<String>,
        #[arg(long)]
        max_turns: Option<u32>,
    },
    /// 核查未确认的投递；确认未送达后可显式重发。
    ReviewDelivery {
        task: String,
        delivery_id: String,
        #[arg(value_parser=["delivered","undelivered","retry"])]
        decision: String,
        #[arg(long)]
        reason: String,
    },
    /// 给分派发消息。
    Msg {
        assignment: String,
        content: String,
        #[arg(long)]
        idempotency_key: Option<String>,
    },
    /// 取消分派。
    CancelAssignment { assignment: String },
    /// 取消单个命令工具请求。
    CancelTool { request: String },
    /// 任务树。
    Status { task: String },
    /// 分派上报的结构化结果。
    Result { assignment: String },
    /// 成员会话记录的一段。
    Transcript {
        assignment: String,
        #[arg(long)]
        tail: Option<u32>,
    },
    /// 结束任务(完成)。
    Finish {
        task: String,
        #[arg(long, default_value_t = 1)]
        expected_cycle: u32,
        #[arg(long)]
        summary: String,
    },
    /// 结束任务(失败)。
    Fail {
        task: String,
        #[arg(long, default_value_t = 1)]
        expected_cycle: u32,
        #[arg(long)]
        reason: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum AttentionCommand {
    /// 列出未处理的项。
    List,
    /// 统一应答:权限请求、提问、合并确认、追加目录、记忆提议。
    Answer {
        id: String,
        /// 选项标识,如 allow / deny / approve / reject。
        #[arg(long)]
        option: Option<String>,
        /// 自由文本:问题的回答、退回的意见。
        #[arg(long)]
        text: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum SessionsCommand {
    /// 关闭成员会话，保留只读历史。
    Close { session: String },
    /// 在原工作区启动空上下文的会话。
    Reopen { session: String },
    /// 设置会话后续轮次使用的模型。
    SetModel { session: String, model: String },
    /// 设置会话后续轮次使用的思考强度。
    SetThinking { session: String, thinking: String },
    /// 列出会话。
    List {
        #[arg(long)]
        team: Option<String>,
        #[arg(long)]
        task: Option<String>,
        /// 单页条数（1–500）。省略分页参数时读取全部记录。
        #[arg(long)]
        limit: Option<u32>,
        /// 读取此 ID 之前的记录。
        #[arg(long)]
        before: Option<String>,
    },
    /// 会话记录;--raw 输出原始引擎消息。
    Log {
        session: String,
        #[arg(long)]
        raw: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum RolesCommand {
    /// 列出本组此角色的运行实例、变更及确认值。
    Instances { team: String, member: String },
    /// 只替换逐项确认的实例。targets 为含 session 和 expected 的 JSON 数组。
    Reload {
        team: String,
        member: String,
        #[arg(value_parser = parse_json_argument)]
        targets: Value,
    },
}

#[derive(Subcommand, Debug)]
pub enum PromptsCommand {
    /// 只读预览，不启动会话。可从本地文件代入完整项目草稿。
    Preview {
        team: String,
        member: String,
        #[arg(long, value_parser = ["member","superagent","direct","memory_curator"])]
        scenario: String,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        assignment: Option<String>,
        #[arg(long)]
        draft: Option<std::path::PathBuf>,
    },
    /// 读取当前磁盘上的项目规则。
    Get { team: String },
}

#[derive(Subcommand, Debug)]
pub enum SkillsCommand {
    /// 查看已导入的技能和版本。
    Catalog {
        #[arg(long)]
        source: Option<String>,
        #[arg(long)]
        query: Option<String>,
    },
    /// 从已登记的 Git 分支导入一次已提交的版本。
    Refresh { source: String },
    /// 读取技能入口或包内文本。
    Read {
        skill: String,
        path: Option<String>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long)]
        limit: Option<usize>,
    },
}

// Value 同时实现了 From<String>。显式指定解析器，避免把对象和数组作为普通字符串发给 daemon。
fn parse_json_argument(input: &str) -> serde_json::Result<Value> {
    serde_json::from_str(input)
}

#[derive(Subcommand, Debug)]
pub enum MemoryCommand {
    /// 列出挂载和分支状态。
    Blocks { team: String },
    /// 查看块说明、声明与授权。
    Describe { team: String, block: String },
    /// 按关键词、标签或目录查阅条目。
    Search {
        team: String,
        #[arg(default_value = "")]
        query: String,
        #[arg(long)]
        block: Option<String>,
        #[arg(long)]
        prefix: Option<String>,
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        cursor: Option<usize>,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        archived: bool,
    },
    /// 读取一个条目。
    Read {
        team: String,
        block: String,
        key: String,
        #[arg(long, default_value = "")]
        commit: String,
    },
    /// 查看当前条目和最近的版本记录，可用 read --commit 查阅历史正文。
    History {
        team: String,
        block: String,
        key: String,
    },
    /// 获取分支状态，只做安全快进。
    Fetch { team: String, block: String },
    /// 核对该分支全部待推送提交与差异。
    PushPreview { team: String, block: String },
    /// 确认指定预览，推送已核对的本地提交。
    Push {
        team: String,
        block: String,
        preview_token: String,
    },
    /// 查看本组对指定记忆块或条目的核实记录。
    Reviews {
        team: String,
        block: String,
        key: Option<String>,
    },
    /// 查看本组收件箱。
    List {
        team: String,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        cycle: Option<u32>,
        #[arg(long)]
        cursor: Option<usize>,
    },
    /// 读取本组草稿，或用 --accepted-revision 查阅已采纳版本。
    Draft {
        team: String,
        proposal_id: String,
        #[arg(long)]
        accepted_revision: Option<u64>,
    },
    /// 用完整候选 JSON 保存草稿。
    Save {
        team: String,
        #[arg(value_parser = parse_json_argument)]
        candidate: Value,
        #[arg(long)]
        proposal_id: Option<String>,
        #[arg(long)]
        expected_revision: Option<u64>,
    },
    /// 对比草稿、原始基线与最新正文，不修改草稿。
    Diff {
        team: String,
        proposal_id: String,
        expected_revision: u64,
    },
    /// 预览一个或多个变更，items 为 JSON 数组。
    Preview {
        team: String,
        #[arg(value_parser = parse_json_argument)]
        items: Value,
    },
    /// 使用刚才核对的预览凭据执行本地归档。
    Archive { team: String, preview_token: String },
    /// 丢弃指定修订。部分采纳时用 --remaining-only 放弃余项。
    Discard {
        team: String,
        proposal_id: String,
        expected_revision: u64,
        #[arg(long)]
        remaining_only: bool,
    },
    /// 查询当前管理员会话，不启动实例。
    Curator { team: String },
    /// 执行工作台操作，传入含 team 的 JSON 对象。
    Request {
        operation: MemoryOperation,
        #[arg(value_parser = parse_json_argument)]
        params: Value,
    },
}

#[derive(clap::ValueEnum, Debug, Clone)]
pub enum MemoryOperation {
    RefreshBaseline,
    InitializePreview,
    Initialize,
    MergePreview,
    Merge,
    Reconcile,
    Register,
    Branches,
    Configure,
    Mounts,
    CuratorPreview,
    CuratorSend,
    CuratorNew,
    CuratorClose,
    CuratorStop,
    Dreaming,
}

fn memory_request(command: MemoryCommand) -> (&'static str, Value) {
    use MemoryCommand::*;
    match command {
        Blocks { team } => (m::MEMORY_BLOCKS, json!({ "team":team })),
        Describe { team, block } => (m::MEMORY_DESCRIBE, json!({"team":team,"block":block})),
        Search {
            team,
            query,
            block,
            prefix,
            tags,
            cursor,
            limit,
            archived,
        } => (
            m::MEMORY_SEARCH,
            json!({"team":team,"query":query,"block":block,"prefix":prefix,"tags":tags,"cursor":cursor,"limit":limit,"banzi_archived":archived}),
        ),
        Read {
            team,
            block,
            key,
            commit,
        } => (
            m::MEMORY_READ,
            json!({"team":team,"block":block,"key":key,"commit":commit}),
        ),
        History { team, block, key } => (
            m::MEMORY_HISTORY,
            json!({"team":team,"block":block,"key":key}),
        ),
        Fetch { team, block } => (m::MEMORY_FETCH, json!({"team":team,"block":block})),
        PushPreview { team, block } => (m::MEMORY_PUSH_PREVIEW, json!({"team":team,"block":block})),
        Push {
            team,
            block,
            preview_token,
        } => (
            m::MEMORY_PUSH,
            json!({"team":team,"block":block,"preview_token":preview_token}),
        ),
        Reviews { team, block, key } => (
            m::MEMORY_REVIEWS,
            json!({"team":team,"block":block,"key":key.unwrap_or_default()}),
        ),
        List {
            team,
            status,
            task,
            cycle,
            cursor,
        } => (
            m::INBOX_LIST,
            json!({"team":team,"status":status.unwrap_or_else(||"pending".into()),"task":task,"cycle":cycle,"cursor":cursor}),
        ),
        Draft {
            team,
            proposal_id,
            accepted_revision,
        } => (
            m::INBOX_READ,
            json!({"team":team,"proposal_id":proposal_id,"accepted_revision":accepted_revision}),
        ),
        Save {
            team,
            candidate,
            proposal_id,
            expected_revision,
        } => (
            m::MEMORY_INBOX_SAVE,
            json!({"team":team,"candidate":candidate,"proposal_id":proposal_id,"expected_revision":expected_revision}),
        ),
        Diff {
            team,
            proposal_id,
            expected_revision,
        } => (
            m::MEMORY_INBOX_DIFF,
            json!({"team":team,"proposal_id":proposal_id,"expected_revision":expected_revision}),
        ),
        Preview { team, items } => (m::MEMORY_INBOX_PREVIEW, json!({"team":team,"items":items})),
        Archive {
            team,
            preview_token,
        } => (
            m::INBOX_ARCHIVE,
            json!({"team":team,"preview_token":preview_token}),
        ),
        Discard {
            team,
            proposal_id,
            expected_revision,
            remaining_only,
        } => (
            m::INBOX_DISCARD,
            json!({"team":team,"proposal_id":proposal_id,"expected_revision":expected_revision,"remaining_only":remaining_only}),
        ),
        Curator { team } => (m::MEMORY_CURATOR_GET, json!({"team":team})),
        Request { operation, params } => {
            use MemoryOperation::*;
            (
                match operation {
                    RefreshBaseline => m::MEMORY_REFRESH_BASELINE,
                    InitializePreview => m::MEMORY_INITIALIZE_PREVIEW,
                    Initialize => m::MEMORY_INITIALIZE,
                    MergePreview => m::MEMORY_MERGE_PREVIEW,
                    Merge => m::MEMORY_MERGE,
                    Reconcile => m::MEMORY_RECONCILE,
                    Register => m::MEMORY_REGISTER,
                    Branches => m::MEMORY_BRANCHES,
                    Configure => m::MEMORY_CONFIGURE,
                    Mounts => m::MEMORY_MOUNTS,
                    CuratorPreview => m::MEMORY_CURATOR_PREVIEW,
                    CuratorSend => m::MEMORY_CURATOR_SEND,
                    CuratorNew => m::MEMORY_CURATOR_NEW,
                    CuratorClose => m::MEMORY_CURATOR_CLOSE,
                    CuratorStop => m::MEMORY_CURATOR_STOP,
                    Dreaming => m::MEMORY_DREAMING,
                },
                params,
            )
        }
    }
}

#[derive(Subcommand, Debug)]
pub enum BreakersCommand {
    /// 列出熔断中的对象。
    List,
    /// 手动重置:member:<项目组>/<成员> 或 tool:<项目组>/<工具>。
    Reset { target: String },
}

fn parse_driver(text: &str) -> Result<Driver> {
    serde_json::from_value(json!(text))
        .map_err(|_| Error::InvalidParams(format!("driver 应为 me / collab / superagent:{text}")))
}

fn parse_key_value(text: &str) -> std::result::Result<(String, String), String> {
    text.split_once('=')
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .ok_or_else(|| format!("应为 键=值:{text}"))
}

pub fn run(cli: Cli) -> Result<()> {
    let dirs = Dirs::resolve(cli.config_dir, cli.data_dir);
    if let Command::Config {
        action: None,
        port,
        no_open,
    } = cli.command
    {
        return config_editor::serve(dirs, port, no_open);
    }
    // 日志写标准错误:`acp` 和 `mcp` 的标准输出是协议通道,不能混入别的内容。级别由 BANZI_LOG 控制。
    if !matches!(cli.command, Command::Serve) {
        let level = std::env::var("BANZI_LOG")
            .ok()
            .and_then(|level| level.parse().ok())
            .unwrap_or(tracing::Level::INFO);
        tracing_subscriber::fmt()
            .with_writer(std::io::stderr)
            .with_max_level(level)
            .init();
    }
    if let Command::Pi {
        no_permissions,
        prepare,
    } = cli.command
    {
        return if prepare {
            crate::engine::pi_runtime::prepare(&dirs).map(|_| ())
        } else {
            crate::engine::pi_runtime::run(&dirs, no_permissions)
        };
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(run_command(dirs, cli.command, cli.json))
}

async fn run_command(dirs: Dirs, command: Command, json: bool) -> Result<()> {
    match command {
        Command::Serve => crate::daemon::serve(dirs).await,
        Command::Acp(args) => crate::acp_bridge::run(&dirs, args).await,
        Command::Mcp(args) => relay::run(args).await,
        Command::FakeAgent => fake_agent::run().await,
        Command::AdapterCheck(args) => adapter_check::run(args).await,
        Command::Config {
            action: Some(ConfigCommand::Check),
            ..
        } => check_config(&dirs, json, false).await,
        Command::Teams(TeamsCommand::Check) => check_config(&dirs, json, true).await,
        Command::Status { watch: true } => {
            let mut client = connect(&dirs).await?;
            let _: Value = client
                .call(m::SUBSCRIBE, &json!({"resource":"board"}))
                .await?;
            loop {
                let board: Value = client.call(m::BOARD_GET, &json!({})).await?;
                println!("{}", output::render(m::BOARD_GET, &board, json)?);
                loop {
                    let frame = client.next_frame().await?;
                    if frame["method"] == m::N_BOARD_UPDATED {
                        break;
                    }
                }
            }
        }
        Command::Sessions(SessionsCommand::Log { raw: true, session }) => {
            let mut client = connect(&dirs).await?;
            let info: SessionInfo = client
                .call(m::SESSIONS_GET, &json!({"session":session}))
                .await?;
            let path = match &info.task {
                Some(task) => dirs.raw_session_log(&info.team, task, &info.id),
                None => dirs.direct_session(&info.id).join("raw.ndjson"),
            };
            let mut source: Box<dyn std::io::Read> = if path.exists() {
                Box::new(std::fs::File::open(path)?)
            } else {
                Box::new(zstd::stream::read::Decoder::new(std::fs::File::open(
                    path.with_extension("ndjson.zst"),
                )?)?)
            };
            std::io::copy(&mut source, &mut std::io::stdout())?;
            Ok(())
        }
        command => {
            let (method, params) = request_for(command)?;
            let mut client = connect(&dirs).await?;
            let result = if matches!(method, m::SESSIONS_LIST | m::TASKS_LIST)
                && params["limit"].is_null()
                && params["before"].is_null()
            {
                Value::Array(client.list_all(method, params).await?)
            } else {
                client.call(method, &params).await?
            };
            println!("{}", output::render(method, &result, json)?);
            if method == m::DAEMON_RELOAD && result["ok"] == false {
                return Err(crate::Error::Config(
                    result["error"].as_str().unwrap_or("配置重载失败").into(),
                ));
            }
            if method == m::SKILLS_REFRESH && !result["error"].is_null() {
                return Err(crate::Error::Config("技能源导入失败".into()));
            }
            Ok(())
        }
    }
}

async fn connect(dirs: &Dirs) -> Result<Client> {
    Client::connect(&Config::local_socket(dirs), "banzi-cli", None).await
}

/// 子命令 → (方法名, 参数)。参数用 `api::types` 里的类型构造,保证和服务端一致。
fn request_for(command: Command) -> Result<(&'static str, Value)> {
    Ok(match command {
        Command::Serve
        | Command::Acp(_)
        | Command::Mcp(_)
        | Command::FakeAgent
        | Command::Config { .. }
        | Command::Pi { .. }
        | Command::AdapterCheck(_) => {
            unreachable!("在 run_command 里处理")
        }
        Command::Restart { drain } => {
            (m::DAEMON_RESTART, to_value(&DaemonRestartParams { drain })?)
        }
        Command::Reload => (m::DAEMON_RELOAD, json!({})),
        Command::Recover { task, allow_fresh } => (
            m::TASKS_RECOVER,
            json!({ "task": task,"allow_fresh":allow_fresh }),
        ),
        Command::Status { .. } => (m::BOARD_GET, json!({})),
        Command::Devices(command) => match command {
            DevicesCommand::Add { name, url } => {
                (m::DEVICES_ADD, json!({ "name": name, "url": url }))
            }
            DevicesCommand::List => (m::DEVICES_LIST, json!({})),
            DevicesCommand::Revoke { name } => (m::DEVICES_REVOKE, json!({ "name": name })),
        },
        Command::Teams(command) => match command {
            TeamsCommand::Worktrees {
                team,
                limit,
                before,
            } => (
                m::TEAMS_WORKTREES,
                json!({"team":team,"limit":limit,"before":before}),
            ),
            TeamsCommand::Tools { team } => (m::TEAMS_TOOLS, json!({"team":team})),
            TeamsCommand::ToolChanges { team, paths } => {
                (m::TEAMS_TOOL_CHANGES, json!({ "team":team,"paths":paths }))
            }
            TeamsCommand::CommitTools {
                team,
                paths,
                message,
                preview,
            } => (
                m::TEAMS_COMMIT_TOOLS,
                json!({"team":team,"paths":paths,"message":message,"preview":preview}),
            ),
            TeamsCommand::MetaChanges { team, paths } => {
                (m::TEAMS_META_CHANGES, json!({ "team":team,"paths":paths }))
            }
            TeamsCommand::CommitMeta {
                team,
                paths,
                message,
                preview,
            } => (
                m::TEAMS_COMMIT_META,
                json!({"team":team,"paths":paths,"message":message,"preview":preview}),
            ),
            TeamsCommand::Check => (m::TEAMS_CHECK, json!({})),
            TeamsCommand::List => (m::TEAMS_LIST, json!({})),
        },
        Command::Tasks(command) => tasks_request(command)?,
        Command::Attention(command) => match command {
            AttentionCommand::List => (m::ATTENTION_LIST, json!({})),
            AttentionCommand::Answer { id, option, text } => (
                m::ATTENTION_ANSWER,
                to_value(&AttentionAnswerParams {
                    id: id.as_str().into(),
                    answer: Answer {
                        option,
                        text,
                        updated_input: None,
                    },
                })?,
            ),
        },
        Command::Sessions(command) => match command {
            SessionsCommand::Close { session } => {
                (m::SESSIONS_CLOSE, json!({ "session": session }))
            }
            SessionsCommand::Reopen { session } => {
                (m::SESSIONS_REOPEN, json!({ "session": session }))
            }
            SessionsCommand::List {
                team,
                task,
                limit,
                before,
            } => (
                m::SESSIONS_LIST,
                to_value(&SessionsListParams {
                    page: ListPageParams { limit, before },
                    team: team.map(Into::into),
                    task: task.map(Into::into),
                })?,
            ),
            SessionsCommand::SetModel { session, model } => (
                m::SESSIONS_SET_MODEL,
                json!({ "session": session, "model": model }),
            ),
            SessionsCommand::SetThinking { session, thinking } => (
                m::SESSIONS_SET_THINKING,
                json!({ "session": session, "thinking": thinking }),
            ),
            SessionsCommand::Log { session, .. } => (
                m::SESSIONS_HISTORY,
                json!({ "session": session, "limit": 200 }),
            ),
        },
        Command::Roles(command) => match command {
            RolesCommand::Instances { team, member } => {
                (m::ROLES_INSTANCES, json!({"team":team,"member":member}))
            }
            RolesCommand::Reload {
                team,
                member,
                targets,
            } => (
                m::ROLES_RELOAD,
                json!({"team":team,"member":member,"targets":targets}),
            ),
        },
        Command::Prompts(command) => match command {
            PromptsCommand::Get { team } => (m::PROMPTS_GET, json!({"scope":"team","target":team})),
            PromptsCommand::Preview {
                team,
                member,
                scenario,
                task,
                assignment,
                draft,
            } => {
                let draft = draft
                    .map(std::fs::read_to_string)
                    .transpose()?
                    .map(|text| json!({"text":text}));
                (
                    m::PROMPTS_PREVIEW,
                    json!({"team":team,"member":member,"scenario":scenario,"task":task,"assignment":assignment,"draft":draft}),
                )
            }
        },
        Command::Skills(command) => match command {
            SkillsCommand::Catalog { source, query } => {
                (m::SKILLS_CATALOG, json!({ "source":source,"query":query }))
            }
            SkillsCommand::Refresh { source } => (m::SKILLS_REFRESH, json!({ "source":source })),
            SkillsCommand::Read {
                skill,
                path,
                offset,
                limit,
            } => (
                m::SKILLS_READ,
                json!({ "skill":skill,"path":path,"offset":offset,"limit":limit }),
            ),
        },
        Command::Memory(command) => memory_request(command),
        Command::Breakers(command) => match command {
            BreakersCommand::List => (m::BREAKERS_LIST, json!({})),
            BreakersCommand::Reset { target } => (m::BREAKERS_RESET, json!({ "target": target })),
        },
    })
}

fn tasks_request(command: TasksCommand) -> Result<(&'static str, Value)> {
    let task_ref = |task: String| json!({ "task": task });
    let assignment_ref = |assignment: String| json!({ "assignment": assignment });
    Ok(match command {
        TasksCommand::Settings {
            task,
            max_turns,
            max_cards,
            hint_dispatch,
        } => (
            m::TASKS_SETTINGS,
            json!({"task":task,"max_turns":max_turns,"max_cards":max_cards,"hint_dispatch":hint_dispatch}),
        ),
        TasksCommand::Create {
            max_turns,
            max_cards,
            hint_dispatch,
            team,
            driver,
            template,
            args,
            prompt,
        } => {
            let driver = driver.as_deref().map(parse_driver).transpose()?;
            (
                m::TASKS_CREATE,
                to_value(&CreateTaskParams {
                    idempotency_key: None,
                    memory: None,
                    max_turns,
                    max_cards,
                    hint_dispatch,
                    team: team.as_str().into(),
                    prompt,
                    driver,
                    template,
                    args: args.into_iter().collect(),
                    title: None,
                })?,
            )
        }
        TasksCommand::List {
            team,
            all,
            limit,
            before,
        } => (
            m::TASKS_LIST,
            to_value(&TasksListParams {
                page: ListPageParams { limit, before },
                team: team.map(Into::into),
                all,
            })?,
        ),
        TasksCommand::WorktreeChanges { task, paths } => (
            m::TASKS_WORKTREE_CHANGES,
            json!({"task":task,"paths":paths}),
        ),
        TasksCommand::CommitWorktree {
            task,
            expected_cycle,
            paths,
            message,
            preview,
        } => (
            m::TASKS_COMMIT_WORKTREE,
            json!({"task":task,"expected_cycle":expected_cycle,"paths":paths,"message":message,"preview":preview}),
        ),
        TasksCommand::CheckArchive { task } => (m::TASKS_CHECK_ARCHIVE, task_ref(task)),
        TasksCommand::Reopen {
            task,
            expected_cycle,
            reason,
        } => (
            m::TASKS_REOPEN,
            json!({"task":task,"expected_cycle":expected_cycle,"reason":reason}),
        ),
        TasksCommand::AddRequirement {
            task,
            expected_cycle,
            text,
            done_criteria,
        } => (
            m::TASKS_ADD_REQUIREMENT,
            json!({"task":task,"expected_cycle":expected_cycle,"text":text,"done_criteria":done_criteria}),
        ),
        TasksCommand::PromptMember {
            task,
            expected_cycle,
            member,
            text,
            idempotency_key,
        } => (
            m::TASKS_PROMPT_MEMBER,
            json!({"task":task,"expected_cycle":expected_cycle,"member":member,"content":[{"type":"text","text":text}],"idempotency_key":idempotency_key}),
        ),
        TasksCommand::Publish {
            task,
            expected_cycle,
            source,
            target,
            preview,
        } => (
            if preview.is_some() {
                m::TASKS_PUBLISH
            } else {
                m::TASKS_PUBLISH_PREVIEW
            },
            json!({"task":task,"expected_cycle":expected_cycle,"source":source,"target":target,"preview":preview}),
        ),
        TasksCommand::Trace { task } => (m::TASKS_TRACE, task_ref(task)),
        TasksCommand::Cancel {
            task,
            expected_cycle,
        } => (
            m::TASKS_CANCEL,
            json!({"task":task,"expected_cycle":expected_cycle}),
        ),
        TasksCommand::Archive { task } => (m::TASKS_ARCHIVE, task_ref(task)),
        TasksCommand::Export { task } => (m::TASKS_EXPORT, task_ref(task)),
        TasksCommand::TakeOver { task } => (m::TASKS_TAKE_OVER, task_ref(task)),
        TasksCommand::HandOver { task, driver } => (
            m::TASKS_HAND_OVER,
            to_value(&HandOverParams {
                task: task.as_str().into(),
                driver: parse_driver(&driver)?,
            })?,
        ),
        TasksCommand::SaveTemplate { task, id } => (
            m::TASKS_SAVE_TEMPLATE,
            to_value(&SaveTemplateParams {
                task: task.as_str().into(),
                id,
            })?,
        ),
        TasksCommand::Assign {
            expected_cycle,
            task,
            member,
            brief,
            done,
            request_id,
            idempotency_key,
            continue_of,
            review_of,
            max_turns,
        } => (
            m::TASKS_ASSIGN,
            to_value(&DirectCard {
                expected_cycle,
                memory_refs: vec![],
                task: task.into(),
                member: member.into(),
                brief,
                done_criteria: done,
                max_turns,
                request_id: request_id.map(Into::into),
                idempotency_key,
                continue_of,
                review_of,
            })?,
        ),
        TasksCommand::ReviewDelivery {
            task,
            delivery_id,
            decision,
            reason,
        } => (
            m::TASKS_REVIEW_DELIVERY,
            json!({ "task":task,"delivery_id":delivery_id,"decision":decision,"reason":reason}),
        ),
        TasksCommand::Msg {
            idempotency_key,
            assignment,
            content,
        } => (
            m::TASKS_SEND_MESSAGE,
            to_value(&SendMessageParams {
                idempotency_key,
                assignment: assignment.as_str().into(),
                content,
            })?,
        ),
        TasksCommand::CancelAssignment { assignment } => {
            (m::TASKS_CANCEL_ASSIGNMENT, assignment_ref(assignment))
        }
        TasksCommand::CancelTool { request } => (
            m::TASKS_CANCEL_TOOL,
            to_value(&ToolRequestRef {
                request: request.as_str().into(),
            })?,
        ),
        TasksCommand::Status { task } => (m::TASKS_STATUS, task_ref(task)),
        TasksCommand::Result { assignment } => (
            m::TASKS_GET_RESULT,
            if assignment.starts_with("c_") {
                json!({"request":assignment})
            } else {
                assignment_ref(assignment)
            },
        ),
        TasksCommand::Transcript { assignment, tail } => (
            m::TASKS_READ_TRANSCRIPT,
            to_value(&ReadTranscriptParams {
                assignment: assignment.as_str().into(),
                tail,
                after: None,
                limit: None,
            })?,
        ),
        TasksCommand::Finish {
            task,
            expected_cycle,
            summary,
        } => (
            m::TASKS_FINISH,
            to_value(&FinishParams {
                expected_cycle,
                task: Some(task.as_str().into()),
                summary,
            })?,
        ),
        TasksCommand::Fail {
            task,
            expected_cycle,
            reason,
        } => (
            m::TASKS_FAIL,
            to_value(&FailParams {
                expected_cycle,
                task: Some(task.as_str().into()),
                reason,
            })?,
        ),
    })
}

/// 两个检查入口共用启动时的磁盘校验，只有 `teams check` 额外向 daemon 查询引擎。
async fn check_config(dirs: &Dirs, json_output: bool, check_engines: bool) -> Result<()> {
    let config = Config::load(dirs, true).inspect_err(|error| {
        if json_output && !check_engines {
            println!(
                "{}",
                json!({"ok":false,"error":error.to_string(),"teams":[]})
            );
        }
    })?;
    let blueprint_errors = if check_engines {
        vec![]
    } else {
        crate::config::blueprint_errors(dirs)
    };
    let mut broken = blueprint_errors.len()
        + config
            .teams
            .values()
            .filter(|entry| matches!(entry, TeamEntry::Broken { .. }))
            .count();
    if !json_output {
        if !check_engines {
            println!("✓ {}", dirs.global_config().display());
        }
        print_team_checks(&config, dirs);
        for error in &blueprint_errors {
            println!("✕ {error}");
        }
    }

    let engines = if check_engines && let Ok(mut client) = connect(dirs).await {
        let result: TeamsCheckResult = client.call(m::TEAMS_CHECK, &json!({})).await?;
        broken += result.engines.values().filter(|health| !health.ok).count();
        Some(result.engines)
    } else {
        None
    };
    if json_output {
        let teams: Vec<_> = config.teams.iter().map(|(name, entry)| match entry {
            TeamEntry::Ok(team) => json!({"name":name,"ok":true,"members":team.members.len(),"tools":team.tools.len(),"templates":team.templates.len()}),
            TeamEntry::Broken { errors } => json!({"name":name,"ok":false,"errors":errors}),
        }).collect();
        let mut report = json!({"teams":teams,"ok":broken == 0});
        if !blueprint_errors.is_empty() {
            report["blueprint_errors"] = json!(blueprint_errors);
        }
        if check_engines {
            report["engines"] = serde_json::to_value(engines)?;
        }
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if let Some(engines) = engines {
        for (engine, health) in engines {
            if health.ok {
                println!("✓ 引擎 {engine}:{}", health.version.unwrap_or_default());
            } else {
                println!("✕ 引擎 {engine}:{}", health.problems.join(";"));
            }
        }
    } else if check_engines {
        println!("(daemon 未运行,跳过引擎自检)");
    }
    if broken > 0 {
        let subject = if check_engines {
            "配置或引擎"
        } else {
            "项目组配置"
        };
        return Err(Error::Config(format!("{broken} 处{subject}有问题")));
    }
    Ok(())
}

fn print_team_checks(config: &Config, dirs: &Dirs) {
    for (name, entry) in &config.teams {
        match entry {
            TeamEntry::Ok(team) => println!(
                "✓ {name}:{} 个成员,{} 个工具,{} 个模板",
                team.members.len(),
                team.tools.len(),
                team.templates.len()
            ),
            TeamEntry::Broken { errors } => {
                println!("✕ {name}");
                for error in errors {
                    println!("    {error}");
                }
            }
        }
    }
    if config.teams.is_empty() {
        println!("没有项目组配置({})", dirs.teams_config_dir().display());
    }
}

fn to_value<T: serde::Serialize>(params: &T) -> Result<Value> {
    Ok(serde_json::to_value(params)?)
}

#[cfg(test)]
mod memory_tests {
    use super::*;

    #[test]
    fn structured_memory_arguments_arrive_as_values() {
        let request = |args: &[&str]| {
            let cli =
                Cli::try_parse_from(["banzi", "memory"].into_iter().chain(args.iter().copied()))
                    .unwrap();
            let Command::Memory(command) = cli.command else {
                panic!("应解析为记忆操作")
            };
            memory_request(command)
        };
        let (_, save) = request(&["save", "demo", r#"{"content":"正文\n第二行"}"#]);
        assert_eq!(save["candidate"]["content"], "正文\n第二行");
        let (_, preview) = request(&[
            "preview",
            "demo",
            r#"[{"proposal_id":"p_1","expected_revision":2}]"#,
        ]);
        assert_eq!(preview["items"][0]["expected_revision"], 2);
        let (method, params) = request(&[
            "request",
            "curator-new",
            r#"{"team":"demo","expected_session":null}"#,
        ]);
        assert_eq!(method, m::MEMORY_CURATOR_NEW);
        assert_eq!(params, json!({"team":"demo","expected_session":null}));
        assert!(Cli::try_parse_from(["banzi", "memory", "preview", "demo", "[{"]).is_err());
    }
}
