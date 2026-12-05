//! Boot-time legacy config migration wiring: CLI-050.
//!
//! Parity: `internal/frontend/cli/cli.go:55-70,182-206`. The migration
//! executors live in `reasonix-config`; this module decides whether the CLI
//! entry runs them before anything reads the config, and routes each failure
//! to a non-fatal warning. The workspace-scoped MCP backfill
//! (`migrateMCPConfigForCLIWorkspace`, cli.go:200-206) runs from the profile
//! build and stays host/assembly-owned.

use reasonix_config::RootEnv;
use reasonix_config::legacy_keyring::{FnProbe, ProbeOutcome, ProbeStatus};
use reasonix_config::migration::migrate_legacy_if_needed_for_root;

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
/// Either failure is reported through `warn` and never aborts the process.
pub fn run_legacy_config_migration(root: &RootEnv, warn: &mut dyn FnMut(&str)) {
    // Schema guard first: data a newer build wrote must not be rewritten by an
    // older one. The verdict carries the user-readable reason verbatim.
    let verdict = reasonix_config::assess_schema(root);
    if let Some(reason) = verdict.read_only_reason() {
        warn(&format!("warning: {}", reason.message()));
        return;
    }

    // Snapshot before any existing migration executor writes. A failed
    // snapshot aborts the import rather than migrating without one.
    let backup = match reasonix_config::backup_before_migration(root) {
        Ok(record) => record,
        Err(error) => {
            warn(&format!(
                "warning: pre-migration backup failed: {error}; skipping migration"
            ));
            return;
        }
    };

    let probe = platform_keyring_probe();
    if let Err(error) = migrate_legacy_if_needed_for_root(root, &probe) {
        warn(&format!("warning: config migration failed: {error}"));
        if let Some(record) = &backup {
            if let Err(rollback) = reasonix_config::restore_backup(record) {
                warn(&format!("warning: rollback failed: {rollback}"));
            }
        }
        return;
    }
    if let Err(error) =
        reasonix_config::apply_user_config_upgrades_on_startup(root, &root.user_config_path())
    {
        warn(&format!("warning: config upgrade failed: {error}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().copied().map(str::to_owned).collect()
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
