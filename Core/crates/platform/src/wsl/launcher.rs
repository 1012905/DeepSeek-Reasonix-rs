//! The `wsl.exe` process arm (Go's `System()` and `SystemCommand()` minus the
//! directory resolution): one bounded child per call, no shell in front of it, and
//! the caller's deadline ending it rather than the call hanging.
//!
//! Which answers are data and which are failures is fixed here, because this is the
//! only layer that sees the child: a non-zero exit is what `wsl.exe` said, while a
//! process that could not start, or one the deadline ended, is not an answer at all.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::wsl::command::{MAX_CAPTURE, WslCommand, WslResult};
use crate::wsl::enumerate::{MAX_OUTPUT, PROBE_TIMEOUT, WslRunner};
use crate::wsl::error::WslError;

/// Reads `limit` bytes and discards the rest, still draining the pipe so the child
/// is never left blocked on a writer nobody reads (Go's `limited` writer).
pub(crate) fn read_capped(mut pipe: impl Read, limit: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => return out,
            Ok(n) => {
                if out.len() < limit {
                    let room = limit - out.len();
                    out.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return out,
        }
    }
}

/// Runs `exe` with `args`, collecting both streams under `cap` and ending the whole
/// tree at `deadline`. `None` from [`Self::resolved`] means this machine has no
/// `wsl.exe` to run, which is [`WslError::Unavailable`] and never a guess.
pub struct WslLauncher {
    exe: PathBuf,
    deadline: Duration,
}

impl WslLauncher {
    /// A launcher for the `wsl.exe` its caller has resolved.
    pub fn at(exe: impl Into<PathBuf>) -> Self {
        Self {
            exe: exe.into(),
            deadline: PROBE_TIMEOUT,
        }
    }

    /// How long one call may run before the tree is ended.
    pub fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    pub fn exe(&self) -> &Path {
        &self.exe
    }

    /// The program to run, on the OS that can have one. Go's arm asks the OS for
    /// its system directory; this crate cannot, so a non-Windows build has no
    /// answer rather than an environment-derived stand-in.
    fn resolved(&self) -> Result<&Path, WslError> {
        #[cfg(not(windows))]
        {
            let _ = self;
            Err(WslError::Unavailable)
        }
        #[cfg(windows)]
        {
            if self.exe.is_file() {
                Ok(self.exe.as_path())
            } else {
                Err(WslError::Unavailable)
            }
        }
    }

    fn spawn(
        &self,
        args: &[&str],
        stdin: Option<&[u8]>,
        cap: usize,
    ) -> Result<WslResult, WslError> {
        let exe = self.resolved()?;
        let mut command = Command::new(exe);
        command.args(args);
        command.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        crate::proctree::configure(&mut command);
        let mut child = command.spawn().map_err(|_| WslError::Unavailable)?;

        let writer = child.stdin.take().and_then(|mut pipe| {
            stdin.map(|payload| {
                let bytes = payload.to_vec();
                std::thread::spawn(move || {
                    use std::io::Write;
                    let _ = pipe.write_all(&bytes);
                })
            })
        });

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let deadline = Instant::now() + self.deadline;
        let stopped = !wait_until(&mut child, deadline);
        if stopped {
            crate::proctree::kill(child.id());
        }
        let code = child.wait().ok().and_then(|status| status.code());
        if let Some(handle) = writer {
            let _ = handle.join();
        }
        let out = stdout
            .map(|pipe| read_capped(pipe, cap))
            .unwrap_or_default();
        let err = stderr
            .map(|pipe| read_capped(pipe, cap))
            .unwrap_or_default();
        if stopped {
            return Err(WslError::Stopped);
        }
        Ok(WslResult {
            stdout: out,
            stderr: err,
            exit_code: code.unwrap_or(-1),
        })
    }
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

impl WslRunner for WslLauncher {
    /// Stdout only, as Go's `Runner` is: a non-zero exit is `Failed`, which the
    /// caller reads as "the machine said no", not as a broken question.
    fn stdout(&self, args: &[&str]) -> Result<Vec<u8>, WslError> {
        let res = self.spawn(args, None, MAX_OUTPUT)?;
        if res.exit_code == 0 {
            return Ok(res.stdout);
        }
        Err(WslError::Failed {
            code: Some(res.exit_code),
        })
    }
}

impl WslCommand for WslLauncher {
    /// A command that ran and failed is a result with an exit code (Go
    /// `command.go:52`), so the caller reads the status instead of guessing it.
    fn run(&self, stdin: Option<&[u8]>, args: &[&str]) -> Result<WslResult, WslError> {
        self.spawn(args, stdin, MAX_CAPTURE)
    }
}
