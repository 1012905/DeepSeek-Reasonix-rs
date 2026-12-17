//! 分支目录与切换 worker：列表、checkout、worktree 都起 git 子进程
//!
//! 列表按目录合并，同目录只保留最新一次；切换与 worktree 按请求编号排队，
//! 串行执行，结果经通道回主循环。git 自带超时，退出用 Wait 放走长作业

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use tui_fs::git::{self, BranchCatalog, BranchTarget, GitError, Resolved};
use tui_work::{Pool, Shutdown};

/// 列表短：点按钮后等一会儿就该回来
const LIST_TIMEOUT: Duration = Duration::from_secs(5);
/// checkout/worktree 要复制文件，给足时间；到点由 git 层杀子进程
const MUTATE_TIMEOUT: Duration = Duration::from_secs(30);
/// 退出时不拿长作业拖住进程
const SHUTDOWN_WAIT: Duration = Duration::from_millis(500);

/// 作业组：列表按目录合并，切换按请求编号不合并
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum BranchGroup {
    List(PathBuf),
    Resolve(u64),
}

#[derive(Debug)]
enum BranchJob {
    List {
        dir: PathBuf,
    },
    Resolve {
        id: u64,
        dir: PathBuf,
        target: BranchTarget,
    },
}

/// worker 回主循环的结果
pub(crate) enum BranchOutcome {
    List {
        dir: PathBuf,
        result: Result<BranchCatalog, GitError>,
    },
    Resolve {
        id: u64,
        result: Result<Resolved, GitError>,
    },
}

pub(crate) struct BranchHub {
    pool: Pool<BranchGroup, BranchJob, ()>,
    results: Receiver<BranchOutcome>,
}

impl BranchHub {
    /// `root` 是 worktree 根；只在 Resolve 的 New 分支里用
    pub fn new(root: PathBuf) -> Self {
        let (results_tx, results) = channel();
        let pool = Pool::new(
            "tui-branch",
            1,
            16,
            Shutdown::Wait(SHUTDOWN_WAIT),
            move |job: BranchJob, ()| match job {
                BranchJob::List { dir } => BranchOutcome::List {
                    result: git::catalog(&dir, LIST_TIMEOUT),
                    dir,
                },
                BranchJob::Resolve { id, dir, target } => BranchOutcome::Resolve {
                    result: git::resolve(&dir, &target, &root, MUTATE_TIMEOUT),
                    id,
                },
            },
            results_tx,
        );
        Self { pool, results }
    }

    /// 取分支目录；同目录排队时旧请求被顶掉，已取走的不受影响
    pub fn submit_list(&self, dir: &Path) {
        let _ = self.pool.submit(
            BranchGroup::List(dir.to_path_buf()),
            BranchJob::List {
                dir: dir.to_path_buf(),
            },
            (),
        );
    }

    /// 落地一次分支选择；`id` 与待定启动表对应
    pub fn submit_resolve(&self, id: u64, dir: &Path, target: BranchTarget) {
        let _ = self.pool.submit(
            BranchGroup::Resolve(id),
            BranchJob::Resolve {
                id,
                dir: dir.to_path_buf(),
                target,
            },
            (),
        );
    }

    pub fn try_result(&self) -> Option<BranchOutcome> {
        self.results.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::process::{Command, Stdio};
    use std::time::Instant;

    use tui_fs::git::{BranchRef, WorktreeChoice};

    fn git_available() -> bool {
        Command::new("git")
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run git");
        assert!(status.success(), "git {args:?} failed in {}", dir.display());
    }

    /// 结果串行回来：等到点还没来就算 worker 丢了作业
    fn wait(hub: &BranchHub) -> BranchOutcome {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(result) = hub.try_result() {
                return result;
            }
            assert!(Instant::now() < deadline, "branch worker timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn resolve(
        hub: &BranchHub,
        repo: &Path,
        branch: BranchRef,
        target: WorktreeChoice,
    ) -> Resolved {
        hub.submit_resolve(1, repo, BranchTarget { branch, target });
        match wait(hub) {
            BranchOutcome::Resolve { id, result } => {
                assert_eq!(id, 1);
                result.unwrap()
            }
            _ => panic!("expected a resolve result"),
        }
    }

    #[test]
    fn the_worker_drives_a_real_repository_through_list_and_resolve() {
        if !git_available() {
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        let worktrees = root.path().join("worktrees");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["config", "user.email", "probe@example.com"]);
        git(&repo, &["config", "user.name", "probe"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(&repo, &["branch", "feat/x"]);
        git(&repo, &["branch", "feat/y"]);

        let hub = BranchHub::new(worktrees.clone());
        hub.submit_list(&repo);
        let BranchOutcome::List { dir, result } = wait(&hub) else {
            panic!("expected a list result");
        };
        assert_eq!(dir, repo);
        let catalog = result.unwrap();
        assert!(catalog.local.iter().any(|name| name == "feat/x"));
        assert!(catalog.worktrees.iter().any(|worktree| worktree.main));

        let created = resolve(
            &hub,
            &repo,
            BranchRef::Local("feat/x".to_owned()),
            WorktreeChoice::New,
        );
        assert_eq!(created.branch, "feat/x");
        assert!(created.worktree);
        assert!(created.cwd.starts_with(&worktrees));

        let reused = resolve(
            &hub,
            &repo,
            BranchRef::Local("feat/x".to_owned()),
            WorktreeChoice::Existing(created.cwd.clone()),
        );
        assert_eq!(reused.cwd, created.cwd);
        assert!(reused.worktree);

        let switched = resolve(
            &hub,
            &repo,
            BranchRef::Local("feat/y".to_owned()),
            WorktreeChoice::Current,
        );
        assert_eq!(switched.cwd, repo);
        assert!(!switched.worktree);
        assert_eq!(switched.branch, "feat/y");
        assert_eq!(
            tui_fs::git::branch(&repo).as_deref(),
            Some("feat/y"),
            "真实仓库的 HEAD 要跟着切"
        );
    }
}
