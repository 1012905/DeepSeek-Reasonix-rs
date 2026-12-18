//! agent 子进程与 NDJSON 帧传输
//!
//! stdout 只走协议帧；stderr 由独立线程带前缀转发到桥的 stderr

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::Error;

const WRITE_QUEUE: usize = 256;

#[derive(Debug, Clone, Default)]
pub struct SpawnSpec {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(String, String)>,
}

impl SpawnSpec {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            command: command.into(),
            ..Self::default()
        }
    }
}

/// 一个已拉起的 agent 进程。stdout 只能取一次，交给读线程
pub struct AgentProcess {
    child: Mutex<std::process::Child>,
    stdout: Mutex<Option<ChildStdout>>,
    writer: SyncSender<Option<String>>,
}

impl AgentProcess {
    pub fn spawn(spec: &SpawnSpec) -> Result<Arc<Self>, Error> {
        if spec.command.trim().is_empty() {
            return Err(Error::Spawn("agent command is empty".to_owned()));
        }

        let mut command = agent_command(&spec.command);
        command
            .args(&spec.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }
        for (key, value) in &spec.env {
            command.env(key, value);
        }

        let mut child = command
            .spawn()
            .map_err(|error| Error::Spawn(format!("{}: {error}", spec.command)))?;
        let stdin = take_pipe(child.stdin.take(), "stdin")?;
        let stdout = take_pipe(child.stdout.take(), "stdout")?;
        let stderr = take_pipe(child.stderr.take(), "stderr")?;

        spawn_stderr_forwarder(stderr);

        let (writer, writer_rx) = sync_channel::<Option<String>>(WRITE_QUEUE);
        spawn_writer(stdin, writer_rx);

        Ok(Arc::new(Self {
            child: Mutex::new(child),
            stdout: Mutex::new(Some(stdout)),
            writer,
        }))
    }

    pub fn take_stdout(&self) -> Option<ChildStdout> {
        self.stdout.lock().ok().and_then(|mut slot| slot.take())
    }

    /// 发送一行完整帧（不含换行时补齐）。写队列满不等待，由调用方按命令失败处理
    pub fn send_line(&self, line: &str) -> Result<(), Error> {
        let line = if line.ends_with('\n') {
            line.to_owned()
        } else {
            format!("{line}\n")
        };
        self.writer
            .try_send(Some(line))
            .map_err(|error| match error {
                TrySendError::Full(_) => Error::Busy,
                TrySendError::Disconnected(_) => Error::Closed,
            })
    }

    /// 关闭 agent 的 stdin，让正常退出的 agent 收尾
    pub fn close_stdin(&self) {
        let _ = self.writer.send(None);
    }

    /// 不阻塞地取退出码
    pub fn try_wait(&self) -> Option<i32> {
        let Ok(mut child) = self.child.lock() else {
            return None;
        };
        match child.try_wait() {
            Ok(Some(status)) => Some(status.code().unwrap_or(-1)),
            _ => None,
        }
    }

    /// 等进程退出，超时返回 `None`
    pub fn wait_timeout(&self, timeout: Duration) -> Option<i32> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(code) = self.try_wait() {
                return Some(code);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for AgentProcess {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn take_pipe<T>(pipe: Option<T>, name: &str) -> Result<T, Error> {
    pipe.ok_or_else(|| Error::Spawn(format!("agent is missing its {name} pipe")))
}

/// Windows 上 npm 安装的 agent 是 `.cmd` 包装器，`Command` 不能直接执行；
/// 先按 PATHEXT 找到真实文件，脚本交给 `cmd /C`
fn agent_command(command: &str) -> Command {
    #[cfg(windows)]
    if let Some(path) = resolve_windows(command) {
        let script = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"));
        if script {
            let mut shell = Command::new("cmd");
            shell.arg("/C").arg(&path);
            return shell;
        }
        return Command::new(path);
    }
    Command::new(command)
}

#[cfg(windows)]
fn resolve_windows(command: &str) -> Option<PathBuf> {
    let path = PathBuf::from(command);
    let has_separator = command.contains('/') || command.contains('\\');
    if has_separator || path.is_absolute() {
        return Some(path);
    }
    let has_extension = path.extension().is_some();
    let path_var = std::env::var_os("PATH")?;
    let extensions: Vec<String> = std::env::var("PATHEXT")
        .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned())
        .split(';')
        .filter(|ext| !ext.is_empty())
        .map(|ext| ext.to_ascii_lowercase())
        .collect();
    for dir in std::env::split_paths(&path_var) {
        if has_extension && dir.join(&path).is_file() {
            return Some(dir.join(&path));
        }
        if !has_extension {
            for ext in &extensions {
                let candidate = dir.join(format!("{command}{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn spawn_writer(mut stdin: ChildStdin, rx: Receiver<Option<String>>) {
    thread::spawn(move || {
        for line in rx {
            let Some(line) = line else {
                break;
            };
            if stdin
                .write_all(line.as_bytes())
                .and_then(|()| stdin.flush())
                .is_err()
            {
                break;
            }
        }
    });
}

fn spawn_stderr_forwarder(stderr: ChildStderr) {
    thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if !line.trim().is_empty() {
                eprintln!("[agent] {line}");
            }
        }
    });
}
