//! The production `PtyLauncher`. The OS halves (unix pty, Windows ConPTY) sit
//! behind this seam on `portable-pty`.

use super::error::TerminalError;
use super::pty::{Pty, PtyLauncher};
use super::session::Options;

/// Starts shells on this machine's native pseudo-terminal.
pub struct PortableLauncher;

impl PtyLauncher for PortableLauncher {
    fn spawn(&self, _opts: &Options) -> Result<Box<dyn Pty>, TerminalError> {
        Err(TerminalError::Unsupported {
            detail: "no pseudo-terminal backend is wired here".to_string(),
        })
    }
}
