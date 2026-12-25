//! The WSL arm of the platform (Go `internal/platform/wsl`): the distributions a
//! Windows machine has installed, and what one of them answers before anything is
//! installed inside it. A distribution is a place a kernel can run, like an SSH
//! host, so everything here is read-only and launches `wsl.exe` with a fixed
//! argument vector, never through a shell.
//!
//! Discovery reads the *structure* of `wsl -l -v` — a header line, an optional
//! default marker, a name, a state word, a version — because the header and the
//! state words are localized. A machine that cannot run WSL answers with
//! [`WslError::Unavailable`], never a sentence a caller has to match.
//!
//! Go's `System()`/`SystemCommand()` resolve `wsl.exe` under the system directory
//! *the OS reports*, so a PATH entry or a rewritten environment variable cannot
//! stand in for it. This crate has no Windows API call, so [`WslLauncher`] takes
//! the resolved path from its caller: the resolution is the caller's to prove, and
//! no arm here substitutes an environment variable for the OS answer.

mod command;
mod enumerate;
mod error;
mod launcher;

pub use command::{MAX_CAPTURE, WslCommand, WslResult, exec_args, is_windows_path};
pub use enumerate::{
    Distro, MAX_OUTPUT, PROBE_TIMEOUT, Probe, WslRunner, check, decode, list, parse_arch,
    parse_list,
};
pub use error::{Unsupported, WslError};
pub use launcher::WslLauncher;

#[cfg(test)]
mod tests;
