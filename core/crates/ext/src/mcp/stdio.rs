//! MCP stdio transport: NDJSON over a subprocess's pipes (contract §4).
//!
//! Parity target: `internal/ext/plugin/transport_stdio.go` and
//! `transport_stdio_inbound.go`. One reader thread owns stdout and demuxes each
//! response to the waiting call by id, so a cancelled call abandons its wait at
//! once and calls overlap freely: no lock spans a round trip, so one slow tool
//! cannot hold the pipe against the whole server.
//!
//! Server-originated requests (`ping`, `roots/list`) and progress notifications
//! are answered from the reader thread through a bounded reply queue, never
//! straight to stdin: blocking the reader on the write lock deadlocks both
//! pipes once the server also blocks writing stdout.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::cancellation::{CANCELLED_METHOD, CancelCause, INITIALIZE_METHOD, cancel_request};
use super::naming::mcp_roots;
use super::overrides::{CodegraphSlot, reserve_codegraph_slot};
use super::seam::TransportError;
use super::stdio_resolve;
use super::types::McpRoot;
use super::version::{
    Era, EraPlan, MODERN_PROTOCOL_VERSION, PROTOCOL_VERSION, ProbeReply, VersionError,
    check_input_bounds, classify_probe_result, client_meta, connect_era, discover_result, pick_era,
    with_meta,
};
use super::wire::{
    RpcError, RpcRequest, decode_inbound_message, decode_rpc_response, format_mcp_progress,
    is_notification_id, progress_token_key, server_request_reply,
};
use crate::redact::redact_credentials;
use crate::sidecar::{CLOSE_WAIT, GRACEFUL_CLOSE_WAIT, STDERR_TAIL_BYTES, TailBuffer};

/// Bound on buffered server-request replies; overflow drops the reply rather
/// than blocking the read loop.
pub const REPLY_QUEUE_BOUND: usize = 16;
/// Progress notification method.
pub const PROGRESS_METHOD: &str = "notifications/progress";
/// Identity marker forced onto every subprocess env; see `stdio_resolve`.
pub use super::stdio_resolve::AGENT_CHILD_ENV;

/// Why a stdio transport could not be created.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StdioError {
    #[error("stdio plugin {plugin:?}: command is required")]
    MissingCommand { plugin: String },
    #[error("stdio plugin {plugin:?}: command {command:?} was not found on PATH")]
    CommandMissing { plugin: String, command: String },
    #[error("stdio plugin {plugin:?}: spawn {command:?}: {message}")]
    Spawn {
        plugin: String,
        command: String,
        message: String,
    },
    #[error("stdio plugin {plugin:?}: {message}")]
    InvalidPath { plugin: String, message: String },
    #[error("stdio plugin {plugin:?}: {message}")]
    SlotExhausted { plugin: String, message: String },
    #[error("stdio plugin {plugin:?}: pipes were not created")]
    NoPipes { plugin: String },
}

/// A progress sink the transport routes `notifications/progress` into.
pub type ProgressSink = Arc<dyn Fn(&str) + Send + Sync>;

/// What a call did, so a caller can tell an unanswered probe from a real answer.
#[derive(Debug, Clone, PartialEq)]
pub enum CallOutcome {
    Result(Value),
    RpcError(RpcError),
    NoReply,
}

/// Options for one stdio MCP server.
#[derive(Debug, Clone)]
pub struct StdioOptions {
    /// Server name, used in diagnostics.
    pub name: String,
    /// Executable to launch; never a shell.
    pub command: String,
    pub args: Vec<String>,
    /// Extra environment entries layered over the inherited environment.
    pub env: Vec<(String, String)>,
    /// Working directory; empty keeps the host's.
    pub dir: String,
    /// Workspace base exposed through `roots` and the modern capabilities.
    pub workspace_root: String,
    /// Repository-declared servers fall back to the workspace root as their
    /// cwd; user-installed servers keep the inherited host cwd (Go
    /// `stdioWorkingDir`).
    pub require_launch_approval: bool,
    /// Budget for one call when the caller supplies none.
    pub default_call_timeout: Duration,
}

impl Default for StdioOptions {
    fn default() -> Self {
        Self {
            name: String::new(),
            command: String::new(),
            args: Vec::new(),
            env: Vec::new(),
            dir: String::new(),
            workspace_root: String::new(),
            require_launch_approval: false,
            default_call_timeout: Duration::from_millis(super::lifecycle::DEFAULT_CALL_TIMEOUT_MS),
        }
    }
}

/// The path token carried by an argument, if the argument names a path rather
/// than a flag or bare identifier. `--key=value` is inspected at the value; a
/// token with a directory separator or a leading `~` counts as a path. Bare
/// package specifiers (`codebase-memory-mcp@latest`), flags and numbers are
/// left untouched because they do not name a filesystem location.
fn path_token(arg: &str) -> Option<&str> {
    let value = arg.rsplit_once('=').map(|(_, v)| v).unwrap_or(arg);
    let value = value.trim();
    if value.is_empty() || value.starts_with('-') {
        return None;
    }
    if value.contains('/') || value.contains('\\') || value.starts_with('~') {
        return Some(value);
    }
    None
}

fn resolve_under(root: &Path, candidate: &Path) -> PathBuf {
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    }
}

/// Maps a guard refusal to the plugin's typed path error. An unreadable
/// candidate is refused too: the host cannot prove it stays inside.
fn guard_invalid(
    plugin: &str,
    message: String,
    err: reasonix_core::pathguard::PathGuardError,
) -> StdioError {
    match err {
        reasonix_core::pathguard::PathGuardError::Escapes { .. }
        | reasonix_core::pathguard::PathGuardError::Unreadable { .. } => StdioError::InvalidPath {
            plugin: plugin.to_owned(),
            message,
        },
    }
}

/// Refuses a `dir` or argument path that escapes the workspace root. An empty
/// workspace root keeps the inherited cwd and skips containment, mirroring the
/// unconfined zero value. The lexical check is followed by a real-path check
/// so a symlink pointing outside the root cannot slip past segment matching.
fn validate_workspace_paths(options: &StdioOptions) -> Result<(), StdioError> {
    let root = Path::new(options.workspace_root.as_str());
    if root.as_os_str().is_empty() {
        return Ok(());
    }
    if !options.dir.trim().is_empty() {
        let resolved = resolve_under(root, Path::new(options.dir.as_str()));
        reasonix_core::pathguard::real_within(root, &resolved).map_err(|err| {
            guard_invalid(
                &options.name,
                format!(
                    "working directory {} escapes the workspace root {}",
                    options.dir,
                    root.display()
                ),
                err,
            )
        })?;
    }
    for arg in &options.args {
        let Some(token) = path_token(arg) else {
            continue;
        };
        let resolved = resolve_under(root, Path::new(token));
        reasonix_core::pathguard::real_within(root, &resolved).map_err(|err| {
            guard_invalid(
                &options.name,
                format!(
                    "argument {arg} escapes the workspace root {}",
                    root.display()
                ),
                err,
            )
        })?;
    }
    Ok(())
}

/// One live stdio MCP connection.
///
/// Dropping it kills the child's process tree; `close` performs the bounded
/// stdin-EOF grace then the tree kill.
pub struct StdioTransport {
    name: String,
    workspace_root: String,
    default_call_timeout: Duration,
    pid: u32,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    next_id: AtomicI64,
    pending: Arc<Mutex<HashMap<i64, Sender<CallOutcome>>>>,
    read_error: Arc<Mutex<Option<String>>>,
    era: Mutex<Era>,
    killed: AtomicBool,
    exited: Arc<AtomicBool>,
    reaper: Mutex<Option<JoinHandle<()>>>,
    reader: Mutex<Option<JoinHandle<()>>>,
    reply_writer: Mutex<Option<JoinHandle<()>>>,
    stderr_thread: Mutex<Option<JoinHandle<()>>>,
    stderr: Arc<TailBuffer>,
    progress: Arc<Mutex<Option<ProgressSink>>>,
    closed: AtomicBool,
    /// Reserved CodeGraph instance slot; `None` for every other plugin. Held
    /// for the transport's lifetime and released by `Drop`, so a close,
    /// spawn failure after acquire, or a panic frees the permit exactly once.
    _slot: Option<CodegraphSlot>,
}

impl std::fmt::Debug for StdioTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StdioTransport")
            .field("name", &self.name)
            .field("pid", &self.pid)
            .field("era", &self.era.lock().expect("era mutex"))
            .finish()
    }
}

impl StdioTransport {
    /// Spawns the server and starts the reader.
    ///
    /// The command runs in exec form with the inherited environment, so a
    /// wrapper script that invokes `npx` or `uvx` finds its tools; an empty
    /// command is refused rather than guessed at.
    pub fn spawn(options: StdioOptions) -> Result<Self, StdioError> {
        if options.command.trim().is_empty() {
            return Err(StdioError::MissingCommand {
                plugin: options.name.clone(),
            });
        }
        validate_workspace_paths(&options)?;
        // Reserve the CodeGraph instance slot before launching. The slot rides
        // the transport and releases on Drop; a later launch failure drops the
        // local `slot` and frees the permit.
        let slot =
            reserve_codegraph_slot(&options.name).map_err(|err| StdioError::SlotExhausted {
                plugin: options.name.clone(),
                message: err.to_string(),
            })?;
        let env = stdio_resolve::build_env(&options.env);
        let work_dir = stdio_resolve::working_dir(
            &options.dir,
            &options.workspace_root,
            options.require_launch_approval,
        );
        let exe = stdio_resolve::resolve_executable(
            &options.name,
            &options.command,
            work_dir.as_deref(),
            &env,
        )?;

        let mut cmd = Command::new(&exe);
        cmd.args(&options.args);
        cmd.env_clear();
        for (key, value) in &env {
            cmd.env(key, value);
        }
        if let Some(dir) = &work_dir {
            cmd.current_dir(dir);
        }
        cmd.stdin(Stdio::piped());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());
        configure_child(&mut cmd);
        let mut child = cmd.spawn().map_err(|err| StdioError::Spawn {
            plugin: options.name.clone(),
            command: redact_credentials(&exe.display().to_string()),
            message: redact_credentials(&err.to_string()),
        })?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let (Some(stdin), Some(stdout)) = (stdin, stdout) else {
            let _ = child.kill();
            return Err(StdioError::NoPipes {
                plugin: options.name.clone(),
            });
        };
        let pending: Arc<Mutex<HashMap<i64, Sender<CallOutcome>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let read_error = Arc::new(Mutex::new(None));
        let stdin = Arc::new(Mutex::new(Some(stdin)));
        let exited = Arc::new(AtomicBool::new(false));
        let stderr = Arc::new(TailBuffer::new(STDERR_TAIL_BYTES));
        let stderr_thread = stderr_pipe.map(|pipe| spawn_stderr_drain(pipe, Arc::clone(&stderr)));
        let reaper = spawn_reaper(child, Arc::clone(&exited));
        let (reply_tx, reply_rx) = mpsc::sync_channel::<Value>(REPLY_QUEUE_BOUND);
        let progress: Arc<Mutex<Option<ProgressSink>>> = Arc::new(Mutex::new(None));
        let roots = mcp_roots(&options.workspace_root);
        let reader = {
            let pending = Arc::clone(&pending);
            let read_error = Arc::clone(&read_error);
            let progress = Arc::clone(&progress);
            std::thread::spawn(move || {
                read_loop(stdout, pending, read_error, roots, reply_tx, progress);
            })
        };
        let reply_writer = {
            let stdin = Arc::clone(&stdin);
            std::thread::spawn(move || reply_loop(reply_rx, stdin))
        };
        Ok(Self {
            name: options.name,
            workspace_root: options.workspace_root,
            default_call_timeout: options.default_call_timeout,
            pid,
            stdin,
            next_id: AtomicI64::new(0),
            pending,
            read_error,
            era: Mutex::new(Era::legacy()),
            killed: AtomicBool::new(false),
            exited,
            reaper: Mutex::new(Some(reaper)),
            reader: Mutex::new(Some(reader)),
            reply_writer: Mutex::new(Some(reply_writer)),
            stderr_thread: Mutex::new(stderr_thread),
            stderr,
            progress,
            closed: AtomicBool::new(false),
            _slot: slot,
        })
    }

    /// The server name this transport speaks for.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The process ID, for a bounded tree kill by a supervisor.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Whether the child has already exited.
    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    /// Retained, redacted stderr tail, for startup diagnostics.
    pub fn stderr_tail(&self) -> String {
        self.stderr.redacted()
    }

    /// Installs the progress sink; `None` drops progress notifications.
    pub fn set_progress_sink(&self, sink: Option<ProgressSink>) {
        *self.progress.lock().expect("progress mutex") = sink;
    }

    /// The roots this connection advertises, for a caller building a reply.
    pub fn roots(&self) -> Vec<McpRoot> {
        mcp_roots(&self.workspace_root)
    }

    /// Reads the negotiated era. Empty means the legacy initialize handshake.
    pub fn era_version(&self) -> Era {
        self.era.lock().expect("era mutex").clone()
    }

    /// Sends one call and classifies the outcome without collapsing identities:
    /// an unanswered call is `NoReply`, a peer error is `RpcError`.
    pub fn call_outcome(
        &self,
        method: &str,
        params: Option<&Value>,
        timeout: Option<Duration>,
    ) -> CallOutcome {
        if self.read_error.lock().expect("read error mutex").is_some() {
            return CallOutcome::NoReply;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let (tx, rx) = mpsc::channel();
        self.pending.lock().expect("pending mutex").insert(id, tx);
        let request = RpcRequest::new(id, method, params.cloned());
        if self.write_frame(&request).is_err() {
            self.pending.lock().expect("pending mutex").remove(&id);
            return CallOutcome::NoReply;
        }
        let budget = timeout.unwrap_or(self.default_call_timeout);
        let outcome = match rx.recv_timeout(budget) {
            Ok(outcome) => outcome,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.send_cancel(id, method);
                CallOutcome::NoReply
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => CallOutcome::NoReply,
        };
        self.pending.lock().expect("pending mutex").remove(&id);
        outcome
    }

    /// Sends the wire-level cancellation notification, best effort.
    fn send_cancel(&self, id: i64, method: &str) {
        let Some(params) = cancel_request(method, id, CancelCause::Deadline) else {
            return;
        };
        let request = RpcRequest::notification(CANCELLED_METHOD, Some(params));
        let _ = self.write_frame(&request);
    }

    fn write_frame(&self, request: &RpcRequest) -> Result<(), TransportError> {
        let frame = request.to_wire();
        let mut guard = self.stdin.lock().expect("stdin mutex");
        let Some(stdin) = guard.as_mut() else {
            return Err(TransportError::Io("mcp connection ended".into()));
        };
        stdin
            .write_all(&frame)
            .and_then(|()| stdin.flush())
            .map_err(|err| TransportError::Io(redact_credentials(&err.to_string())))
    }

    /// Runs the era probe and returns what it learned.
    ///
    /// A probe that drew no reply at all is `EraPlan::Unanswered`: a server SDK
    /// may abort serving on a first non-initialize message while its process
    /// keeps running, so the caller restarts the child before the handshake.
    pub fn probe_era(&self) -> EraPlan {
        let meta = client_meta(MODERN_PROTOCOL_VERSION, &self.workspace_root);
        let params = json!({"_meta": meta});
        let outcome = self.call_outcome(
            super::version::DISCOVER_METHOD,
            Some(&params),
            Some(Duration::from_millis(super::version::MODERN_PROBE_WAIT_MS)),
        );
        classify_probe_result(match outcome {
            CallOutcome::Result(value) => ProbeReply::Result(value),
            CallOutcome::RpcError(error) => ProbeReply::RpcError(error),
            CallOutcome::NoReply => ProbeReply::NoReply,
        })
    }

    /// Runs the legacy `initialize` handshake and records the server's choice.
    pub fn initialize(&self, timeout: Option<Duration>) -> Result<String, TransportError> {
        let params = super::version::initialize_params(&self.workspace_root);
        let outcome = self.call_outcome(INITIALIZE_METHOD, Some(&params), timeout);
        let value = match outcome {
            CallOutcome::Result(value) => value,
            CallOutcome::RpcError(error) => return Err(TransportError::Rpc(error)),
            CallOutcome::NoReply => return Err(TransportError::NoReply),
        };
        let chosen = value
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let version = super::version::negotiated_version(chosen)
            .map_err(|err: VersionError| TransportError::Io(err.to_string()))?;
        let _ = self.notify_result("notifications/initialized", Some(&json!({})));
        Ok(version)
    }

    /// Brings a fresh connection up in whichever era the server speaks.
    ///
    /// The probe runs first; an unanswered probe is reported so the caller can
    /// restart the child, and a modern server's era is recorded for later
    /// calls. SSE never speaks modern, but this transport is stdio only.
    pub fn connect(&self) -> Result<Era, TransportError> {
        let plan = self.probe_era();
        if matches!(plan, EraPlan::Unanswered) {
            return Err(TransportError::NoReply);
        }
        let era = match plan {
            EraPlan::Failed(err) => return Err(TransportError::Io(err.to_string())),
            other => now_era(other)?,
        };
        if era.is_legacy() {
            self.initialize(None)?;
        }
        *self.era.lock().expect("era mutex") = era.clone();
        Ok(era)
    }

    /// Sends one call with the wire shape the connection's era requires.
    ///
    /// A modern connection carries `_meta` on every request; a legacy one sends
    /// the params untouched.
    pub fn call_era(&self, method: &str, params: Option<&Value>) -> Result<Value, TransportError> {
        let era = self.era_version();
        let params = if era.is_modern() {
            let meta = client_meta(&era.0, &self.workspace_root);
            with_meta(params, &meta).map_err(|err| TransportError::Io(err.to_string()))?
        } else {
            params.cloned().unwrap_or(Value::Null)
        };
        self.call_result(method, Some(&params))
    }

    /// Bounded close: stdin EOF, a short grace, then the process-tree kill.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        self.stdin.lock().expect("stdin mutex").take();
        if !self.wait_for_exit(GRACEFUL_CLOSE_WAIT) {
            self.kill_tree();
            let _ = self.wait_for_exit(CLOSE_WAIT);
        }
        self.join_threads();
        self.fail_pending("mcp connection closed");
    }

    /// Terminates the whole process tree, bounded.
    pub fn kill_tree(&self) {
        if self.killed.swap(true, Ordering::SeqCst) {
            return;
        }
        kill_process_tree(self.pid);
    }

    fn wait_for_exit(&self, budget: Duration) -> bool {
        let started = Instant::now();
        while started.elapsed() < budget {
            if self.has_exited() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5).min(budget));
        }
        self.has_exited()
    }

    fn join_threads(&self) {
        if let Some(handle) = self.reaper.lock().expect("reaper mutex").take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.reader.lock().expect("reader mutex").take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.reply_writer.lock().expect("reply mutex").take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_thread.lock().expect("stderr mutex").take() {
            let _ = handle.join();
        }
    }

    fn fail_pending(&self, message: &str) {
        let mut guard = self.read_error.lock().expect("read error mutex");
        if guard.is_none() {
            *guard = Some(message.to_string());
        }
        drop(guard);
        let pending = std::mem::take(&mut *self.pending.lock().expect("pending mutex"));
        for (_, sender) in pending {
            let _ = sender.send(CallOutcome::NoReply);
        }
    }
}

fn now_era(plan: EraPlan) -> Result<Era, TransportError> {
    match plan {
        EraPlan::Modern { era, .. } => Ok(era),
        EraPlan::Legacy | EraPlan::Unanswered => Ok(Era::legacy()),
        EraPlan::Failed(err) => Err(TransportError::Io(err.to_string())),
    }
}

impl StdioTransport {
    /// Sends one call through the seam's result shape.
    pub fn call_result(
        &self,
        method: &str,
        params: Option<&Value>,
    ) -> Result<Value, TransportError> {
        match self.call_outcome(method, params, None) {
            CallOutcome::Result(value) => Ok(value),
            CallOutcome::RpcError(error) => Err(TransportError::Rpc(error)),
            CallOutcome::NoReply => Err(TransportError::NoReply),
        }
    }

    /// Sends one fire-and-forget notification.
    pub fn notify_result(
        &self,
        method: &str,
        params: Option<&Value>,
    ) -> Result<(), TransportError> {
        self.write_frame(&RpcRequest::notification(method, params.cloned()))
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        if !self.closed.load(Ordering::SeqCst) {
            self.kill_tree();
            self.closed.store(true, Ordering::SeqCst);
        }
    }
}

/// Reads one JSON-RPC message per line, routing notifications, answering
/// server requests, and handing each response to the waiting call.
fn read_loop(
    stdout: ChildStdout,
    pending: Arc<Mutex<HashMap<i64, Sender<CallOutcome>>>>,
    read_error: Arc<Mutex<Option<String>>>,
    roots: Vec<McpRoot>,
    replies: mpsc::SyncSender<Value>,
    progress: Arc<Mutex<Option<ProgressSink>>>,
) {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        match reader.read_until(b'\n', &mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(err) => {
                let mut guard = read_error.lock().expect("read error mutex");
                if guard.is_none() {
                    *guard = Some(redact_credentials(&err.to_string()));
                }
                break;
            }
        }
        let payload = line.trim_ascii();
        if payload.is_empty() {
            continue;
        }
        let Some(message) = decode_inbound_message(payload) else {
            // An unparseable line cannot be routed; the transport stays alive
            // because a server may still answer the next call.
            continue;
        };
        if !message.method.is_empty() {
            let message_id = message.id.clone().unwrap_or(Value::Null);
            if is_notification_id(&message_id) {
                if message.method == PROGRESS_METHOD {
                    dispatch_progress(&progress, message.params.as_ref());
                }
                continue;
            }
            let reply = server_request_reply(message_id, &message.method, roots.clone());
            let value = serde_json::from_str(&reply.to_json()).unwrap_or(Value::Null);
            let _ = replies.try_send(value);
            continue;
        }
        // A response: route it to the call waiting on its id.
        let Some(response) = decode_rpc_response(payload) else {
            continue;
        };
        let Some(id) = response.id.as_i64() else {
            continue;
        };
        let sender = pending.lock().expect("pending mutex").remove(&id);
        let Some(sender) = sender else {
            continue;
        };
        let outcome = match response.error {
            Some(error) => CallOutcome::RpcError(error),
            None => CallOutcome::Result(response.result),
        };
        let _ = sender.send(outcome);
    }
    let mut guard = read_error.lock().expect("read error mutex");
    if guard.is_none() {
        *guard = Some("mcp connection ended".into());
    }
    drop(guard);
    let pending = std::mem::take(&mut *pending.lock().expect("pending mutex"));
    for (_, sender) in pending {
        let _ = sender.send(CallOutcome::NoReply);
    }
}

/// Routes a progress notification to the installed sink, if any.
fn dispatch_progress(progress: &Arc<Mutex<Option<ProgressSink>>>, params: Option<&Value>) {
    let Some(params) = params else { return };
    let token = params
        .get("progressToken")
        .map(progress_token_key)
        .unwrap_or_default();
    if token.is_empty() {
        return;
    }
    let progress_value = params.get("progress").and_then(Value::as_f64);
    let total = params.get("total").and_then(Value::as_f64);
    let message = params
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let guard = progress.lock().expect("progress mutex");
    if let Some(sink) = guard.as_ref() {
        sink(&format_mcp_progress(message, progress_value, total));
    }
}

/// Serialises server-request replies onto stdin, keeping the reader unblocked.
fn reply_loop(replies: mpsc::Receiver<Value>, stdin: Arc<Mutex<Option<ChildStdin>>>) {
    while let Ok(value) = replies.recv() {
        let Ok(text) = serde_json::to_string(&value) else {
            continue;
        };
        let mut guard = stdin.lock().expect("stdin mutex");
        let Some(stdin) = guard.as_mut() else {
            return;
        };
        let mut frame = text.into_bytes();
        frame.push(b'\n');
        if stdin
            .write_all(&frame)
            .and_then(|()| stdin.flush())
            .is_err()
        {
            return;
        }
    }
}

fn spawn_stderr_drain(mut pipe: ChildStderr, tail: Arc<TailBuffer>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut chunk = [0u8; 4096];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => return,
                Ok(read) => tail.push(&chunk[..read]),
                Err(_) => return,
            }
        }
    })
}

fn spawn_reaper(mut child: Child, exited: Arc<AtomicBool>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let _ = child.wait();
        exited.store(true, Ordering::SeqCst);
    })
}

#[cfg(windows)]
fn configure_child(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(unix)]
fn configure_child(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    cmd.process_group(0);
}

#[cfg(not(any(windows, unix)))]
fn configure_child(_cmd: &mut Command) {}

#[cfg(windows)]
fn kill_process_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new("taskkill");
    command.args(["/F", "/T", "/PID", &pid.to_string()]);
    command.stdin(Stdio::null());
    command.stdout(Stdio::null());
    command.stderr(Stdio::null());
    command.creation_flags(CREATE_NO_WINDOW);
    let _ = command.status();
}

#[cfg(unix)]
fn kill_process_tree(pid: u32) {
    for target in [format!("-{pid}"), pid.to_string()] {
        let _ = Command::new("kill")
            .args(["-KILL", &target])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(not(any(windows, unix)))]
fn kill_process_tree(_pid: u32) {}

/// Names the era a connection ended up in, for diagnostics.
pub fn describe_era(era: &Era) -> &'static str {
    if era.is_modern() { "modern" } else { "legacy" }
}

/// Reports whether a plan is the modern era.
pub fn plan_is_modern(plan: &EraPlan) -> bool {
    matches!(plan, EraPlan::Modern { .. })
}

/// Reads a server's advertised revisions, for the `pick_era` oracle.
pub fn plan_from_discover(value: &Value) -> Option<EraPlan> {
    let found = discover_result(value)?;
    let supported = found.supported_versions.clone();
    pick_era(&supported, Some(found)).ok()
}

/// Re-exported so a caller can build the era from a plan and transport kind.
pub fn era_for(
    transport: super::lifecycle::TransportKind,
    plan: EraPlan,
) -> Result<Era, VersionError> {
    connect_era(transport, plan)
}

/// Bounds one modern input round; a caller answers what it can and refuses the
/// rest by identity.
pub fn input_round_bounded(
    round: usize,
    input_requests: usize,
    request_state_size: usize,
) -> Result<(), VersionError> {
    check_input_bounds(round, input_requests, request_state_size)
}

/// Reads a progress token key from notification params.
pub fn progress_key(params: Option<&Value>) -> String {
    params
        .and_then(|params| params.get("progressToken"))
        .map(progress_token_key)
        .unwrap_or_default()
}

/// The legacy protocol revision this client offers.
pub const OFFERED_PROTOCOL_VERSION: &str = PROTOCOL_VERSION;

/// The raw wire frame for one request, exposed for tests.
pub fn frame_of(request: &RpcRequest) -> Vec<u8> {
    request.to_wire()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_command_is_refused_by_name() {
        let err = StdioTransport::spawn(StdioOptions {
            name: "demo".into(),
            ..StdioOptions::default()
        })
        .unwrap_err();
        assert_eq!(
            err,
            StdioError::MissingCommand {
                plugin: "demo".into()
            }
        );
    }

    #[test]
    fn era_helpers_name_the_plan() {
        assert_eq!(describe_era(&Era::legacy()), "legacy");
        assert_eq!(
            describe_era(&Era::modern(MODERN_PROTOCOL_VERSION)),
            "modern"
        );
        assert!(plan_is_modern(&EraPlan::Modern {
            era: Era::modern(MODERN_PROTOCOL_VERSION),
            discover: None,
        }));
        assert!(!plan_is_modern(&EraPlan::Legacy));
    }

    #[test]
    fn progress_key_reads_the_token() {
        assert_eq!(progress_key(Some(&json!({"progressToken": "t1"}))), "t1");
        assert_eq!(progress_key(Some(&json!({"progressToken": 7}))), "7");
        assert_eq!(progress_key(Some(&json!({}))), "");
    }

    #[test]
    fn escaping_dir_and_argument_paths_are_refused_before_spawn() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().to_str().unwrap().to_owned();

        let opts = StdioOptions {
            name: "demo".into(),
            command: "node".into(),
            dir: "../../etc".into(),
            workspace_root: root.clone(),
            ..Default::default()
        };
        let err = validate_workspace_paths(&opts).expect_err("dir escape refused");
        assert!(matches!(err, StdioError::InvalidPath { .. }));

        let opts = StdioOptions {
            name: "demo".into(),
            command: "node".into(),
            args: vec!["--config".into(), "/etc/passwd".into()],
            workspace_root: root,
            ..Default::default()
        };
        let err = validate_workspace_paths(&opts).expect_err("arg escape refused");
        assert!(matches!(err, StdioError::InvalidPath { .. }));
    }

    #[test]
    fn a_normal_relative_path_inside_the_workspace_passes_validation() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("data")).expect("data dir");

        let opts = StdioOptions {
            name: "demo".into(),
            command: "node".into(),
            dir: "data".into(),
            args: vec!["--config=data/config.json".into()],
            workspace_root: root.to_str().unwrap().to_owned(),
            ..Default::default()
        };
        assert!(validate_workspace_paths(&opts).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn windows_mixed_case_path_inside_workspace_is_accepted() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(root.join("data")).expect("data dir");
        let mixed = dir.path().join("WS").join("DATA").join("config.json");

        let opts = StdioOptions {
            name: "demo".into(),
            command: "node".into(),
            args: vec![mixed.to_string_lossy().into_owned()],
            workspace_root: root.to_str().unwrap().to_owned(),
            ..Default::default()
        };
        assert!(validate_workspace_paths(&opts).is_ok());
    }

    #[cfg(windows)]
    #[test]
    fn windows_verbatim_prefix_outside_argument_is_refused() {
        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root dir");
        let outside = dir.path().join("secret-outside");
        std::fs::create_dir_all(&outside).expect("outside dir");
        let verbatim_outside = std::fs::canonicalize(&outside).expect("canonical outside");

        let opts = StdioOptions {
            name: "demo".into(),
            command: "node".into(),
            args: vec![verbatim_outside.to_string_lossy().into_owned()],
            workspace_root: root.to_str().unwrap().to_owned(),
            ..Default::default()
        };
        let err = validate_workspace_paths(&opts).expect_err("verbatim outside refused");
        assert!(matches!(err, StdioError::InvalidPath { .. }), "{err:?}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_bare_drive_and_drive_relative_dirs_are_refused() {
        use std::path::Component;

        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root dir");
        let drive = root
            .components()
            .find_map(|comp| match comp {
                Component::Prefix(_) => Some(comp.as_os_str().to_owned()),
                _ => None,
            })
            .expect("drive prefix");

        let drive_str = drive.to_string_lossy().into_owned();
        for dir_arg in [drive_str.clone(), format!("{drive_str}foo")] {
            let opts = StdioOptions {
                name: "demo".into(),
                command: "node".into(),
                dir: dir_arg.clone(),
                workspace_root: root.to_str().unwrap().to_owned(),
                ..Default::default()
            };
            let err = validate_workspace_paths(&opts).expect_err("drive-relative refused");
            assert!(
                matches!(err, StdioError::InvalidPath { .. }),
                "{dir_arg:?} {err:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_inside_workspace_pointing_outside_is_refused() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("temp dir");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&root).expect("root dir");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).expect("outside dir");
        symlink(&outside, root.join("link")).expect("symlink");

        let opts = StdioOptions {
            name: "demo".into(),
            command: "node".into(),
            dir: "link".into(),
            workspace_root: root.to_str().unwrap().to_owned(),
            ..Default::default()
        };
        let err = validate_workspace_paths(&opts).expect_err("symlink escape refused");
        assert!(matches!(err, StdioError::InvalidPath { .. }));
    }
}
