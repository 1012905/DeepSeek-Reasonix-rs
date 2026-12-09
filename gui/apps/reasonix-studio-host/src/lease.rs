//! The parent lease (docs/contracts/host.md §1.5): stdin held open by the
//! parent is the watchdog; its EOF ends the host cleanly.
//!
//! Go classifies stdin by the handle type: only a named pipe or a socket
//! counts (Node hands a child's stdio a socketpair rather than a FIFO). A
//! console, a regular file and `/dev/null` are not a lease — the host then
//! runs unsupervised and watches for nobody.

use std::io::IsTerminal;

/// What stdin is, as far as this platform can say.
// The pipe, socket and file kinds are named by the Unix mode-bit probe and
// the Windows `GetFileType` channel; `PipeOrFile` remains the fallback when
// the kernel channel cannot name the shape.
#[cfg_attr(not(unix), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdinKind {
    /// A console: a person is sitting there.
    Terminal,
    /// A named pipe — the shape a parent hands a child on Unix.
    Pipe,
    /// A socket — the shape a parent hands a child through libuv.
    Socket,
    /// A regular file: reading it reaches its end and stops.
    File,
    /// A character device such as `/dev/null`.
    CharacterDevice,
    /// Windows cannot say a pipe from a regular file without the handle type,
    /// and the shell only ever hands a pipe.
    PipeOrFile,
}

impl StdinKind {
    /// Only a pipe or a socket is a lease (Go `parentLease`).
    pub fn supervised(self) -> bool {
        matches!(
            self,
            StdinKind::Pipe | StdinKind::Socket | StdinKind::PipeOrFile
        )
    }
}

/// The lease a stdin of this kind earns.
pub fn lease_for(kind: StdinKind) -> Lease {
    if kind.supervised() {
        Lease::Supervised
    } else {
        Lease::Unsupervised
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Lease {
    /// A pipe or socket held open by the parent: watch it for EOF.
    Supervised,
    /// Nothing is holding the host open; it runs unsupervised.
    Unsupervised,
}

/// What this process's stdin is.
pub fn classify_stdin() -> StdinKind {
    if std::io::stdin().is_terminal() {
        return StdinKind::Terminal;
    }
    #[cfg(unix)]
    {
        if let Some(kind) = unix_kind() {
            return kind;
        }
    }
    #[cfg(not(unix))]
    {
        if let Some(kind) = windows_kind() {
            return kind;
        }
    }
    StdinKind::PipeOrFile
}

/// The lease this process's stdin earns.
pub fn parent_lease() -> Lease {
    lease_for(classify_stdin())
}

#[cfg(unix)]
fn unix_kind() -> Option<StdinKind> {
    use std::os::fd::AsFd;
    use std::os::unix::fs::FileTypeExt;

    let stdin = std::io::stdin();
    let fd = stdin.as_fd();
    // The descriptor is borrowed from the process; a duplicate is what can be
    // stat'ed without taking ownership of the terminal.
    let duplicated = fd.try_clone_to_owned().ok()?;
    let file = std::fs::File::from(duplicated);
    let meta = file.metadata().ok()?;
    let kind = meta.file_type();
    Some(if kind.is_fifo() {
        StdinKind::Pipe
    } else if kind.is_socket() {
        StdinKind::Socket
    } else if kind.is_file() {
        StdinKind::File
    } else if kind.is_char_device() {
        StdinKind::CharacterDevice
    } else {
        StdinKind::PipeOrFile
    })
}

#[cfg(not(unix))]
fn windows_kind() -> Option<StdinKind> {
    use reasonix_assembly::{HandleKind, platform_stdin_kind};

    Some(match platform_stdin_kind() {
        HandleKind::File => StdinKind::File,
        HandleKind::Pipe => StdinKind::Pipe,
        HandleKind::Socket => StdinKind::Socket,
        HandleKind::CharDevice => StdinKind::CharacterDevice,
        // The kernel could not name the shape; the lease caller falls back to
        // the unsplit PipeOrFile shape rather than guessing.
        HandleKind::Unknown => return None,
    })
}

/// Drains the lease to EOF; the parent closing its end is the whole message,
/// identically on every platform.
pub async fn watch_lease(cancel: tokio_util::sync::CancellationToken) {
    let mut stdin = tokio::io::stdin();
    let mut sink = tokio::io::sink();
    let _ = tokio::io::copy(&mut stdin, &mut sink).await;
    cancel.cancel();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_pipe_or_a_socket_is_a_lease() {
        assert!(StdinKind::Pipe.supervised());
        assert!(StdinKind::Socket.supervised());
        assert!(!StdinKind::Terminal.supervised());
        assert!(!StdinKind::File.supervised());
        assert!(!StdinKind::CharacterDevice.supervised());
    }

    #[test]
    fn a_console_a_file_and_a_device_are_unwatched() {
        for kind in [
            StdinKind::Terminal,
            StdinKind::File,
            StdinKind::CharacterDevice,
        ] {
            assert_eq!(lease_for(kind), Lease::Unsupervised, "{kind:?}");
        }
    }

    #[test]
    fn redirected_stdin_is_treated_unsupervised_under_the_conservative_narrowing() {
        // OPEN_QUESTIONS §7: this tree cannot probe the Windows handle type or
        // a Unix mode bit beyond std's `IsTerminal`. A regular file and a
        // character device (`host < notes`, `host < /dev/null`) are read to
        // EOF and exit cleanly rather than watched as a parent lease; only a
        // pipe/socket (and the unnamed fallback) earn Supervised. This pins
        // that deliberate narrowing so a later precise FFI classification
        // changes the test on purpose.
        assert_eq!(lease_for(StdinKind::File), Lease::Unsupervised);
        assert_eq!(lease_for(StdinKind::CharacterDevice), Lease::Unsupervised);
        assert_eq!(lease_for(StdinKind::Terminal), Lease::Unsupervised);
    }

    #[test]
    fn a_pipe_and_a_socket_are_watched() {
        assert_eq!(lease_for(StdinKind::Pipe), Lease::Supervised);
        assert_eq!(lease_for(StdinKind::Socket), Lease::Supervised);
    }

    #[test]
    fn the_shape_windows_cannot_name_is_watched() {
        // The shell always hands a pipe, and a handle type Windows only
        // `GetFileType` can read is out of this tree's reach.
        assert!(StdinKind::PipeOrFile.supervised());
        assert_eq!(lease_for(StdinKind::PipeOrFile), Lease::Supervised);
    }

    #[test]
    fn this_process_stdin_is_classified_without_panicking() {
        let _ = classify_stdin();
        let _ = parent_lease();
    }
}
