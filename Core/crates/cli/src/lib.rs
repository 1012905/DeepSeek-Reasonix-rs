//! reasonix command-line entry: subcommand routing, flag parsing, and exit
//! codes.
//!
//! Parity target: `reference/.../internal/frontend/cli` (tracked row by row in
//! `docs/parity/LEDGER.md`). Parse, route, and render are pure functions that
//! return a structured [`CliOutcome`] (stdout text, stderr text, exit code,
//! parsed flags); [`run_with_build_info`] is the thin process wrapper that
//! prints it. Surfaces whose kernel handler has not migrated yet route to
//! [`Route::Unmigrated`] instead of shipping half-behavior: every surface lands
//! as a complete vertical slice, and the ledger says which slices exist.

#![forbid(unsafe_code)]

pub mod account;
pub mod acp;
pub mod acp_attach;
pub mod acp_runtime;
pub mod approval;
pub mod build_info;
pub mod catalogs;
pub mod completion;
pub mod completion_tree;
pub(crate) mod completion_tree_doctor;
pub(crate) mod completion_tree_plugin;
pub(crate) mod completion_tree_remote;
pub(crate) mod completion_tree_subagent;
pub(crate) mod completion_tree_task;
pub mod crash_capture;
pub mod docs_manifest;
pub mod env;
pub mod exit_codes;
pub mod flags;
pub mod host;
pub mod import;
pub mod mcp;
pub mod migration;
pub(crate) mod net_proxy;
pub mod permission;
pub mod preset;
pub mod report;
pub mod report_review_setup;
pub mod route;
pub mod run_cmd;
pub mod serve_cmd;
pub mod session_copy;
pub mod session_query;
pub mod sessions_maintenance;
pub mod text;
pub mod trust;
pub mod upgrade;

pub use build_info::{BuildInfo, DEFAULT_VERSION};
pub use crash_capture::run_with_crash_capture;
pub use host::{HostFrontend, NoHost, ServeAuth, ServeOptions, run_with_host};
pub use route::{CliEnv, CliOutcome, Route, dispatch, dispatch_with_host};

/// CLI entry point without a host frontend; returns the process exit code.
///
/// Mirrors the top-level dispatch of the reference `RunWithBuildInfo`: a
/// `--version`/`-v` before the verb stays single-line for script
/// compatibility, `version` accepts its own flags, and everything else routes
/// by subcommand name. A serve request answers with the typed no-host refusal
/// because this entry point did not inject a kernel boot.
pub fn run_with_build_info(args: &[String], info: BuildInfo) -> i32 {
    run_with_host(args, info, &NoHost)
}

/// Executes one `reasonix run` turn: resolve the prompt (positionals, else a
/// piped stdin), then hand the options to the one-shot. stdout carries the
/// assistant text; diagnostics stream to stderr while the turn runs.
pub(crate) fn run_once(flags: &flags::ParsedFlags) -> i32 {
    use std::io::IsTerminal;

    let options = match run_cmd::validate(flags) {
        Ok(options) => options,
        Err(problems) => {
            eprint!("{}", problems.render());
            return exit_codes::USAGE;
        }
    };
    let piped = if options.positionals.is_empty() {
        if std::io::stdin().is_terminal() {
            None
        } else {
            std::io::read_to_string(std::io::stdin()).ok()
        }
    } else {
        None
    };
    let stdin = match piped.as_deref() {
        Some(text) => run_cmd::StdinText::Piped(text),
        None => run_cmd::StdinText::Tty,
    };
    let paths = run_cmd::RunPaths::from_process();
    let mut stderr = std::io::stderr().lock();
    let result = run_cmd::run(&options, stdin, &paths, &mut stderr);
    let _ = std::io::Write::flush(&mut stderr);
    drop(stderr);
    print!("{}", result.stdout);
    let _ = std::io::Write::flush(&mut std::io::stdout());
    result.code
}
