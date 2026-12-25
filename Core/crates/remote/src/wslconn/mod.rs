//! A WSL distribution as a machine the kernel can run commands on and keep files
//! in, the way it treats an SSH host (Go `internal/platform/remote/wslconn`).
//!
//! Commands go through `wsl.exe --exec /bin/sh -c`, and file operations are the
//! fixed POSIX scripts `crate::execfs` owns, which take every path as a positional
//! argument so no path reaches script text. A missing path is an exit status this
//! crate defines, never a tool's message.
//!
//! The distribution's own `wslpath` answers a translation: only it knows where the
//! machine's drives are mounted, and what it says is checked by shape rather than
//! believed because it was printed.

mod conn;
mod paths;

pub use conn::WslConn;
pub use paths::{PathError, Untranslatable};
