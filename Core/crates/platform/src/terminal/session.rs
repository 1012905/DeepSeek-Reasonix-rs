//! One running shell: the session over the PTY seam — pump, ring, subscriber
//! fan-out, restart, teardown (terminal.go).

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};

use super::error::TerminalError;
use super::pty::{Pty, PtyLauncher};
use super::ring::Ring;

const RING_SIZE: usize = 1 << 20;
pub(crate) const SUB_BUFFER: usize = 256;
pub(crate) const DEFAULT_COLS: u16 = 80;
pub(crate) const DEFAULT_ROWS: u16 = 24;
const MAX_DIM: u16 = 1000;
const READ_BUF: usize = 32 * 1024;
/// How long the last of a shell's output is given to arrive after the shell
/// has ended, before the console is closed to end the read.
const FLUSH_GRACE: Duration = Duration::from_millis(300);
/// How long a teardown waits for the pump to notice the kill.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

/// How one shell is started. `env` is used as given when it is set and is the
/// process environment otherwise: the caller decides what the shell inherits.
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub shell: String,
    pub args: Vec<String>,
    pub dir: String,
    pub env: Vec<String>,
    pub cols: u16,
    pub rows: u16,
    /// What the person sees the shell called.
    pub name: String,
}

/// A terminal as a list shows it — the `TerminalInfo` wire shape in
/// `GUI/desktop-tauri/src/port/terminal.ts`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalInfo {
    pub id: String,
    pub name: String,
    pub shell: String,
    pub dir: String,
    pub cols: u16,
    pub rows: u16,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub busy: bool,
    #[serde(with = "created_wire")]
    pub created: DateTime<Utc>,
}

/// The timestamp spelling the kernel's other list rows write (probe snapshot):
/// RFC3339 with a `Z` offset, which `new Date(...)` parses.
mod created_wire {
    use chrono::{DateTime, SecondsFormat, Utc};
    use serde::Serializer;

    pub fn serialize<S: Serializer>(at: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&at.to_rfc3339_opts(SecondsFormat::AutoSi, true))
    }
}

pub(crate) fn clamp_dim(v: u16, fallback: u16) -> u16 {
    if v == 0 { fallback } else { v.min(MAX_DIM) }
}

/// One-time signal that the current shell run has ended (Go's `done` channel).
#[derive(Debug, Default)]
pub struct ExitLatch {
    fired: Mutex<bool>,
    cv: Condvar,
}

impl ExitLatch {
    fn fire(&self) {
        let mut guard = self.fired.lock().expect("latch mutex");
        *guard = true;
        self.cv.notify_all();
    }

    pub fn is_fired(&self) -> bool {
        *self.fired.lock().expect("latch mutex")
    }

    pub fn wait(&self) {
        let mut guard = self.fired.lock().expect("latch mutex");
        while !*guard {
            guard = self.cv.wait(guard).expect("latch mutex");
        }
    }

    /// True when the run ended before `timeout`.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut guard = self.fired.lock().expect("latch mutex");
        while !*guard {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            let (next, wait) = self.cv.wait_timeout(guard, left).expect("latch mutex");
            guard = next;
            if wait.timed_out() {
                return *guard;
            }
        }
        true
    }
}

struct Run {
    pty: Option<Arc<dyn Pty>>,
    cols: u16,
    rows: u16,
    ring: Ring,
    subs: BTreeMap<u64, SyncSender<Vec<u8>>>,
    next_sub: u64,
    exited: bool,
    exit_code: i32,
    /// Set while a restart spawn is in flight so two restarts cannot run.
    starting: bool,
    latch: Arc<ExitLatch>,
}

struct State {
    id: String,
    opts: Options,
    created: DateTime<Utc>,
    launcher: Arc<dyn PtyLauncher>,
    run: Mutex<Run>,
}

/// Copies the shell's output to the ring and the subscribers. One lock covers
/// both so a late subscriber's replay can never miss a chunk mid-fan.
fn fan(state: &State, chunk: &[u8]) {
    let mut run = state.run.lock().expect("session mutex");
    run.ring.write(chunk);
    run.subs.retain(|_, tx| match tx.try_send(chunk.to_vec()) {
        Ok(()) => true,
        // A full queue is a reader too slow to keep up: dropping the sender
        // closes its channel, and the subscriber's buffer still drains.
        Err(mpsc::TrySendError::Full(_)) | Err(mpsc::TrySendError::Disconnected(_)) => false,
    });
}

/// Copies the shell's output to the ring and the subscribers until it ends.
/// Reading does not end by itself on every platform when the shell does, so
/// the shell's end is waited for on its own and closing the console is what
/// stops the read.
fn pump(state: Arc<State>, pty: Arc<dyn Pty>, latch: Arc<ExitLatch>) {
    let (read_done_tx, read_done_rx) = mpsc::channel::<()>();
    let reader_state = Arc::clone(&state);
    let reader_pty = Arc::clone(&pty);
    thread::spawn(move || {
        let mut buf = vec![0u8; READ_BUF];
        loop {
            match reader_pty.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => fan(&reader_state, &buf[..n]),
            }
        }
        let _ = read_done_tx.send(());
    });
    let code = pty.wait().unwrap_or(-1);
    if read_done_rx.recv_timeout(FLUSH_GRACE).is_err() {
        let _ = pty.close();
        let _ = read_done_rx.recv();
    }
    let _ = pty.close();
    {
        let mut run = state.run.lock().expect("session mutex");
        run.exited = true;
        run.exit_code = code;
        run.subs.clear();
    }
    latch.fire();
}

/// One running shell. Cheap to clone: every handle shares one session.
#[derive(Clone)]
pub struct Session {
    state: Arc<State>,
}

// Hand-written: State holds `dyn` trait objects, so Debug cannot be derived.
impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.state.id)
            .finish()
    }
}

impl Session {
    pub(crate) fn new(
        launcher: Arc<dyn PtyLauncher>,
        opts: Options,
        id: String,
        created: DateTime<Utc>,
    ) -> Self {
        let cols = opts.cols;
        let rows = opts.rows;
        Self {
            state: Arc::new(State {
                id,
                opts,
                created,
                launcher,
                run: Mutex::new(Run {
                    pty: None,
                    cols,
                    rows,
                    ring: Ring::new(RING_SIZE),
                    subs: BTreeMap::new(),
                    next_sub: 0,
                    exited: true,
                    exit_code: -1,
                    starting: false,
                    latch: Arc::new(ExitLatch::default()),
                }),
            }),
        }
    }

    pub fn id(&self) -> &str {
        &self.state.id
    }

    /// Starts (or restarts) the shell at the session's current dimensions.
    pub(crate) fn start(&self) -> Result<(), TerminalError> {
        let (cols, rows) = {
            let run = self.state.run.lock().expect("session mutex");
            (run.cols, run.rows)
        };
        let mut spec = self.state.opts.clone();
        spec.cols = cols;
        spec.rows = rows;
        let pty: Arc<dyn Pty> = match self.state.launcher.spawn(&spec) {
            Ok(pty) => Arc::from(pty),
            Err(err) => {
                self.clear_starting();
                return Err(err);
            }
        };
        let latch = Arc::new(ExitLatch::default());
        {
            let mut run = self.state.run.lock().expect("session mutex");
            run.pty = Some(Arc::clone(&pty));
            run.exited = false;
            run.exit_code = -1;
            run.latch = Arc::clone(&latch);
            run.starting = false;
        }
        let state = Arc::clone(&self.state);
        let pump_pty = Arc::clone(&pty);
        let spawned = thread::Builder::new()
            .name("reasonix-terminal".to_string())
            .spawn(move || pump(state, pump_pty, latch));
        match spawned {
            Ok(_) => Ok(()),
            Err(err) => {
                let _ = pty.close();
                let mut run = self.state.run.lock().expect("session mutex");
                run.pty = None;
                run.exited = true;
                run.starting = false;
                Err(TerminalError::Io(err))
            }
        }
    }

    fn clear_starting(&self) {
        self.state.run.lock().expect("session mutex").starting = false;
    }

    /// The terminal as a list shows it.
    pub fn info(&self) -> TerminalInfo {
        let (pty, exited) = {
            let run = self.state.run.lock().expect("session mutex");
            (run.pty.clone(), run.exited)
        };
        let busy = !exited && pty.is_some_and(|p| p.busy());
        let run = self.state.run.lock().expect("session mutex");
        TerminalInfo {
            id: self.state.id.clone(),
            name: self.state.opts.name.clone(),
            shell: self.state.opts.shell.clone(),
            dir: self.state.opts.dir.clone(),
            cols: run.cols,
            rows: run.rows,
            running: !run.exited,
            exit_code: run.exited.then_some(run.exit_code),
            busy,
            created: self.state.created,
        }
    }

    /// Sends the person's keystrokes to the shell.
    pub fn write(&self, data: &[u8]) -> Result<(), TerminalError> {
        let (pty, exited) = {
            let run = self.state.run.lock().expect("session mutex");
            (run.pty.clone(), run.exited)
        };
        if exited {
            return Err(TerminalError::Exited);
        }
        match pty {
            Some(pty) => Ok(pty.write(data).map_err(TerminalError::Io)?),
            None => Err(TerminalError::Exited),
        }
    }

    /// Tells the shell its window changed size. Past the end the size is
    /// stored and the next restart takes it, as Go does.
    pub fn resize(&self, cols: u16, rows: u16) -> Result<(), TerminalError> {
        let cols = clamp_dim(cols, DEFAULT_COLS);
        let rows = clamp_dim(rows, DEFAULT_ROWS);
        let (pty, exited) = {
            let mut run = self.state.run.lock().expect("session mutex");
            run.cols = cols;
            run.rows = rows;
            (run.pty.clone(), run.exited)
        };
        if exited || pty.is_none() {
            return Ok(());
        }
        pty.expect("pty present")
            .resize(cols, rows)
            .map_err(TerminalError::Io)
    }

    /// Starts reading the terminal's output: what the ring held, then what
    /// comes. A reader that falls too far behind gets a closed stream and
    /// reopens with replay, as the Go frontend does.
    pub fn subscribe(&self) -> Subscription {
        let mut run = self.state.run.lock().expect("session mutex");
        let replay = run.ring.since(0);
        let id = run.next_sub;
        run.next_sub += 1;
        let (tx, rx) = mpsc::sync_channel(SUB_BUFFER);
        if run.exited {
            drop(tx);
        } else {
            run.subs.insert(id, tx);
        }
        Subscription {
            replay,
            output: rx,
            holder: Some((Arc::clone(&self.state), id)),
        }
    }

    /// Starts the shell again in this terminal once it has ended.
    pub fn restart(&self) -> Result<(), TerminalError> {
        {
            let mut run = self.state.run.lock().expect("session mutex");
            if !run.exited || run.starting {
                return Ok(());
            }
            run.starting = true;
        }
        self.start()
    }

    /// The end signal for the current shell run.
    pub fn done_watch(&self) -> Arc<ExitLatch> {
        Arc::clone(&self.state.run.lock().expect("session mutex").latch)
    }

    pub(crate) fn shutdown(&self) {
        let (pty, exited, latch) = {
            let run = self.state.run.lock().expect("session mutex");
            (run.pty.clone(), run.exited, Arc::clone(&run.latch))
        };
        if exited {
            return;
        }
        let Some(pty) = pty else { return };
        let _ = pty.kill();
        latch.wait_timeout(SHUTDOWN_WAIT);
    }
}

/// One reader of a terminal's output. `replay` is what the terminal wrote
/// before this subscription began, up to what the ring still holds.
pub struct Subscription {
    pub replay: Vec<u8>,
    /// What is written afterwards. Ends when the terminal ends, when this
    /// reader fell too far behind, or when `cancel` runs.
    pub output: Receiver<Vec<u8>>,
    holder: Option<(Arc<State>, u64)>,
}

impl Subscription {
    /// Stops the subscription. Safe to call more than once.
    pub fn cancel(&mut self) {
        if let Some((state, id)) = self.holder.take() {
            state.run.lock().expect("session mutex").subs.remove(&id);
        }
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.cancel();
    }
}
