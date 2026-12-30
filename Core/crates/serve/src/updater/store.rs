//! Filesystem install layout behind the updater: staging, the active copy,
//! and the backup kept for rollback.
//!
//! The swap is staged before it is applied: a verified artifact lands in
//! `staging/`, then the active copy moves aside to `backup/` and the staging
//! copy takes its place. A failure after the move begins rolls the backup
//! back; the previous copy is never deleted by a failed update.

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the host shell owns: where the verified copy is swapped in, and how
/// the successor process is started. The default filesystem implementation
/// backs the tests; production wiring injects the real shell boundary.
pub trait InstallSystem: Send + Sync {
    /// The version this launch reports.
    fn current_version(&self) -> String;
    /// The directory unverified downloads land in before verification.
    fn staging_dir(&self) -> PathBuf;
    /// Clears whatever an abandoned download left in staging; no half package
    /// may survive a cancel or a failed attempt.
    fn clean_staging(&self) -> Result<(), StoreError>;
    /// Swaps a verified staged artifact into the active slot, keeping the
    /// previous copy as backup.
    fn swap_in(&self, staged: &Path, new_version: &str) -> Result<(), StoreError>;
    /// Restores the backup copy over the active slot after a failed apply.
    fn rollback(&self) -> Result<(), StoreError>;
    /// Starts the successor process. Returns `NotSupported` when this build has
    /// no shell boundary to relaunch through.
    fn relaunch(&self) -> Result<(), StoreError>;
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("update.disk: {0}")]
    Disk(String),
    #[error("update.installer_failed: {0}")]
    InstallerFailed(String),
    #[error("update.not_supported: {0}")]
    NotSupported(String),
}

impl StoreError {
    /// The wire-stable code the failure carries.
    pub fn code(&self) -> &'static str {
        match self {
            StoreError::Disk(_) => "update.disk",
            StoreError::InstallerFailed(_) => "update.installer_failed",
            StoreError::NotSupported(_) => "update.not_supported",
        }
    }
}

/// On-disk layout: `current/` active, `backup/` previous, `staging/` the
/// download, `version.txt` the active marker.
pub struct FsStore {
    root: PathBuf,
    current_version: String,
}

impl FsStore {
    pub fn new(root: PathBuf, current_version: String) -> Result<Arc<Self>, StoreError> {
        std::fs::create_dir_all(root.join("current"))
            .map_err(|err| StoreError::Disk(format!("current dir: {err}")))?;
        std::fs::create_dir_all(root.join("backup"))
            .map_err(|err| StoreError::Disk(format!("backup dir: {err}")))?;
        std::fs::create_dir_all(root.join("staging"))
            .map_err(|err| StoreError::Disk(format!("staging dir: {err}")))?;
        Ok(Arc::new(Self {
            root,
            current_version,
        }))
    }

    /// Clears whatever an abandoned download left in staging. No half package
    /// may survive a cancel or a failed attempt.
    pub fn clean_staging(&self) -> Result<(), StoreError> {
        let staging = self.root.join("staging");
        if staging.exists() {
            std::fs::remove_dir_all(&staging)
                .map_err(|err| StoreError::Disk(format!("clean staging: {err}")))?;
        }
        std::fs::create_dir_all(&staging)
            .map_err(|err| StoreError::Disk(format!("recreate staging: {err}")))?;
        Ok(())
    }

    fn version_marker(&self) -> PathBuf {
        self.root.join("version.txt")
    }
}

impl InstallSystem for FsStore {
    fn current_version(&self) -> String {
        self.current_version.clone()
    }

    fn staging_dir(&self) -> PathBuf {
        self.root.join("staging")
    }

    fn clean_staging(&self) -> Result<(), StoreError> {
        FsStore::clean_staging(self)
    }

    fn swap_in(&self, staged: &Path, new_version: &str) -> Result<(), StoreError> {
        if !staged.exists() {
            return Err(StoreError::InstallerFailed(
                "staged artifact is missing".to_owned(),
            ));
        }
        let backup = self.root.join("backup");
        let current = self.root.join("current");

        // Move the active copy aside first; if the swap then fails, rollback
        // restores it from backup.
        if current.exists() {
            let _ = std::fs::remove_dir_all(&backup);
            std::fs::rename(&current, &backup)
                .map_err(|err| StoreError::Disk(format!("move current to backup: {err}")))?;
        }
        std::fs::create_dir_all(&current)
            .map_err(|err| StoreError::Disk(format!("recreate current dir: {err}")))?;
        if let Err(err) =
            std::fs::rename(staged, current.join(staged.file_name().unwrap_or_default()))
        {
            // Restore the active copy before reporting the failure.
            let _ = std::fs::rename(&backup, &current);
            return Err(StoreError::Disk(format!("move staged to current: {err}")));
        }
        std::fs::write(self.version_marker(), format!("{new_version}\n"))
            .map_err(|err| StoreError::Disk(format!("write version marker: {err}")))?;
        Ok(())
    }

    fn rollback(&self) -> Result<(), StoreError> {
        let backup = self.root.join("backup");
        let current = self.root.join("current");
        if !backup.exists()
            || backup
                .read_dir()
                .map_err(|err| StoreError::Disk(err.to_string()))?
                .next()
                .is_none()
        {
            return Err(StoreError::NotSupported(
                "no backup copy to restore".to_owned(),
            ));
        }
        let _ = std::fs::remove_dir_all(&current);
        std::fs::rename(&backup, &current)
            .map_err(|err| StoreError::Disk(format!("restore backup: {err}")))?;
        Ok(())
    }

    fn relaunch(&self) -> Result<(), StoreError> {
        // The desktop shell owns the successor process and this kernel has no
        // boundary to start it from; the restart commit folds this refusal into
        // its ready answer, so it records no pending relaunch either.
        Err(StoreError::NotSupported(
            "no relaunch boundary in this build".to_owned(),
        ))
    }
}
