//! worktree 执行通道：编排的 `Worktree` 效果交给后台 worker 起 git

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use tui_fs::git::{self, BranchRef, BranchTarget, GitError, WorktreeChoice, WorktreeError};
use tui_orch::{FailureCode, OrchFailure, WorktreeMode, WorktreeSpec};
use tui_work::{Pool, Shutdown, Submit};

use crate::orch::host::WorktreeExecutor;

/// worktree 要复制文件，给足时间；git 层到点杀子进程
const TIMEOUT: Duration = Duration::from_secs(30);
const SHUTDOWN_WAIT: Duration = Duration::from_millis(500);

#[derive(Debug)]
struct Job {
    id: u64,
    dir: PathBuf,
    spec: WorktreeSpec,
}

pub(crate) struct WorktreeHub {
    pool: Pool<u64, Job, ()>,
    results: Receiver<(u64, Result<PathBuf, OrchFailure>)>,
}

impl WorktreeHub {
    /// `root` 是 worktree 根，通常取 `config::worktree_root()`
    pub fn new(root: PathBuf) -> Self {
        let (sender, results) = channel();
        let pool = Pool::new(
            "tui-orch-worktree",
            1,
            16,
            Shutdown::Wait(SHUTDOWN_WAIT),
            move |job: Job, ()| {
                let result = run(&root, &job);
                (job.id, result)
            },
            sender,
        );
        Self { pool, results }
    }
}

impl WorktreeExecutor for WorktreeHub {
    fn submit(
        &mut self,
        request: u64,
        dir: PathBuf,
        spec: WorktreeSpec,
    ) -> Result<(), OrchFailure> {
        match self.pool.submit(
            request,
            Job {
                id: request,
                dir,
                spec,
            },
            (),
        ) {
            // 组按请求编号唯一，不会替换
            Submit::Queued | Submit::Replaced(..) => Ok(()),
            Submit::Rejected => Err(OrchFailure::new(
                FailureCode::WorktreeFailed,
                "worktree queue is full",
            )),
        }
    }

    fn try_result(&mut self) -> Option<(u64, Result<PathBuf, OrchFailure>)> {
        self.results.try_recv().ok()
    }
}

fn run(root: &Path, job: &Job) -> Result<PathBuf, OrchFailure> {
    match job.spec.mode {
        WorktreeMode::New => git::create_branch_worktree(
            &job.dir,
            root,
            &job.spec.branch,
            job.spec.base.as_deref(),
            TIMEOUT,
        )
        .map(|resolved| resolved.cwd)
        .map_err(worktree_failure),
        WorktreeMode::Existing => existing(&job.dir, root, &job.spec.branch),
    }
}

/// 复用已有分支：先确认分支存在，再由 `fs::resolve` 检出或派生 worktree
fn existing(dir: &Path, root: &Path, branch: &str) -> Result<PathBuf, OrchFailure> {
    let catalog = git::catalog(dir, TIMEOUT).map_err(git_failure)?;
    if !catalog.local.iter().any(|local| local == branch) {
        return Err(OrchFailure::new(
            FailureCode::BranchMissing,
            format!("branch `{branch}` does not exist"),
        ));
    }
    git::resolve(
        dir,
        &BranchTarget {
            branch: BranchRef::Local(branch.to_owned()),
            target: WorktreeChoice::New,
        },
        root,
        TIMEOUT,
    )
    .map(|resolved| resolved.cwd)
    .map_err(git_failure)
}

fn worktree_failure(error: WorktreeError) -> OrchFailure {
    match error {
        WorktreeError::BranchExists(name) => OrchFailure::new(
            FailureCode::BranchExists,
            format!("branch `{name}` already exists"),
        ),
        WorktreeError::BaseMissing(name) => OrchFailure::new(
            FailureCode::BranchMissing,
            format!("base `{name}` does not exist"),
        ),
        WorktreeError::Failed(error) => git_failure(error),
    }
}

fn git_failure(error: GitError) -> OrchFailure {
    match error {
        GitError::NotRepo => OrchFailure::new(FailureCode::NotRepo, "not a git repository"),
        GitError::Unavailable => {
            OrchFailure::new(FailureCode::WorktreeFailed, "git is unavailable")
        }
        GitError::Timeout => OrchFailure::new(FailureCode::WorktreeFailed, "git timed out"),
        GitError::Failed(detail) => OrchFailure::new(FailureCode::WorktreeFailed, detail),
    }
}
