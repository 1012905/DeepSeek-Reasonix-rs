//! Wave 32 preset resolution on the `run` route, the flags this build refuses
//! there instead of executing, and the TUI `--copy` guard: CLI-021, CLI-024.
//! Approval-flag pairwise conflicts are covered by
//! `run.rs::run_approval_conflicts_exit_two`; the one-shot's own copy machinery
//! has not migrated, so `run` refuses `--copy` by name.

use reasonix_cli::text::COPY_REQUIRES_RESUME;
use reasonix_cli::{BuildInfo, CliEnv, CliOutcome, Route};

fn info() -> BuildInfo {
    BuildInfo::from_build()
}

fn run(argv: &[&str]) -> CliOutcome {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe())
}

/// Accepted `--preset` spellings route through to the run route with the raw
/// value preserved for the backend anchor.
#[test]
fn run_preset_matrix_parses_all_aliases() {
    for preset in [
        "balanced", "full", "economy", "light", "lite", "eco", "delivery", "deliver", "quality",
    ] {
        let out = run(&["run", "--preset", preset, "task"]);
        assert_eq!(out.code, 0, "{preset}: {}", out.stderr);
        match &out.route {
            Route::Run { flags, .. } => assert_eq!(flags.value("preset"), Some(preset), "{preset}"),
            other => panic!(
                "expected Run route for {preset}, got {other:?}: {}",
                out.stderr
            ),
        }
    }
}

/// An unknown preset fails with the reference quoted error, exit 2.
#[test]
fn run_rejects_unknown_preset() {
    let out = run(&["run", "--preset", "FAST", "task"]);
    assert_eq!(out.code, 2);
    assert_eq!(
        out.stderr,
        "error: unknown execution setting \"FAST\" (want balanced or delivery; legacy: economy, full)\n"
    );
}

/// The deprecated `--profile` alias has no one-shot consumer in this build: it
/// is refused by name instead of warning and running without it.
#[test]
fn run_profile_is_refused_as_unsupported() {
    let out = run(&["run", "--profile", "balanced", "task"]);
    assert_eq!(out.code, 2);
    assert_eq!(
        out.stderr,
        "error: reasonix run does not support --profile in this build\n"
    );
}

/// `--copy` needs the session machinery, which the one-shot has not wired: the
/// flag is refused with or without a resume/continue companion (which the
/// matrix refuses on its own account too, one line each).
#[test]
fn run_copy_is_refused_as_unsupported() {
    let cases: &[(&[&str], &[&str])] = &[
        (&["run", "--copy", "task"], &["--copy"]),
        (
            &["run", "--copy", "--continue", "task"],
            &["--continue", "--copy"],
        ),
        (
            &["run", "--copy", "--resume", "abc", "task"],
            &["--resume", "--copy"],
        ),
    ];
    for (argv, refused) in cases {
        let out = run(argv);
        assert_eq!(out.code, 2, "{argv:?}");
        let expected: String = refused
            .iter()
            .map(|flag| format!("error: reasonix run does not support {flag} in this build\n"))
            .collect();
        assert_eq!(out.stderr, expected, "{argv:?}");
    }
}

/// The TUI copy guard reports through the resume resolver and exits 1, not 2
/// (tui_command.go:223-227); the non-terminal guard has not fired yet because
/// the copy check precedes it.
#[test]
fn tui_copy_without_session_refused_exit_one() {
    let owned: Vec<String> = ["tui", "--copy"].iter().map(|s| s.to_string()).collect();
    let out = reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe());
    assert_eq!(out.code, 1);
    assert_eq!(out.stderr, format!("error: {COPY_REQUIRES_RESUME}\n"));
}
