//! Shell completion scripts and the hidden `__complete` protocol: CLI-041.

use reasonix_cli::text::COMPLETION_USAGE;
use reasonix_cli::{BuildInfo, CliEnv, CliOutcome, Route};

fn info() -> BuildInfo {
    BuildInfo::from_build()
}

fn run(argv: &[&str]) -> CliOutcome {
    let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
    reasonix_cli::dispatch(&owned, &info(), &CliEnv::pipe())
}

/// Bare `completion` prints the usage to stdout, exit 2.
#[test]
fn completion_bare_usage_stdout_exit_two() {
    let out = run(&["completion"]);
    assert_eq!(out.stdout, format!("{COMPLETION_USAGE}\n"));
    assert!(out.stderr.is_empty());
    assert_eq!(out.code, 2);
}

/// `completion help` prints the usage to stdout, exit 0.
#[test]
fn completion_help_usage_stdout_exit_zero() {
    let out = run(&["completion", "--help"]);
    assert_eq!(out.stdout, format!("{COMPLETION_USAGE}\n"));
    assert_eq!(out.code, 0);
}

/// An unknown shell names itself in the stderr diagnostic, exit 2.
#[test]
fn completion_unknown_shell_exit_two() {
    let out = run(&["completion", "fishx"]);
    assert!(out.stdout.is_empty());
    assert_eq!(
        out.stderr,
        "unknown shell \"fishx\" (want bash, zsh, or fish)\n"
    );
    assert_eq!(out.code, 2);
}

/// Each known shell emits its script to stdout, exit 0, delegating to the
/// `__complete` protocol with the current cword and words.
#[test]
fn completion_scripts_delegate_to_complete_protocol() {
    for shell in ["bash", "zsh", "fish"] {
        let out = run(&["completion", shell]);
        assert_eq!(out.code, 0, "{shell}");
        assert!(out.stdout.contains("completion __complete"), "{shell}");
        assert!(out.stderr.is_empty(), "{shell}");
        match &out.route {
            Route::Completion { shell: routed } => assert_eq!(routed, shell),
            other => panic!("expected Completion route, got {other:?}"),
        }
    }
}

/// The `__complete` protocol rejects a non-integer cword, exit 2.
#[test]
fn complete_protocol_rejects_non_integer_cword() {
    let out = run(&["completion", "__complete", "abc", "reasonix"]);
    assert_eq!(out.code, 2);
    assert!(out.stdout.is_empty());
    assert!(out.stderr.is_empty());
}

/// The `__complete` protocol rejects a negative cword, exit 2.
#[test]
fn complete_protocol_rejects_negative_cword() {
    let out = run(&["completion", "__complete", "-1", "reasonix"]);
    assert_eq!(out.code, 2);
}

/// A valid cword parses; the candidate stream is the unmigrated backend anchor.
#[test]
fn complete_protocol_valid_cword_routes_through() {
    let out = run(&["completion", "__complete", "1", "reasonix", "run"]);
    assert_eq!(out.code, 0);
}

/// Each shell registers its own completion function: bash/zsh use the
/// `_reasonix_completion` callback, fish uses `__reasonix_completion`.
#[test]
fn completion_scripts_register_the_shell_function_name() {
    let bash = run(&["completion", "bash"]).stdout;
    assert!(bash.contains("_reasonix_completion"));
    let zsh = run(&["completion", "zsh"]).stdout;
    assert!(zsh.contains("_reasonix_completion"));
    let fish = run(&["completion", "fish"]).stdout;
    assert!(fish.contains("__reasonix_completion"));
}

/// The hidden protocol lists static subcommand candidates for the current
/// token; the dynamic model/session slices stay empty behind the provider.
#[test]
fn complete_protocol_lists_static_subcommand_candidates() {
    let out = run(&["completion", "__complete", "1", "reasonix", "co"]);
    assert_eq!(out.code, 0);
    assert_eq!(out.stdout, "config\ncompletion\n");
}

/// The hidden protocol takes its dynamic candidates from the host-installed
/// source (Go `runtimeCompletionValues`): model refs complete after `--model`
/// and inline, session branch ids complete after a session flag.
#[test]
fn complete_protocol_uses_the_host_dynamic_source() {
    use reasonix_cli::completion::{CompletionValues, ValueKind};

    let env = CliEnv::pipe().with_completion(CompletionValues::new(|kind| match kind {
        ValueKind::ModelValue => vec![
            "deepseek/deepseek-chat".to_owned(),
            "mimo/mimo-v2".to_owned(),
        ],
        ValueKind::SessionValue => vec!["alpha-session".to_owned(), "beta-session".to_owned()],
        _ => Vec::new(),
    }));
    let run_env = |argv: &[&str]| {
        let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        reasonix_cli::dispatch(&owned, &info(), &env)
    };

    let out = run_env(&[
        "completion",
        "__complete",
        "3",
        "reasonix",
        "run",
        "--model",
        "deep",
    ]);
    assert_eq!(out.code, 0);
    assert_eq!(out.stdout, "deepseek/deepseek-chat\n");

    let out = run_env(&["completion", "__complete", "1", "reasonix", "--model=mi"]);
    assert_eq!(out.code, 0);
    assert_eq!(out.stdout, "--model=mimo/mimo-v2\n");

    let out = run_env(&["completion", "__complete", "2", "reasonix", "--resume", "b"]);
    assert_eq!(out.code, 0);
    assert_eq!(out.stdout, "beta-session\n");

    // A value no candidate matches stays empty rather than echoing the prefix.
    let out = run_env(&[
        "completion",
        "__complete",
        "3",
        "reasonix",
        "run",
        "--model",
        "zz",
    ]);
    assert_eq!(out.code, 0);
    assert!(out.stdout.is_empty());
}

/// Without a host source the dynamic slices stay empty; the static tree still
/// answers, so a bare `__complete` remains usable.
#[test]
fn complete_protocol_without_a_host_source_keeps_dynamic_slices_empty() {
    let out = run(&[
        "completion",
        "__complete",
        "3",
        "reasonix",
        "run",
        "--model",
        "deep",
    ]);
    assert_eq!(out.code, 0);
    assert!(out.stdout.is_empty());
}

/// `__complete` is intercepted before shell matching: it never emits a
/// completion script, and a missing cword answers usage exit 2.
#[test]
fn complete_protocol_is_not_a_shell_script() {
    let out = run(&["completion", "__complete", "1", "reasonix", "zzz"]);
    assert_eq!(out.code, 0);
    assert!(out.stdout.is_empty());

    let missing_cword = run(&["completion", "__complete"]);
    assert_eq!(missing_cword.code, 2);
    assert!(missing_cword.stdout.is_empty());
}
