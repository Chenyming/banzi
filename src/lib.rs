//! banzi(班子):自托管的智能体管理系统。
//!
//! 设计文档在仓库外的 `../docs/banzi-0{1,2,3,4}-*.md`,交接说明在 `docs/HANDOFF.md`。
//! 代码里的 `R-XXX-n` 指需求设计的编号,“方案 x.y”指方案设计与实现的章节。
//!
//! # 模块依赖顺序
//!
//! 每个模块只能依赖排在它**前面**的模块(同一行内从左到右);新增依赖前先对照这张表,
//! 不要引入反向依赖。`script/check-layers.py` 会检查。
//!
//! ```text
//!  1  error  ids  paths  wire           基础类型、目录布局、有界协议输入
//!  2  config  event                     配置快照;统一事件模型(复用 ACP 类型)
//!  3  store                             SQLite:迁移、业务事件、设备
//!  4  engine                            引擎适配器(claude / codex / fake)
//!  5  records  workspace  skills  memory  notify
//!  6  host                              实例进程托管
//!  7  router                            会话路由:会话流、快照、待处理项、推送总线
//!  8  orchestrator                      编排:状态机、唤醒、限额、授权、熔断、控制权
//!  9  tools                             给 agent 的 banzi 工具(工具 → 编排操作)
//! 10  api                               banzi 协议(方法 → 编排操作 / 会话路由)
//! 11  gateway  daemon                   监听与装配
//! 12  acp_bridge  cli                   客户端一侧:只用 api 的类型,经 socket 调 daemon
//! ```
//!
//! 三条硬约束(N-MAINT-1、R-ENG-1、R-ENG-9):
//! - 引擎特有的类型只出现在 `engine` 的各个私有子模块内部,对外只有
//!   [`engine::EngineAdapter`]、[`engine::EngineSession`] 和 [`event`] 里的统一事件;
//!   上游按 [`engine::Capabilities`] 降级,不按引擎名分支。
//! - 对 agent 的控制(prompt、取消、换模型、权限请求、提问)全部走适配器自己的通道,
//!   不经 MCP 转发。
//! - 系统本身不调用模型、不做判断;需要判断的事交给 superagent 或我。

pub mod error;
pub mod ids;
pub mod paths;
pub mod wire;

pub mod config;
pub mod event;
pub mod store;

pub mod engine;
pub mod memory;
pub mod notify;
pub mod records;
pub mod skills;
pub mod workspace;

pub mod host;
pub mod router;

pub mod orchestrator;

pub mod api;
pub mod daemon;
pub mod gateway;
pub mod tools;

pub mod acp_bridge;
pub mod cli;

pub use error::{Error, Result};
