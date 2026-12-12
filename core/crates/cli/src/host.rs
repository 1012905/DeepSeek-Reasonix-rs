//! The frontend seam a process binary fills in: the CLI crate decides argv,
//! flags, and refusals, while the binary owns the kernel boot the crate may
//! not link (ADR-0001). A build that injects nothing answers with a typed
//! refusal instead of pretending the surface exists.

use std::path::PathBuf;

use crate::build_info::BuildInfo;
use crate::completion;
use crate::route::{CliEnv, Route, dispatch_with_host};

/// Authentication a serve frontend was asked to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServeAuth {
    /// Explicit `--auth none`: reads are open; mutations still need the token.
    None,
    /// Token mode. Neither field set asks the host to generate one.
    Token {
        token: Option<String>,
        token_file: Option<PathBuf>,
    },
}

/// Everything the CLI decided before a host may bind a socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeOptions {
    pub addr: String,
    pub auth: ServeAuth,
    pub dir: PathBuf,
    pub page: Option<PathBuf>,
    pub port_file: Option<PathBuf>,
    pub pid_file: Option<PathBuf>,
}

/// The kernel-side executor a process binary binds into the CLI.
pub trait HostFrontend: Send + Sync {
    fn serve(&self, opts: ServeOptions) -> i32;
}

/// The no-injection answer: the binary did not bind a serve host.
pub const HOST_NOT_LINKED: &str = "serve: no host frontend is linked into this binary";

/// A build that only parses: serve is refused rather than half-run.
pub struct NoHost;

impl HostFrontend for NoHost {
    fn serve(&self, _opts: ServeOptions) -> i32 {
        eprintln!("{HOST_NOT_LINKED}");
        crate::exit_codes::USAGE
    }
}

/// CLI entry point with a host frontend; returns the process exit code.
pub fn run_with_host(args: &[String], info: BuildInfo, host: &dyn HostFrontend) -> i32 {
    let env = CliEnv::detected().with_completion(completion::CompletionValues::new(
        completion::runtime_values_for_process,
    ));
    let (cmd, _) = crate::flags::normalize_command(args);
    let doctor_repair = crate::migration::is_doctor_repair_command(args);
    if crate::migration::should_run_legacy_migration(&cmd, doctor_repair) {
        let root = reasonix_config::RootEnv::process();
        crate::migration::run_legacy_config_migration(&root, &mut |message| eprintln!("{message}"));
    }
    let outcome = dispatch_with_host(args, &info, &env, Some(host));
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
                return crate::acp_attach::run_attach();
            }
            return crate::acp::run(flags, &info);
        }
    }
    // The one-shot run composes its own boot over the cli-allowed crates, so it
    // needs no injected host; a parse-layer refusal keeps its own code.
    if let Route::Run { flags, .. } = &outcome.route
        && outcome.code == 0
        && !flags.help
    {
        return crate::run_once(flags);
    }
    outcome.code
}
