//! Persisted project-program approval record (Go `internal/contract/config/
//! project_programs.go:155-253`; docs/contracts/config.md §10.17).
//!
//! Approvals live under the user's home, never in the checkout, keyed by
//! workspace fingerprint, kind, name and content digest. The in-memory match
//! rule and digest live in [`crate::programs`]; this slice owns the JSON
//! record, its cross-process lock and the atomic write.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;
use reasonix_core::{filelock, fileutil};

use crate::programs::{ProgramStore, ProjectProgram};

/// The record under the Reasonix home.
pub const FILE_NAME: &str = "project-programs.json";
/// The cross-process lock beside it.
pub const LOCK_FILE: &str = ".project-programs.lock";
/// The schema this build writes.
pub const VERSION: i64 = 1;
/// How long a writer queues for the lock (Go's 5s update bound).
pub const LOCK_WAIT: Duration = Duration::from_secs(5);

/// A record that could not be read or written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProgramStoreError {
    /// The record is unavailable and no reason is known.
    #[error("project program approvals unavailable")]
    Unavailable,
    /// The record is unavailable for a stated reason.
    #[error("project program approvals unavailable: {reason}")]
    UnavailableBecause { reason: String },
}

impl ProgramStoreError {
    /// Whether the record itself is unreadable or unwritable.
    pub fn is_unavailable(&self) -> bool {
        matches!(
            self,
            ProgramStoreError::Unavailable | ProgramStoreError::UnavailableBecause { .. }
        )
    }

    fn because(reason: impl Into<String>) -> Self {
        ProgramStoreError::UnavailableBecause {
            reason: reason.into(),
        }
    }
}

/// Persisted approvals in `<Reasonix home>/project-programs.json`. A store
/// built from a blank home answers every read and write as unavailable.
#[derive(Debug, Clone)]
pub struct ProgramApprovalStore {
    path: PathBuf,
}

impl ProgramApprovalStore {
    /// Opens the approval record under `home`.
    pub fn new(home: &Path) -> Self {
        if home.as_os_str().is_empty() {
            return Self {
                path: PathBuf::new(),
            };
        }
        Self {
            path: home.join(FILE_NAME),
        }
    }

    /// The file the approvals are written to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reports whether `program`, exactly as digested, was approved for `root`
    /// (project_programs.go Approved).
    pub fn approved(
        &self,
        root: &str,
        program: &ProjectProgram,
    ) -> Result<bool, ProgramStoreError> {
        let store = self.load()?;
        let ws = crate::project_grants::path_fingerprint(root);
        Ok(store.approved(&ws, program))
    }

    /// Records programs for `root`, replacing an earlier digest of the same
    /// one (project_programs.go Approve).
    pub fn approve(
        &self,
        root: &str,
        programs: &[ProjectProgram],
    ) -> Result<(), ProgramStoreError> {
        let ws = crate::project_grants::path_fingerprint(root);
        if ws.is_empty() {
            return Err(ProgramStoreError::because("no workspace to approve for"));
        }
        self.update(|store| store.approve(&ws, programs))
    }

    /// Drops every approval recorded for `root` (project_programs.go Revoke).
    pub fn revoke(&self, root: &str) -> Result<(), ProgramStoreError> {
        let ws = crate::project_grants::path_fingerprint(root);
        self.update(|store| store.revoke(&ws))
    }

    fn load(&self) -> Result<ProgramStore, ProgramStoreError> {
        if self.path.as_os_str().is_empty() {
            return Err(ProgramStoreError::Unavailable);
        }
        let data = match std::fs::read(&self.path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ProgramStore::new());
            }
            Err(err) => return Err(ProgramStoreError::because(err.to_string())),
        };
        let wire: WireFile = serde_json::from_slice(&data)
            .map_err(|err| ProgramStoreError::because(format!("{}: {err}", self.path.display())))?;
        Ok(wire.into_store())
    }

    fn update(&self, mutate: impl FnOnce(&mut ProgramStore)) -> Result<(), ProgramStoreError> {
        if self.path.as_os_str().is_empty() {
            return Err(ProgramStoreError::Unavailable);
        }
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        fileutil::mkdir_all_mode(dir, 0o700)
            .map_err(|err| ProgramStoreError::because(err.to_string()))?;
        let _guard = filelock::acquire(&dir.join(LOCK_FILE), LOCK_WAIT)
            .map_err(|err| ProgramStoreError::because(err.to_string()))?;
        let mut store = self.load()?;
        mutate(&mut store);
        let wire = WireFile::from_store(&store);
        let mut data = serde_json::to_vec_pretty(&wire)
            .map_err(|err| ProgramStoreError::because(err.to_string()))?;
        data.push(b'\n');
        fileutil::atomic_write_file(&self.path, &data, 0o600)
            .map_err(|err| ProgramStoreError::because(err.to_string()))
    }
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct WireFile {
    #[serde(default)]
    version: i64,
    #[serde(default)]
    approvals: Vec<WireApproval>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireApproval {
    workspace: String,
    kind: String,
    name: String,
    digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    approved_at: Option<String>,
}

impl WireFile {
    fn from_store(store: &ProgramStore) -> Self {
        WireFile {
            version: VERSION,
            approvals: store
                .approvals_snapshot()
                .iter()
                .map(|approval| WireApproval {
                    workspace: approval.workspace.clone(),
                    kind: approval.kind.clone(),
                    name: approval.name.clone(),
                    digest: approval.digest.clone(),
                    approved_at: Some(Utc::now().to_rfc3339()),
                })
                .collect(),
        }
    }

    fn into_store(self) -> ProgramStore {
        let mut store = ProgramStore::new();
        for approval in self.approvals {
            store.insert(
                approval.workspace,
                approval.kind,
                approval.name,
                approval.digest,
            );
        }
        store
    }
}
