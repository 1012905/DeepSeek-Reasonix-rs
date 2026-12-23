//! The bounded child process (Go `gitcmd.Command` plus `exec.Cmd.Run`).
//!
//! A git that outlives its deadline is stopped, and stopping it is not the same
//! answer as git refusing: only the host knows which happened, and a caller that
//! conflates them reports a slow machine as a repository that will not open.
//! The outcome therefore carries `stopped` beside the exit code, and no
//! classification happens here.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The program every read runs. Shelling out to the `git` CLI is the port's
/// decision: the hardening works because it is one argument vector in front of
/// one program.
pub const GIT_PROGRAM: &str = "git";

/// Bounds the availability probe below, because a shim that resolves but cannot
/// answer is the case being detected — on macOS `/usr/bin/git` is an Xcode stub
/// that may try to put up an installer dialog rather than exit (Go
/// `availableProbeTimeout`).
pub fn unavailable_probe_timeout() -> Duration {
    Duration::from_secs(3)
}

/// What a bounded child produced.
#[derive(Debug)]
pub struct Spawned {
    /// The exit code, or `None` when the OS reported only a signal.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The deadline stopped the process; its exit says nothing about the work.
    pub stopped: bool,
}

impl Spawned {
    /// Whether git ran to completion and reported success.
    pub fn ok(&self) -> bool {
        !self.stopped && self.code == Some(0)
    }
}

/// Why nothing ran at all. Kept apart from a non-zero exit: git never said
/// anything, so nothing git printed can be quoted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnError(pub String);

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "could not start {}: {}", GIT_PROGRAM, self.0)
    }
}

impl std::error::Error for SpawnError {}

/// Runs `program` with `argv` in `dir`, capturing both streams and killing the
/// whole tree at `deadline`. `env` is explicit, never inherited: a git
/// subprocess — and anything git itself starts — must not pick up provider keys.
///
/// `stdin` is the payload for commands that read operands from it (pathspec
/// files, a commit message); `None` connects the null device, which is what a
/// read wants so git never blocks on a terminal. The payload is written from its
/// own thread: a git that reads it all before exiting would deadlock a
/// same-thread write past the OS pipe's capacity.
///
/// A test seam passes its own `program` so the kill path is reachable without a
/// repository; every production caller passes [`GIT_PROGRAM`].
pub fn spawn(
    program: &str,
    dir: &str,
    argv: &[String],
    env: &[String],
    stdin: Option<&[u8]>,
    deadline: Option<Instant>,
) -> Result<Spawned, SpawnError> {
    let mut command = Command::new(program);
    command.args(argv);
    command.env_clear();
    for entry in env {
        if let Some((key, value)) = entry.split_once('=') {
            command.env(key, value);
        }
    }
    if !dir.is_empty() {
        command.current_dir(dir);
    }
    match stdin {
        Some(_) => {
            command.stdin(Stdio::piped());
        }
        None => {
            command.stdin(Stdio::null());
        }
    }
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    crate::proctree::configure(&mut command);
    let mut child = command.spawn().map_err(|err| SpawnError(err.to_string()))?;

    let writer = child.stdin.take().and_then(|mut pipe| {
        stdin.map(|payload| {
            let bytes = payload.to_vec();
            std::thread::spawn(move || {
                use std::io::Write;
                let _ = pipe.write_all(&bytes);
            })
        })
    });

    let (sender, receiver) = mpsc::channel();
    let mut readers = Vec::new();
    if let Some(pipe) = child.stdout.take() {
        readers.push(reader_thread(pipe, 0, sender.clone()));
    }
    if let Some(pipe) = child.stderr.take() {
        readers.push(reader_thread(pipe, 1, sender.clone()));
    }
    drop(sender);

    let stopped = match deadline {
        Some(deadline) => !wait_until(&mut child, deadline),
        None => false,
    };
    if stopped {
        crate::proctree::kill(child.id());
    }
    // `wait` on an already-reaped child returns the cached status, so the exit
    // code survives the poll loop that ended the wait.
    let code = child.wait().ok().and_then(|status| status.code());
    if let Some(handle) = writer {
        // Joining after the exit: git is gone, so the pipe is closed and the
        // write finishes (with or without an error the child decided).
        let _ = handle.join();
    }
    let (stdout, stderr) = drain(receiver, readers.len());
    for handle in readers {
        let _ = handle.join();
    }
    Ok(Spawned {
        code,
        stdout,
        stderr,
        stopped,
    })
}

/// Polls for the exit until the deadline; false means the deadline came first.
fn wait_until(child: &mut std::process::Child, deadline: Instant) -> bool {
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => {
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return true,
        }
    }
}

fn reader_thread(
    mut pipe: impl Read + Send + 'static,
    stream: u8,
    sender: mpsc::Sender<(u8, Vec<u8>)>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = pipe.read_to_end(&mut buffer);
        let _ = sender.send((stream, buffer));
    })
}

/// Collects both streams. A killed git can leave a writer that outlives it, so
/// the drain is bounded rather than waiting on a pipe nobody will close.
fn drain(receiver: mpsc::Receiver<(u8, Vec<u8>)>, streams: usize) -> (Vec<u8>, Vec<u8>) {
    let mut buffers = [Vec::new(), Vec::new()];
    let budget = Duration::from_secs(2);
    for _ in 0..streams {
        match receiver.recv_timeout(budget) {
            Ok((stream, data)) if (stream as usize) < buffers.len() => {
                buffers[stream as usize].extend_from_slice(&data);
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    (
        std::mem::take(&mut buffers[0]),
        std::mem::take(&mut buffers[1]),
    )
}

/// Runs git with the substrate's environment plus a repository's pinned
/// identity. The argv is expected to be already built by [`crate::git::args_for`].
pub fn run_git(
    dir: &str,
    argv: &[String],
    repo_env: &[String],
    deadline: Option<Instant>,
) -> Result<Spawned, SpawnError> {
    run_git_stdin(dir, argv, repo_env, None, deadline)
}

/// [`run_git`] with a payload git reads from stdin, as the write side's
/// pathspec files and commit messages do (Go `cmd.Stdin`).
pub fn run_git_stdin(
    dir: &str,
    argv: &[String],
    repo_env: &[String],
    stdin: Option<&[u8]>,
    deadline: Option<Instant>,
) -> Result<Spawned, SpawnError> {
    let mut env = crate::git::git_env();
    env.extend_from_slice(repo_env);
    spawn(GIT_PROGRAM, dir, argv, &env, stdin, deadline)
}

/// Whether git can actually run, not whether something named `git` sits on
/// PATH: on macOS `/usr/bin/git` is an Xcode stub that resolves with no command
/// line tools installed and fails only when executed. Uncached on purpose —
/// every caller is a low-frequency decision, and caching the "no" would make
/// installing git afterwards require a restart (Go `Available`).
pub fn git_available() -> bool {
    let argv = crate::git::args::args("", &[], &["--version".to_owned()]);
    let deadline = Instant::now() + unavailable_probe_timeout();
    match spawn(
        GIT_PROGRAM,
        "",
        &argv,
        &crate::git::git_env(),
        None,
        Some(deadline),
    ) {
        Ok(out) => out.ok(),
        Err(_) => false,
    }
}
