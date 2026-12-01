//! The child process a probe runs: explicit environment, own process group,
//! bounded kill, bounded drain (paths.md §10.4).

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// What one probe command produced.
pub(crate) struct Outcome {
    /// The command did not finish inside the probe timeout.
    pub timed_out: bool,
    /// The launch or exit failure, when there was one.
    pub failed: Option<String>,
    /// Captured stdout, plus stderr when the command merged them.
    pub stdout: String,
    /// Captured stderr when the command kept them apart.
    pub stderr: String,
}

/// Runs `exe` with `args`, capturing both streams and killing the whole tree at
/// `timeout`.
pub(crate) fn run(
    exe: &str,
    args: &[String],
    env: &[String],
    merge_stderr: bool,
    timeout: Duration,
    wait_delay: Duration,
) -> Outcome {
    let mut command = Command::new(exe);
    command.args(args);
    // Always explicit: an inherited environment would bypass [secrets]
    // filter_subprocess_env for probes declaring no variables of their own.
    command.env_clear();
    for entry in env {
        if let Some((key, value)) = entry.split_once('=') {
            command.env(key, value);
        }
    }
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    configure_child(&mut command);

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            return Outcome {
                timed_out: false,
                failed: Some(err.to_string()),
                stdout: String::new(),
                stderr: String::new(),
            };
        }
    };

    let (sender, receiver) = mpsc::channel();
    let mut readers = Vec::new();
    if let Some(pipe) = child.stdout.take() {
        readers.push(spawn_reader(pipe, 0, sender.clone()));
    }
    if let Some(pipe) = child.stderr.take() {
        readers.push(spawn_reader(pipe, u8::from(!merge_stderr), sender.clone()));
    }
    drop(sender);

    let deadline = Instant::now() + timeout;
    let mut timed_out = false;
    let mut wait_error = None;
    let mut status = None;
    loop {
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit);
                break;
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    timed_out = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) => {
                wait_error = Some(err.to_string());
                break;
            }
        }
    }
    if timed_out {
        kill_process_tree(child.id());
        status = child.wait().ok();
    } else if wait_error.is_some() {
        let _ = child.kill();
    }
    let failed = match (&wait_error, status) {
        (Some(err), _) => Some(err.clone()),
        (None, Some(status)) if !status.success() => Some(exit_reason(status)),
        _ => None,
    };
    let (stdout, stderr) = drain(receiver, readers.len(), wait_delay);
    Outcome {
        timed_out,
        failed,
        stdout,
        stderr,
    }
}

fn spawn_reader(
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

/// Names the exit the way the reference does: a code when the process returned
/// one, a signal when it was terminated by one.
fn exit_reason(status: std::process::ExitStatus) -> String {
    match status.code() {
        Some(code) => format!("exit status {code}"),
        None => "signal: killed".to_owned(),
    }
}

/// Collects one buffer per stream, waiting no longer than the reference's
/// `WaitDelay` for a writer that outlived the process.
fn drain(
    receiver: mpsc::Receiver<(u8, Vec<u8>)>,
    streams: usize,
    wait_delay: Duration,
) -> (String, String) {
    let mut buffers = [Vec::new(), Vec::new()];
    let deadline = Instant::now() + wait_delay;
    for _ in 0..streams {
        let budget = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(budget) {
            Ok((stream, data)) => buffers[stream as usize].extend_from_slice(&data),
            Err(_) => break,
        }
    }
    (
        String::from_utf8_lossy(&buffers[0]).into_owned(),
        String::from_utf8_lossy(&buffers[1]).into_owned(),
    )
}

#[cfg(windows)]
fn configure_child(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(unix)]
fn configure_child(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(any(windows, unix)))]
fn configure_child(_command: &mut Command) {}

#[cfg(windows)]
fn kill_process_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut command = Command::new("taskkill");
    command.args(["/F", "/T", "/PID", &pid.to_string()]);
    command.creation_flags(CREATE_NO_WINDOW);
    let _ = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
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
fn kill_process_tree(pid: u32) {
    let _ = pid;
}
