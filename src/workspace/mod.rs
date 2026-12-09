//! 工作区(方案第 5 节;R-WS-*)。三层:全局、项目组、任务;目录布局在 `paths`。
//!
//! 本模块只做文件系统和 Git 操作,**不判断该不该做**:什么时候建 worktree、能不能合并、
//! 谁排队等写入权,都由 `orchestrator` 决定后调用这里。所有函数对同一输入可重复执行
//! (崩溃恢复时会按意图日志核对后补做,方案第 9 节)。
//!
//! | 子模块 | 内容 | 阶段 |
//! |---|---|---|
//! | [`git`] | 调 git 的唯一出口 | 2a |
//! | [`worktree`] | 创建、自动提交、diff、删除(方案 5.3) | 2a |
//! | [`merge`] | 按顺序 `merge --no-ff` + check(R-WS-5) | 2a |
//! | [`shared`] | 任务目录、`PLAN.md` 保护(R-WS-6) | 2a |
//! | [`command`] | 在工作目录里执行登记命令(命令工具和 check 共用) | 2a |
//! | [`direct`] | 直接写入:租约、检查点(方案 5.4) | 2b |
//! | [`cleanup`] | 缓存按最久未用清理、生命周期(R-WS-7、R-WS-10) | 2a / 2b |

pub mod cleanup;
pub mod command;
pub mod direct;
pub mod git;
pub mod managed;
pub mod merge;
pub mod shared;
pub mod worktree;
