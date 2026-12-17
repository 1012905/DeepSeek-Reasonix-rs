//! git 快照：目录标记聚合、请求编号与过期结果丢弃
//!
//! 标记表按树根重拼路径键——git 顶层与树根的盘符大小写可能不同，直接拿绝对
//! 路径做键会在 Windows 上错过整棵树

use std::path::Path;

use tui_fs::git::{Code, GitError, GitStatus};

use super::{FilesView, GitMarks, GitView};

impl GitMarks {
    pub(super) fn build(root: &Path, status: &GitStatus) -> Self {
        let mut marks = Self::default();
        for entry in &status.entries {
            // 路径按树根重拼：git 顶层与树根的盘符大小写可能不同，直接拿
            // 绝对路径做键会在 Windows 上错过整棵树
            let Some(relative) = tui_fs::relative_to(root, &entry.path) else {
                continue;
            };
            if relative.as_os_str().is_empty() {
                continue;
            }
            let key = root.join(&relative);
            let conflict = entry.code == Code::Conflict;
            if entry.dir {
                marks.dirs.entry(key).or_default().conflict |= conflict;
            } else {
                marks.files.insert(key, entry.code);
            }
            // 目录条目与文件条目一样把状态抬到祖先：未跟踪整包目录不能让自己
            // 的父目录看起来干净
            let mut parent = relative.parent();
            while let Some(dir) = parent {
                if dir.as_os_str().is_empty() {
                    break;
                }
                marks.dirs.entry(root.join(dir)).or_default().conflict |= conflict;
                parent = dir.parent();
            }
        }
        marks
    }
}

impl FilesView {
    /// 这一根的请求编号；UI 把它塞进 `outbox.files_git`
    pub(super) fn request_git(&mut self) -> u64 {
        self.git_request = self.git_request.wrapping_add(1);
        self.git_pending = true;
        self.git_request
    }

    /// 结果回来：编号对不上就是过期快照，整条丢掉
    pub(crate) fn apply_git(
        &mut self,
        request: u64,
        result: Result<GitStatus, GitError>,
        now_ms: u64,
    ) -> bool {
        if request != self.git_request {
            return false;
        }
        self.git_pending = false;
        match result {
            Ok(status) => {
                self.marks = GitMarks::build(self.root.as_ref(), &status);
                self.git = GitView {
                    status: Some(status),
                    error: None,
                    at_ms: now_ms,
                };
            }
            Err(error) => {
                self.marks = GitMarks::default();
                self.git = GitView {
                    status: None,
                    error: Some(error),
                    at_ms: now_ms,
                };
            }
        }
        self.rows_dirty = true;
        self.rebuild();
        true
    }

    /// 快照太旧时不用旧标记切视图：先重取，等结果回来再按 `z`
    pub(super) fn stale(&self, now_ms: u64) -> bool {
        self.git.status.is_some() && now_ms.saturating_sub(self.git.at_ms) > 30_000
    }
}
