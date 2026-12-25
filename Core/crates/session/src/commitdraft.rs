//! The commit proposal (Go `internal/session/control/commit.go`'s
//! `ProposeCommit`): read the staged set, have the session's model propose a
//! message, and hand both back for the person to edit.
//!
//! Nothing here stages, commits, or pushes. The fingerprint is the snapshot's
//! own, so [`reasonix_platform::git::gitcommit::commit`] keeps the authority to
//! refuse an index that moved on: this crate never re-checks it.

use serde::Serialize;

use reasonix_agent::cancel::CancelToken;
use reasonix_agent::commitmsg::{
    CommitDrafter, DraftFailure, DraftFile, DraftInput, MAX_DIFF_BYTES,
};
use reasonix_core::filepath;
use reasonix_core::secrets::redact;
use reasonix_platform::git::gitcommit::{self, Snapshot, StagedFile, WriteError};

use crate::git_reads::WorkspaceGit;
use crate::model::GitReadRefusal;

/// Why no proposal could be built at all. A draft that failed is not here: the
/// staged set it read is still real, so the failure rides on the proposal as
/// [`CommitProposal::draft_failure`].
#[derive(Debug)]
pub enum ProposeError {
    /// The name resolves to no repository this workspace lists.
    Repo(GitReadRefusal),
    /// The index could not be read.
    Staged(WriteError),
    /// The caller left, so nobody is there to read an answer.
    Cancelled,
}

impl std::fmt::Display for ProposeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProposeError::Repo(err) => write!(f, "commit proposal: {err}"),
            ProposeError::Staged(err) => write!(f, "commit proposal: {err}"),
            ProposeError::Cancelled => f.write_str("commit proposal: the caller stopped"),
        }
    }
}

impl std::error::Error for ProposeError {}

impl From<GitReadRefusal> for ProposeError {
    fn from(err: GitReadRefusal) -> Self {
        ProposeError::Repo(err)
    }
}

impl From<WriteError> for ProposeError {
    fn from(err: WriteError) -> Self {
        ProposeError::Staged(err)
    }
}

/// The staged set as read and the message proposed for it (Go
/// `control.CommitProposal`). `message` is present even when empty; only a
/// failure reason is omitted when there is none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitProposal {
    pub message: String,
    pub fingerprint: String,
    pub files: Vec<StagedFile>,
    pub truncated: bool,
    pub content_secrets: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft_failure: Option<DraftFailure>,
}

/// Reads the staged changes and has the drafter propose a message for them.
pub async fn propose(
    git: &WorkspaceGit,
    drafter: &dyn CommitDrafter,
    repo_dir: &str,
    cancel: Option<&CancelToken>,
) -> Result<CommitProposal, ProposeError> {
    let repo = git.repo_for(repo_dir)?;
    let snap = gitcommit::staged(&repo, None)?;
    let input = draft_input(
        &snap,
        &workspace_label(git.root(), repo_dir, &repo.work_tree),
    );
    let draft = drafter.generate(&input, cancel).await;
    // A stopped caller outranks whatever reason the draft carries: returning a
    // proposal would report a failure to someone who is gone.
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(ProposeError::Cancelled);
    }
    Ok(proposal_from(&snap, draft))
}

/// The snapshot as the drafter may read it (Go's file loop in `ProposeCommit`).
/// Credential-shaped values are masked here rather than at send time: the
/// drafter's crate reaches neither git nor the scrub, and masking before the
/// clip makes its byte bound hold exactly instead of approximately.
pub fn draft_input(snap: &Snapshot, workspace: &str) -> DraftInput {
    DraftInput {
        files: snap
            .files
            .iter()
            .map(|f| DraftFile {
                path: f.path.clone(),
                status: f.status.clone(),
            })
            .collect(),
        diff: redact(&snap.diff),
        truncated: snap.truncated,
        recent: snap.recent.iter().map(|subject| redact(subject)).collect(),
        workspace: workspace.to_owned(),
    }
}

/// Fills the proposal from what was read and what the draft returned.
fn proposal_from(snap: &Snapshot, draft: Result<String, DraftFailure>) -> CommitProposal {
    let (message, draft_failure) = match draft {
        Ok(message) => (message, None),
        Err(failure) => (String::new(), Some(failure)),
    };
    CommitProposal {
        message,
        fingerprint: snap.fingerprint.clone(),
        files: snap.files.clone(),
        truncated: hidden_from_model(snap.truncated, snap.diff.len()),
        content_secrets: snap.content_secrets,
        draft_failure,
    }
}

/// Whether the model saw the whole set: the snapshot's own cap, or the clip the
/// drafter applies to it.
fn hidden_from_model(snap_truncated: bool, diff_len: usize) -> bool {
    snap_truncated || diff_len > MAX_DIFF_BYTES
}

/// The folder the request names (Go `ProposeCommit`'s two workspace arms): the
/// workspace's own name for the workspace repository, the repository's name for
/// one found below it.
fn workspace_label(root: &str, repo_dir: &str, work_tree: &str) -> String {
    if repo_dir.is_empty() {
        return if root.is_empty() {
            String::new()
        } else {
            filepath::base(root)
        };
    }
    filepath::base(work_tree)
}

/// The controller's answer while nothing is bound to draft: the set is read and
/// named, and the reason no message came is that there was no model for it.
struct Unbound;

impl CommitDrafter for Unbound {
    fn generate<'a>(
        &'a self,
        _input: &'a DraftInput,
        _cancel: Option<&'a CancelToken>,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<String, DraftFailure>> + Send + 'a>,
    > {
        Box::pin(async { Err(DraftFailure::NoModel) })
    }
}

const UNBOUND: Unbound = Unbound;

pub(crate) fn bound(installed: Option<&std::sync::Arc<dyn CommitDrafter>>) -> &dyn CommitDrafter {
    installed.map_or(&UNBOUND, |drafter| &**drafter)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_label_follows_which_repository_was_named() {
        assert_eq!(workspace_label("/w/root", "", "/w/root"), "root");
        assert_eq!(workspace_label("", "", "/w/root/child"), "");
        assert_eq!(
            workspace_label("/w/root", "child", "/w/root/child"),
            "child"
        );
    }

    #[test]
    fn a_diff_past_the_clip_or_a_capped_snapshot_is_hidden_from_the_model() {
        // Either half alone is enough: the flag says git dropped a section, the
        // length says the drafter's clip will.
        assert!(hidden_from_model(true, 0));
        assert!(hidden_from_model(false, MAX_DIFF_BYTES + 1));
        assert!(!hidden_from_model(false, MAX_DIFF_BYTES));
        assert!(!hidden_from_model(false, 1));
    }

    #[test]
    fn every_failure_reason_spells_its_reference_label() {
        assert_eq!(DraftFailure::NoModel.code(), "no_model");
        assert_eq!(DraftFailure::Timeout.code(), "timeout");
        assert_eq!(DraftFailure::NoAnswer.code(), "no_answer");
        assert_eq!(DraftFailure::ModelFailed.code(), "model_failed");
    }
}
