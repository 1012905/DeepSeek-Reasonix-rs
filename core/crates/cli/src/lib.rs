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
pub mod docs_manifest;
pub mod env;
pub mod exit_codes;
pub mod flags;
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
pub mod session_copy;
pub mod session_query;
pub mod sessions_maintenance;
pub mod text;
pub mod trust;
pub mod upgrade;

pub use build_info::{BuildInfo, DEFAULT_VERSION};
pub use route::{CliEnv, CliOutcome, Route, dispatch};

/// CLI entry point; returns the process exit code.
///
/// Mirrors the top-level dispatch of the reference `RunWithBuildInfo`: a
/// `--version`/`-v` before the verb stays single-line for script
/// compatibility, `version` accepts its own flags, and everything else routes
/// by subcommand name.
pub fn run_with_build_info(args: &[String], info: BuildInfo) -> i32 {
    let env = CliEnv::detected().with_completion(completion::CompletionValues::new(
        completion::runtime_values_for_process,
    ));
    let (cmd, _) = flags::normalize_command(args);
    let doctor_repair = migration::is_doctor_repair_command(args);
    if migration::should_run_legacy_migration(&cmd, doctor_repair) {
        let root = reasonix_config::RootEnv::process();
        migration::run_legacy_config_migration(&root, &mut |message| eprintln!("{message}"));
    }
    let outcome = dispatch(args, &info, &env);
    // The account flow prints as it goes — the approval code must reach the
    // terminal before the wait begins — so `execute` streams stdout itself.
    if outcome.code == crate::exit_codes::SUCCESS
        && let Route::Account { command } = &outcome.route
    {
        let mut emit = |text: &str| {
            print!("{text}");
            let _ = std::io::Write::flush(&mut std::io::stdout());
        };
        let result = crate::account::execute(
            command,
            &crate::account::AccountSetup::from_process(),
            &mut emit,
        );
        eprint!("{}", result.stderr);
        return result.code;
    }
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    if let Route::Import { options } = &outcome.route {
        let (stdout, stderr, code) = crate::import::execute(options);
        print!("{stdout}");
        eprint!("{stderr}");
        return code;
    }
    if let Route::Report { action } = &outcome.route
        && outcome.code == crate::exit_codes::SUCCESS
    {
        let (stdout, stderr, code) = crate::report::execute(action);
        print!("{stdout}");
        eprint!("{stderr}");
        return code;
    }
    if let Route::Mcp { action } = &outcome.route
        && outcome.code == crate::exit_codes::SUCCESS
    {
        let (stdout, stderr, code) = crate::mcp::execute(action);
        print!("{stdout}");
        eprint!("{stderr}");
        return code;
    }
    if let Route::SessionsMaintenance { verb, flags } = &outcome.route
        && outcome.code == 0
        && !flags.help
    {
        let (stdout, stderr, code) = crate::sessions_maintenance::execute(verb, flags);
        print!("{stdout}");
        eprint!("{stderr}");
        return code;
    }
    if let Route::Catalogs { catalog, flags } = &outcome.route
        && outcome.code == 0
        && !flags.help
    {
        let (stdout, stderr, code) = crate::catalogs::execute(catalog, flags);
        print!("{stdout}");
        eprint!("{stderr}");
        return code;
    }
    if let Route::Acp { flags } = &outcome.route {
        // A clean argv starts the stdio ACP service; help and validation
        // failures keep their parse-layer outcome instead of opening the loop.
        if outcome.code == 0 && !flags.help {
            if flags.bool("attach") {
                return acp_attach::run_attach();
            }
            return acp::run(flags, &info);
        }
    }
    if let Route::Run { flags, .. } = &outcome.route
        && outcome.code == 0
        && !flags.help
    {
        return run_once(flags);
    }
    outcome.code
}

/// Executes one `reasonix run` turn: resolve the prompt (positionals, else a
/// piped stdin), then hand the options to the one-shot. stdout carries the
/// assistant text; diagnostics stream to stderr while the turn runs.
fn run_once(flags: &flags::ParsedFlags) -> i32 {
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
