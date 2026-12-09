//! Completion registry coverage and the `__complete` candidate stream.
//!
//! Parity target: `internal/frontend/cli/shell_completion_test.go:14-141`.

use reasonix_cli::completion_tree::root_spec;
use reasonix_cli::{BuildInfo, CliEnv, CliOutcome};

fn info() -> BuildInfo {
    BuildInfo::from_build()
}

fn run(argv: &[&str]) -> CliOutcome {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe())
}

#[test]
fn registry_covers_every_dispatch_verb() {
    let root = root_spec();
    let verbs = [
        "run",
        "serve",
        "tui",
        "chat",
        "code",
        "web",
        "setup",
        "config",
        "init",
        "acp",
        "mcp",
        "login",
        "whoami",
        "logout",
        "remote",
        "plugin",
        "subagent",
        "doctor",
        "report",
        "session",
        "sessions",
        "catalogs",
        "hook",
        "hooks",
        "trust",
        "task",
        "review",
        "upgrade",
        "update",
        "version",
        "completion",
        "docs-manifest",
        "help",
    ];
    for verb in verbs {
        assert!(
            root.knows_child(verb),
            "registry missing dispatch verb {verb:?}"
        );
    }
    for flag in ["--version", "-v", "--help", "-h"] {
        assert!(root.knows_flag(flag), "registry missing root flag {flag:?}");
    }
}

#[test]
fn protocol_emits_static_candidates() {
    let out = run(&["completion", "__complete", "1", "reasonix", "co"]);
    assert_eq!(out.code, 0);
    assert_eq!(out.stdout, "config\ncompletion\n");

    let out = run(&["completion", "__complete", "1", "reasonix", "--d"]);
    assert_eq!(out.code, 0);
    assert!(out.stdout.contains("--dir"));
    assert!(out.stdout.contains("--dangerously-skip-permissions"));
}

#[test]
fn protocol_emits_no_candidates_for_unknown_token() {
    let out = run(&["completion", "__complete", "1", "reasonix", "zzz"]);
    assert_eq!(out.code, 0);
    assert!(out.stdout.is_empty());
}
