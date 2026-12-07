//! Reasonix Studio Rust bootstrap installer.
//!
//! Migrates a machine carrying the 0.3.0 / 0.9.0 legacy Studio line onto the
//! Rust target without a manual uninstall: detect, back up, remove
//! legacy, install target, import sessions, launch, verify, then clean up.
//!
//! Flow order is fixed: detect → backup → uninstall → install → import →
//! launch/verify → cleanup. The backup is deleted only when the target health
//! check passes, the import reports zero failures with matching counts, and
//! the backup integrity check holds; otherwise it is retained with the reason
//! recorded in `~/.reasonix-rs/upgrade.log`.
//!
//! Flags: `--keep-old`, `--no-import`, `--dry-run`, `/S` (silent),
//! `--remove-upstream`, `--no-launch`, `--keep-backup`, `--yes`,
//! `--installer <path>`, `--home <dir>`.
//!
//! Release lane: the Windows release job builds this binary and collects it as
//! `ReasonixStudio-windows-amd64-bootstrap.exe` beside the NSIS installer, on
//! the same minisign signing loop. It is a one-time migration path, not an
//! updater target, so the updater manifest does not list it.

#![forbid(unsafe_code)]

mod args;
mod backup;
mod build_info;
mod cleanup;
mod confirm;
mod detect;
mod env;
mod flow;
mod import;
mod install;
mod launch;
mod registry;
mod target;
mod uninstall;
mod upgrade_log;

use std::process::ExitCode;

use flow::{FlowFailure, FlowOutcome, FlowReport, Stage};

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match args::parse(argv.to_vec()) {
        Ok(args) => args,
        Err(err) => {
            eprintln!("{err}");
            eprintln!("{}", args::USAGE);
            return ExitCode::from(2);
        }
    };

    let env = env::BootEnv::resolve(args.home.as_deref());
    if args.build_info {
        println!("{}", build_info::BuildInfo::from_build().render());
        return ExitCode::SUCCESS;
    }
    match flow::run(&args, &env) {
        FlowOutcome::Success(report) => {
            print_report(&report);
            ExitCode::SUCCESS
        }
        FlowOutcome::Failed(failure) => {
            print_failure(&failure);
            ExitCode::from(failure_exit_code(&failure))
        }
    }
}

fn print_report(report: &FlowReport) {
    println!("Reasonix Studio bootstrap finished.");
    if !report.detected.is_empty() {
        println!("Detected:");
        for name in &report.detected {
            println!("  - {name}");
        }
    }
    if let Some(backup) = &report.backup_root {
        println!("Backup: {}", backup.display());
    }
    if !report.removed.is_empty() {
        println!("Removed legacy:");
        for name in &report.removed {
            println!("  - {name}");
        }
    }
    if let Some(import) = &report.import {
        println!(
            "Import: {} imported, {} skipped, {} failed",
            import.imported, import.skipped, import.failed
        );
    }
    println!(
        "Target health: {}",
        match report.health {
            cleanup::HealthState::Launched => "launched",
            cleanup::HealthState::Failed => "not healthy",
            cleanup::HealthState::Skipped => "skipped",
        }
    );
    if report.backup_deleted {
        println!("Backup deleted; reclaimed {} bytes.", report.freed_bytes);
    } else if let Some(reason) = &report.keep_reason {
        println!("Backup retained: {reason}.");
        if let Some(backup) = &report.backup_root {
            println!("Backup path: {}", backup.display());
        }
    }
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
}

fn print_failure(failure: &FlowFailure) {
    eprintln!(
        "Bootstrap stopped at {:?}: {}",
        failure.stage, failure.message
    );
    if let Some(backup) = &failure.backup_root {
        eprintln!("Backup retained at: {}", backup.display());
    }
    eprintln!("No partial install was completed. Resolve the message above, then retry.");
}

fn failure_exit_code(failure: &FlowFailure) -> u8 {
    match failure.stage {
        Stage::Confirm => 6,
        Stage::Backup => 3,
        Stage::Uninstall => 4,
        Stage::Install => 5,
        _ => 1,
    }
}
