//! `sessions reindex|diagnose|cleanup` execution (Go
//! `internal/frontend/cli/sessions_maintenance.go`).
//!
//! The parse layer decides the verb, its flags, and the usage errors; this
//! module resolves the session directories, runs the store census, and renders
//! the text or JSON report the reference prints.

use std::path::PathBuf;

use crate::flags::ParsedFlags;
use crate::text::*;
use reasonix_config::{RootEnv, RootId};
use reasonix_session::maintenance;

/// Runs one maintenance verb against the process roots.
pub fn execute(verb: &str, flags: &ParsedFlags) -> (String, String, i32) {
    execute_with(verb, flags, &RootEnv::process())
}

/// Runs one maintenance verb against the supplied roots; tests inject an
/// isolated home/state pair instead of reading the process environment.
pub fn execute_with(verb: &str, flags: &ParsedFlags, binding: &RootEnv) -> (String, String, i32) {
    let dirs = target_dirs(flags, binding);
    match verb {
        "reindex" => reindex(&dirs, flags),
        "diagnose" => diagnose(&dirs, flags),
        "cleanup" => cleanup(&dirs, flags),
        _ => (String::new(), format!("{SESSIONS_MAINTENANCE_USAGE}\n"), 2),
    }
}

/// Explicit `--dir` values win; otherwise the install's stores and the
/// current workspace's store are read.
fn target_dirs(flags: &ParsedFlags, binding: &RootEnv) -> Vec<PathBuf> {
    let explicit = flags.values("dir");
    if !explicit.is_empty() {
        let mut dirs: Vec<PathBuf> = Vec::new();
        for dir in explicit {
            let cleaned = reasonix_session::paths::clean(dir);
            if cleaned == "." || cleaned.is_empty() {
                continue;
            }
            let path = PathBuf::from(cleaned);
            if !dirs.contains(&path) {
                dirs.push(path);
            }
        }
        return dirs;
    }
    maintenance::maintenance_dirs(&binding.dir(RootId::Home), &binding.dir(RootId::State))
}

fn reindex(dirs: &[PathBuf], flags: &ParsedFlags) -> (String, String, i32) {
    match maintenance::reindex(dirs) {
        Ok(status) if flags.bool("json") => index_json(&status),
        Ok(status) => (
            format!(
                "session catalog: sessions are listed from their directories, \
                 nothing to rebuild ({} sessions)\n",
                status.total
            ),
            String::new(),
            0,
        ),
        Err(err) => (String::new(), format!("error: {err}\n"), 1),
    }
}

fn diagnose(dirs: &[PathBuf], flags: &ParsedFlags) -> (String, String, i32) {
    report_out(&maintenance::diagnose(dirs), flags, false)
}

fn cleanup(dirs: &[PathBuf], flags: &ParsedFlags) -> (String, String, i32) {
    let report = if flags.bool("apply") {
        maintenance::cleanup(dirs)
    } else {
        maintenance::diagnose(dirs)
    };
    report_out(&report, flags, true)
}

fn report_out(
    report: &maintenance::RecoveryReport,
    flags: &ParsedFlags,
    cleanup: bool,
) -> (String, String, i32) {
    let mut stderr = String::new();
    for message in &report.errors {
        stderr.push_str(&format!("warning: {message}\n"));
    }
    let code = if report.errors.is_empty() { 0 } else { 1 };
    if flags.bool("json") {
        let (stdout, json_stderr, json_code) = report_json(report);
        if json_code != 0 {
            return (stdout, json_stderr, json_code);
        }
        return (stdout, stderr, code);
    }
    let mut stdout = format!(
        "source sessions: {}; indexed sessions: {}; unindexed: {}; stale directories: {}\n",
        report.source_sessions,
        report.indexed_sessions,
        report.unindexed_sessions,
        report.stale_directories
    );
    stdout.push_str(&format!(
        "recovery branches: {}; safe cleanup: {}; moved: {}; busy: {}\n",
        report.branches, report.cleanup_eligible, report.moved_to_trash, report.busy
    ));
    if report.dry_run && cleanup {
        stdout.push_str("dry run; pass --apply to move safe branches to recoverable trash\n");
    }
    (stdout, stderr, code)
}

fn index_json(status: &maintenance::IndexStatus) -> (String, String, i32) {
    match serde_json::to_string_pretty(status) {
        Ok(json) => (format!("{json}\n"), String::new(), 0),
        Err(err) => (String::new(), format!("{err}\n"), 1),
    }
}

fn report_json(report: &maintenance::RecoveryReport) -> (String, String, i32) {
    match serde_json::to_string_pretty(report) {
        Ok(json) => (format!("{json}\n"), String::new(), 0),
        Err(err) => (String::new(), format!("{err}\n"), 1),
    }
}
