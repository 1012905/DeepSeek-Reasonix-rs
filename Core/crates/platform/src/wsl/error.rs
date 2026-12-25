//! The identities a WSL question fails with (Go's three sentinels in `wsl.go`).
//!
//! A caller matches the variant. The `Display` text is for a log line and carries
//! the same facts, so nothing has to be recovered from prose.

use std::fmt;

/// Why a distribution is not a machine a kernel can run on. Go collapses these
/// into one `ErrUnsupported`; the cause travels because the thing to do next
/// differs — a malformed row is a reader bug, an architecture is a build gap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsupported {
    /// `wsl -l -v` answered with a row that is not a distribution row.
    ListRow { row: String },
    /// `uname -m` answered with an architecture nothing is built for.
    Arch { arch: String },
    /// The distribution did not answer one of the fixed probe commands.
    NoAnswer {
        distro: String,
        /// The program the probe ran, carried for the log: `uname`, `id`.
        command: &'static str,
    },
    /// The distribution is WSL1, whose file layer the kernel cannot bootstrap.
    Generation { distro: String, version: u8 },
}

impl fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ListRow { row } => write!(f, "unexpected list row {row:?}"),
            Self::Arch { arch } => write!(f, "architecture {arch:?}"),
            Self::NoAnswer { distro, command } => {
                write!(f, "{distro:?} did not answer {command}")
            }
            Self::Generation { distro, version } => {
                write!(f, "{distro:?} is WSL{version}")
            }
        }
    }
}

/// Why a WSL question could not be answered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WslError {
    /// This machine cannot run WSL: not Windows, no reported system directory,
    /// or no `wsl.exe` in it (Go `ErrUnavailable`).
    #[error("wsl: not available on this machine")]
    Unavailable,
    /// The name is not one of the installed distributions (Go `ErrNoDistro`).
    #[error("wsl: no such distribution: {name:?}")]
    NoDistro { name: String },
    /// The distribution answered, but not as a machine a kernel runs on
    /// (Go `ErrUnsupported`).
    #[error("wsl: unsupported distribution: {0}")]
    Unsupported(Unsupported),
    /// `wsl.exe` ran and exited non-zero. On a machine with nothing installed
    /// that is the ordinary answer, so [`crate::wsl::list`] turns it into an
    /// empty list rather than a failure.
    #[error("wsl: exited {code:?}")]
    Failed { code: Option<i32> },
    /// The call was stopped before `wsl.exe` answered. This is never read as an
    /// empty machine: only the host knows a deadline expired rather than a
    /// distribution being absent.
    #[error("wsl: stopped before wsl.exe answered")]
    Stopped,
}

impl WslError {
    /// Whether the machine itself cannot answer (Go `errors.Is(err, ErrUnavailable)`).
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable)
    }

    /// Whether a distribution was reached and ruled out (Go `ErrUnsupported`).
    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported(_))
    }
}
