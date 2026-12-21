//! The machine's error identities (Go's sentinel errors, typed as variants).
//! The variant is what a caller branches on — `SourceUnknown` is what the serve
//! layer answers 409 with — and the Display text is the producer's sentence,
//! kept word for word where a test or a person reads it.

/// Why a worktree operation did not deliver its answer. Every variant is an
/// identity Go carries as a sentinel or a typed struct; nothing here is
/// classified by matching a sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorktreeError {
    /// Go `ErrSourceUnknown`: the requested ref is no longer an available
    /// branch. `0` carries the ref.
    SourceUnknown(String),
    // Inspect refusals (Go inspectFrom's error sentence per refusal).
    ProjectFolderRequired,
    FolderUnavailable(String),
    NotAFolder,
    GitMissing,
    NotRepository(String),
    UnbornHead,
    SubdirectoryMissingFromCommit,
    PrefixResolve(String),
    StatusInspect(String),
    // Create refusals.
    StorageUnavailable,
    StorageCreate(String),
    RandomId(String),
    DestinationInspect(String),
    WorktreeParentCreate(String),
    SubdirectoryMissing(String),
    Exhausted,
    /// A bounded git invocation failed: `context` names what the machine was
    /// doing (Go's wrapping sentence), `detail` is the failure the substrate
    /// or git reported, `stderr` the bounded stderr suffix it printed.
    GitCommand {
        context: &'static str,
        detail: String,
        stderr: String,
    },
    // Rollback refusals.
    OutsideManagedRoot(String),
    UnregisteredPartial(String),
    BranchMoved(String),
    // Apply refusals (Go ErrOutsideWorkspace / ConflictError).
    OutsideWorkspace(String),
    ApplyConflict(Vec<String>),
    ApplyDeletion {
        path: String,
        detail: String,
    },
    AncestorInspect(String),
    /// Go `ErrWorkspaceMoved`: the source workspace no longer holds the state
    /// its candidates started from.
    WorkspaceMoved,
    /// A failed create rolled its partial worktree back, and the rollback
    /// itself failed too (Go `errors.Join`).
    WithRollback {
        cause: Box<WorktreeError>,
        rollback: Box<WorktreeError>,
    },
}

impl std::fmt::Display for WorktreeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorktreeError::SourceUnknown(ref_) => write!(
                f,
                "worktree: source branch is unavailable: {ref_}"
            ),
            WorktreeError::ProjectFolderRequired => f.write_str("project folder is required"),
            WorktreeError::FolderUnavailable(detail) => {
                write!(f, "project folder is unavailable: {detail}")
            }
            WorktreeError::NotAFolder => f.write_str("project path is not a folder"),
            WorktreeError::GitMissing => f.write_str(
                "Git is not installed; Delivery remains safe and will serialize writes in this folder",
            ),
            WorktreeError::NotRepository(detail) => write!(
                f,
                "project folder is not inside a Git repository: {detail}"
            ),
            WorktreeError::UnbornHead => f.write_str(
                "the Git repository needs an initial commit before a worktree can be created",
            ),
            WorktreeError::SubdirectoryMissingFromCommit => f.write_str(
                "the selected project folder is not present in the source commit; choose a branch containing it",
            ),
            WorktreeError::PrefixResolve(detail) => {
                write!(f, "resolve selected project path inside repository: {detail}")
            }
            WorktreeError::StatusInspect(detail) => {
                write!(f, "inspect Git working tree: {detail}")
            }
            WorktreeError::StorageUnavailable => {
                f.write_str("Reasonix worktree storage is unavailable")
            }
            WorktreeError::StorageCreate(detail) => {
                write!(f, "create Reasonix worktree storage: {detail}")
            }
            WorktreeError::RandomId(detail) => write!(f, "generate worktree id: {detail}"),
            WorktreeError::DestinationInspect(detail) => {
                write!(f, "inspect worktree destination: {detail}")
            }
            WorktreeError::WorktreeParentCreate(detail) => {
                write!(f, "create worktree parent: {detail}")
            }
            WorktreeError::SubdirectoryMissing(prefix) => write!(
                f,
                "created worktree is missing selected project subdirectory {prefix:?}"
            ),
            WorktreeError::Exhausted => {
                f.write_str("could not allocate a unique Delivery worktree")
            }
            WorktreeError::GitCommand {
                context,
                detail,
                stderr,
            } => {
                f.write_str(context)?;
                f.write_str(": ")?;
                f.write_str(detail)?;
                f.write_str(stderr)
            }
            other => other.fmt_refusal_tail(f),
        }
    }
}

impl WorktreeError {
    /// The rollback and apply sentences (Go's rollback/apply refusals).
    fn fmt_refusal_tail(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WorktreeError::OutsideManagedRoot(root) => write!(
                f,
                "unpublished worktree is outside its managed root: {root}"
            ),
            WorktreeError::UnregisteredPartial(root) => {
                write!(f, "unregistered partial worktree retained: {root}")
            }
            WorktreeError::BranchMoved(root) => {
                write!(f, "unpublished worktree branch changed; retained {root}")
            }
            WorktreeError::OutsideWorkspace(path) => write!(
                f,
                "the candidate changed a path outside the workspace: {path}"
            ),
            WorktreeError::ApplyConflict(paths) => {
                f.write_str("the workspace changed a path the candidate also changed")?;
                if !paths.is_empty() {
                    let joined = paths.join(", ");
                    let _ = write!(f, ": {joined}");
                }
                Ok(())
            }
            WorktreeError::ApplyDeletion { path, detail } => {
                write!(f, "apply deletion of {path}: {detail}")
            }
            WorktreeError::AncestorInspect(detail) => {
                write!(f, "inspect apply ancestor {detail}")
            }
            WorktreeError::WorkspaceMoved => {
                f.write_str("the workspace changed after the candidates started")
            }
            WorktreeError::WithRollback { cause, rollback } => {
                write!(f, "{cause}\n{rollback}")
            }
            _ => Ok(()),
        }
    }
}

impl std::error::Error for WorktreeError {}
