//! 分支目录：本地/远程分支、主 checkout 与 linked worktree
//!
//! 三次子进程：`remote` 拆远程名、`for-each-ref` 取引用、`worktree list` 取
//! worktree；符号引用（`origin/HEAD`）与对不上远程名的引用都跳过，worktree 的
//! branch 只认 refs/heads 里的名字（未出生 HEAD 会被清空）

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::error::{GitError, map_not_repo};
use super::proc::{path_from_bytes, run};

/// 远程分支：远程名自己可能含 `/`，不能按首个 `/` 拆
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteBranch {
    pub remote: String,
    pub name: String,
}

/// 一个 worktree 的检出信息
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    pub path: PathBuf,
    /// 检出的本地分支短名；detached 或未出生时为空
    pub branch: Option<String>,
    /// `git worktree list` 的第一项是主 checkout
    pub main: bool,
}

/// 分支浮层要的一次快照
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchCatalog {
    /// 当前目录所在 checkout 的分支；未出生或 detached 时为空
    pub current: Option<String>,
    pub local: Vec<String>,
    pub remote: Vec<RemoteBranch>,
    pub worktrees: Vec<Worktree>,
}

/// 读分支目录：本地与远程分支、主 checkout 和 linked worktree
pub fn catalog(dir: &Path, timeout: Duration) -> Result<BranchCatalog, GitError> {
    let remotes = remotes(dir, timeout).map_err(map_not_repo)?;
    let raw = run(
        dir,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(HEAD)%00%(symref)",
            "refs/heads",
            "refs/remotes",
        ],
        timeout,
    )
    .map_err(map_not_repo)?;
    let (current, mut local, mut remote) = parse_refs(&raw, &remotes);
    let raw = run(dir, &["worktree", "list", "--porcelain", "-z"], timeout)?;
    let mut worktrees = parse_worktrees(&raw);
    // worktree list 会按 HEAD 打 branch 行，即使引用还没出生；只认 refs/heads 里的
    for worktree in &mut worktrees {
        if let Some(name) = &worktree.branch
            && !local.iter().any(|local| local == name)
        {
            worktree.branch = None;
        }
    }
    local.sort();
    remote.sort_by(|left, right| {
        left.remote
            .cmp(&right.remote)
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(BranchCatalog {
        current,
        local,
        remote,
        worktrees,
    })
}

fn remotes(dir: &Path, timeout: Duration) -> Result<Vec<String>, GitError> {
    let raw = run(dir, &["remote"], timeout)?;
    Ok(String::from_utf8_lossy(&raw)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect())
}

/// `for-each-ref` 的三段记录：引用名、HEAD 标记、符号引用目标
fn parse_refs(raw: &[u8], remotes: &[String]) -> (Option<String>, Vec<String>, Vec<RemoteBranch>) {
    let mut current = None;
    let mut local = Vec::new();
    let mut remote = Vec::new();
    for record in raw
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
    {
        let record = record.strip_suffix(b"\r").unwrap_or(record);
        let mut fields = record.split(|byte| *byte == 0);
        let Some(refname) = fields.next() else {
            continue;
        };
        let head = fields.next().unwrap_or_default();
        let symref = fields.next().unwrap_or_default();
        if !symref.is_empty() {
            continue;
        }
        let refname = String::from_utf8_lossy(refname);
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            if head == b"*".as_slice() {
                current = Some(name.to_owned());
            }
            local.push(name.to_owned());
        } else if let Some(rest) = refname.strip_prefix("refs/remotes/") {
            let Some(remote_name) = longest_remote(rest, remotes) else {
                continue;
            };
            let name = &rest[remote_name.len() + 1..];
            if !name.is_empty() {
                remote.push(RemoteBranch {
                    remote: remote_name.to_owned(),
                    name: name.to_owned(),
                });
            }
        }
    }
    (current, local, remote)
}

/// 远程名自己可能带 `/`，取能作为前缀的最长一条
fn longest_remote<'a>(rest: &str, remotes: &'a [String]) -> Option<&'a String> {
    remotes
        .iter()
        .filter(|remote| {
            rest.len() > remote.len()
                && rest.starts_with(remote.as_str())
                && rest.as_bytes().get(remote.len()) == Some(&b'/')
        })
        .max_by_key(|remote| remote.len())
}

/// `worktree list --porcelain -z`：属性以 NUL 分隔，空串收尾一条
fn parse_worktrees(raw: &[u8]) -> Vec<Worktree> {
    let mut worktrees: Vec<Worktree> = Vec::new();
    let mut current: Option<Worktree> = None;
    for token in raw.split(|byte| *byte == 0) {
        if token.is_empty() {
            if let Some(worktree) = current.take() {
                worktrees.push(worktree);
            }
            continue;
        }
        if let Some(rest) = token.strip_prefix(b"worktree ") {
            if let Some(worktree) = current.take() {
                worktrees.push(worktree);
            }
            current = Some(Worktree {
                path: path_from_bytes(rest),
                branch: None,
                main: worktrees.is_empty(),
            });
        } else if let Some(rest) = token.strip_prefix(b"branch ")
            && let Some(worktree) = current.as_mut()
        {
            let name = rest.strip_prefix(b"refs/heads/").unwrap_or(rest);
            worktree.branch = Some(String::from_utf8_lossy(name).into_owned());
        }
    }
    if let Some(worktree) = current.take() {
        worktrees.push(worktree);
    }
    worktrees
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refs_split_local_remote_and_skip_symbolic_refs() {
        let mut raw = Vec::new();
        for record in [
            "refs/heads/main\0*\0",
            "refs/heads/feat/x\0 \0",
            "refs/remotes/origin/HEAD\0 \0refs/remotes/origin/main",
            "refs/remotes/origin/main\0 \0",
            "refs/remotes/foo/bar/feat/y\0 \0",
        ] {
            raw.extend_from_slice(record.as_bytes());
            raw.push(b'\n');
        }
        let remotes = vec!["origin".to_owned(), "foo/bar".to_owned()];
        let (current, local, remote) = parse_refs(&raw, &remotes);
        assert_eq!(current.as_deref(), Some("main"));
        assert_eq!(local, ["main", "feat/x"]);
        assert_eq!(
            remote,
            [
                RemoteBranch {
                    remote: "origin".to_owned(),
                    name: "main".to_owned(),
                },
                RemoteBranch {
                    remote: "foo/bar".to_owned(),
                    name: "feat/y".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn worktree_porcelain_splits_entries_and_branches() {
        let mut raw = Vec::new();
        for token in [
            "worktree /repo",
            "HEAD abc",
            "branch refs/heads/main",
            "",
            "worktree /wt/feat",
            "HEAD def",
            "branch refs/heads/feat/x",
            "",
            "worktree /wt/detached",
            "HEAD 123",
            "detached",
            "",
        ] {
            raw.extend_from_slice(token.as_bytes());
            raw.push(0);
        }
        let worktrees = parse_worktrees(&raw);
        assert_eq!(worktrees.len(), 3);
        assert!(worktrees[0].main);
        assert_eq!(worktrees[0].branch.as_deref(), Some("main"));
        assert!(!worktrees[1].main);
        assert_eq!(worktrees[1].branch.as_deref(), Some("feat/x"));
        assert_eq!(worktrees[2].branch, None);
    }
}
