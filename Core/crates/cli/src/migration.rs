//! Boot-time legacy config migration wiring: CLI-050.
//!
//! Parity: `internal/frontend/cli/cli.go:55-70,182-206`. The migration
//! executors live in `reasonix-config`; this module decides whether the CLI
//! entry runs them before anything reads the config, and routes each failure
//! to a non-fatal warning. The workspace-scoped MCP backfill
//! (`migrateMCPConfigForCLIWorkspace`, cli.go:200-206) runs from the profile
//! build and stays host/assembly-owned.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reasonix_config::RootEnv;
use reasonix_config::legacy_keyring::{FnProbe, ProbeOutcome, ProbeStatus};
use reasonix_config::migration::migrate_legacy_if_needed_for_root;
use reasonix_config::rescue::{
    LegacySessionPass, LegacySessionSource, LegacySessionStore, RescueDecline as ReportDecline,
    RescueReport, migrate_legacy_sources_for_root, run_legacy_rescue_for_root,
};
use reasonix_session::hub::HubPaths;
use reasonix_session::seams::{LegacyMigrationRunner, RescueDecline, RescueSummary};

/// Adapts the platform keyring backend to the config probe seam. The platform
/// owns the per-OS FFI; config only speaks the four-state outcome, so this
/// closure is the single place the two sides meet (PATHS-012, CONFIG-020).
fn platform_keyring_probe() -> FnProbe<impl Fn(&str) -> ProbeOutcome + Send + Sync> {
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

/// `isDoctorRepairCommand` (cli.go:167-169): `doctor repair` already owns its
/// legacy config, so the top-level import must not run for it.
pub fn is_doctor_repair_command(args: &[String]) -> bool {
    args.len() > 1 && args[0] == "doctor" && args[1] == "repair"
}

/// Whether the entry runs the legacy migration before the first config read:
/// the trigger set (`env::should_migrate_legacy_config`) minus the
/// doctor-repair exclusion (cli.go:68).
pub fn should_run_legacy_migration(cmd: &str, doctor_repair: bool) -> bool {
    crate::env::should_migrate_legacy_config(cmd) && !doctor_repair
}

/// Runs the two startup executors in reference order: the v1-era import first,
/// then the shipped-config upgrade ladder (cli.go:191-198). A schema-newer
/// root stays read-only and skips every write; otherwise a pre-migration
/// snapshot is taken before the import, and a failed import rolls back from it.
/// Either failure is reported through `say` and never aborts the process; a
/// completed import's notice (`MigrationResult::Notice`) travels the same way,
/// because it is the only place the user learns what moved.
pub fn run_legacy_config_migration(root: &RootEnv, say: &mut dyn FnMut(&str)) {
    // Schema guard first: data a newer build wrote must not be rewritten by an
    // older one. The verdict carries the user-readable reason verbatim.
    let verdict = reasonix_config::assess_schema(root);
    if let Some(reason) = verdict.read_only_reason() {
        say(&format!("warning: {}", reason.message()));
        return;
    }

    // Snapshot before any existing migration executor writes. A failed
    // snapshot aborts the import rather than migrating without one.
    let backup = match reasonix_config::backup_before_migration(root) {
        Ok(record) => record,
        Err(error) => {
            say(&format!(
                "warning: pre-migration backup failed: {error}; skipping migration"
            ));
            return;
        }
    };

    let probe = platform_keyring_probe();
    match migrate_legacy_if_needed_for_root(root, &probe) {
        Ok(Some(result)) => say(&result.notice()),
        Ok(None) => {}
        Err(error) => {
            say(&format!("warning: config migration failed: {error}"));
            if let Some(record) = &backup
                && let Err(rollback) = reasonix_config::restore_backup(record)
            {
                say(&format!("warning: rollback failed: {rollback}"));
            }
            return;
        }
    }
    if let Err(error) =
        reasonix_config::apply_user_config_upgrades_on_startup(root, &root.user_config_path())
    {
        say(&format!("warning: config upgrade failed: {error}"));
    }
}

/// The run entry's legacy rescue producer (`PATHS-017`).
///
/// The launch binds the same trait from `reasonix-assembly`, which the CLI may
/// not link (xtask `deps`, ADR-0001), so this entry composes the producer from
/// the halves' owners: `reasonix-config` decides the roots and the counting, and
/// the transcript pass runs through the session store the serve crate re-exports.
/// The renderer stays the one `RescueSummary::summary` the slash arm and the
/// HTTP route already emit.
pub struct RescueRunner {
    binding: RootEnv,
    state_root: PathBuf,
}

impl RescueRunner {
    /// The producer for the roots a run resolves and the state root its hub
    /// reads, so a rescue lands where this process's store looks.
    pub fn for_run(binding: &RootEnv, paths: &HubPaths) -> Arc<Self> {
        Arc::new(Self {
            binding: binding.clone(),
            state_root: paths.state_root.clone(),
        })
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

/// Projects the report's counts onto the shape the summary renders. The decline
/// crosses as the summary's own identity because `reasonix-state` may not reach
/// this crate's `rescue` module.
fn summary(report: &RescueReport) -> RescueSummary {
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

impl LegacyMigrationRunner for RescueRunner {
    fn migrate_legacy_sessions(&self) -> Result<usize, String> {
        let report =
            migrate_legacy_sources_for_root(&self.binding, &mut |source| self.import(source));
        Ok(report.sessions_imported)
    }

    fn run_legacy_rescue(&self, notice: &mut dyn FnMut(&str)) -> RescueSummary {
        let report = run_legacy_rescue_for_root(
            &self.binding,
            &platform_keyring_probe(),
            notice,
            &mut |source| self.import(source),
        );
        summary(&report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().copied().map(str::to_owned).collect()
    }

    /// A temp-root binding: home, config and cache all stay under one
    /// disposable directory, so the import never touches the real profile.
    fn scratch() -> (RootEnv, tempfile::TempDir, std::path::PathBuf) {
        use reasonix_config::paths::DirEnv;
        use std::collections::BTreeMap;
        use std::path::PathBuf;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let config = tmp.path().join("config");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let mut vars = BTreeMap::new();
        #[cfg(windows)]
        {
            vars.insert(
                "USERPROFILE".to_owned(),
                home.to_string_lossy().into_owned(),
            );
            vars.insert("APPDATA".to_owned(), config.to_string_lossy().into_owned());
            vars.insert(
                "LOCALAPPDATA".to_owned(),
                config.join("cache").to_string_lossy().into_owned(),
            );
            vars.insert(
                "REASONIX_RS_STATE_HOME".to_owned(),
                tmp.path().join("state").to_string_lossy().into_owned(),
            );
        }
        #[cfg(not(windows))]
        {
            vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
            vars.insert(
                "XDG_CONFIG_HOME".to_owned(),
                config.to_string_lossy().into_owned(),
            );
            vars.insert(
                "XDG_CACHE_HOME".to_owned(),
                config.join("cache").to_string_lossy().into_owned(),
            );
            vars.insert(
                "REASONIX_RS_STATE_HOME".to_owned(),
                tmp.path().join("state").to_string_lossy().into_owned(),
            );
        }
        let binding = RootEnv {
            env: DirEnv::with_vars(vars, home.clone()),
            stated_home: PathBuf::new(),
            configured: Vec::new(),
        };
        (binding, tmp, home)
    }

    #[test]
    fn a_completed_import_reaches_the_callback_as_its_notice() {
        let (binding, _tmp, home) = scratch();
        std::fs::create_dir_all(home.join(".reasonix")).unwrap();
        std::fs::write(
            home.join(".reasonix").join("reasonix.toml"),
            "config_version = 5\ndefault_model = \"deepseek-flash\"\n",
        )
        .unwrap();

        let mut lines = Vec::new();
        run_legacy_config_migration(&binding, &mut |line| lines.push(line.to_owned()));

        assert!(
            lines
                .iter()
                .any(|line| line.contains("migrated your previous configuration")),
            "the user learns what moved: {lines:?}"
        );
        assert!(binding.user_config_path().exists());
    }

    #[test]
    fn a_future_schema_version_is_a_warning_and_writes_nothing() {
        let (binding, _tmp, home) = scratch();
        std::fs::create_dir_all(home.join(".reasonix")).unwrap();
        std::fs::write(
            home.join(".reasonix").join("reasonix.toml"),
            "config_version = 13\ndefault_model = \"deepseek-flash\"\n",
        )
        .unwrap();

        let mut lines = Vec::new();
        run_legacy_config_migration(&binding, &mut |line| lines.push(line.to_owned()));

        assert!(
            lines.iter().any(|line| line.contains("config version 13")),
            "{lines:?}"
        );
        assert!(
            !binding.user_config_path().exists(),
            "a newer line's file is never imported"
        );
    }

    #[test]
    fn doctor_repair_is_the_only_excluded_doctor_form() {
        assert!(is_doctor_repair_command(&args(&["doctor", "repair"])));
        assert!(!is_doctor_repair_command(&args(&["doctor"])));
        assert!(!is_doctor_repair_command(&args(&["doctor", "status"])));
        assert!(!is_doctor_repair_command(&[]));
    }

    #[test]
    fn doctor_repair_suppresses_the_trigger_set() {
        assert!(should_run_legacy_migration("doctor", false));
        assert!(!should_run_legacy_migration("doctor", true));
        assert!(should_run_legacy_migration("run", false));
        assert!(!should_run_legacy_migration("tui", false));
        assert!(!should_run_legacy_migration("", true));
    }
}
