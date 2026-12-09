//! Binary exit-code and side-effect contract for the bootstrap entry point.

use std::process::Command;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_reasonix-studio-bootstrap")
}

fn run(args: &[&str]) -> std::process::Output {
    Command::new(bin())
        .args(args)
        .output()
        .expect("spawn the bootstrap binary")
}

#[test]
fn dry_run_detects_and_backs_up_without_installing() {
    let tmp = tempfile::tempdir().expect("temp dir");
    let home = tmp.path().join("home");
    let out = run(&["--dry-run", "--home", home.to_str().expect("home")]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );

    let data_root = home.join(".reasonix-rs");
    let backups: Vec<_> = std::fs::read_dir(&data_root)
        .expect("data root exists")
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("backup-"))
        .collect();
    assert_eq!(backups.len(), 1, "exactly one dry-run backup");
    let manifest = backups[0].path().join("backup-manifest.json");
    assert!(manifest.exists(), "manifest written into the backup");
    // Dry-run does not write the upgrade record.
    assert!(!data_root.join("upgrade.log").exists());
}

#[test]
fn unknown_flag_exits_two() {
    let out = run(&["--definitely-not-a-flag"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn silent_switch_is_accepted() {
    let tmp = tempfile::tempdir().expect("temp dir");
    let home = tmp.path().join("home");
    let out = run(&["--dry-run", "/S", "--home", home.to_str().expect("home")]);
    assert_eq!(out.status.code(), Some(0));
}
