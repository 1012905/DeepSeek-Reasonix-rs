//! Failure identities for the terminal seam. The dotted wire codes are what
//! `reasonix-serve` projects onto refusals; callers branch on the variants.

/// Why a terminal operation failed, in the identity a caller must tell apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalErrorCode {
    /// No session holds this id.
    NotFound,
    /// The open request named no shell.
    ShellMissing,
    /// The console or the shell process failed to start.
    StartFailed,
    /// This OS cannot provide a pseudo-terminal here.
    Unsupported,
    /// The shell has ended; input and streams are closed to it.
    Exited,
    /// The host already holds the maximum number of terminals.
    Limit,
}

impl TerminalErrorCode {
    /// The dotted identity the frontend wire carries (errors.go).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "terminal.not_found",
            Self::ShellMissing => "terminal.shell_missing",
            Self::StartFailed => "terminal.start_failed",
            Self::Unsupported => "terminal.unsupported",
            Self::Exited => "terminal.exited",
            Self::Limit => "terminal.limit",
        }
    }
}

/// A terminal failure: a code for the machine, a detail for the reader.
#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("terminal.not_found: no terminal {id}")]
    NotFound { id: String },
    #[error("terminal.shell_missing: no shell was given")]
    ShellMissing,
    #[error("terminal.start_failed: {detail}")]
    StartFailed { detail: String },
    #[error("terminal.unsupported: {detail}")]
    Unsupported { detail: String },
    #[error("terminal.exited: the shell has ended")]
    Exited,
    #[error("terminal.limit: at most {max} terminals are open")]
    Limit { max: usize },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl TerminalError {
    /// The code a caller may show, or `None` for a raw transport failure
    /// (Go's `CodeOf` returning `""`).
    pub const fn code(&self) -> Option<TerminalErrorCode> {
        match self {
            Self::NotFound { .. } => Some(TerminalErrorCode::NotFound),
            Self::ShellMissing => Some(TerminalErrorCode::ShellMissing),
            Self::StartFailed { .. } => Some(TerminalErrorCode::StartFailed),
            Self::Unsupported { .. } => Some(TerminalErrorCode::Unsupported),
            Self::Exited => Some(TerminalErrorCode::Exited),
            Self::Limit { .. } => Some(TerminalErrorCode::Limit),
            Self::Io(_) => None,
        }
    }

    pub(crate) fn not_found(id: impl Into<String>) -> Self {
        Self::NotFound { id: id.into() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_codes_match_the_go_identity() {
        assert_eq!(TerminalErrorCode::NotFound.as_str(), "terminal.not_found");
        assert_eq!(
            TerminalErrorCode::ShellMissing.as_str(),
            "terminal.shell_missing"
        );
        assert_eq!(
            TerminalErrorCode::StartFailed.as_str(),
            "terminal.start_failed"
        );
        assert_eq!(
            TerminalErrorCode::Unsupported.as_str(),
            "terminal.unsupported"
        );
        assert_eq!(TerminalErrorCode::Exited.as_str(), "terminal.exited");
        assert_eq!(TerminalErrorCode::Limit.as_str(), "terminal.limit");
    }

    #[test]
    fn io_failures_carry_no_terminal_code() {
        let io = TerminalError::Io(std::io::Error::other("disk"));
        assert_eq!(io.code(), None);
        let exited = TerminalError::Exited;
        assert_eq!(exited.code(), Some(TerminalErrorCode::Exited));
    }
}
