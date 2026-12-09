//! Post-flight cleanup: backup retention gate and run-artifact removal.
//!
//! The backup is deleted only when every precondition holds: the target
//! launched and passed its health check, the import reported zero failures
//! with matching record counts, and the backup tree still verifies against
//! its manifest. Anything short of that keeps the backup and records why.
//! Only the backup directory created by this run is ever removed; other
//! `backup-*` directories the user saved are untouched.

use std::path::PathBuf;

use crate::backup::BackupOutcome;
use crate::import::ImportGate;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HealthState {
    /// Target process came up and stayed up past the grace period.
    Launched,
    /// Target failed to start or exited non-zero.
    Failed,
    /// Health check was not performed (dry-run, flag, or platform stub).
    Skipped,
}

/// Why the backup was retained, when it was not deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RetainReason {
    /// User asked to keep the backup (`--keep-backup`).
    KeepBackupFlag,
    /// Target health check did not pass.
    TargetNotHealthy,
    /// Import reported failed records or a count mismatch.
    ImportNotClean,
    /// Backup integrity re-check failed.
    BackupIncomplete,
    /// Import was skipped by flag, so the deletion gate cannot be satisfied.
    ImportSkipped,
}

impl RetainReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            RetainReason::KeepBackupFlag => "kept by --keep-backup",
            RetainReason::TargetNotHealthy => "target app did not pass the health check",
            RetainReason::ImportNotClean => "import reported failures or a count mismatch",
            RetainReason::BackupIncomplete => "backup integrity check failed",
            RetainReason::ImportSkipped => "import skipped by --no-import",
        }
    }
}

/// Whether the run's backup may be deleted, and the retain reason otherwise.
pub fn deletion_decision(
    keep_backup: bool,
    health: HealthState,
    import_gate: ImportGate,
    backup_integrity_ok: bool,
) -> Result<(), RetainReason> {
    if keep_backup {
        return Err(RetainReason::KeepBackupFlag);
    }
    if health != HealthState::Launched {
        return Err(RetainReason::TargetNotHealthy);
    }
    if import_gate != ImportGate::Pass {
        return Err(RetainReason::ImportNotClean);
    }
    if !backup_integrity_ok {
        return Err(RetainReason::BackupIncomplete);
    }
    Ok(())
}

/// Removes this run's backup directory and returns the bytes reclaimed.
///
/// The path is the exact directory created by this run; sibling backups are
/// not enumerated or touched.
pub fn delete_backup(outcome: &BackupOutcome) -> std::io::Result<u64> {
    let freed = dir_size(&outcome.root);
    std::fs::remove_dir_all(&outcome.root)?;
    Ok(freed)
}

fn dir_size(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    if let Ok(iter) = std::fs::read_dir(path) {
        for entry in iter.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let next = entry.path();
            if file_type.is_dir() {
                total += dir_size(&next);
            } else if let Ok(meta) = entry.metadata() {
                total += meta.len();
            }
        }
    }
    total
}

/// Removes residual legacy install directories left behind after uninstall.
/// Only directories under the programs root that match the legacy product
/// name are considered; the target directory and unrelated apps stay.
pub fn remove_legacy_residuals(programs_dir: &std::path::Path) -> Vec<PathBuf> {
    let Ok(iter) = std::fs::read_dir(programs_dir) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in iter.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name == crate::target::LEGACY_PRODUCT_NAME {
            let _ = std::fs::remove_dir_all(entry.path());
            removed.push(entry.path());
        }
    }
    removed
}
