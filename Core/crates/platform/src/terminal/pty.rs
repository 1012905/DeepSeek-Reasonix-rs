//! The OS seam under one running shell: spawn, byte stream, resize, kill,
//! busy. Production sits on `portable-pty`; tests drive a fake (pty.go).

use std::io;

use super::error::TerminalError;
use super::session::Options;

/// One live pseudo-terminal around a running shell, shared between the pump
/// thread and the API surface, so every operation takes `&self`.
pub trait Pty: Send + Sync {
    /// Blocks until output arrives or the console ends. `Err` ends the pump.
    fn read(&self, buf: &mut [u8]) -> io::Result<usize>;
    fn write(&self, data: &[u8]) -> io::Result<()>;
    fn resize(&self, cols: u16, rows: u16) -> io::Result<()>;
    /// Blocks until the shell exits, yielding its exit code (`-1` when it was
    /// signalled rather than exited, as Go reports).
    fn wait(&self) -> io::Result<i32>;
    fn kill(&self) -> io::Result<()>;
    /// Whether the shell waits on a command it started (pty.go:12).
    fn busy(&self) -> bool;
    /// Closes the console so a blocked read returns. Idempotent.
    fn close(&self) -> io::Result<()>;
}

/// Produces the OS half of a session. The seam a test replaces to drive the
/// manager with no console (ext's `ProcessFactory` shape).
pub trait PtyLauncher: Send + Sync {
    /// Starts the shell `opts` names at the already-clamped dimensions.
    fn spawn(&self, opts: &Options) -> Result<Box<dyn Pty>, TerminalError>;
}
