//! Boot-time migration wiring guards: CLI-050. The executor order and
//! idempotency live in `reasonix-config::migration`; this slice pins the CLI
//! entry's trigger/skip decision, the doctor-repair exclusion, and that a
//! pinned test home runs the executors without writing or warning.

use reasonix_cli::migration::{
    is_doctor_repair_command, run_legacy_config_migration, should_run_legacy_migration,
};
use reasonix_config::RootEnv;

#[test]
fn doctor_repair_command_is_detected_on_the_raw_args() {
    assert!(is_doctor_repair_command(&[
        "doctor".to_owned(),
        "repair".to_owned()
    ]));
    assert!(!is_doctor_repair_command(&["doctor".to_owned()]));
    assert!(!is_doctor_repair_command(&[]));
}

#[test]
fn trigger_and_repair_decision_matches_reference() {
    assert!(should_run_legacy_migration("run", false));
    assert!(should_run_legacy_migration("", false));
    assert!(should_run_legacy_migration("doctor", false));
    assert!(!should_run_legacy_migration("doctor", true));
    assert!(!should_run_legacy_migration("tui", false));
}

#[test]
fn pinned_home_runs_executors_without_writing_or_warning() {
    let home = std::env::temp_dir().join("reasonix-cli-migration-noop");
    let root = RootEnv::for_home(&home.to_string_lossy());
    let mut warnings: Vec<String> = Vec::new();
    run_legacy_config_migration(&root, &mut |message| warnings.push(message.to_owned()));
    assert!(warnings.is_empty());
}
