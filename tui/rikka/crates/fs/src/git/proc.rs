//! 子进程：`git -C`、超时杀进程、双路管道读取与 `-z` 输出的路径解码

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use super::error::GitError;

pub(super) fn run(dir: &Path, args: &[&str], timeout: Duration) -> Result<Vec<u8>, GitError> {
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    run_os(dir, &args, timeout)
}

/// 参数收 `OsStr`：worktree 路径可能是非 UTF-8
pub(super) fn run_os(dir: &Path, args: &[&OsStr], timeout: Duration) -> Result<Vec<u8>, GitError> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            GitError::Unavailable
        } else {
            GitError::Failed(error.to_string())
        }
    })?;
    let mut stdout = child.stdout.take().ok_or_else(|| {
        let _ = child.kill();
        GitError::Failed("git stdout is unavailable".to_owned())
    })?;
    let mut stderr = child.stderr.take().ok_or_else(|| {
        let _ = child.kill();
        GitError::Failed("git stderr is unavailable".to_owned())
    })?;
    // 两路管道都要有人读：填满会卡住子进程，主线程只等到点
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let error_reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        bytes
    });
    let status = match wait_with_timeout(&mut child, timeout) {
        Ok(status) => status,
        Err(error) => {
            let _ = reader.join();
            let _ = error_reader.join();
            return Err(error);
        }
    };
    let bytes = reader.join().unwrap_or_default();
    let stderr = error_reader.join().unwrap_or_default();
    if status.success() {
        Ok(bytes)
    } else {
        // 进度行（如 `Preparing worktree`）会排在错误前面；优先取 fatal/error 行
        let stderr = String::from_utf8_lossy(&stderr);
        let mut first = "";
        for line in stderr.lines().map(str::trim) {
            if line.starts_with("fatal:") || line.starts_with("error:") {
                first = line;
                break;
            }
            if first.is_empty() && !line.is_empty() {
                first = line;
            }
        }
        Err(GitError::Failed(if first.is_empty() {
            format!("git exited with {status}")
        } else {
            first.to_owned()
        }))
    }
}

/// 等到点杀子进程并回收；stdout 由调用方的读线程收尾
fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Result<ExitStatus, GitError> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitError::Timeout);
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(GitError::Failed(error.to_string()));
            }
        }
    }
}

/// `-z` 的路径是原始字节：Unix 直接还给 `OsStr`；Windows 的 git 输出本来就是 UTF-8
#[cfg(unix)]
pub(super) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

#[cfg(not(unix))]
pub(super) fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    fn lingering_command() -> Command {
        let mut command = Command::new("ping");
        command.args(["-n", "3", "127.0.0.1"]);
        command
    }

    #[cfg(unix)]
    fn lingering_command() -> Command {
        let mut command = Command::new("sleep");
        command.arg("3");
        command
    }

    #[test]
    fn a_hung_child_is_killed_at_the_deadline() {
        let mut command = lingering_command();
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let started = Instant::now();
        assert_eq!(
            wait_with_timeout(&mut child, Duration::from_millis(100)).unwrap_err(),
            GitError::Timeout
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "到点就该杀，不能等自然结束"
        );
        assert!(child.try_wait().unwrap().is_some(), "子进程要回收");
    }
}
