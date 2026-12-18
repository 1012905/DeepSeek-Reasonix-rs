use std::fmt;
use std::io;
use std::path::PathBuf;

use thiserror::Error;

use super::model::FactScope;

#[derive(Debug, Error)]
pub struct FactReadError {
    pub path: PathBuf,
    #[source]
    pub source: io::Error,
}

impl Clone for FactReadError {
    fn clone(&self) -> Self {
        let source = self.source.raw_os_error().map_or_else(
            || io::Error::new(self.source.kind(), self.source.to_string()),
            io::Error::from_raw_os_error,
        );
        Self {
            path: self.path.clone(),
            source,
        }
    }
}

impl FactReadError {
    pub fn name(&self) -> String {
        super::paths::slug(super::paths::fact_name(&self.path))
    }
}

impl fmt::Display for FactReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "read memory fact {:?}: {}", self.path, self.source)
    }
}

#[derive(Debug, Error)]
pub struct DirectoryReadError {
    pub path: PathBuf,
    #[source]
    pub source: io::Error,
}

impl fmt::Display for DirectoryReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "read memory directory {:?}: {}", self.path, self.source)
    }
}

#[derive(Debug, Error)]
#[error("memory.migration_backup: preserve {}: {source}", path.display())]
pub struct MigrationBackupError {
    pub path: PathBuf,
    #[source]
    pub source: io::Error,
}

#[derive(Debug)]
pub enum RollbackContext {
    SavedWithdrawal { name: String },
    RetiredRestore { name: String },
    IndexRestore { name: String },
    ArchiveRollback { name: String },
    ArchivePutBack,
    RestoredWithdrawal { name: String },
    IndexCleanup,
}

impl fmt::Display for RollbackContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SavedWithdrawal { name } => {
                write!(f, "and the saved {name:?} could not be withdrawn")
            }
            Self::RetiredRestore { name } => {
                write!(f, "and the retired {name:?} could not be put back")
            }
            Self::IndexRestore { name } => {
                write!(f, "and {name:?} could not be restored in the index")
            }
            Self::ArchiveRollback { name } => {
                write!(f, "and {name:?} could not be moved back out of the archive")
            }
            Self::ArchivePutBack => write!(f, "and the archived copy could not be put back"),
            Self::RestoredWithdrawal { name } => {
                write!(f, "and the restored {name:?} could not be withdrawn")
            }
            Self::IndexCleanup => write!(f, "and the index could not be cleaned"),
        }
    }
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("memory store unavailable (no user config dir)")]
    StoreUnavailable,
    #[error("memory document unavailable")]
    DocUnavailable,
    #[error("memory document path is required")]
    DocPathMissing,
    #[error("memory document is not a recognized instruction file: {}", path.display())]
    DocPathNotAllowed { path: PathBuf },
    #[error("memory document destination is a symbolic link: {}", path.display())]
    DocSymlink { path: PathBuf },
    #[error("memory needs a name")]
    NameMissing,
    #[error("memory name needs at least one letter or digit")]
    InvalidName,
    #[error(
        "memory reference scope {reference_scope:?} conflicts with explicit scope {explicit_scope:?}"
    )]
    ScopeConflict {
        reference_scope: String,
        explicit_scope: String,
    },
    #[error("memory revision conflict: expected {expected}, found {found}")]
    RevisionConflict { expected: i64, found: i64 },
    #[error("memory {name:?} already exists; automatic writes are create-only")]
    AlreadyExists { name: String },
    #[error("memory id {id:?} not found")]
    IdNotFound { id: String },
    #[error("memory {reference:?} not found")]
    NotFound { reference: String },
    #[error("memory name {name:?} is already used by id {id:?}")]
    NameCollision { name: String, id: String },
    #[error(
        "memory name {name:?} is active in two scopes: id {first_id:?} (scope {first_scope}) and id {second_id:?} (scope {second_scope}) (memory.name_active_in_two_scopes); update the fact you meant by its stable id, or save with a scope-qualified name such as {qualified:?}"
    )]
    NameActiveInTwoScopes {
        name: String,
        first_id: String,
        first_scope: FactScope,
        second_id: String,
        second_scope: FactScope,
        qualified: String,
    },
    #[error(
        "subject {key:?} is already tracked by memory id={holder_id} revision={holder_revision} name={holder_name} (current: {current}); if this is the new value of the same fact, update that id instead of creating a second one"
    )]
    SubjectConflict {
        key: String,
        holder_id: String,
        holder_revision: i64,
        holder_name: String,
        current: String,
    },
    #[error(
        "pinning this fact would put pinned guidance at {total} chars, over the {budget} budget you configured (memory.pinned_budget_chars): unpin or consolidate existing pinned facts, raise the budget, or move rules that must always hold into REASONIX.md/AGENTS.md instructions"
    )]
    PinnedBudget { total: usize, budget: i64 },
    #[error("memory index is not a regular file: {}", path.display())]
    IndexNotRegular { path: PathBuf },
    #[error("memory store lock directory is unavailable")]
    StoreLockUnavailable,
    #[error("memory store {dir} is locked by another process (waited {waited:?})")]
    StoreLocked {
        dir: String,
        waited: std::time::Duration,
    },
    #[error("memory store lock: {source}")]
    StoreLock {
        #[source]
        source: reasonix_core::filelock::FileLockError,
    },
    #[error("memory artifact is not a regular file: {}", path.display())]
    ArtifactNotRegular { path: PathBuf },
    #[error(
        "interrupted rename for memory id {id:?}: name {name:?} is now active{}",
        recovery_active_suffix(active_id)
    )]
    RecoveryNameCollision {
        id: String,
        name: String,
        active_id: Option<String>,
    },
    #[error("interrupted restore left an unreadable archive copy at {}", path.display())]
    RestoreStagingUnreadable {
        path: PathBuf,
        #[source]
        source: Box<Error>,
    },
    #[error("memory path escapes store: {}", path.display())]
    PathEscapesStore { path: PathBuf },
    #[error("archived memory not found")]
    ArchiveNotFound,
    #[error("archived memory has no id that can be staged")]
    ArchiveIdInvalid,
    #[error("memory id {id:?} is already active as {name:?}")]
    ActiveId { id: String, name: String },
    #[error("memory name {name:?} is already active as id {id:?}")]
    ActiveName { name: String, id: String },
    #[error("memory name {name:?} is already active")]
    ActiveNameRace { name: String },
    #[error("memory {id:?} revision {revision} not found")]
    RevisionNotFound { id: String, revision: i64 },
    #[error("{source}")]
    Migration {
        report: Box<super::migration::MigrationReport>,
        #[source]
        source: Box<Error>,
    },
    #[error("{0}")]
    MigrationBackup(#[from] MigrationBackupError),
    #[error(transparent)]
    FactRead(#[from] FactReadError),
    #[error(transparent)]
    DirectoryRead(#[from] DirectoryReadError),
    #[error("{op} {}: {source}", path.display())]
    Io {
        op: &'static str,
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("{operation} ({context}: {rollback})")]
    Rollback {
        operation: Box<Error>,
        context: RollbackContext,
        rollback: Box<Error>,
    },
    #[error(
        "{operation} (and {name} could not be withdrawn: {rollback}; retrying the index also failed: {retry})"
    )]
    RollbackRetry {
        operation: Box<Error>,
        name: String,
        rollback: Box<Error>,
        retry: Box<Error>,
    },
}

fn recovery_active_suffix(active_id: &Option<String>) -> String {
    active_id
        .as_ref()
        .map(|active| format!(" as id {active:?}"))
        .unwrap_or_default()
}

impl Error {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::StoreUnavailable => "memory.store_unavailable",
            Self::DocUnavailable => "memory.doc_unavailable",
            Self::DocPathMissing => "memory.doc_path_missing",
            Self::DocPathNotAllowed { .. } => "memory.doc_path_not_allowed",
            Self::DocSymlink { .. } => "memory.doc_symlink",
            Self::NameMissing => "memory.name_missing",
            Self::InvalidName => "memory.invalid_name",
            Self::ScopeConflict { .. } => "memory.scope_conflict",
            Self::RevisionConflict { .. } => "memory.revision_conflict",
            Self::AlreadyExists { .. } => "memory.already_exists",
            Self::IdNotFound { .. } => "memory.id_not_found",
            Self::NotFound { .. } => "memory.not_found",
            Self::NameCollision { .. } => "memory.name_collision",
            Self::NameActiveInTwoScopes { .. } => "memory.name_active_in_two_scopes",
            Self::SubjectConflict { .. } => "memory.subject_conflict",
            Self::PinnedBudget { .. } => "memory.pinned_budget_chars",
            Self::IndexNotRegular { .. } => "memory.index_not_regular",
            Self::StoreLockUnavailable => "memory.store_lock_unavailable",
            Self::StoreLocked { .. } => "memory.store_locked",
            Self::StoreLock { .. } => "memory.store_lock",
            Self::ArtifactNotRegular { .. } => "memory.artifact_not_regular",
            Self::RecoveryNameCollision { .. } => "memory.recovery_name_collision",
            Self::RestoreStagingUnreadable { .. } => "memory.restore_staging_unreadable",
            Self::PathEscapesStore { .. } => "memory.path_escapes_store",
            Self::ArchiveNotFound => "memory.archive_not_found",
            Self::ArchiveIdInvalid => "memory.archive_id_invalid",
            Self::ActiveId { .. } => "memory.active_id",
            Self::ActiveName { .. } => "memory.active_name",
            Self::ActiveNameRace { .. } => "memory.active_name",
            Self::RevisionNotFound { .. } => "memory.revision_not_found",
            Self::Migration { source, .. } => source.code(),
            Self::MigrationBackup(_) => "memory.migration_backup",
            Self::FactRead(_) => "memory.fact_read",
            Self::DirectoryRead(_) => "memory.directory_read",
            Self::Io { .. } => "memory.io",
            Self::Rollback { operation, .. } | Self::RollbackRetry { operation, .. } => {
                operation.code()
            }
        }
    }

    pub(crate) fn io(op: &'static str, path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            op,
            path: path.into(),
            source,
        }
    }

    pub(crate) fn rollback(operation: Error, context: RollbackContext, rollback: Error) -> Self {
        Self::Rollback {
            operation: Box::new(operation),
            context,
            rollback: Box::new(rollback),
        }
    }

    pub(crate) fn migration(report: super::migration::MigrationReport, source: Error) -> Self {
        Self::Migration {
            report: Box::new(report),
            source: Box::new(source),
        }
    }

    pub fn migration_report(&self) -> Option<&super::migration::MigrationReport> {
        match self {
            Self::Migration { report, .. } => Some(report),
            _ => None,
        }
    }

    pub(crate) fn io_kind(&self) -> Option<io::ErrorKind> {
        match self {
            Self::Io { source, .. } => Some(source.kind()),
            Self::MigrationBackup(error) => Some(error.source.kind()),
            Self::Migration { source, .. }
            | Self::Rollback {
                operation: source, ..
            }
            | Self::RollbackRetry {
                operation: source, ..
            } => source.io_kind(),
            _ => None,
        }
    }

    pub(crate) fn into_io(self) -> io::Error {
        match self {
            Self::Io { source, .. } => source,
            Self::Migration { source, .. } => source.into_io(),
            Self::MigrationBackup(error) => error.source,
            other => io::Error::other(other.to_string()),
        }
    }
}
