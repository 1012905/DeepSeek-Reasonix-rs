//! The parent lease (docs/contracts/host.md §1.5): stdin held open by the
//! parent is the watchdog; its EOF ends the host cleanly.
//!
//! Go classifies stdin by the handle type: only a named pipe or a socket
//! counts (Node hands a child's stdio a socketpair rather than a FIFO). A
//! console, a regular file and `/dev/null` are not a lease — the host then
//! runs unsupervised and watches for nobody.

use std::io::IsTerminal;

/// What stdin is, as far as this platform can say.
// The pipe, socket and file kinds are named by the Unix probe only; Windows
// cannot read a handle type without FFI, so it names the shape it cannot
// split.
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
    use std::os::windows::io::AsHandle;

    let stdin = std::io::stdin();
    let handle = stdin.as_handle();
    let duplicated = handle.try_clone_to_owned().ok()?;
    let file = std::fs::File::from(duplicated);
    match file.metadata() {
        // A character device (`NUL`, a console) refuses to stat as a file.
        Err(_) => Some(StdinKind::CharacterDevice),
        // std cannot read the handle type, so a pipe and a regular file look
        // the same; the shell always hands a pipe.
        Ok(_) => Some(StdinKind::PipeOrFile),
    }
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
