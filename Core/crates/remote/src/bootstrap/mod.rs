//! Starts and manages a detached `reasonix serve` on a remote host over an
//! established connection: detect the remote OS/arch, locate or install a
//! kernel, launch serve bound to a random loopback port with a file-based token
//! (never in argv), and record the result under the remote `~/.reasonix/remote`
//! so a later reconnect can reuse it.
//!
//! This is the bring-up path only. What a machine needs beyond it — the `-R`
//! forward that publishes a broker, the attach link, a far-side file layer over
//! SFTP — belongs to the sibling modules of this crate.
//!
//! Two seams carry everything: [`Conn`] runs one-shot commands and [`Files`]
//! holds the state files. A cold connect needs both, and a Windows far side
//! needs `Files` to answer `real_path`, because its shell will not resolve `~`.

pub mod error;
mod json;
mod loginenv;
mod platform;
mod shell;
mod state;

pub use error::{
    BootstrapError, BootstrapKind, BootstrapResult, EnvOutcome, KernelTooOld, NpmUnavailable,
    ReleaseUnsupported, UnsupportedRemote,
};
pub use install::{
    AUTO_ROUTES, Candidate, Route, ensure_binary, outdated, parse_candidates, probe_binaries,
};
pub use platform::{
    MIN_BROKERED_PANE_VERSION, MIN_PANE_VERSION, compare_versions, meets_min_version, pane_floor,
    parse_uname, parse_version, parse_windows_env,
};
pub use probe::{
    ROUTE_DOWNLOAD, ROUTE_REMOTE_FETCH, Report, RouteState, probe, route_closed, routes_for,
};
pub use shell::{
    HomeFuture, PosixShell, RemoteOs, WindowsShell, fetch_command, launch_flags, locate_command,
    logs_command, ps_command, ps_quote, serve_alive_command, serve_version_command, shell_for,
    stop_command, to_sftp_path, to_shell_path, windows_fetch_command,
};
pub use state::{
    REMOTE_BIN_DIR_NAME, REMOTE_DIR_NAME, ServeState, StatePaths, paths_for, uploaded_bin_path,
    workspace_slug,
};

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use crate::error::ExecError;
use crate::exec::{Cancel, ExecResult};
use crate::volume::{FileMode, Files, Mode};

/// How long a newly launched serve gets to publish its port.
// Go: bootstrap/bootstrap.go:510.
const PORT_POLL_LIMIT_MS: i64 = 20_000;
const PORT_POLL_STEP: Duration = Duration::from_millis(250);
/// A failed launch's cleanup is bounded so a hung channel cannot outlive the
/// answer the caller is waiting for.
const CLEANUP_LIMIT: Duration = Duration::from_secs(7);
const SCRIPT_CLEANUP_LIMIT: Duration = Duration::from_secs(5);

pub type ExecFuture<'a> = Pin<Box<dyn Future<Output = Result<ExecResult, ExecError>> + Send + 'a>>;
pub type FilesFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Arc<dyn Files>, ExecError>> + Send + 'a>>;
pub type SleepFuture<'a> = Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
pub type DownloadFuture<'a> =
    Pin<Box<dyn Future<Output = Result<CliDownload, ExecError>> + Send + 'a>>;
pub type BinaryFuture<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>, ExecError>> + Send + 'a>>;

/// One-shot remote commands, plus the launch that must outlive them. A
/// connection whose commands end every process they started overrides
/// `exec_detached`; one with nothing special to do runs it as any other command,
/// which is why that is a default method rather than a second trait.
// Go: bootstrap/bootstrap.go:30-41 Conn and Detacher.
pub trait Conn: Send + Sync {
    fn exec<'a>(&'a self, command: &'a str, cancel: &'a Cancel) -> ExecFuture<'a>;
    fn exec_detached<'a>(&'a self, command: &'a str, cancel: &'a Cancel) -> ExecFuture<'a> {
        self.exec(command, cancel)
    }
    /// The far side's file layer, or the reason this connection has none.
    fn files<'a>(&'a self, cancel: &'a Cancel) -> FilesFuture<'a>;
}

/// Wall time and waiting, so the reuse and lock paths are testable without the
/// suite's own clock.
pub trait Clock: Send + Sync {
    fn unix_millis(&self) -> i64;
    fn sleep<'a>(&'a self, for_how_long: Duration) -> SleepFuture<'a>;
}

/// The production clock: system time and the runtime's timer.
pub struct SystemClock;

impl Clock for SystemClock {
    fn unix_millis(&self) -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_millis() as i64)
            .unwrap_or_default()
    }

    fn sleep<'a>(&'a self, for_how_long: Duration) -> SleepFuture<'a> {
        Box::pin(tokio::time::sleep(for_how_long))
    }
}

static SYSTEM_CLOCK: SystemClock = SystemClock;

/// What one CLI release archive is and what it must hash to. The release-line
/// owner resolves it; the bootstrap only interpolates it into a fetch script.
// Go: releaseasset/cli.go:65 CLIDownload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CliDownload {
    /// The release archive.
    pub url: String,
    /// Its file name, which is also what the digest names.
    pub asset: String,
    /// Lowercase hex, 64 characters.
    pub sha256: String,
    /// The binary inside the archive.
    pub executable: String,
}

/// What one serve is started with, beyond where its state lives.
// Go: bootstrap/state.go:34 LaunchSpec.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LaunchSpec {
    pub bin: String,
    pub workspace: String,
    /// The remote loopback address an `-R` forward publishes the starting
    /// machine's broker on. Empty leaves this serve resolving providers of its own.
    pub broker_addr: String,
}

/// The install strategies a caller may name.
// Go: bootstrap/bootstrap.go:44-49.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Install {
    #[default]
    Auto,
    Npm,
    Upload,
    Never,
}

impl Install {
    /// The `serve_install` spelling a config entry carries.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Npm => "npm",
            Self::Upload => "upload",
            Self::Never => "never",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "" | "auto" => Some(Self::Auto),
            "npm" => Some(Self::Npm),
            "upload" => Some(Self::Upload),
            "never" => Some(Self::Never),
            _ => None,
        }
    }
}

/// Points a bootstrapped serve at the provider broker on the machine starting it.
/// An unset broker leaves that host resolving providers from its own config,
/// which is what makes it need its own API key.
// Go: bootstrap/bootstrap.go:77 Broker.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Broker {
    /// The remote loopback address an `-R` forward publishes it on.
    pub addr: String,
    pub token: String,
}

impl Broker {
    pub fn configured(&self) -> bool {
        !self.addr.is_empty() && !self.token.is_empty()
    }
}

/// Names and fetches the release a cold connect installs. `reasonix-remote` may
/// not reach the updater that owns release lines, so this seam carries that
/// knowledge in rather than holding a copy of it.
// Go: bootstrap/bootstrap.go:92-93 ResolveDownload and FetchBinary.
pub trait ReleaseSource: Send + Sync {
    /// Whether this line publishes a CLI archive for that target.
    fn supports(&self, version: &str, goos: &str, goarch: &str) -> Result<(), ReleaseUnsupported>;
    /// Names the archive so the remote can fetch it itself.
    fn resolve_download<'a>(
        &'a self,
        cancel: &'a Cancel,
        version: &'a str,
        goos: &'a str,
        goarch: &'a str,
    ) -> DownloadFuture<'a>;
    /// Fetches and verifies the archive here, for a machine that cannot reach it.
    fn fetch_binary<'a>(
        &'a self,
        cancel: &'a Cancel,
        version: &'a str,
        goos: &'a str,
        goarch: &'a str,
    ) -> BinaryFuture<'a>;
}

/// A step report the caller shows while bring-up runs: `(step, detail)`.
pub type Progress = dyn Fn(&str, &str) + Send + Sync;

/// What a connect may be asked to do beyond what the machine already has.
// Go: bootstrap/bootstrap.go:85 Options.
#[derive(Clone, Default)]
pub struct Options {
    /// Remote workspace path; may start with `~`.
    pub workspace: String,
    pub install: Install,
    /// Path to the running CLI binary, for a same-platform upload.
    pub local_binary: String,
    /// The target that binary was built for.
    pub local_goos: String,
    pub local_goarch: String,
    /// Exact local release a cross-platform download names.
    pub product_version: String,
    pub release: Option<Arc<dyn ReleaseSource>>,
    /// Version floor; empty leaves the flag probe as the only gate.
    pub min_version: String,
    pub broker: Broker,
    pub progress: Option<Arc<Progress>>,
    pub clock: Option<Arc<dyn Clock>>,
}

impl Options {
    fn progress(&self, step: &str, detail: &str) {
        if let Some(report) = &self.progress {
            report(step, detail);
        }
    }

    fn clock(&self) -> &dyn Clock {
        self.clock
            .as_deref()
            .map(|clock| clock as &dyn Clock)
            .unwrap_or(&SYSTEM_CLOCK)
    }
}

/// The outcome of a bring-up.
// Go: bootstrap/bootstrap.go:114 Result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub state: ServeState,
    /// The pre-shared auth token, read from or written to the token file.
    pub token: String,
    /// True when an already-running serve was reused.
    pub reused: bool,
    /// The workspace as the remote kernel spells it. `state.workspace` is the
    /// file layer's spelling, and on Windows the two are different strings.
    pub workspace: String,
}

/// Returns a running serve for (host, workspace), starting one if needed. This is
/// also the reconnect path: an existing live process is reused.
// Go: bootstrap/bootstrap.go:126 EnsureServe.
pub async fn ensure_serve(conn: &dyn Conn, opts: &Options) -> BootstrapResult<Outcome> {
    let idle = Cancel::new();
    let fs = conn.files(&idle).await.map_err(BootstrapError::Transport)?;
    opts.progress("detect", "");
    let (target, goos, goarch, home) = remote_for(conn, &*fs, &idle).await?;
    let workspace = resolve_workspace(&*target, &opts.workspace, &home);
    let paths = target.paths(&home, &workspace);

    if let Some(found) = try_reuse(conn, &*target, &*fs, &paths, opts, false, &workspace).await? {
        opts.progress("reuse", &found.state.addr);
        return Ok(found);
    }

    // Locate or install a usable kernel. A reattach never gets here, so it never
    // pays for the login-shell capture.
    let env = loginenv::capture(conn, &*target, &idle).await;
    let wrapped = loginenv::wrap(conn, &env);
    let runner: &dyn Conn = wrapped.as_conn();
    let (bin, version) = install::ensure_binary(
        runner, &env, &*target, &*fs, opts, &home, &goos, &goarch, &idle,
    )
    .await?;

    // Serialize only the short launch section across every client. Another caller
    // may have completed while this one installed, so re-check after the lock.
    opts.progress("waiting_lock", "");
    let guard = lock::acquire(&*fs, &paths, opts, &idle).await?;
    let result = reuse_or_launch(
        runner, &*target, &*fs, &paths, opts, &bin, &version, &workspace, true,
    )
    .await;
    guard.release().await;
    result
}

/// Under the held lock: another connect may have landed the serve while this one
/// was installing, so reuse is asked again before anything is launched.
#[allow(clippy::too_many_arguments)]
async fn reuse_or_launch(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    paths: &StatePaths,
    opts: &Options,
    bin: &str,
    version: &str,
    workspace: &str,
    held: bool,
) -> BootstrapResult<Outcome> {
    if let Some(found) = try_reuse(conn, target, fs, paths, opts, held, workspace).await? {
        opts.progress("reuse", &found.state.addr);
        return Ok(found);
    }
    // The recorded kernel was just declined and the record pointing at it is about
    // to be replaced. Stop it here or nothing ever will: the pid would outlive the
    // only note this side keeps of it.
    retire_replaced(conn, target, fs, paths).await;
    adopt::clear_dead_endpoint(conn, target, fs, paths).await?;
    launch_serve(conn, target, fs, paths, opts, bin, version, workspace).await
}

/// Which machine this is and where its files live. Every entry point needs both
/// before it can name a path, so the two are fetched together.
// Go: bootstrap/remoteos.go:49 remoteFor.
async fn remote_for(
    conn: &dyn Conn,
    fs: &dyn Files,
    cancel: &Cancel,
) -> BootstrapResult<(Box<dyn RemoteOs>, String, String, String)> {
    let (goos, goarch) = detect_platform(conn, cancel).await?;
    let target = shell_for(&goos);
    let home = target.home(fs, cancel).await?;
    Ok((target, goos, goarch, home))
}

/// Asks the machine what it is. `uname` answers on everything POSIX; a Windows
/// host is asked through PowerShell, the one interpreter every windowsShell
/// command already runs in — OpenSSH there may start cmd, PowerShell or Git Bash,
/// and Git Bash answers `uname` with MSYS_NT.
// Go: bootstrap/remoteos.go:73 detectPlatform.
pub async fn detect_platform(
    conn: &dyn Conn,
    cancel: &Cancel,
) -> BootstrapResult<(String, String)> {
    if let Ok(res) = conn.exec("uname -sm", cancel).await
        && let Ok(pair) = parse_uname(&String::from_utf8_lossy(&res.stdout))
    {
        return Ok(pair);
    }
    let res = conn
        .exec(&windows_identity(), cancel)
        .await
        .map_err(|source| {
            BootstrapError::Transport(ExecError::Transport {
                op: "identify remote".to_string(),
                message: source.to_string(),
            })
        })?;
    Ok(parse_windows_env(&String::from_utf8_lossy(&res.stdout))?)
}

/// The PowerShell identity probe: `$env:OS` and `$env:PROCESSOR_ARCHITECTURE`.
// Go: bootstrap/remoteos.go:86 windowsIdentity.
pub fn windows_identity() -> String {
    ps_command(&["$env:OS + ' ' + $env:PROCESSOR_ARCHITECTURE"])
}

/// Reads the recorded state and reports whether the process is alive.
// Go: bootstrap/bootstrap.go:271 Status.
pub async fn status(conn: &dyn Conn, workspace: &str) -> BootstrapResult<(ServeState, bool)> {
    let idle = Cancel::new();
    let fs = conn.files(&idle).await.map_err(BootstrapError::Transport)?;
    let (target, _, _, home) = remote_for(conn, &*fs, &idle).await?;
    let ws = resolve_workspace(&*target, workspace, &home);
    let paths = target.paths(&home, &ws);
    let Ok(st) = read_state(&*fs, &paths.state_json, &idle).await else {
        return Ok((ServeState::default(), false));
    };
    let alive = st.workspace == ws
        && valid_serve_addr(&st.addr)
        && pid_is_serve(conn, &*target, st.pid, &paths, &idle).await;
    Ok((st, alive))
}

/// Terminates the recorded process and removes its state files.
// Go: bootstrap/bootstrap.go:291 Stop.
pub async fn stop(conn: &dyn Conn, workspace: &str, cancel: &Cancel) -> BootstrapResult<()> {
    let fs = conn
        .files(cancel)
        .await
        .map_err(BootstrapError::Transport)?;
    let (target, _, _, home) = remote_for(conn, &*fs, cancel).await?;
    let ws = resolve_workspace(&*target, workspace, &home);
    let paths = target.paths(&home, &ws);
    let Ok(st) = read_state(&*fs, &paths.state_json, cancel).await else {
        return Ok(());
    };
    // Only signal the pid if it is still OUR serve: a recycled pid now owned by an
    // unrelated process must never be TERM/KILLed.
    if st.pid > 0 {
        conn.exec(&target.stop(st.pid, &paths), cancel)
            .await
            .map_err(|source| {
                BootstrapError::Transport(ExecError::Transport {
                    op: format!("stop pid {}", st.pid),
                    message: source.to_string(),
                })
            })?;
    }
    remove_serve_state(&*fs, &paths, cancel).await;
    Ok(())
}

/// Up to `n` tail lines of the serve log.
// Go: bootstrap/bootstrap.go:347 Logs.
pub async fn logs(
    conn: &dyn Conn,
    workspace: &str,
    n: i64,
    cancel: &Cancel,
) -> BootstrapResult<Vec<u8>> {
    let fs = conn
        .files(cancel)
        .await
        .map_err(BootstrapError::Transport)?;
    let (target, _, _, home) = remote_for(conn, &*fs, cancel).await?;
    let ws = resolve_workspace(&*target, workspace, &home);
    let paths = target.paths(&home, &ws);
    let res = conn.exec(&target.logs(&paths.log_file, n), cancel).await?;
    Ok(res.stdout)
}

/// Points the recorded serve at `broker`, when that serve follows its broker
/// file. A link that came back on a different remote port calls this so the
/// running kernel reaches the broker where it now is.
// Go: bootstrap/bootstrap.go:322 RepointBroker.
pub async fn repoint_broker(
    conn: &dyn Conn,
    workspace: &str,
    broker: &Broker,
    opts: &Options,
    cancel: &Cancel,
) -> BootstrapResult<()> {
    if !broker.configured() {
        return Ok(());
    }
    let fs = conn
        .files(cancel)
        .await
        .map_err(BootstrapError::Transport)?;
    let (target, _, _, home) = remote_for(conn, &*fs, cancel).await?;
    let ws = resolve_workspace(&*target, workspace, &home);
    let paths = target.paths(&home, &ws);
    let Ok(st) = read_state(&*fs, &paths.state_json, cancel).await else {
        return Ok(());
    };
    if !st.broker_file {
        return Ok(());
    }
    if adopt::rebind(&*fs, &paths, st, broker, opts, false, cancel)
        .await
        .is_none()
    {
        return Err(BootstrapError::ServeNotAttachable {
            reason: format!("could not re-point the serve for {ws} at its broker"),
        });
    }
    Ok(())
}

/// Decides what a recorded (or published) serve means for this connect. `None`
/// declines it and the caller replaces it; an error is a live serve that must be
/// neither reused nor replaced.
// Go: bootstrap/bootstrap.go:369 tryReuse.
async fn try_reuse(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    paths: &StatePaths,
    opts: &Options,
    held: bool,
    workspace: &str,
) -> BootstrapResult<Option<Outcome>> {
    let cancel = Cancel::new();
    let mut recorded = read_state(fs, &paths.state_json, &cancel).await;
    if let Ok(found) = &recorded
        && !record_is_live(conn, target, paths, found, &cancel).await
    {
        recorded = Err(BootstrapError::ServeDidNotStart {
            reason: "the recorded serve is not running".to_string(),
        });
    }
    let st = match recorded {
        Ok(st) => st,
        Err(_) => {
            match adopt::adopt_published(conn, target, fs, paths, opts, workspace, held).await? {
                Some(adopted) => adopted,
                None => return Ok(None),
            }
        }
    };
    if st.workspace != workspace {
        return Ok(None);
    }
    // A serve reading its broker from a file follows the latest connect; any other
    // keeps dialling the address it started with, which may be gone.
    let follows = opts.broker.configured() && st.broker_file;
    let mismatch = st.broker != opts.broker.addr && !follows;
    // Only a serve pinned to a fixed broker address, asked to take another, is
    // known to be a stale connect's own. Every other mismatch is a serve some other
    // start chose how to resolve providers for.
    if mismatch && !st.broker.is_empty() && !st.broker_file && opts.broker.configured() {
        return Ok(None);
    }
    if mismatch {
        return Err(BootstrapError::ServeProviderMismatch { pid: st.pid });
    }
    // Alive is not the same question as usable: handing back a kernel from a line
    // with no pane hub is how a workspace opened onto one answering 405.
    if !meets_min_version(&st.version, &opts.min_version) {
        return Ok(None);
    }
    // The record is informational; the workspace-derived path is the authority, so
    // a tampered record cannot make us read an arbitrary file.
    let token = read_token(fs, &paths.token_file, &cancel)
        .await
        .map_err(|_| BootstrapError::ServeNotAttachable {
            reason: format!("pid {} has no readable token file", st.pid),
        })?;
    if follows {
        // Written on every reuse, not only when the address moved: a broker
        // restarted on the same port holds a new token.
        return Ok(
            adopt::rebind(fs, paths, st, &opts.broker, opts, held, &cancel)
                .await
                .map(|rebound| Outcome {
                    workspace: target.native_path(&rebound.workspace),
                    state: rebound,
                    token,
                    reused: true,
                }),
        );
    }
    Ok(Some(Outcome {
        workspace: target.native_path(&st.workspace),
        state: st,
        token,
        reused: true,
    }))
}

/// Starts a detached serve under the held lock and records it.
// Go: bootstrap/bootstrap.go:188 launchServe.
#[allow(clippy::too_many_arguments)]
async fn launch_serve(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    paths: &StatePaths,
    opts: &Options,
    bin: &str,
    version: &str,
    workspace: &str,
) -> BootstrapResult<Outcome> {
    let cancel = Cancel::new();
    let token = generate_token()?;
    fs.mkdir_all(&paths.dir, &cancel)
        .await
        .map_err(BootstrapError::Transport)?;
    let _ = fs
        .chmod(&paths.dir, FileMode::from_bits(0o700), &cancel)
        .await;
    write_atomic(
        fs,
        &paths.token_file,
        format!("{token}\n").as_bytes(),
        0o600,
        &cancel,
    )
    .await
    .map_err(|source| {
        BootstrapError::Transport(ExecError::Transport {
            op: "write token".to_string(),
            message: source.to_string(),
        })
    })?;
    if opts.broker.configured() {
        write_broker(fs, paths, &opts.broker, &cancel).await?;
    }
    opts.progress("launch", "");
    let spec = LaunchSpec {
        bin: bin.to_string(),
        workspace: workspace.to_string(),
        broker_addr: opts.broker.addr.clone(),
    };
    let script = target.launch_script(&spec, paths);
    if let Some((path, body)) = &script
        && write_atomic(fs, path, body, 0o600, &cancel).await.is_err()
    {
        cleanup_failed_launch(conn, target, fs, paths, 0).await;
        return Err(BootstrapError::Transport(ExecError::Transport {
            op: "write launch script".to_string(),
            message: "the remote could not store the launch script".to_string(),
        }));
    }
    let launch_res = match conn
        .exec_detached(&target.launch(&spec, paths), &cancel)
        .await
    {
        Ok(res) => res,
        Err(source) => {
            remove_script(fs, &script).await;
            cleanup_failed_launch(conn, target, fs, paths, 0).await;
            return Err(BootstrapError::Transport(ExecError::Transport {
                op: "launch".to_string(),
                message: source.to_string(),
            }));
        }
    };
    let mut pid = String::from_utf8_lossy(&launch_res.stdout)
        .trim()
        .parse::<i64>()
        .unwrap_or(0);

    opts.progress("health_check", "");
    let addr = match poll_port_file(fs, &paths.port_file, opts, &cancel).await {
        Ok(addr) => addr,
        Err(error) => {
            remove_script(fs, &script).await;
            cleanup_failed_launch(conn, target, fs, paths, pid).await;
            return Err(error);
        }
    };
    // --pid-file is authoritative when available. The stale port and pid files
    // were cleared before this launch, once their serve was known dead.
    pid = read_pid_file(fs, &paths.pid_file, &cancel)
        .await
        .unwrap_or(pid);
    if pid <= 0 || !pid_is_serve(conn, target, pid, paths, &cancel).await {
        remove_script(fs, &script).await;
        cleanup_failed_launch(conn, target, fs, paths, pid).await;
        return Err(BootstrapError::ServeDidNotStart {
            reason: "the launched process is not a reasonix serve".to_string(),
        });
    }
    remove_script(fs, &script).await;

    let st = ServeState {
        pid,
        addr: addr.clone(),
        workspace: workspace.to_string(),
        version: version.to_string(),
        token_file: paths.token_file.clone(),
        broker: opts.broker.addr.clone(),
        broker_file: opts.broker.configured(),
        log_file: paths.log_file.clone(),
        started_at: opts.clock().unix_millis() / 1000,
    };
    if let Err(error) = write_atomic(
        fs,
        &paths.state_json,
        st.marshal().as_bytes(),
        0o600,
        &cancel,
    )
    .await
    {
        cleanup_failed_launch(conn, target, fs, paths, pid).await;
        return Err(BootstrapError::Transport(ExecError::Transport {
            op: "write state".to_string(),
            message: error.to_string(),
        }));
    }
    opts.progress("ready", &addr);
    Ok(Outcome {
        workspace: target.native_path(workspace),
        state: st,
        token,
        reused: false,
    })
}

/// Points a serve at this connect's broker. Address and token go in one file
/// replaced whole, so no read pairs one connect's token with another's port.
// Go: bootstrap/bootstrap.go:426 writeBroker.
pub(crate) async fn write_broker(
    fs: &dyn Files,
    paths: &StatePaths,
    broker: &Broker,
    cancel: &Cancel,
) -> BootstrapResult<()> {
    let _ = fs
        .chmod(&paths.dir, FileMode::from_bits(0o700), cancel)
        .await;
    let body = format!("{}\n{}\n", broker.addr, broker.token);
    write_atomic(fs, &paths.broker_endpoint, body.as_bytes(), 0o600, cancel)
        .await
        .map_err(|source| {
            BootstrapError::Transport(ExecError::Transport {
                op: "write broker endpoint".to_string(),
                message: source.to_string(),
            })
        })
}

/// Stops the recorded serve only after reuse permits replacement. An attachment
/// refusal returns before this path can signal a live serve.
// Go: bootstrap/bootstrap.go:465 retireReplaced.
async fn retire_replaced(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    paths: &StatePaths,
) {
    let cancel = Cancel::new();
    let Ok(st) = read_state(fs, &paths.state_json, &cancel).await else {
        return;
    };
    if st.pid <= 0 || !pid_is_serve(conn, target, st.pid, paths, &cancel).await {
        return;
    }
    let _ = conn.exec(&target.stop(st.pid, paths), &cancel).await;
}

/// Whether the pid is running AND is a reasonix serve, so PID reuse cannot make an
/// unrelated process look like one.
// Go: bootstrap/bootstrap.go:478 pidIsServe.
pub(crate) async fn pid_is_serve(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    pid: i64,
    paths: &StatePaths,
    cancel: &Cancel,
) -> bool {
    if pid <= 0 {
        return false;
    }
    conn.exec(&target.alive(pid, paths), cancel)
        .await
        .map(|res| String::from_utf8_lossy(&res.stdout).trim() == "1")
        .unwrap_or(false)
}

/// Whether a record points at a process that is still a serve on this workspace's
/// port. The address has to be usable too: a record naming a process that never
/// published is not a live endpoint anyone can attach to.
// Go: bootstrap/adopt.go:69 recordIsLive.
pub(crate) async fn record_is_live(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    paths: &StatePaths,
    st: &ServeState,
    cancel: &Cancel,
) -> bool {
    st.pid > 0
        && valid_serve_addr(&st.addr)
        && pid_is_serve(conn, target, st.pid, paths, cancel).await
}

pub(crate) async fn read_state(
    fs: &dyn Files,
    path: &str,
    cancel: &Cancel,
) -> BootstrapResult<ServeState> {
    let (data, _, _) = fs
        .read_file(path, 1 << 20, cancel)
        .await
        .map_err(BootstrapError::Transport)?;
    ServeState::unmarshal(&data).map_err(|reason| BootstrapError::ServeNotAttachable { reason })
}

pub(crate) async fn read_token(
    fs: &dyn Files,
    path: &str,
    cancel: &Cancel,
) -> Result<String, ExecError> {
    let (data, _, _) = fs.read_file(path, 64 << 10, cancel).await?;
    let token = String::from_utf8_lossy(&data).trim().to_string();
    if token.is_empty() {
        return Err(ExecError::Unparsable {
            op: "read serve token".to_string(),
            message: "empty token file".to_string(),
        });
    }
    Ok(token)
}

/// Reads the port file the newly created serve writes, until it names an address.
// Go: bootstrap/bootstrap.go:509 pollPortFile.
async fn poll_port_file(
    fs: &dyn Files,
    port_file: &str,
    opts: &Options,
    cancel: &Cancel,
) -> BootstrapResult<String> {
    let deadline = opts.clock().unix_millis() + PORT_POLL_LIMIT_MS;
    loop {
        if let Ok((data, _, _)) = fs.read_file(port_file, 128, cancel).await {
            let addr = String::from_utf8_lossy(&data).trim().to_string();
            if valid_serve_addr(&addr) {
                return Ok(addr);
            }
        }
        if cancel.is_cancelled() {
            return Err(BootstrapError::Cancelled {
                op: "wait for the serve port".to_string(),
            });
        }
        if opts.clock().unix_millis() > deadline {
            return Err(BootstrapError::ServeDidNotStart {
                reason: "it did not within 20s".to_string(),
            });
        }
        opts.clock().sleep(PORT_POLL_STEP).await;
    }
}

/// Loopback and a real port, which is all a serve may publish.
// Go: bootstrap/bootstrap.go:530 validServeAddr.
pub fn valid_serve_addr(addr: &str) -> bool {
    let Some((host, port)) = addr.trim().rsplit_once(':') else {
        return false;
    };
    host == "127.0.0.1"
        && matches!(port.parse::<u32>(), Ok(number) if (1..=65535).contains(&number))
}

pub(crate) async fn read_pid_file(fs: &dyn Files, pid_file: &str, cancel: &Cancel) -> Option<i64> {
    let (data, _, _) = fs.read_file(pid_file, 64, cancel).await.ok()?;
    let pid = String::from_utf8_lossy(&data).trim().parse::<i64>().ok()?;
    (pid > 0).then_some(pid)
}

/// Ends a launch that will not be used: stop the process, then clear the record.
// Go: bootstrap/bootstrap.go:551 cleanupFailedLaunch.
pub(crate) async fn cleanup_failed_launch(
    conn: &dyn Conn,
    target: &dyn RemoteOs,
    fs: &dyn Files,
    paths: &StatePaths,
    mut pid: i64,
) {
    let cancel = Cancel::new();
    let bounded = async {
        if pid <= 0 {
            pid = read_pid_file(fs, &paths.pid_file, &cancel)
                .await
                .unwrap_or(0);
        }
        if pid > 0 {
            let _ = conn.exec(&target.stop(pid, paths), &cancel).await;
        }
        remove_serve_state(fs, paths, &cancel).await;
    };
    let _ = tokio::time::timeout(CLEANUP_LIMIT, bounded).await;
}

/// Deletes every file one serve's record is made of. One list, because the two
/// callers that clear it had a copy each: the broker token was added to what a
/// launch writes and to neither of them, so a failed launch would leave this
/// machine's provider credential on the remote.
// Go: bootstrap/bootstrap.go:567 removeServeState.
pub(crate) async fn remove_serve_state(fs: &dyn Files, paths: &StatePaths, cancel: &Cancel) {
    for path in [
        &paths.state_json,
        &paths.token_file,
        &paths.broker_token_file,
        &paths.broker_endpoint,
        &paths.port_file,
        &paths.pid_file,
    ] {
        if !path.is_empty() {
            let _ = fs.remove(path, false, cancel).await;
        }
    }
}

/// Spells a workspace the way the file layer addresses it. Only the target machine
/// can say what an absolute path looks like there.
// Go: bootstrap/bootstrap.go:579 resolveWorkspace.
pub fn resolve_workspace(target: &dyn RemoteOs, workspace: &str, home: &str) -> String {
    let workspace = workspace.trim();
    if workspace.is_empty() || workspace == "~" {
        return home.to_string();
    }
    let root = home.trim_end_matches('/');
    if let Some(rest) = target.home_relative(workspace) {
        return format!("{root}/{rest}");
    }
    if let Some(abs) = target.absolute(workspace) {
        return abs;
    }
    format!("{root}/{workspace}")
}

/// The pre-shared serve token: 32 CSPRNG bytes as hex, never in argv.
// Go: bootstrap/bootstrap.go:594 generateToken.
pub fn generate_token() -> BootstrapResult<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| {
        BootstrapError::Transport(ExecError::Transport {
            op: "generate serve token".to_string(),
            message: "the system random source is unavailable".to_string(),
        })
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) async fn write_atomic(
    fs: &dyn Files,
    path: &str,
    data: &[u8],
    perm: u32,
    cancel: &Cancel,
) -> Result<(), ExecError> {
    fs.write_file_atomic(path, data, FileMode::from_bits(perm), cancel)
        .await
}

/// A launch script is this connect's own and goes on every path out of the launch,
/// the failure paths included: it names the flags and files of a kernel the far
/// side may keep running for another client.
async fn remove_script(fs: &dyn Files, script: &Option<(String, Vec<u8>)>) {
    if let Some((path, _)) = script {
        let cancel = Cancel::new();
        let _ = tokio::time::timeout(SCRIPT_CLEANUP_LIMIT, fs.remove(path, false, &cancel)).await;
    }
}

/// How that machine's files are reached: `sftp`, or `exec` when its server refuses
/// the subsystem and scripts stand in.
// Go: sftpfs.ModeOf.
pub fn files_mode(fs: &dyn Files) -> Option<Mode> {
    fs.mode()
}

mod adopt;
mod install;
mod lock;
mod probe;

#[cfg(test)]
mod tests;
