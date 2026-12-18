//! 分支目录读取通道：`catalog` 要的分支列表交给后台 worker 起 git，
//! 读不到的原因原样带回宿主

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use tui_fs::git::{self, GitError};
use tui_orch::{BranchCatalog, BranchCatalogState, RemoteBranch, WorktreeInfo};
use tui_work::{Pool, Shutdown, Submit};

use crate::orch::host::BranchReader;

/// 读分支目录是短作业
const LIST_TIMEOUT: Duration = Duration::from_secs(5);
const SHUTDOWN_WAIT: Duration = Duration::from_millis(500);

/// 分支目录的后台读取器：按目录合并排队，结果经通道回宿主
pub(crate) struct BranchCatalogHub {
    pool: Pool<PathBuf, PathBuf, ()>,
    results: Receiver<(PathBuf, BranchCatalogState)>,
}

impl BranchCatalogHub {
    pub fn new() -> Self {
        let (sender, results) = channel();
        let pool = Pool::new(
            "tui-orch-catalog",
            1,
            16,
            Shutdown::Wait(SHUTDOWN_WAIT),
            |dir: PathBuf, ()| {
                let state = match git::catalog(&dir, LIST_TIMEOUT) {
                    Ok(catalog) => BranchCatalogState::Ready(branch_catalog(&catalog)),
                    Err(GitError::NotRepo) => BranchCatalogState::NotRepo,
                    Err(GitError::Unavailable) => {
                        BranchCatalogState::Failed("git is unavailable".to_owned())
                    }
                    Err(GitError::Timeout) => {
                        BranchCatalogState::Failed("git timed out".to_owned())
                    }
                    Err(GitError::Failed(detail)) => BranchCatalogState::Failed(detail),
                };
                (dir, state)
            },
            sender,
        );
        Self { pool, results }
    }
}

impl Default for BranchCatalogHub {
    fn default() -> Self {
        Self::new()
    }
}

impl BranchReader for BranchCatalogHub {
    fn submit(&mut self, dir: &Path) -> bool {
        // 组按目录合并：同一目录重复排只留最新一次
        matches!(
            self.pool.submit(dir.to_path_buf(), dir.to_path_buf(), ()),
            Submit::Queued | Submit::Replaced(..)
        )
    }

    fn try_result(&mut self) -> Option<(PathBuf, BranchCatalogState)> {
        self.results.try_recv().ok()
    }
}

/// fs 的分支目录 → 编排的形状；UI 侧的分支列表仍用 fs 原类型
pub(crate) fn branch_catalog(catalog: &git::BranchCatalog) -> BranchCatalog {
    BranchCatalog {
        current: catalog.current.clone(),
        local: catalog.local.clone(),
        remote: catalog
            .remote
            .iter()
            .map(|remote| RemoteBranch {
                remote: remote.remote.clone(),
                name: remote.name.clone(),
            })
            .collect(),
        worktrees: catalog
            .worktrees
            .iter()
            .map(|worktree| WorktreeInfo {
                path: worktree.path.clone(),
                branch: worktree.branch.clone(),
                main: worktree.main,
            })
            .collect(),
    }
}
