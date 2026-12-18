//! `run` flag matrix and the decidable exit-code branches: CLI-019.

use reasonix_cli::run_cmd::UNSUPPORTED_RUN_FLAGS;
use reasonix_cli::text::{
    AUTO_PERMISSION_CONFLICT, AUTO_YOLO_CONFLICT, PLAN_REQUIRES_INTERACTIVE,
    YOLO_PERMISSION_CONFLICT,
};
use reasonix_cli::{BuildInfo, CliEnv, Route};

fn info() -> BuildInfo {
    BuildInfo::from_build()
}

fn run(argv: &[&str]) -> reasonix_cli::CliOutcome {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe())
}

/// Every run flag this build executes parses onto the run route and the route
/// comes back clean (status 0): the one-shot itself starts in the entry.
#[test]
fn run_accepted_flag_set_routes_clean() {
    let out = run(&[
        "run",
        "--model",
        "m",
        "--preset",
        "delivery",
        "--max-steps",
        "7",
        "--dir",
        "/tmp/ws",
        "--effort",
        "high",
        "--permission-mode",
        "ask",
        "--print",
        "--output-format",
        "text",
        "--add-dir",
        "/tmp/other",
        "--allowed-tools",
        "Edit",
        "--allowedTools",
        "Bash(git *)",
        "task",
    ]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stderr.is_empty(), "{}", out.stderr);
    match out.route {
        Route::Run { flags, .. } => {
            assert_eq!(flags.value("model"), Some("m"));
            assert_eq!(flags.value("preset"), Some("delivery"));
            assert_eq!(flags.value("max-steps"), Some("7"));
            assert_eq!(flags.value("dir"), Some("/tmp/ws"));
            assert!(flags.bool("print"));
            assert_eq!(flags.positionals, vec!["task".to_owned()]);
        }
        other => panic!("expected Run route, got {other:?}: {}", out.stderr),
    }
}

/// The approval aliases still reach the route; the posture they map to is
/// pinned by the execution tests.
#[test]
fn run_clean_argv_routes_with_parsed_flags() {
    let out = run(&["run", "--model", "m", "-y", "implement the TODOs"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    match out.route {
        Route::Run { flags, .. } => {
            assert_eq!(flags.value("model"), Some("m"));
            assert!(flags.bool("auto"));
            assert_eq!(flags.positionals, vec!["implement the TODOs".to_owned()]);
        }
        other => panic!("expected Run route, got {other:?}"),
    }
}

/// A run with no prompt is not a usage error at the route: the prompt may
/// still arrive on stdin, so the execution layer decides.
#[test]
fn run_without_a_prompt_routes_clean() {
    let out = run(&["run"]);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(out.stderr.is_empty(), "{}", out.stderr);
    assert!(matches!(out.route, Route::Run { .. }));
}

/// Each flag this build does not execute is refused by its own name, with the
/// same typed line, exit 2.
#[test]
fn run_refuses_each_unsupported_flag_by_name() {
    let cases: &[(&[&str], &str)] = &[
        (&["--profile", "balanced"], "profile"),
        (
            &["--agent-composition", "builtin:default"],
            "agent-composition",
        ),
        (&["--show-thinking"], "show-thinking"),
        (&["--debug"], "debug"),
        (&["--metrics", "summary.json"], "metrics"),
        (&["--trajectory", "trail.jsonl"], "trajectory"),
        (&["--ablate", "none"], "ablate"),
        (&["--fold-index", "0"], "fold-index"),
        (&["--continue"], "continue"),
        (&["--resume", "session-id"], "resume"),
        (&["--takeover"], "takeover"),
        (&["--copy"], "copy"),
        (&["--events-jsonl"], "events-jsonl"),
    ];
    assert_eq!(cases.len(), UNSUPPORTED_RUN_FLAGS.len());
    for (argv, flag) in cases {
        let mut full = vec!["run"];
        full.extend_from_slice(argv);
        full.push("task");
        let out = run(&full);
        assert_eq!(out.code, 2, "{flag}");
        assert_eq!(
            out.stderr,
            format!("error: reasonix run does not support --{flag} in this build\n"),
            "{flag}"
        );
    }
}

/// A rejected run lists every refusal, one per line, so a script fixing its
/// invocation sees the whole set at once.
#[test]
fn run_lists_every_refusal_on_its_own_line() {
    let out = run(&[
        "run",
        "--copy",
        "--continue",
        "--metrics",
        "m.json",
        "--output-format",
        "json",
        "task",
    ]);
    assert_eq!(out.code, 2);
    let lines: Vec<&str> = out.stderr.lines().collect();
    assert_eq!(
        lines,
        vec![
            "error: reasonix run does not support --metrics in this build",
            "error: reasonix run does not support --continue in this build",
            "error: reasonix run does not support --copy in this build",
            "error: reasonix run does not support --output-format \"json\" in this build",
        ],
        "{}",
        out.stderr
    );
}

/// `--output-format text` is the one shape this build prints; the JSON shapes
/// are refused by name rather than silently printed as text.
#[test]
fn run_refuses_the_json_output_shapes() {
    for value in ["json", "stream-json"] {
        let out = run(&["run", "--output-format", value, "hi"]);
        assert_eq!(out.code, 2, "{value}");
        assert_eq!(
            out.stderr,
            format!(
                "error: reasonix run does not support --output-format \"{value}\" in this build\n"
            )
        );
    }
}

/// A value that is no output format at all is a usage error, with the one
/// shape this build wants named.
#[test]
fn run_rejects_unknown_output_format() {
    let out = run(&["run", "--output-format", "xml", "hi"]);
    assert_eq!(out.code, 2);
    assert_eq!(
        out.stderr,
        "error: unknown output format \"xml\" (want text)\n"
    );
}

/// `--max-steps` must be an integer.
#[test]
fn run_rejects_non_integer_max_steps() {
    let out = run(&["run", "--max-steps", "seven", "hi"]);
    assert_eq!(out.code, 2);
    assert_eq!(
        out.stderr,
        "error: invalid value \"seven\" for --max-steps: expected an integer\n"
    );
}

/// Approval flag conflicts each map to exit 2 with the reference message, and
/// the conflict is reported before any other refusal.
#[test]
fn run_approval_conflicts_exit_two() {
    let cases: Vec<(&[&str], &str)> = vec![
        (&["run", "-y", "--yolo", "hi"], AUTO_YOLO_CONFLICT),
        (
            &["run", "-y", "--permission-mode", "auto", "hi"],
            AUTO_PERMISSION_CONFLICT,
        ),
        (
            &["run", "--yolo", "--permission-mode", "ask", "hi"],
            YOLO_PERMISSION_CONFLICT,
        ),
    ];
    for (argv, msg) in cases {
        let out = run(argv);
        assert_eq!(out.code, 2, "{argv:?}");
        assert_eq!(out.stderr, format!("error: {msg}\n"), "{argv:?}");
    }
}

/// `--permission-mode plan` is refused outside an interactive session.
#[test]
fn run_rejects_plan_mode() {
    let out = run(&["run", "--permission-mode", "plan", "hi"]);
    assert_eq!(out.code, 2);
    assert_eq!(out.stderr, format!("error: {PLAN_REQUIRES_INTERACTIVE}\n"));
}

/// An unknown run flag fails parsing with the generic flag error, exit 2.
#[test]
fn run_unknown_flag_exit_two() {
    let out = run(&["run", "--no-such-flag", "hi"]);
    assert_eq!(out.code, 2);
    assert!(
        out.stderr
            .starts_with("error: unknown flag: --no-such-flag")
    );
}
