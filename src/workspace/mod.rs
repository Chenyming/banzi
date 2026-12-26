//! 受管目录、文件投影与 Git 操作。任务生命周期和授权决策在 orchestrator 中。
pub mod access;
pub mod archive;
pub mod cleanup;
pub mod command;
pub mod files;
pub mod git;
mod index;
pub mod managed;
pub mod programs;
pub mod shared;
pub mod worktree;
