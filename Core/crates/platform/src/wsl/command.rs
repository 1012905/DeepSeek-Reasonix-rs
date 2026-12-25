//! Running a command inside a distribution (Go `command.go`): the argv shape, the
//! capture bound, and the path test both sides of a translation need.

use crate::wsl::error::WslError;

/// Bounds what one command may hand back on each stream (Go `maxCapture`). A file
/// the caller wants whole is read in pieces by the layer above, not by raising it.
pub const MAX_CAPTURE: usize = 8 << 20;

/// What a command in a distribution wrote and how it ended. A command that ran and
/// failed is a `WslResult` with a non-zero `exit_code`, not an error: the error
/// return is for a command that could not be run at all.
// Go: command.go:25 Result.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WslResult {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i32,
}

/// Runs `wsl.exe` with `args`, feeding stdin when it is not `None`.
pub trait WslCommand: Send + Sync {
    fn run(&self, stdin: Option<&[u8]>, args: &[&str]) -> Result<WslResult, WslError>;
}

/// The `wsl.exe` argument list that runs `argv` inside a distribution with no
/// shell between `wsl.exe` and the program. The distribution name is its own
/// argument, so it cannot become an option.
// Go: command.go:64 ExecArgs.
pub fn exec_args(distro: &str, argv: &[&str]) -> Vec<String> {
    crate::wsl::enumerate::borrowed_args(distro, argv)
        .into_iter()
        .map(str::to_string)
        .collect()
}

/// Whether `p` is spelled as an absolute Windows path: a drive letter and a
/// colon, or a UNC prefix. It reads the shape only, so a Linux path with a colon
/// in a later component is not mistaken for one.
// Go: command.go:71 IsWindowsPath.
pub fn is_windows_path(p: &str) -> bool {
    let bytes = p.as_bytes();
    if bytes.starts_with(br"\\") {
        return true;
    }
    if bytes.len() < 2 || bytes[1] != b':' {
        return false;
    }
    // The letter is one byte of UTF-8 or it is not a drive: OR-ing in the case
    // bit turns a non-ASCII lead byte into something outside `a..=z`.
    (bytes[0] | 0x20).is_ascii_lowercase()
}
