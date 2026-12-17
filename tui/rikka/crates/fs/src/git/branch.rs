//! 分支落地：checkout 到当前目录，或复用一个已有 worktree

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::error::GitError;
use super::proc::run;
use super::repo::branch;
use super::worktree::create_worktree;

/// 分支引用：本地分支名，或拆开的远程名与分支短名
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchRef {
    Local(String),
    Remote { remote: String, name: String },
}

/// 发送时对分支的落地方式
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeChoice {
    /// 在当前目录 checkout
    Current,
    /// 复用已有 worktree 的路径
    Existing(PathBuf),
    /// 新建 worktree；分支已被检出时派生新分支
    New,
}

/// 一次分支选择的落地目标
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchTarget {
    pub branch: BranchRef,
    pub target: WorktreeChoice,
}

/// 落地结果：会话要用哪个 cwd、实际检出的本地分支
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub cwd: PathBuf,
    pub branch: String,
    pub worktree: bool,
}

/// 执行一次分支目标：checkout 或确保 worktree
///
/// `root` 是 worktree 根目录；`Current` 与 `Existing` 不读它
pub fn resolve(
    dir: &Path,
    target: &BranchTarget,
    root: &Path,
    timeout: Duration,
) -> Result<Resolved, GitError> {
    match (&target.branch, &target.target) {
        (_, WorktreeChoice::Existing(path)) => reuse_worktree(path, &target.branch),
        (BranchRef::Local(name), WorktreeChoice::Current) => checkout_local(dir, name, timeout),
        (BranchRef::Remote { remote, name }, WorktreeChoice::Current) => {
            checkout_remote(dir, remote, name, timeout)
        }
        (branch, WorktreeChoice::New) => create_worktree(dir, branch, root, timeout),
    }
}

fn checkout_local(dir: &Path, name: &str, timeout: Duration) -> Result<Resolved, GitError> {
    if branch(dir).as_deref() == Some(name) {
        return Ok(Resolved {
            cwd: dir.to_path_buf(),
            branch: name.to_owned(),
            worktree: false,
        });
    }
    run(dir, &["checkout", name], timeout)?;
    Ok(Resolved {
        cwd: dir.to_path_buf(),
        branch: name.to_owned(),
        worktree: false,
    })
}

fn checkout_remote(
    dir: &Path,
    remote: &str,
    name: &str,
    timeout: Duration,
) -> Result<Resolved, GitError> {
    // UI 会隐藏同名的远程行；这里兜底，避免 --track 建分支时撞名
    if local_branch_exists(dir, name, timeout)? {
        return Err(GitError::Failed(format!(
            "local branch `{name}` already exists"
        )));
    }
    let remote_ref = format!("{remote}/{name}");
    run(
        dir,
        &["checkout", "-b", name, "--track", &remote_ref],
        timeout,
    )?;
    Ok(Resolved {
        cwd: dir.to_path_buf(),
        branch: name.to_owned(),
        worktree: false,
    })
}

/// `git branch --list` 成功且输出非空即存在；分支名不含通配符
fn local_branch_exists(dir: &Path, name: &str, timeout: Duration) -> Result<bool, GitError> {
    let raw = run(dir, &["branch", "--list", name], timeout)?;
    Ok(!String::from_utf8_lossy(&raw).trim().is_empty())
}

/// 路径是一个检出：目录存在且 `.git` 在
pub(super) fn is_checkout(path: &Path) -> bool {
    path.is_dir() && path.join(".git").exists()
}

fn reuse_worktree(path: &Path, branch_ref: &BranchRef) -> Result<Resolved, GitError> {
    if !is_checkout(path) {
        return Err(GitError::Failed(format!(
            "worktree is missing: {}",
            path.display()
        )));
    }
    // 目录里的 HEAD 才是真相；读不到时退回所选分支名
    let branch = branch(path).unwrap_or_else(|| match branch_ref {
        BranchRef::Local(name) | BranchRef::Remote { name, .. } => name.clone(),
    });
    Ok(Resolved {
        cwd: path.to_path_buf(),
        branch,
        worktree: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_worktree_reads_the_branch_from_the_checkout() {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("side");
        std::fs::create_dir_all(tree.join(".git")).unwrap();
        std::fs::write(tree.join(".git").join("HEAD"), "ref: refs/heads/side\n").unwrap();

        let resolved = reuse_worktree(
            &tree,
            &BranchRef::Remote {
                remote: "origin".to_owned(),
                name: "other".to_owned(),
            },
        )
        .unwrap();
        assert_eq!(resolved.branch, "side", "以目录里的 HEAD 为准");
        assert!(resolved.worktree);
        assert_eq!(branch(&tree).as_deref(), Some("side"));
    }

    #[test]
    fn a_missing_checkout_is_rejected() {
        let root = tempfile::tempdir().unwrap();
        assert!(matches!(
            reuse_worktree(&root.path().join("nope"), &BranchRef::Local("x".to_owned())),
            Err(GitError::Failed(message)) if message.contains("worktree is missing")
        ));
    }
}
