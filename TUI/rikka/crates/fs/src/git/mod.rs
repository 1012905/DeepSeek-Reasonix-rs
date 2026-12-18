//! git 快照：只读状态，不起 watcher、不做 diff
//!
//! 超时到点杀子进程；`git` 不在 PATH 归 `Unavailable`，不是仓库归 `NotRepo`，
//! 其余失败带 stderr 首行。分支名有一条不起进程的路径：向上找 `.git` 读 `HEAD`，
//! 底角铭牌每次换目录只要一次文件读
//!
//! 模块分工：`status` 管改动快照，`repo` 管 `.git` 发现与仓库根，`catalog` 管
//! 分支与 worktree 清单，`branch` 管 checkout 落地，`worktree` 管新建与派生，
//! `layout` 管 worktree 目录与 slug，`proc` 管子进程与输出解码，`error` 管失败分类

mod branch;
mod catalog;
mod error;
mod layout;
mod proc;
mod repo;
mod status;
#[cfg(test)]
mod tests;
mod worktree;

pub use branch::{BranchRef, BranchTarget, Resolved, WorktreeChoice, resolve};
pub use catalog::{BranchCatalog, RemoteBranch, Worktree, catalog};
pub use error::GitError;
pub use layout::{worktree_path, worktree_repo_dir};
pub use repo::{branch, workspace_root};
pub use status::{Code, GitEntry, GitStatus, status};
pub use worktree::{WorktreeError, create_branch_worktree};
