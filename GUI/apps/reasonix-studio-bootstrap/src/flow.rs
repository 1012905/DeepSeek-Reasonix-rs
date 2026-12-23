//! Bootstrap orchestration: detect → back up → uninstall → install → import →
//! launch → verify → clean up.
//!
//! The order is fixed. Every failure stops before the next destructive step,
//! and the backup is retained unless the deletion gate passes outright.

use std::path::{Path, PathBuf};

use chrono::Utc;

use crate::args::Args;
use crate::backup::{BackupOutcome, create_backup, planned_backup_root, verify_against_manifest};
use crate::cleanup::{
    HealthState, RetainReason, delete_backup, deletion_decision, remove_legacy_residuals,
};
use crate::confirm::{ConfirmPrompt, RealPrompt, needs_confirmation};
use crate::detect::{InstallEntry, ProductKind, RegistrySource, WindowsRegistry, scan};
use crate::env::BootEnv;
use crate::import::{ImportGate, ImportSummary, resolve_cli, run_import_sources};
use crate::install::{self, locate_installer, run_installer, target_install_dir};
use crate::launch::{HealthProbe, RealProbe};
use crate::registry;
use crate::uninstall::{CommandRunner, RealRunner, uninstall_entry};
use crate::upgrade_log::{UpgradeRecord, append_record};

/// Target version this bootstrap migrates onto.
const TARGET_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Pipeline stage a failure stopped at. The full set names the fixed order;
/// only destructive stages surface typed failures today.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Stage {
    Detect,
    Confirm,
    Backup,
    Uninstall,
    Install,
    Import,
    Health,
    Cleanup,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowReport {
    pub detected: Vec<String>,
    pub backup_root: Option<PathBuf>,
    pub removed: Vec<String>,
    pub import: Option<ImportSummary>,
    pub health: HealthState,
    pub backup_deleted: bool,
    pub freed_bytes: u64,
    pub keep_reason: Option<String>,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlowFailure {
    pub stage: Stage,
    pub message: String,
    pub backup_root: Option<PathBuf>,
}

#[derive(Debug)]
pub enum FlowOutcome {
    Success(FlowReport),
    Failed(FlowFailure),
}

pub fn run(args: &Args, env: &BootEnv) -> FlowOutcome {
    run_with_runner(
        args,
        env,
        &WindowsRegistry,
        &RealRunner,
        &RealProbe,
        &RealPrompt,
    )
}

pub fn run_with_runner(
    args: &Args,
    env: &BootEnv,
    registry: &dyn RegistrySource,
    runner: &dyn CommandRunner,
    probe: &dyn HealthProbe,
    prompter: &dyn ConfirmPrompt,
) -> FlowOutcome {
    let entries = scan(registry, &env.programs_dir);

    // Pin this migration's data root for every child (the CLI importer and the
    // target shell), so imported records land in `.reasonix-rs` even when the
    // ambient profile would otherwise resolve the Windows roaming default.
    let child_env: Vec<(String, String)> = vec![(
        "REASONIX_RS_HOME".to_string(),
        env.data_root.to_string_lossy().into_owned(),
    )];

    let legacy: Vec<&InstallEntry> = entries
        .iter()
        .filter(|e| e.kind == ProductKind::OursLegacy)
        .collect();
    let upstream: Vec<&InstallEntry> = entries
        .iter()
        .filter(|e| e.kind == ProductKind::Upstream)
        .collect();
    let detected: Vec<String> = entries
        .iter()
        .filter(|e| {
            e.row
                .display_name
                .contains(crate::target::LEGACY_PRODUCT_NAME)
        })
        .map(|e| format!("{} {}", e.row.display_name, e.row.display_version))
        .collect();

    // Confirmation gate runs before any directory or registry change. In an
    // interactive TTY, without `--yes`, a cancel exits 6 with zero side effects.
    let legacy_desc = legacy
        .iter()
        .map(|e| {
            e.row
                .install_location
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| e.row.display_name.clone())
        })
        .collect::<Vec<_>>()
        .join(", ");
    if needs_confirmation(args.yes, args.keep_old, !legacy.is_empty()) {
        let planned = planned_backup_root(env);
        if !prompter.proceed(&legacy_desc, &planned) {
            return FlowOutcome::Failed(FlowFailure {
                stage: Stage::Confirm,
                message: "cancelled by user".to_string(),
                backup_root: None,
            });
        }
    }

    let backup = match create_backup(env) {
        Ok(backup) => backup,
        Err(err) => {
            return FlowOutcome::Failed(FlowFailure {
                stage: Stage::Backup,
                message: err.to_string(),
                backup_root: None,
            });
        }
    };

    if args.dry_run {
        return FlowOutcome::Success(FlowReport {
            detected,
            backup_root: Some(backup.root.clone()),
            removed: Vec::new(),
            import: None,
            health: HealthState::Skipped,
            backup_deleted: false,
            freed_bytes: 0,
            keep_reason: Some("dry-run: backup retained for inspection".to_string()),
            warnings: vec![
                "dry-run stopped before uninstall, install, import, or launch".to_string(),
            ],
        });
    }

    // Step 3: silent removal of legacy installs the bootstrap owns.
    if !args.keep_old {
        let mut selected: Vec<&InstallEntry> = legacy.clone();
        if args.remove_upstream {
            selected.extend(upstream);
        }
        for entry in selected {
            if let Err(err) = uninstall_entry(entry, runner, &child_env) {
                return FlowOutcome::Failed(FlowFailure {
                    stage: Stage::Uninstall,
                    message: format!(
                        "{err}. Please uninstall {} manually and retry; do not install over a half-removed old product.",
                        entry.row.display_name
                    ),
                    backup_root: Some(backup.root.clone()),
                });
            }
        }
        remove_legacy_residuals(&env.programs_dir);
    }

    // Step 4: install the Rust target.
    let mut warnings = Vec::new();
    let target_dir = match install_target(args, env, runner, &entries, &backup.root, &mut warnings)
    {
        Ok(dir) => dir,
        Err(failure) => return FlowOutcome::Failed(failure),
    };

    // Step 5: import sessions and config before first launch.
    let (import, import_gate) = import_sources(
        args,
        &target_dir,
        &backup,
        &child_env,
        runner,
        &mut warnings,
    );

    // Step 6: launch the target and run the health check.
    let health = check_health(args, &target_dir, probe, &mut warnings);

    let cleanup = cleanup_backup(args, &backup, health, import_gate, &mut warnings);

    let old_versions: Vec<String> = legacy
        .iter()
        .map(|e| format!("{} {}", e.row.display_name, e.row.display_version))
        .collect();
    let record = UpgradeRecord {
        timestamp: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        old_versions,
        new_version: TARGET_VERSION.to_string(),
        imported: import.as_ref().map(|s| s.imported).unwrap_or(0),
        backup_path: backup.root.display().to_string(),
        freed_bytes: cleanup.freed_bytes,
        backup_deleted: cleanup.backup_deleted,
        keep_reason: cleanup.keep_reason.clone(),
    };
    if let Err(err) = append_record(&env.data_root.join("upgrade.log"), &record) {
        warnings.push(format!("upgrade log write failed: {err}"));
    }

    FlowOutcome::Success(FlowReport {
        detected,
        backup_root: Some(backup.root),
        removed: legacy.iter().map(|e| e.row.display_name.clone()).collect(),
        import,
        health,
        backup_deleted: cleanup.backup_deleted,
        freed_bytes: cleanup.freed_bytes,
        keep_reason: cleanup.keep_reason,
        warnings,
    })
}

/// Step 4: refuse a newer or unsafe target, install, then verify the bundle the
/// installer left. Every guard carries the backup root so a failure stays revertible.
fn install_target(
    args: &Args,
    env: &BootEnv,
    runner: &dyn CommandRunner,
    entries: &[InstallEntry],
    backup_root: &Path,
    warnings: &mut Vec<String>,
) -> Result<PathBuf, FlowFailure> {
    let target_dir = target_install_dir(env);

    // Downgrade guard (B-05): an existing newer target must not be overwritten
    // by an older installer. The bootstrap only migrates the legacy line onto
    // the current target; rolling back to an older target is refused here.
    if let Some(row) = entries
        .iter()
        .find(|e| e.kind == ProductKind::OursTarget)
        .map(|e| &e.row)
        && crate::detect::version_is_newer(&row.display_version, TARGET_VERSION)
    {
        return Err(FlowFailure {
            stage: Stage::Install,
            message: format!(
                "refusing downgrade: installed {} ({}) is newer than this installer ({}); \
                 uninstall the newer version manually before installing an older one",
                row.display_name, row.display_version, TARGET_VERSION
            ),
            backup_root: Some(backup_root.to_path_buf()),
        });
    }

    // The installer must not land on a drive root or an empty location; those
    // accept the silent install and leave an empty tree (C-02).
    if let Err(err) = install::validate_target_dir(&target_dir) {
        return Err(FlowFailure {
            stage: Stage::Install,
            message: err.to_string(),
            backup_root: Some(backup_root.to_path_buf()),
        });
    }

    // A non-writable target (e.g. `C:\Program Files` without elevation) must
    // fail visibly before the installer writes any uninstall row or shortcut;
    // otherwise it leaves an orphaned registry entry over an empty tree
    // (R3-B-06).
    if let Err(err) = install::probe_writable(&target_dir) {
        return Err(FlowFailure {
            stage: Stage::Install,
            message: err.to_string(),
            backup_root: Some(backup_root.to_path_buf()),
        });
    }

    // A persisted install-directory key whose directory is gone or incomplete
    // is stale: do not let the installer revive it (C-05). Clear it before the
    // install resolves its own default, and record the cleanup as a warning.
    if let Some(persisted) = registry::persisted_install_dir() {
        let stale = !persisted.join(crate::target::TARGET_APP_EXE_NAME).exists();
        if stale {
            if let Err(detail) = registry::clear_target_install_state() {
                warnings.push(format!(
                    "stale persisted install directory {persisted:?} could not be cleared: {detail}"
                ));
            } else {
                warnings.push(format!(
                    "ignored stale persisted install directory {persisted:?}; reinstalling to the default location"
                ));
            }
        }
    }

    let bootstrap_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let installer = match locate_installer(args.installer.as_deref(), &bootstrap_dir) {
        Ok(path) => path,
        Err(err) => {
            return Err(FlowFailure {
                stage: Stage::Install,
                message: err.to_string(),
                backup_root: Some(backup_root.to_path_buf()),
            });
        }
    };
    if let Err(err) = run_installer(&installer, env, runner) {
        return Err(FlowFailure {
            stage: Stage::Install,
            message: err.to_string(),
            backup_root: Some(backup_root.to_path_buf()),
        });
    }

    let target_dir = target_install_dir(env);

    // The installer remembers its chosen directory in a state key an uninstall
    // can leave behind; clear it so a later reinstall resolves to the default
    // rather than reviving a deleted custom path (C-05).
    if let Err(detail) = registry::clear_target_install_state() {
        warnings.push(format!(
            "could not clear the persisted install-directory state: {detail}"
        ));
    }
    // A dropped sidecar or app binary is a hard failure: the install did not
    // leave a complete bundle, so stop before import or launch and name the
    // missing files instead of exiting 0 over a partial tree (C-01).
    let missing = install::missing_critical_files(&target_dir);
    if !missing.is_empty() {
        return Err(FlowFailure {
            stage: Stage::Install,
            message: format!(
                "critical packaged files missing after install: {}",
                missing.join("; ")
            ),
            backup_root: Some(backup_root.to_path_buf()),
        });
    }
    for long in install::audit_long_paths(&target_dir) {
        warnings.push(format!(
            "install path reaches the Windows path-length limit: {}",
            long.display()
        ));
    }
    Ok(target_dir)
}

/// Step 5: run the importer over every backed-up source label and return both
/// the summary and the gate verdict the cleanup step is held to.
fn import_sources(
    args: &Args,
    target_dir: &Path,
    backup: &BackupOutcome,
    child_env: &[(String, String)],
    runner: &dyn CommandRunner,
    warnings: &mut Vec<String>,
) -> (Option<ImportSummary>, ImportGate) {
    let import: Option<ImportSummary>;
    let import_gate: ImportGate;
    if args.no_import {
        import = None;
        import_gate = ImportGate::CountMismatch;
    } else {
        match resolve_cli(target_dir) {
            Some(cli) => {
                let labels: Vec<String> = backup
                    .manifest
                    .sources
                    .iter()
                    .map(|source| source.label.clone())
                    .collect();
                match run_import_sources(
                    &cli,
                    &backup.root,
                    &labels,
                    args.dry_run,
                    child_env,
                    runner,
                ) {
                    Ok(summary) => {
                        import_gate = crate::import::gate(&summary, backup.manifest.total_files);
                        import = Some(summary);
                    }
                    Err(err) => {
                        warnings.push(format!("import failed: {err}"));
                        import = None;
                        import_gate = ImportGate::FailedRecords;
                    }
                }
            }
            None => {
                warnings.push("reasonix-rs CLI not found; import was not run".to_string());
                import = None;
                import_gate = ImportGate::CountMismatch;
            }
        }
    }
    (import, import_gate)
}

/// Step 6: a target that was never launched has no health to report, so the
/// probe's own error is read as a failure rather than skipped.
fn check_health(
    args: &Args,
    target_dir: &Path,
    probe: &dyn HealthProbe,
    warnings: &mut Vec<String>,
) -> HealthState {
    if args.no_launch {
        warnings.push("launch skipped by --no-launch; health check not performed".to_string());
        return HealthState::Failed;
    }
    let app_exe = target_dir.join(crate::target::TARGET_APP_EXE_NAME);
    match probe.check(&app_exe) {
        Ok(state) => state,
        Err(err) => {
            warnings.push(format!("health check error: {err}"));
            HealthState::Failed
        }
    }
}

/// What the cleanup step settled, as one state: the tree is either reclaimed or
/// retained for a named reason.
struct Cleanup {
    backup_deleted: bool,
    freed_bytes: u64,
    keep_reason: Option<String>,
}

/// Cleanup gate: integrity, health, and import must all hold; a removal that
/// fails partway keeps the tree and reports it as incomplete.
fn cleanup_backup(
    args: &Args,
    backup: &BackupOutcome,
    health: HealthState,
    import_gate: ImportGate,
    warnings: &mut Vec<String>,
) -> Cleanup {
    let integrity_ok = verify_against_manifest(&backup.root).is_ok();
    let retain_override = if args.no_import {
        Some(RetainReason::ImportSkipped)
    } else {
        None
    };
    let decision = match retain_override {
        Some(reason) => Err(reason),
        None => deletion_decision(args.keep_backup, health, import_gate, integrity_ok),
    };

    let mut backup_deleted = false;
    let mut freed_bytes = 0u64;
    let keep_reason: Option<String> = match decision {
        Ok(()) => match delete_backup(backup) {
            Ok(freed) => {
                freed_bytes = freed;
                backup_deleted = true;
                None
            }
            Err(err) => {
                warnings.push(format!("backup removal failed: {err}"));
                Some(RetainReason::BackupIncomplete.as_str().to_string())
            }
        },
        Err(reason) => Some(reason.as_str().to_string()),
    };
    Cleanup {
        backup_deleted,
        freed_bytes,
        keep_reason,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cleanup::HealthState;
    use crate::confirm::ConfirmPrompt;
    use crate::detect::RegRow;
    use crate::install::target_install_dir;
    use crate::launch::HealthError;
    use crate::target::{CLI_BIN, TARGET_APP_EXE_NAME};
    use crate::uninstall::{CommandOutput, CommandRunner};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct EmptyRegistry;

    impl RegistrySource for EmptyRegistry {
        fn rows(&self) -> Vec<RegRow> {
            Vec::new()
        }
    }

    struct LegacyRegistry(PathBuf);

    impl RegistrySource for LegacyRegistry {
        fn rows(&self) -> Vec<RegRow> {
            vec![RegRow {
                display_name: "Reasonix Studio".to_string(),
                display_version: "0.3.0".to_string(),
                publisher: String::new(),
                install_location: Some(self.0.parent().unwrap().to_path_buf()),
                uninstall_string: Some(format!("\"{}\" /S", self.0.display())),
            }]
        }
    }

    struct AlwaysPrompt(bool);

    impl ConfirmPrompt for AlwaysPrompt {
        fn proceed(&self, _legacy: &str, _backup: &Path) -> bool {
            self.0
        }
    }

    struct PanicPrompt {
        called: AtomicBool,
    }

    impl PanicPrompt {
        fn new() -> Self {
            Self {
                called: AtomicBool::new(false),
            }
        }
    }

    impl ConfirmPrompt for PanicPrompt {
        fn proceed(&self, _legacy: &str, _backup: &Path) -> bool {
            self.called.store(true, Ordering::SeqCst);
            panic!("prompt must not be consulted when --yes is set");
        }
    }

    struct ScriptedRunner {
        import_stdout: String,
        import_code: i32,
        cleanup_dir: Option<PathBuf>,
    }

    impl CommandRunner for ScriptedRunner {
        fn run(
            &self,
            program: &str,
            _args: &[String],
            _env: &[(String, String)],
        ) -> Result<CommandOutput, String> {
            if program.contains("uninstall")
                && let Some(dir) = &self.cleanup_dir
            {
                let _ = std::fs::remove_dir_all(dir);
            }
            if program.contains(CLI_BIN) {
                Ok(CommandOutput {
                    code: self.import_code,
                    stdout: self.import_stdout.clone(),
                    stderr: String::new(),
                })
            } else {
                Ok(CommandOutput {
                    code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }
        }
    }

    struct StaticProbe(HealthState);

    impl HealthProbe for StaticProbe {
        fn check(&self, _exe: &std::path::Path) -> Result<HealthState, HealthError> {
            Ok(self.0)
        }
    }

    struct FailingProbe;

    impl HealthProbe for FailingProbe {
        fn check(&self, _exe: &std::path::Path) -> Result<HealthState, HealthError> {
            Err(HealthError {
                detail: "probe unreachable".to_string(),
            })
        }
    }

    fn env_for(home: &std::path::Path) -> BootEnv {
        BootEnv::new(
            home.to_path_buf(),
            home.join("AppData").join("Roaming"),
            home.join("AppData").join("Local"),
        )
    }

    fn stage_source_and_target(env: &BootEnv, installer: &Path) -> std::path::PathBuf {
        // One legacy session file to back up and import.
        std::fs::create_dir_all(env.home.join(".reasonix").join("sessions")).unwrap();
        std::fs::write(
            env.home.join(".reasonix").join("sessions").join("s1.json"),
            b"{}",
        )
        .unwrap();

        // Dummy installer and a planted target tree the installer step verifies.
        std::fs::write(installer, b"setup").unwrap();
        let target = target_install_dir(env);
        std::fs::create_dir_all(target.join("bin")).unwrap();
        std::fs::create_dir_all(target.join("page")).unwrap();
        std::fs::write(target.join("page").join("index.html"), b"<!doctype html>").unwrap();
        std::fs::write(target.join("bin").join(format!("{CLI_BIN}.exe")), b"cli").unwrap();
        std::fs::write(target.join("bin").join(crate::target::HOST_BIN), b"host").unwrap();
        std::fs::write(target.join(TARGET_APP_EXE_NAME), b"app").unwrap();
        target
    }

    fn args_for(installer: &Path, keep_backup: bool, no_import: bool) -> Args {
        Args {
            installer: Some(installer.to_path_buf()),
            keep_backup,
            no_import,
            ..Default::default()
        }
    }

    fn log_content(env: &BootEnv) -> String {
        std::fs::read_to_string(env.data_root.join("upgrade.log")).expect("upgrade.log written")
    }

    #[test]
    fn success_path_deletes_backup_and_logs_the_reclaim() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let home = tmp.path().join("home");
        let env = env_for(&home);
        let installer = tmp.path().join("setup.exe");
        stage_source_and_target(&env, &installer);

        let runner = ScriptedRunner {
            import_stdout: "imported: 1\nskipped: 0\nfailed: 0\nsessions: 1\n".to_string(),
            import_code: 0,
            cleanup_dir: None,
        };
        let probe = StaticProbe(HealthState::Launched);
        let args = args_for(&installer, false, false);

        let report = match run_with_runner(
            &args,
            &env,
            &EmptyRegistry,
            &runner,
            &probe,
            &AlwaysPrompt(true),
        ) {
            FlowOutcome::Success(report) => report,
            other => panic!("expected success, got {other:?}"),
        };

        assert!(report.backup_deleted);
        let backup = report.backup_root.expect("backup path reported");
        assert!(!backup.exists(), "success-path backup was removed");
        assert!(report.freed_bytes > 0);

        let log = log_content(&env);
        assert!(log.contains("\"backup_deleted\": true"));
        assert!(
            log.contains(
                backup
                    .file_name()
                    .expect("backup has a name")
                    .to_string_lossy()
                    .as_ref()
            )
        );
        assert!(log.contains("\"imported\": 1"));
        // The log never carries session bodies.
        assert!(!log.contains("s1.json"));
    }

    #[test]
    fn import_failure_keeps_backup_and_records_the_reason() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let home = tmp.path().join("home");
        let env = env_for(&home);
        let installer = tmp.path().join("setup.exe");
        stage_source_and_target(&env, &installer);

        let runner = ScriptedRunner {
            import_stdout: "imported: 0\nskipped: 0\nfailed: 1\nsessions: 1\n".to_string(),
            import_code: 0,
            cleanup_dir: None,
        };
        let probe = StaticProbe(HealthState::Launched);
        let args = args_for(&installer, false, false);

        let report = match run_with_runner(
            &args,
            &env,
            &EmptyRegistry,
            &runner,
            &probe,
            &AlwaysPrompt(true),
        ) {
            FlowOutcome::Success(report) => report,
            other => panic!("expected success report, got {other:?}"),
        };

        assert!(!report.backup_deleted);
        let backup = report.backup_root.expect("backup path reported");
        assert!(backup.exists(), "failed import keeps the backup");
        assert!(
            backup.join("backup-manifest.json").exists(),
            "backup readable"
        );
        assert!(report.keep_reason.is_some());

        let log = log_content(&env);
        assert!(log.contains("\"backup_deleted\": false"));
        assert!(log.contains("import reported failures"));
    }

    #[test]
    fn keep_backup_flag_preserves_the_backup_despite_a_clean_gate() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let home = tmp.path().join("home");
        let env = env_for(&home);
        let installer = tmp.path().join("setup.exe");
        stage_source_and_target(&env, &installer);

        let runner = ScriptedRunner {
            import_stdout: "imported: 1\nskipped: 0\nfailed: 0\nsessions: 1\n".to_string(),
            import_code: 0,
            cleanup_dir: None,
        };
        let probe = StaticProbe(HealthState::Launched);
        let args = args_for(&installer, true, false);

        let report = match run_with_runner(
            &args,
            &env,
            &EmptyRegistry,
            &runner,
            &probe,
            &AlwaysPrompt(true),
        ) {
            FlowOutcome::Success(report) => report,
            other => panic!("expected success report, got {other:?}"),
        };

        assert!(!report.backup_deleted);
        let backup = report.backup_root.expect("backup path reported");
        assert!(backup.exists(), "--keep-backup retains the directory");
        assert!(
            report
                .keep_reason
                .as_ref()
                .is_some_and(|r| r.contains("--keep-backup"))
        );

        let log = log_content(&env);
        assert!(log.contains("\"backup_deleted\": false"));
    }

    #[test]
    fn unhealthy_target_keeps_the_backup() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let home = tmp.path().join("home");
        let env = env_for(&home);
        let installer = tmp.path().join("setup.exe");
        stage_source_and_target(&env, &installer);

        let runner = ScriptedRunner {
            import_stdout: "imported: 1\nskipped: 0\nfailed: 0\nsessions: 1\n".to_string(),
            import_code: 0,
            cleanup_dir: None,
        };
        let probe = StaticProbe(HealthState::Failed);
        let args = args_for(&installer, false, false);

        let report = match run_with_runner(
            &args,
            &env,
            &EmptyRegistry,
            &runner,
            &probe,
            &AlwaysPrompt(true),
        ) {
            FlowOutcome::Success(report) => report,
            other => panic!("expected success report, got {other:?}"),
        };

        assert!(!report.backup_deleted);
        let backup = report.backup_root.expect("backup path reported");
        assert!(backup.exists(), "unhealthy target keeps the backup");
        assert!(
            report
                .keep_reason
                .as_ref()
                .is_some_and(|r| r.contains("health check"))
        );
    }

    fn seed_legacy_uninstaller(tmp: &std::path::Path) -> PathBuf {
        let legacy_dir = tmp.join("legacy");
        std::fs::create_dir_all(&legacy_dir).unwrap();
        let uninstall = legacy_dir.join("uninstall.exe");
        std::fs::write(&uninstall, b"x").unwrap();
        uninstall
    }

    #[test]
    fn cancel_before_overwrite_leaves_disk_and_registry_untouched() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let home = tmp.path().join("home");
        let env = env_for(&home);
        std::fs::create_dir_all(env.home.join(".reasonix").join("sessions")).unwrap();
        std::fs::write(env.home.join(".reasonix").join("s1.json"), b"{}").unwrap();
        let uninstall = seed_legacy_uninstaller(tmp.path());

        let registry = LegacyRegistry(uninstall);
        let runner = ScriptedRunner {
            import_stdout: String::new(),
            import_code: 0,
            cleanup_dir: None,
        };
        let probe = StaticProbe(HealthState::Launched);
        let args = Args {
            installer: None,
            ..Default::default()
        };

        let outcome = run_with_runner(
            &args,
            &env,
            &registry,
            &runner,
            &probe,
            &AlwaysPrompt(false),
        );
        match outcome {
            FlowOutcome::Failed(f) => {
                assert_eq!(f.stage, Stage::Confirm);
                assert!(f.backup_root.is_none());
            }
            other => panic!("expected cancel failure, got {other:?}"),
        }

        let backups: Vec<_> = std::fs::read_dir(&env.data_root)
            .map_err(|_| ())
            .map(|r| {
                r.filter_map(|e| e.ok())
                    .filter(|e| e.file_name().to_string_lossy().starts_with("backup-"))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        assert!(backups.is_empty(), "no backup directory created");
        assert!(!target_install_dir(&env).exists(), "target dir untouched");
        assert!(
            !env.data_root.join("upgrade.log").exists(),
            "no upgrade log"
        );
    }

    #[test]
    fn yes_flag_skips_the_prompt() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let home = tmp.path().join("home");
        let env = env_for(&home);
        let installer = tmp.path().join("setup.exe");
        stage_source_and_target(&env, &installer);
        let uninstall = seed_legacy_uninstaller(tmp.path());
        let legacy_dir = uninstall.parent().unwrap().to_path_buf();
        let registry = LegacyRegistry(uninstall);

        let runner = ScriptedRunner {
            import_stdout: "imported: 1\nskipped: 0\nfailed: 0\nsessions: 1\n".to_string(),
            import_code: 0,
            cleanup_dir: Some(legacy_dir),
        };
        let probe = StaticProbe(HealthState::Launched);
        let prompt = PanicPrompt::new();
        let args = Args {
            installer: Some(installer.to_path_buf()),
            yes: true,
            ..Default::default()
        };

        let report = match run_with_runner(&args, &env, &registry, &runner, &probe, &prompt) {
            FlowOutcome::Success(r) => r,
            other => panic!("expected success, got {other:?}"),
        };

        assert!(
            !prompt.called.load(Ordering::SeqCst),
            "prompt must not be consulted with --yes"
        );
        assert!(report.backup_deleted);
    }

    #[test]
    fn a_skipped_launch_is_refused_before_the_probe_is_asked() {
        let args = Args {
            no_launch: true,
            ..Default::default()
        };
        let mut warnings = Vec::new();
        let health = check_health(&args, Path::new("target"), &FailingProbe, &mut warnings);
        assert_eq!(health, HealthState::Failed);
        assert_eq!(
            warnings,
            vec!["launch skipped by --no-launch; health check not performed".to_string()]
        );
    }

    #[test]
    fn an_unreachable_probe_warns_and_reads_as_failed_health() {
        let args = Args::default();
        let mut warnings = Vec::new();
        let health = check_health(&args, Path::new("target"), &FailingProbe, &mut warnings);
        assert_eq!(health, HealthState::Failed);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("health check error: "));
    }

    #[test]
    fn an_already_newer_target_refuses_the_install_and_carries_the_backup() {
        let tmp = tempfile::tempdir().expect("temp dir");
        let env = env_for(&tmp.path().join("home"));
        let runner = ScriptedRunner {
            import_stdout: String::new(),
            import_code: 0,
            cleanup_dir: None,
        };
        let newer = InstallEntry {
            kind: ProductKind::OursTarget,
            row: RegRow {
                display_name: "Reasonix Studio".to_string(),
                display_version: "99.0.0".to_string(),
                publisher: String::new(),
                install_location: None,
                uninstall_string: None,
            },
        };
        let args = Args {
            installer: Some(tmp.path().join("setup.exe")),
            ..Default::default()
        };
        let mut warnings = Vec::new();
        let failure = match install_target(
            &args,
            &env,
            &runner,
            std::slice::from_ref(&newer),
            Path::new("backup"),
            &mut warnings,
        ) {
            Err(failure) => failure,
            Ok(dir) => panic!("expected a refused downgrade, got {dir:?}"),
        };
        assert_eq!(failure.stage, Stage::Install);
        assert!(failure.message.starts_with("refusing downgrade: "));
        assert_eq!(failure.backup_root.as_deref(), Some(Path::new("backup")));
        assert!(
            warnings.is_empty(),
            "the guard runs before any cleanup warning"
        );
    }
}
