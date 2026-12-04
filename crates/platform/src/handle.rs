//! Safe handle-type classification over the OS channel (host.md §1.5).
//!
//! Unix reads the descriptor mode bits in the lease caller. Windows needs the
//! kernel's `GetFileType`: that one binding is the reviewed FFI boundary here,
//! the only place this crate reaches Win32 directly.

#[cfg(windows)]
use std::os::windows::io::{AsHandle, AsRawHandle, BorrowedHandle, RawHandle};

/// What a handle points at, as far as the kernel's type channel can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandleKind {
    /// A regular file.
    File,
    /// A named or anonymous pipe.
    Pipe,
    /// A socket.
    Socket,
    /// A character device such as `NUL`.
    CharDevice,
    /// The channel could not name the shape.
    Unknown,
}

#[cfg(windows)]
const FILE_TYPE_UNKNOWN: u32 = 0;
#[cfg(windows)]
const FILE_TYPE_DISK: u32 = 1;
#[cfg(windows)]
const FILE_TYPE_CHAR: u32 = 2;
#[cfg(windows)]
const FILE_TYPE_PIPE: u32 = 3;
#[cfg(windows)]
const FILE_TYPE_REMOTE: u32 = 4;

#[cfg(windows)]
#[allow(unsafe_code)]
unsafe extern "system" {
    fn GetFileType(handle: RawHandle) -> u32;
}

/// Maps a `GetFileType` code onto the channel's shape.
#[cfg(windows)]
fn classify_code(code: u32) -> HandleKind {
    match code {
        FILE_TYPE_DISK => HandleKind::File,
        FILE_TYPE_CHAR => HandleKind::CharDevice,
        FILE_TYPE_PIPE => HandleKind::Pipe,
        FILE_TYPE_UNKNOWN | FILE_TYPE_REMOTE => HandleKind::Unknown,
        _ => HandleKind::Unknown,
    }
}

/// Classifies a borrowed handle. The handle is held open by the caller for
/// the duration of the call; the kernel reads only its type and never closes
/// or retains it.
#[cfg(windows)]
#[allow(unsafe_code)]
fn file_type(handle: BorrowedHandle<'_>) -> u32 {
    // SAFETY: `handle` is a valid stdio handle borrowed for this call;
    // GetFileType takes no ownership and returns a type code only.
    unsafe { GetFileType(handle.as_raw_handle()) }
}

/// Classifies the process's stdin handle.
#[cfg(windows)]
pub fn stdin_kind() -> HandleKind {
    let stdin = std::io::stdin();
    let handle = stdin.as_handle();
    classify_code(file_type(handle))
}

#[cfg(not(windows))]
pub fn stdin_kind() -> HandleKind {
    HandleKind::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn the_codes_map_to_the_shapes_the_lease_reads() {
        assert_eq!(classify_code(FILE_TYPE_DISK), HandleKind::File);
        assert_eq!(classify_code(FILE_TYPE_CHAR), HandleKind::CharDevice);
        assert_eq!(classify_code(FILE_TYPE_PIPE), HandleKind::Pipe);
        assert_eq!(classify_code(FILE_TYPE_UNKNOWN), HandleKind::Unknown);
        assert_eq!(classify_code(FILE_TYPE_REMOTE), HandleKind::Unknown);
    }

    #[test]
    fn stdin_is_classified_without_panicking() {
        let _ = stdin_kind();
    }
}
