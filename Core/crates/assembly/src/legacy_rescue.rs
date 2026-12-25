//! The production legacy migration runner (Go `migrateLegacySources`,
//! `internal/assembly/boot/assembly_reuse.go:67-75`).
//!
//! The seam is declared in `reasonix_session::seams` and the hub installs it on
//! every controller it opens; the boot lane calls it once before a runtime
//! exists. Configuration — which roots a rescue reads, the memory pass, and
//! whether a redirected profile declines — belongs to `reasonix_config`, and
//! the transcript pass belongs to the session store; this module is where the
//! two meet, and it keeps what the last run moved so a read can answer whether
//! a rescue ran instead of reporting a silent zero.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use reasonix_serve::boot::reasonix_config::RootEnv;
use reasonix_serve::boot::reasonix_config::rescue::{
    LegacySessionPass, LegacySessionSource, LegacySessionStore, RescueReport,
    migrate_legacy_sources_for_root,
};
use reasonix_serve::boot::reasonix_config::roots::RootId;
use reasonix_session::seams::LegacyMigrationRunner;

/// The launch's bound runner: the roots it reads and the last report it answered.
pub struct LegacyRescue {
    binding: RootEnv,
    state_root: PathBuf,
    last: Mutex<Option<RescueReport>>,
}

impl LegacyRescue {
    /// The runner for the roots this process resolves, so a rescue reads the
    /// same profile the hub's store opens.
    pub fn for_launch() -> Self {
        let binding = RootEnv::process();
        let state_root = binding.dir(RootId::State);
        Self {
            binding,
            state_root,
            last: Mutex::new(None),
        }
    }

    /// What the last run counted; `None` before the first call, which is the
    /// difference between a rescue that has not run and one that moved nothing.
    pub fn report(&self) -> Option<RescueReport> {
        *self.last.lock().expect("legacy rescue report")
    }

    /// One legacy session root through the store pass that understands it.
    fn import(&self, source: &LegacySessionSource) -> Result<LegacySessionPass, String> {
        let project_dir = |dir: &Path| -> Option<PathBuf> {
            reasonix_session::paths::project_session_dir(&self.state_root, &dir.to_string_lossy())
        };
        let imported = match source.store {
            LegacySessionStore::Home => reasonix_serve::boot::migrate_legacy_sessions(
                &source.dir,
                &source.dest,
                Some(&project_dir),
            ),
            LegacySessionStore::ConfigDir => {
                reasonix_serve::boot::migrate_legacy_sessions_from_config_dir(
                    &source.dir,
                    &source.dest,
                    Some(&project_dir),
                )
            }
        };
        imported
            .map(|count| LegacySessionPass {
                imported: count,
                skipped: 0,
            })
            .map_err(|error| error.to_string())
    }
}

impl LegacyMigrationRunner for LegacyRescue {
    /// The boot halves: memory, then sessions. The config import is the CLI
    /// entry's, and the slash rescue's; the trait counts sessions because that
    /// is all its signature carries.
    fn migrate_legacy_sessions(&self) -> Result<usize, String> {
        let report =
            migrate_legacy_sources_for_root(&self.binding, &mut |source| self.import(source));
        let sessions = report.sessions_imported;
        *self.last.lock().expect("legacy rescue report") = Some(report);
        Ok(sessions)
    }
}
