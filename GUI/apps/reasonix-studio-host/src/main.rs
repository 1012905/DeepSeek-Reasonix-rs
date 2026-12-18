//! Command reasonix-studio-host runs Studio's kernel behind a loopback socket.
//!
//! Rust rewrite of `reference/.../cmd/reasonix-studio-host` (docs/contracts/
//! host.md): the binary owns argv precedence, flag parsing, the credential,
//! the handshake and act lines, the phase log, and the lease; the kernel
//! composition it drives lives in `reasonix_assembly::host` — binaries reach
//! the kernel through assembly only (ADR-0001).

#![forbid(unsafe_code)]

#[allow(dead_code)] // wired with the notify slice (toast show, quit on end)
mod acts;
mod args;
mod credential;
mod goflag;
mod grants;
mod handoff;
mod handshake;
mod lastline;
mod lease;
mod phases;
mod precedence;
mod shell;
mod telemetry;

use lastline::LastLine;
use std::io::Write;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

const BIN: &str = "reasonix-studio-host";

/// Go `var version = "dev"` stamped at release: the pipeline sets
/// REASONIX_VERSION, and an unstamped build names itself a development one
/// (ADR-0001 key choice 5).
fn kernel_version() -> &'static str {
    option_env!("REASONIX_VERSION").unwrap_or("dev")
}

type Log = Arc<LastLine>;

/// The build this host is, unless the shell stated which Studio it is running
/// (Go `version`, stamped at release through `REASONIX_VERSION`).
fn build_version() -> &'static str {
    const STAMPED: Option<&'static str> = option_env!("REASONIX_VERSION");
    match STAMPED {
        Some(v) if !v.trim().is_empty() => v.trim(),
        _ => "dev",
    }
}

fn default_version(stated: &str) -> &str {
    if stated.trim().is_empty() {
        build_version()
    } else {
        stated
    }
}

/// Names the application this host runs inside for the module host, with the
/// environment this process read at start (Go `modhost.SetEmbedder`). An
/// unpackaged launch names no application, which clears the registration.
fn register_modhost_embedder(parsed: &args::Args) {
    reasonix_assembly::host::register_embedder(
        &parsed.studio_app,
        std::env::vars_os()
            .map(|(key, value)| format!("{}={}", key.to_string_lossy(), value.to_string_lossy()))
            .collect(),
    );
}

fn main() -> ExitCode {
    // Before flag parsing: re-entry modes whose argv belongs to an update or a
    // schedule, never to this host's flag set (docs/contracts/host.md §1.1).
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match precedence::classify(&argv) {
        precedence::Precedence::MacHandoff => {
            return ExitCode::from(handoff::run_mac(&argv, &mut std::io::stderr()));
        }
        precedence::Precedence::TreeHandoff => {
            return ExitCode::from(handoff::run_tree(&argv, &mut std::io::stderr()));
        }
        precedence::Precedence::ScheduleExec => {
            // The child's argv is the schedule's from `exec` on: it never
            // reaches the host flag set (host.md §5.3).
            let code = reasonix_assembly::schedule::exec(&argv[2..], &mut std::io::stderr());
            return ExitCode::from(code as u8);
        }
        precedence::Precedence::Host => {}
    }
    let parsed = match args::parse(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{BIN}: {e}");
            eprintln!("{}", args::usage());
            return ExitCode::from(2);
        }
    };
    if parsed.strip_package_grants {
        let code = grants::run(
            &parsed.studio_app,
            &mut std::io::stdout().lock(),
            &mut std::io::stderr().lock(),
        );
        return ExitCode::from(code as u8);
    }
    // Go `modhost.SetEmbedder` runs here, before anything answers: the app this
    // host runs inside and the environment it read at start (host.md §1.2).
    register_modhost_embedder(&parsed);
    if parsed.instance_id {
        println!("{}", reasonix_assembly::host::instance_id());
        return ExitCode::from(0);
    }
    // From here the launch is recorded: a clean exit removes the crash file,
    // any other leaves it with the code and the last line this host reported.
    let shell = crate::shell::ShellIdentity::from_args(&parsed);
    // The update capability is the shell's account of itself: a launch that
    // stated all three owns one, and anything less is nil (host.md §6.6).
    let install = shell.update_host();
    let log: Log = Arc::new(LastLine::new());
    let fatal = reasonix_assembly::host::install_fatal_log(
        &parsed.crash_dir,
        default_version(&shell.version),
    );
    let code = run(parsed, log.clone(), install);
    if code == 0 {
        fatal.release();
    } else {
        fatal.record(code, &log.last());
    }
    ExitCode::from(code)
}

fn log_line(log: &Log, msg: &str) {
    let _ = log.write_bytes(format!("{BIN}: {msg}\n").as_bytes());
}

/// Writes through the shared log so phase lines and error lines race for the
/// last `reasonix-studio-host:` line the way Go's single `logs` writer makes
/// them.
struct PhaseWriter(Log);

impl Write for PhaseWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write_bytes(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn run(parsed: args::Args, log: Log, install: Option<reasonix_assembly::host::HostInstall>) -> u8 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            log_line(&log, &e.to_string());
            return 1;
        }
    };
    runtime.block_on(host_run(parsed, log, install))
}

async fn host_run(
    parsed: args::Args,
    log: Log,
    install: Option<reasonix_assembly::host::HostInstall>,
) -> u8 {
    let phases: Arc<Mutex<phases::StartupPhases<PhaseWriter>>> = Arc::new(Mutex::new(
        phases::StartupPhases::new(PhaseWriter(log.clone())),
    ));
    let on_phase: Arc<dyn Fn(&str) + Send + Sync> = {
        let phases = phases.clone();
        Arc::new(move |name: &str| {
            let mut p = phases.lock().unwrap_or_else(|p| p.into_inner());
            p.mark(name);
        })
    };
    let on_log: Arc<dyn Fn(&str) + Send + Sync> = {
        let log = log.clone();
        Arc::new(move |msg: &str| log_line(&log, msg))
    };

    // Either signal or the parent letting go of the lease ends the context;
    // the lease's EOF is the whole message, identically on every platform.
    let cancel = CancellationToken::new();
    {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            cancel.cancel();
        });
    }
    // The registration happens here, on this task, and not inside the spawned
    // one: `signal()` installs the handler when it is called, so a task that
    // only registers once the runtime schedules it can lose the race against a
    // SIGTERM that arrives just after the parent reads the handshake line, and
    // the process then dies by the default disposition instead of draining to
    // exit 0. This is the flake `a_terminated_host_exits_cleanly` hit on a
    // loaded runner.
    #[cfg(unix)]
    if let Ok(mut sigterm) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        let cancel = cancel.clone();
        tokio::spawn(async move {
            sigterm.recv().await;
            cancel.cancel();
        });
    }
    let supervised = lease::parent_lease() == lease::Lease::Supervised;
    if supervised {
        tokio::spawn(lease::watch_lease(cancel.clone()));
    }

    // The credential is minted here rather than read (host.md §2.1) and the
    // gate is built around it; nothing from configuration reaches it.
    let token = match credential::launch_credential() {
        Ok(token) => token,
        Err(e) => {
            log_line(&log, &e.to_string());
            return 1;
        }
    };
    let page = if parsed.page.as_os_str().is_empty() {
        None
    } else {
        Some(parsed.page.clone())
    };
    let boot = match reasonix_assembly::host::prepare(reasonix_assembly::host::HostBootOptions {
        page,
        token: token.clone(),
        token_mode: false,
        listen_addr: None,
        app_exe: parsed.studio_app.clone(),
        on_phase,
        on_log,
        cwd: std::env::current_dir().unwrap_or_default(),
        supervised,
        version: kernel_version().to_owned(),
        install,
        studio_crash_dir: Some(parsed.crash_dir.clone()),
        // The window asks for its own surfaces (Go `grantHostCapabilities`).
        grants: reasonix_assembly::host::window_grants(kernel_version()),
    })
    .await
    {
        Ok(boot) => boot,
        Err(e) => {
            log_line(&log, &e.to_string());
            return 1;
        }
    };

    // The handshake goes down the pipe the parent already holds, after bind
    // and before serving; the acts share the same stdout, one line each.
    let mut out = std::io::stdout().lock();
    let said = handshake::Handshake {
        version: handshake::HANDSHAKE_VERSION,
        origin: boot.origin.clone(),
        token: boot.token.clone(),
    };
    if handshake::announce(&mut out, &said).is_err() {
        log_line(&log, "the handshake could not reach the shell");
        return 1;
    }
    {
        let mut p = phases.lock().unwrap_or_else(|p| p.into_inner());
        p.mark(phases::ANNOUNCE);
    }

    // The reporter starts only after the shell has its handshake: a slow ingest
    // must never sit between the parent and the origin/token it is waiting for.
    let telemetry = telemetry::start(telemetry::Options::production(
        boot.consent.clone(),
        reasonix_assembly::host_telemetry::user_config_path(),
        reasonix_assembly::host_telemetry::telemetry_state_dir(),
        kernel_version().to_owned(),
        {
            let log = log.clone();
            Arc::new(move |msg: &str| log_line(&log, msg))
        },
    ));

    let served = reasonix_assembly::host::serve_until(boot, cancel.cancelled_owned()).await;
    if let Some(telemetry) = telemetry {
        telemetry.shutdown().await;
    }
    match served {
        Ok(()) => 0,
        Err(e) => {
            log_line(&log, &e.to_string());
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The embedder registry is process-global, so the tests that set it are
    /// serialized against each other.
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        static TEST_LOCK: Mutex<()> = Mutex::new(());
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn a_launch_registers_the_studio_app_as_the_modhost_embedder() {
        let _serial = serial();
        let parsed = args::Args {
            studio_app: std::path::PathBuf::from(
                "/Applications/Reasonix Studio.app/Contents/MacOS/Studio",
            ),
            ..args::Args::default()
        };
        register_modhost_embedder(&parsed);
        assert_eq!(
            reasonix_assembly::host::registered_embedder(),
            "/Applications/Reasonix Studio.app/Contents/MacOS/Studio",
            "the host boot never registered the application it runs inside"
        );
        assert!(
            !reasonix_assembly::host::registered_environ().is_empty(),
            "the launch's environment travels with the embedder"
        );
    }

    #[test]
    fn an_unpackaged_launch_clears_the_embedder() {
        let _serial = serial();
        let packaged = args::Args {
            studio_app: std::path::PathBuf::from("studio-app"),
            ..args::Args::default()
        };
        register_modhost_embedder(&packaged);
        assert_eq!(reasonix_assembly::host::registered_embedder(), "studio-app");
        register_modhost_embedder(&args::Args::default());
        assert_eq!(reasonix_assembly::host::registered_embedder(), "");
    }
}
