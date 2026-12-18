//! git 快照 worker：同一根只保留最新一次请求
//!
//! 目录读取同步做，git 要起进程、可能秒级，必须离开主线程。请求带自增编号，
//! UI 按编号丢弃过期结果；`tui-work` 的键控板保证同一根排队时只跑最新一条

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use tui_fs::git::{GitError, GitStatus, status};
use tui_work::{Pool, Shutdown};

const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_ENTRIES: usize = 20_000;

pub(crate) struct GitResult {
    pub root: PathBuf,
    pub request: u64,
    pub result: Result<GitStatus, GitError>,
}

pub(crate) struct FsHub {
    pool: Pool<PathBuf, (PathBuf, u64), ()>,
    results: Receiver<GitResult>,
}

impl FsHub {
    pub fn new() -> Self {
        let (result_tx, results) = channel();
        let pool = Pool::new(
            "tui-git",
            1,
            32,
            // git 自带超时，等它退净，免得退出时把子进程漏在后台
            Shutdown::Join,
            |(root, request): (PathBuf, u64), ()| GitResult {
                result: status(&root, TIMEOUT, MAX_ENTRIES),
                root,
                request,
            },
            result_tx,
        );
        Self { pool, results }
    }

    pub fn submit(&self, root: &Path, request: u64) {
        // 排不进去说明板子已关（退出中）或组数已满；下一轮刷新会再提交
        let _ = self
            .pool
            .submit(root.to_path_buf(), (root.to_path_buf(), request), ());
    }

    pub fn try_result(&self) -> Option<GitResult> {
        self.results.try_recv().ok()
    }
}
