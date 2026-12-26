//! One running browser and the connection that drives it, plus the arguments that start it
//! (Go `engine.go`). Teardown is where a process launched here differs from an endpoint a host
//! owns; the connection, the fan-out and the start handshake are the same in both.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::conn::{Conn, Event, Subscription};
use super::fail::{BrowserError, LaunchCause};
use super::transport::{Transport, WsTransport};
use crate::process::pid_alive;
use crate::proctree::{self, KillOutcome, TreeGuard};

/// How long a browser gets to reach a working connection (Go `launchTimeout`).
pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a graceful quit is asked for before the tree is ended (Go `closeTimeout`).
pub const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
/// Go's `usePipe`, held false: the pipe arm needs the child's descriptors 3 and 4, and
/// no safe std leg places a file at an fd number, so this port dials the port.
pub const USE_PIPE: bool = false;

/// A headless tab otherwise gets a viewport too small for most layouts.
const VIEWPORT_WIDTH: u32 = 1280;
const VIEWPORT_HEIGHT: u32 = 900;
/// How often the port file is re-read while the browser chooses its port.
const ACTIVE_PORT_POLL: Duration = Duration::from_millis(50);
/// The file a browser names its chosen port in, inside its own profile directory.
const ACTIVE_PORT_FILE: &str = "DevToolsActivePort";
/// The lock a running browser holds on its profile, and the only cause it leaves.
const SINGLETON_LOCK: &str = "SingletonLock";
/// The prefix the second line of the port file must carry to be a browser endpoint.
const BROWSER_PATH_PREFIX: &str = "/devtools/browser/";
/// How much of a failed start's stderr is kept, because that is where a browser that
/// refuses to run says so.
const STDERR_TAIL_BYTES: usize = 4 * 1024;
/// Browser-level events, which the wire leaves without a session.
const BROWSER_LEVEL: &str = "";

/// What one browser process starts with. `profile_dir` is its own: a browser never runs
/// on the person's everyday profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    /// The executable to run; empty lets discovery pick the browser.
    pub executable: String,
    /// The profile directory the browser is given, and the pool's key.
    pub profile_dir: String,
    /// True opens no window.
    pub headless: bool,
}

/// The argument list Go's `launchArgs` builds: six fixed flags, the OS arm, the headless
/// switch, the debugging endpoint, then the page. macOS is `"macos"`, not Go's `"darwin"`.
pub fn launch_args(spec: &LaunchSpec, goos: &str, use_pipe: bool) -> Vec<String> {
    let mut args: Vec<String> = vec![
        format!("--user-data-dir={}", spec.profile_dir),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-sync".to_string(),
        "--disable-features=Translate,MediaRouter".to_string(),
        format!("--window-size={VIEWPORT_WIDTH},{VIEWPORT_HEIGHT}"),
    ];
    match goos {
        "macos" => args.push("--use-mock-keychain".to_string()),
        "linux" => args.push("--password-store=basic".to_string()),
        _ => {}
    }
    if spec.headless {
        args.push("--headless=new".to_string());
    }
    args.push(
        if use_pipe {
            "--remote-debugging-pipe"
        } else {
            "--remote-debugging-port=0"
        }
        .to_string(),
    );
    args.push("about:blank".to_string());
    args
}

/// What a browser must answer before it counts as started. A download lands outside
/// the workspace, where nothing the host observes can say it happened, so none is
/// allowed and each refusal is reported.
pub(crate) fn start_commands() -> [(&'static str, Option<Value>); 3] {
    [
        ("Browser.getVersion", None),
        (
            "Target.setDiscoverTargets",
            Some(serde_json::json!({ "discover": true })),
        ),
        (
            "Browser.setDownloadBehavior",
            Some(serde_json::json!({ "behavior": "deny", "eventsEnabled": true })),
        ),
    ]
}

/// One running browser and the connection that drives it.
pub struct Engine {
    spec: LaunchSpec,
    conn: Conn,
    /// Zero when no browser was launched here, so its process is nobody's to end.
    pid: u32,
    exit: Arc<ExitState>,
    stderr: Arc<StderrTail>,
    listeners: Arc<Mutex<Registry>>,
    teardown: Mutex<Teardown>,
    /// Whether a quit was asked for; the connection shows it only once its reader runs.
    quit: AtomicBool,
}

/// What teardown changes, under one lock.
struct Teardown {
    /// The launched child's OS boundary, taken by the first kill.
    guard: Option<TreeGuard>,
    /// What that first kill established, which every later call reports.
    killed: Option<KillOutcome>,
}

/// The browser-level handlers every session on one engine shares.
#[derive(Default)]
struct Registry {
    /// Set by teardown, so a handler registered at the moment of death is not called.
    stopped: bool,
    next: u64,
    handlers: HashMap<u64, Handler>,
}

/// One browser-level event handler, kept until its listener is retired or the engine dies.
type Handler = Arc<dyn Fn(&Event) + Send + Sync>;

/// What the reaper learned when the child stopped, and the means to wait for it.
#[derive(Default)]
struct ExitState {
    /// The child's exit code, absent when a signal took it or nothing ran here.
    code: Mutex<Option<i32>>,
    /// Set once the child stopped, which a `None` code cannot tell from a running child.
    arrived: AtomicBool,
    wait: Condvar,
}

/// The last bytes a child wrote to its error stream.
#[derive(Default)]
struct StderrTail {
    bytes: Mutex<Vec<u8>>,
}

fn lock<T>(guard: &Mutex<T>) -> MutexGuard<'_, T> {
    guard.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ExitState {
    fn record(&self, code: Option<i32>) {
        *lock(&self.code) = code;
        self.arrived.store(true, Ordering::Release);
        self.wait.notify_all();
    }

    fn has_exited(&self) -> bool {
        self.arrived.load(Ordering::Acquire)
    }

    /// Wait out a graceful quit, and stop waiting when the deadline says the browser
    /// is not going to take the hint.
    fn wait(&self, timeout: Duration) {
        let until = Instant::now() + timeout;
        let mut code = lock(&self.code);
        while !self.has_exited() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            let (settled, _) = self
                .wait
                .wait_timeout(code, left)
                .unwrap_or_else(PoisonError::into_inner);
            code = settled;
        }
    }
}

impl StderrTail {
    fn append(&self, chunk: &[u8]) {
        let mut held = lock(&self.bytes);
        held.extend_from_slice(chunk);
        let over = held.len().saturating_sub(STDERR_TAIL_BYTES);
        if over > 0 {
            held.drain(..over);
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&lock(&self.bytes))
            .trim()
            .to_string()
    }
}

impl Engine {
    /// Wire a live connection to the fan-out, keeping the means to end whatever process
    /// sits behind it.
    fn arm(
        spec: LaunchSpec,
        transport: Box<dyn Transport>,
        pid: u32,
        guard: Option<TreeGuard>,
        exit: Arc<ExitState>,
        stderr: Arc<StderrTail>,
    ) -> Result<Arc<Self>, BrowserError> {
        let conn = Conn::new(transport);
        let listeners = Arc::new(Mutex::new(Registry::default()));
        let subscription = match conn.subscribe(BROWSER_LEVEL) {
            Ok(found) => found,
            Err(reason) => {
                // Nothing can be fed through a dead connection, so nothing is left
                // running once the reason goes back.
                if let Some(guard) = guard {
                    guard.kill();
                }
                return Err(reason);
            }
        };
        let feed = Arc::clone(&listeners);
        thread::spawn(move || pump(subscription, &feed));
        Ok(Arc::new(Self {
            spec,
            conn,
            pid,
            exit,
            stderr,
            listeners,
            teardown: Mutex::new(Teardown {
                guard,
                killed: None,
            }),
            quit: AtomicBool::new(false),
        }))
    }

    /// An engine over a pipe the caller owns, with no process here to end.
    pub(super) fn hosted(
        spec: LaunchSpec,
        transport: Box<dyn Transport>,
    ) -> Result<Arc<Self>, BrowserError> {
        Self::arm(spec, transport, 0, None, Arc::default(), Arc::default())
    }

    /// The connection this engine drives, which every session on it shares.
    pub fn conn(&self) -> &Conn {
        &self.conn
    }

    /// What this browser was started with, resolved executable included.
    pub fn spec(&self) -> &LaunchSpec {
        &self.spec
    }

    /// The launched browser's process id, or zero for one the host keeps.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether a command on this engine can still be answered.
    pub fn alive(&self) -> bool {
        if self.conn.is_closed() || self.exit.has_exited() {
            return false;
        }
        self.pid == 0 || pid_alive(self.pid)
    }

    /// Register a handler for browser-level events, shared by every session on this
    /// engine. Dropping the handle retires that one handler; [`Engine::kill`] ends them
    /// all.
    pub fn listen(&self, handle: impl Fn(&Event) + Send + Sync + 'static) -> Listener {
        let mut shared = lock(&self.listeners);
        let id = shared.next;
        shared.next += 1;
        shared.handlers.insert(id, Arc::new(handle));
        drop(shared);
        Listener {
            id,
            listeners: Arc::clone(&self.listeners),
        }
    }

    /// Ask the browser to quit and end the tree when it does not (Go `close`). A hosted
    /// browser is the host's to keep: this asks, then ends the connection only.
    pub fn close(&self) -> Option<KillOutcome> {
        if self.alive() && !self.quit.swap(true, Ordering::AcqRel) {
            let _ = self
                .conn
                .call(BROWSER_LEVEL, "Browser.close", None, Some(CLOSE_TIMEOUT));
            if self.pid != 0 {
                self.exit.wait(CLOSE_TIMEOUT);
            }
        }
        self.kill()
    }

    /// Stop every handler, end the child's whole tree, then drop the connection (Go
    /// `kill`). The first call establishes what the kill proved, every later one reports
    /// that same answer, and no quit is asked of an engine already torn down.
    pub fn kill(&self) -> Option<KillOutcome> {
        self.quit.store(true, Ordering::Release);
        lock(&self.listeners).stopped = true;
        let outcome = {
            let mut teardown = lock(&self.teardown);
            if let Some(done) = teardown.killed {
                Some(done)
            } else if let Some(guard) = teardown.guard.take() {
                let done = guard.kill();
                teardown.killed = Some(done);
                Some(done)
            } else {
                None
            }
        };
        let _ = self.conn.close();
        outcome
    }

    /// Ask each start command in turn, and name the first the browser did not answer.
    pub(super) fn negotiate(&self, timeout: Duration) -> Option<(&'static str, BrowserError)> {
        for (method, params) in start_commands() {
            let asked = self
                .conn
                .call(BROWSER_LEVEL, method, params.as_ref(), Some(timeout));
            if let Err(reason) = asked {
                return Some((method, reason));
            }
        }
        None
    }

    /// Name why this start did not reach a working connection.
    pub(super) fn start_failure(&self, reason: &BrowserError) -> BrowserError {
        launch_failure(&self.spec, &self.exit, &self.stderr, reason)
    }
}

/// Name why a start did not reach a working connection. A browser that exits at once on
/// a profile another browser holds leaves that browser's lock behind, which is the only
/// cause the host can see; a child that exited says what it wrote instead.
fn launch_failure(
    spec: &LaunchSpec,
    exit: &ExitState,
    stderr: &StderrTail,
    reason: &BrowserError,
) -> BrowserError {
    let held = fs::symlink_metadata(Path::new(&spec.profile_dir).join(SINGLETON_LOCK)).is_ok();
    let exited = exit.has_exited();
    let (cause, detail) = if held && exited {
        (
            LaunchCause::ProfileBusy,
            format!("another browser is already running on {}", spec.profile_dir),
        )
    } else if exited {
        let code = match *lock(&exit.code) {
            Some(code) => code.to_string(),
            None => "on a signal".to_string(),
        };
        (
            LaunchCause::Exited,
            with_stderr(
                &format!("{} exited {code} before answering", spec.executable),
                &stderr.text(),
            ),
        )
    } else {
        (
            LaunchCause::NoConnection,
            with_stderr(
                &format!(
                    "{} did not accept a debugging connection: {reason}",
                    spec.executable
                ),
                &stderr.text(),
            ),
        )
    };
    BrowserError::EngineFailed { cause, detail }
}

/// A start failure: the host's own sentence, then what the child wrote where it said so.
fn with_stderr(cause: &str, stderr: &str) -> String {
    if stderr.is_empty() {
        cause.to_string()
    } else {
        format!("{cause}; the browser wrote: {stderr}")
    }
}

/// Carry browser-level events from the connection's queue to every handler, off the
/// connection's own thread, and end when the connection does.
fn pump(mut events: Subscription, listeners: &Mutex<Registry>) {
    while let Some(event) = events.recv() {
        let handlers = {
            let shared = lock(listeners);
            if shared.stopped {
                continue;
            }
            shared.handlers.values().cloned().collect::<Vec<_>>()
        };
        for handler in handlers {
            handler(&event);
        }
    }
}

/// The handle to one browser-event listener.
pub struct Listener {
    id: u64,
    listeners: Arc<Mutex<Registry>>,
}

impl Listener {
    /// Retire this handler and no other. Idempotent, and the same end a drop reaches.
    pub fn cancel(&mut self) {
        lock(&self.listeners).handlers.remove(&self.id);
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Start a browser on its own profile and reach a working connection (Go `launch`).
pub fn launch(spec: &LaunchSpec) -> Result<Arc<Engine>, BrowserError> {
    let profile = Path::new(&spec.profile_dir);
    fs::create_dir_all(profile).map_err(|err| {
        failed(
            LaunchCause::Profile,
            format!("create the browser profile directory: {err}"),
        )
    })?;
    let deadline = Instant::now() + LAUNCH_TIMEOUT;
    let active_port = profile.join(ACTIVE_PORT_FILE);
    // A stale file would be read as the port this browser chose.
    let _ = fs::remove_file(&active_port);

    let mut command = Command::new(&spec.executable);
    command
        .args(launch_args(spec, std::env::consts::OS, USE_PIPE))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let spawned = proctree::spawn(&mut command).map_err(|err| {
        failed(
            LaunchCause::Spawn,
            format!("start {}: {err}", spec.executable),
        )
    })?;
    let (mut child, guard) = spawned.into_parts();
    let pid = guard.pid();
    let exit = Arc::new(ExitState::default());
    let stderr = Arc::new(StderrTail::default());
    drain(child.stderr.take(), Arc::clone(&stderr));
    reap(child, Arc::clone(&exit));

    let reached = wait_for_port(&active_port, &exit, deadline)
        .and_then(|(port, ws_path)| dial(&port, &ws_path));
    let transport = match reached {
        Ok(transport) => transport,
        Err(reason) => {
            // The attribution is read before the tree goes, because the child's own
            // exit is part of what it says.
            let attribution = launch_failure(spec, &exit, &stderr, &reason);
            guard.kill();
            return Err(attribution);
        }
    };
    let engine = Engine::arm(
        spec.clone(),
        Box::new(transport),
        pid,
        Some(guard),
        exit,
        stderr,
    )?;
    if let Some((_, reason)) = engine.negotiate(remaining(deadline)) {
        let attribution = engine.start_failure(&reason);
        engine.kill();
        return Err(attribution);
    }
    Ok(engine)
}

/// Go's `dialActivePort` apart from the dial: the browser writes the port it chose here,
/// so that file is the only ready signal a launched browser gives.
fn wait_for_port(
    path: &Path,
    exit: &ExitState,
    deadline: Instant,
) -> Result<(String, String), BrowserError> {
    loop {
        if let Some(found) = read_active_port(path) {
            return Ok(found);
        }
        // A browser that is gone never writes the file, and waiting for one that will
        // not arrive is how a launch failure loses its cause.
        if exit.has_exited() {
            return Err(BrowserError::Closed);
        }
        if Instant::now() >= deadline {
            return Err(BrowserError::Timeout);
        }
        thread::sleep(ACTIVE_PORT_POLL);
    }
}

/// The DevTools endpoint a browser on this machine chose for itself, which is what its
/// own port file names.
fn dial(port: &str, ws_path: &str) -> Result<WsTransport, BrowserError> {
    WsTransport::dial(&format!("ws://127.0.0.1:{port}{ws_path}"))
}

/// Go's `readActivePort`: the port and the WebSocket path, and only once both lines are
/// there, because a half-written file is a browser that has not finished starting.
pub fn read_active_port(path: &Path) -> Option<(String, String)> {
    let raw = fs::read_to_string(path).ok()?;
    let lines: Vec<&str> = raw.lines().map(str::trim).collect();
    let first = lines.first().filter(|line| !line.is_empty())?;
    let second = lines
        .get(1)
        .filter(|line| line.starts_with(BROWSER_PATH_PREFIX))?;
    Some((first.to_string(), second.to_string()))
}

/// What the child's exit is going to be told as, which needs a thread of its own:
/// reaping is also the only thing that keeps the child from outliving its slot.
fn reap(mut child: Child, exit: Arc<ExitState>) {
    thread::spawn(move || {
        let status = child.wait();
        exit.record(status.ok().and_then(|code| code.code()));
    });
}

/// Keep the error stream drained: a browser whose write end fills an unread pipe stops
/// writing to it rather than starting, and the tail is all of it that survives.
fn drain(pipe: Option<ChildStderr>, stderr: Arc<StderrTail>) {
    let Some(mut pipe) = pipe else { return };
    thread::spawn(move || {
        let mut chunk = [0_u8; 1024];
        while let Ok(filled) = pipe.read(&mut chunk) {
            if filled == 0 {
                return;
            }
            stderr.append(&chunk[..filled]);
        }
    });
}

/// How much of the start budget a handshake step still has.
fn remaining(deadline: Instant) -> Duration {
    deadline.saturating_duration_since(Instant::now())
}

fn failed(cause: LaunchCause, detail: String) -> BrowserError {
    BrowserError::EngineFailed { cause, detail }
}
