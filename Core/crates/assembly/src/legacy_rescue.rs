//! The launch's legacy rescue runners (Go `migrateLegacySources`,
//! `internal/assembly/boot/assembly_reuse.go:67-75`, and the bare `/migrate`
//! `RunLegacyRescue`, `internal/state/migration/migration.go:97-129`).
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
use reasonix_serve::boot::reasonix_config::legacy_keyring::{FnProbe, ProbeOutcome, ProbeStatus};
use reasonix_serve::boot::reasonix_config::rescue::{
    LegacySessionPass, LegacySessionSource, LegacySessionStore, RescueDecline as ReportDecline,
    RescueReport, migrate_legacy_sources_for_root, run_legacy_rescue_for_root,
};
use reasonix_serve::boot::reasonix_config::roots::RootId;
use reasonix_session::seams::{LegacyMigrationRunner, RescueDecline, RescueSummary};

/// The launch's keyring read. The platform owns the per-OS FFI and configuration
/// speaks only the four-state outcome, so the entry that runs a rescue adapts
/// the two (`PATHS-012`: a backend this build does not port answers
/// `Unavailable`, which leaves a key unmarked for the next launch).
fn launch_keyring_probe() -> FnProbe<impl Fn(&str) -> ProbeOutcome + Send + Sync> {
    FnProbe(|key: &str| match reasonix_platform::keyring::probe(key) {
        reasonix_platform::keyring::KeyringState::Found(value) => ProbeOutcome {
            status: ProbeStatus::Found,
            value,
        },
        reasonix_platform::keyring::KeyringState::Absent => ProbeOutcome {
            status: ProbeStatus::Absent,
            value: String::new(),
        },
        reasonix_platform::keyring::KeyringState::Unavailable => ProbeOutcome {
            status: ProbeStatus::Error,
            value: String::new(),
        },
    })
}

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

    /// Records one run and projects the counts the frontend's summary renders.
    /// The decline crosses the crate seam as its own identity because
    /// `reasonix-state` may not reach `reasonix_config::rescue`.
    fn record(&self, report: RescueReport) -> RescueSummary {
        *self.last.lock().expect("legacy rescue report") = Some(report);
        RescueSummary {
            config_migrated: report.config_migrated,
            memory_imported: report.memory_imported,
            sessions_imported: report.sessions_imported,
            warnings: report.warnings(),
            declined: report.declined.map(|cause| match cause {
                ReportDecline::IsolatedHome => RescueDecline::PinnedHome,
                ReportDecline::IsolatedState => RescueDecline::PinnedState,
            }),
        }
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
        Ok(self.record(report).sessions_imported)
    }

    /// All three halves, in the order the reference runs them, through the roots
    /// this launch resolved, with each half announced before the summary.
    fn run_legacy_rescue(&self, notice: &mut dyn FnMut(&str)) -> RescueSummary {
        let report = run_legacy_rescue_for_root(
            &self.binding,
            &launch_keyring_probe(),
            notice,
            &mut |source| self.import(source),
        );
        self.record(report)
    }
}
