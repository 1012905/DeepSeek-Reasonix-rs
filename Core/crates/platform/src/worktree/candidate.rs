//! The snapshot and candidate shapes a publication rides (Go `candidate.go`):
//! the data the host holds while it prepares, and what the worktree became.

use crate::git::Repo;

/// A workspace's whole current state as a commit over HEAD: tracked edits and
/// every untracked file git does not ignore. Taking one leaves the user's
/// index, refs and files untouched.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub repo_root: String,
    pub prefix: String,
    pub commit: String,
    pub tree: String,
    /// The source workspace's identity, at its root.
    pub repo: Repo,
}

/// One path a candidate added, modified or deleted, relative to the repository
/// root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// `A`, `M` or `D`; renames are split into `D` and `A`.
    pub status: String,
    pub path: String,
}

/// A detached worktree holding one snapshot, and what it became.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub workspace_root: String,
    pub worktree_root: String,
    /// Resolved when the host created the worktree.
    pub repo: Repo,
}
