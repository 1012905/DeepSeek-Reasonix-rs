//! The persisted workspace grant record (Go `internal/contract/config/
//! project_grants.go`, docs/contracts/config.md §10.18).
//!
//! A grant records what the user already allowed one workspace folder,
//! keyed by the folder's own path fingerprint: it has no digest to bind it,
//! so it must not follow a repository identity a checkout's `.git` could
//! claim. The in-memory shape and rule syntax live in [`crate::workspace_grants`];
//! this slice owns the record file, its lock and the key.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use reasonix_core::{filelock, fileutil};

use crate::paths::clean_path;
use crate::workspace_grants::{ProjectGrant, WorkspaceTrust, validate_allow_rules};

/// The record under the Reasonix home.
pub const FILE_NAME: &str = "project-grants.json";
/// The cross-process lock beside it.
pub const LOCK_FILE: &str = ".project-grants.lock";
/// The schema this build writes.
pub const VERSION: i64 = 1;
/// How long a writer queues for the lock (Go's 5s update bound).
pub const LOCK_WAIT: Duration = Duration::from_secs(5);

/// A record that could not be read or written, or an edit it refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProjectGrantsError {
    /// The record is unavailable and no reason is known.
    #[error("workspace grants unavailable")]
    Unavailable,
    /// The record is unavailable for a stated reason.
    #[error("workspace grants unavailable: {reason}")]
    UnavailableBecause { reason: String },
    /// An allow rule does not match `ToolName` or `ToolName(glob)`.
    #[error("invalid permission rule {rule:?} (want \"ToolName\" or \"ToolName(glob)\")")]
    InvalidRule { rule: String },
}

impl ProjectGrantsError {
    /// Whether the record itself is unreadable or unwritable, as opposed to an
    /// edit the caller asked for and can fix.
    pub fn is_unavailable(&self) -> bool {
        matches!(
            self,
            ProjectGrantsError::Unavailable | ProjectGrantsError::UnavailableBecause { .. }
        )
    }

    fn because(reason: impl Into<String>) -> Self {
        ProjectGrantsError::UnavailableBecause {
            reason: reason.into(),
        }
    }
}

/// Grants persisted in `<Reasonix home>/project-grants.json`. A store built
/// from a blank home holds no path and answers every write as unavailable.
#[derive(Debug, Clone)]
pub struct ProjectGrantStore {
    path: PathBuf,
}

impl ProjectGrantStore {
    /// Opens the record under `home`.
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

    /// The file the grants are written to.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What `root` was granted.
    pub fn grant(&self, root: &str) -> Result<ProjectGrant, ProjectGrantsError> {
        let file = self.load()?;
        Ok(file
            .workspaces
            .get(&path_fingerprint(root))
            .cloned()
            .unwrap_or_default())
    }

    /// Best effort: an unreadable record grants nothing, which costs a prompt
    /// rather than an approval nobody gave.
    pub fn workspace_trust(&self, root: &str) -> WorkspaceTrust {
        self.grant(root)
            .map(|grant| grant.trust)
            .unwrap_or(WorkspaceTrust::Undecided)
    }

    /// Replaces `root`'s grant with what `edit` returns, under the
    /// cross-process lock.
    pub fn update(
        &self,
        root: &str,
        edit: impl FnOnce(ProjectGrant) -> ProjectGrant,
    ) -> Result<(), ProjectGrantsError> {
        let fingerprint = path_fingerprint(root);
        if self.path.as_os_str().is_empty() || fingerprint.is_empty() {
            return Err(ProjectGrantsError::because("no Reasonix home or workspace"));
        }
        let dir = self.path.parent().unwrap_or_else(|| Path::new("."));
        fileutil::mkdir_all_mode(dir, 0o700)
            .map_err(|err| ProjectGrantsError::because(err.to_string()))?;
        let _guard = filelock::acquire(&dir.join(LOCK_FILE), LOCK_WAIT)
            .map_err(|err| ProjectGrantsError::because(err.to_string()))?;
        let mut file = self.load()?;
        let next = edit(
            file.workspaces
                .get(&fingerprint)
                .cloned()
                .unwrap_or_default(),
        );
        validate_allow_rules(&next.allow).map_err(|err| match err {
            crate::workspace_grants::GrantError::InvalidRule { rule } => {
                ProjectGrantsError::InvalidRule { rule }
            }
            other => ProjectGrantsError::because(other.to_string()),
        })?;
        file.workspaces.insert(fingerprint, next);
        file.version = VERSION;
        let mut data = serde_json::to_vec_pretty(&WireFile::from(&file))
            .map_err(|err| ProjectGrantsError::because(err.to_string()))?;
        data.push(b'\n');
        fileutil::atomic_write_file(&self.path, &data, 0o600)
            .map_err(|err| ProjectGrantsError::because(err.to_string()))
    }

    /// Records a trust decision for `root`; undecided forgets it
    /// (workspace_trust.go SetTrust).
    pub fn set_trust(&self, root: &str, trust: WorkspaceTrust) -> Result<(), ProjectGrantsError> {
        self.update(root, |mut grant| {
            grant.trust = trust;
            grant
        })
    }

    fn load(&self) -> Result<GrantFile, ProjectGrantsError> {
        let empty = GrantFile {
            version: VERSION,
            workspaces: BTreeMap::new(),
        };
        if self.path.as_os_str().is_empty() {
            return Ok(empty);
        }
        let data = match std::fs::read(&self.path) {
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(empty),
            Err(err) => return Err(ProjectGrantsError::because(err.to_string())),
        };
        let wire: WireFile = serde_json::from_slice(&data).map_err(|err| {
            ProjectGrantsError::because(format!("{}: {err}", self.path.display()))
        })?;
        Ok(wire.into())
    }
}

#[derive(Debug, Clone, Default)]
struct GrantFile {
    version: i64,
    workspaces: BTreeMap<String, ProjectGrant>,
}

impl From<WireFile> for GrantFile {
    fn from(wire: WireFile) -> Self {
        GrantFile {
            version: wire.version,
            workspaces: wire
                .workspaces
                .into_iter()
                .map(|(key, grant)| (key, ProjectGrant::from(grant)))
                .collect(),
        }
    }
}

impl From<&GrantFile> for WireFile {
    fn from(file: &GrantFile) -> Self {
        WireFile {
            version: file.version,
            workspaces: file
                .workspaces
                .iter()
                .map(|(key, grant)| (key.clone(), WireGrant::from(grant.clone())))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct WireFile {
    #[serde(default)]
    version: i64,
    #[serde(default)]
    workspaces: BTreeMap<String, WireGrant>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct WireGrant {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    allow: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    allow_write: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    trust: String,
}

impl From<WireGrant> for ProjectGrant {
    fn from(wire: WireGrant) -> Self {
        ProjectGrant {
            allow: wire.allow,
            allow_write: wire.allow_write,
            trust: WorkspaceTrust::from_raw(&wire.trust),
        }
    }
}

impl From<ProjectGrant> for WireGrant {
    fn from(grant: ProjectGrant) -> Self {
        WireGrant {
            allow: grant.allow,
            allow_write: grant.allow_write,
            trust: grant.trust.as_str().to_owned(),
        }
    }
}

/// The durable key a folder's grant is filed under (workspaceid.PathFingerprint):
/// the absolute, lexically clean, symlink-resolved path, hashed. Like the Go
/// reader this reads the filesystem rather than asking git, so it costs nothing
/// on a settings render.
pub fn path_fingerprint(path: &str) -> String {
    let path = path.trim();
    if path.is_empty() {
        return String::new();
    }
    let abs = std::path::absolute(path)
        .map(|abs| clean_path(&abs))
        .unwrap_or_else(|_| clean_path(Path::new(path)));
    let resolved = std::fs::canonicalize(&abs)
        .map(strip_verbatim_prefix)
        .unwrap_or(abs);
    let sum = Sha256::digest(resolved.to_string_lossy().as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in sum {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

pub(crate) fn strip_verbatim_prefix(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    if let Ok(stripped) = path.strip_prefix(r"\\?\") {
        return stripped.to_path_buf();
    }
    path
}
