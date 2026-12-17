//! worktree 新建：派生分支、空闲路径与失败清理

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::branch::{BranchRef, Resolved, is_checkout};
use super::catalog::catalog;
use super::error::GitError;
use super::layout::worktree_path;
use super::proc::{run, run_os};
use super::repo::workspace_root;

/// 新建 worktree 派生分支与路径的序号上限
const WORKTREE_ORDINAL_LIMIT: u32 = 99;

/// 创建失败后清理新建分支的超时；只动本地引用，不跟调用方的 checkout 超时
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(5);

/// 新分支 worktree 派生的失败
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeError {
    /// 要建的分支已经存在
    BranchExists(String),
    /// 起点分支不存在
    BaseMissing(String),
    Failed(GitError),
}

/// 从 `base`（缺省 HEAD）派生新分支并建 worktree
///
/// `dir` 是仓库内任意目录，`root` 是 worktree 根；新分支落在第一个空闲路径下。
/// 分支已存在或起点不在本地/远程引用里时直接拒绝，不碰工作区；`add_worktree`
/// 失败时会删掉本次新建的分支
pub fn create_branch_worktree(
    dir: &Path,
    root: &Path,
    branch: &str,
    base: Option<&str>,
    timeout: Duration,
) -> Result<Resolved, WorktreeError> {
    if branch.trim().is_empty() {
        return Err(WorktreeError::Failed(GitError::Failed(
            "branch name is empty".to_owned(),
        )));
    }
    let catalog = catalog(dir, timeout).map_err(WorktreeError::Failed)?;
    if catalog.local.iter().any(|local| local == branch) {
        return Err(WorktreeError::BranchExists(branch.to_owned()));
    }
    if let Some(base) = base {
        let known = base == "HEAD"
            || catalog.local.iter().any(|local| local == base)
            || catalog
                .remote
                .iter()
                .any(|remote| format!("{}/{}", remote.remote, remote.name) == base);
        if !known {
            return Err(WorktreeError::BaseMissing(base.to_owned()));
        }
    }
    let main = workspace_root(dir).unwrap_or_else(|| dir.to_path_buf());
    let path = add_worktree(
        dir,
        root,
        &main,
        branch,
        Some(base.unwrap_or("HEAD")),
        false,
        timeout,
    )
    .map_err(WorktreeError::Failed)?;
    Ok(Resolved {
        cwd: path,
        branch: branch.to_owned(),
        worktree: true,
    })
}

/// 按分支引用建 worktree：本地分支空闲就直接检出，否则派生 `<name>-wt-<n>`；
/// 远程分支先建同名跟踪分支
pub(super) fn create_worktree(
    dir: &Path,
    branch: &BranchRef,
    root: &Path,
    timeout: Duration,
) -> Result<Resolved, GitError> {
    let main = workspace_root(dir).unwrap_or_else(|| dir.to_path_buf());
    let catalog = catalog(dir, timeout)?;
    match branch {
        BranchRef::Local(name) => {
            if !catalog.local.iter().any(|local| local == name) {
                return Err(GitError::Failed(format!("branch `{name}` does not exist")));
            }
            let occupied = catalog
                .worktrees
                .iter()
                .any(|worktree| worktree.branch.as_deref() == Some(name.as_str()));
            if !occupied {
                // 分支空闲：worktree 直接检出它
                let path = add_worktree(dir, root, &main, name, None, false, timeout)?;
                return Ok(Resolved {
                    cwd: path,
                    branch: name.clone(),
                    worktree: true,
                });
            }
            // 同分支已被检出：派生 <name>-wt-<n>，只作为新 worktree 的分支
            for ordinal in 1..=WORKTREE_ORDINAL_LIMIT {
                let derived = format!("{name}-wt-{ordinal}");
                if catalog.local.iter().any(|local| local == &derived) {
                    continue;
                }
                let path = worktree_path(root, &main, &derived, 0);
                if path.exists() {
                    continue;
                }
                let path = add_worktree(
                    dir,
                    root,
                    &main,
                    &derived,
                    Some(name.as_str()),
                    false,
                    timeout,
                )?;
                return Ok(Resolved {
                    cwd: path,
                    branch: derived,
                    worktree: true,
                });
            }
            Err(GitError::Failed(format!(
                "no free worktree name for `{name}`"
            )))
        }
        BranchRef::Remote { remote, name } => {
            if catalog.local.iter().any(|local| local == name) {
                return Err(GitError::Failed(format!(
                    "local branch `{name}` already exists"
                )));
            }
            // 未出生 HEAD 不在 refs/heads 里，但 `worktree add -b` 会把它变成分支
            // 再被当前 checkout 占用，留下空工作区
            if super::repo::branch(dir).as_deref() == Some(name.as_str()) {
                return Err(GitError::Failed(format!(
                    "branch `{name}` is the unborn HEAD; check it out instead"
                )));
            }
            let remote_ref = format!("{remote}/{name}");
            let path = add_worktree(dir, root, &main, name, Some(&remote_ref), true, timeout)?;
            Ok(Resolved {
                cwd: path,
                branch: name.clone(),
                worktree: true,
            })
        }
    }
}

/// 在 worktree 根下取第一个空闲路径并执行 `worktree add`
///
/// `base` 为空直接检出 `branch`；有值时先新建分支（`track` 叠加 `--track`）
/// 再检出。失败时删掉本次新建的分支，免得下一次被同名挡住
fn add_worktree(
    dir: &Path,
    root: &Path,
    main: &Path,
    branch: &str,
    base: Option<&str>,
    track: bool,
    timeout: Duration,
) -> Result<PathBuf, GitError> {
    let path = free_worktree_path(root, main, branch)?;
    if let Some(base) = base {
        let mut args = vec![OsStr::new("branch")];
        if track {
            args.push(OsStr::new("--track"));
        }
        args.push(OsStr::new(branch));
        args.push(OsStr::new(base));
        run_os(dir, &args, timeout)?;
    }
    let args = [
        OsStr::new("worktree"),
        OsStr::new("add"),
        path.as_os_str(),
        OsStr::new(branch),
    ];
    if let Err(error) = run_os(dir, &args, timeout) {
        // 钩子可能让 git 非零退出，但 worktree 已经落地；以目录里的 HEAD 为准
        if is_checkout(&path) && super::repo::branch(&path).as_deref() == Some(branch) {
            return Ok(path);
        }
        if base.is_some() {
            let _ = run(dir, &["branch", "-D", branch], timeout.min(CLEANUP_TIMEOUT));
        }
        return Err(error);
    }
    Ok(path)
}

fn free_worktree_path(root: &Path, main: &Path, branch: &str) -> Result<PathBuf, GitError> {
    for ordinal in 0..=WORKTREE_ORDINAL_LIMIT {
        let path = worktree_path(root, main, branch, ordinal);
        if path.exists() {
            continue;
        }
        let Some(parent) = path.parent() else {
            return Err(GitError::Failed(format!(
                "worktree root is invalid: {}",
                root.display()
            )));
        };
        std::fs::create_dir_all(parent).map_err(|error| GitError::Failed(error.to_string()))?;
        return Ok(path);
    }
    Err(GitError::Failed(format!(
        "no free worktree path for `{branch}`"
    )))
}
