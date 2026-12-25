//! The person's terminal machine: one PTY seam, a session manager, shell
//! discovery, and the replay ring a frontend subscribes through.
//!
//! Kernel-owned half of the Go `internal/platform/terminal` package. Routes
//! live in `reasonix-serve`; this module never speaks HTTP.

pub(crate) mod backend;
mod env;
mod error;
#[cfg(test)]
pub(crate) mod fake;
mod manager;
mod pty;
mod ring;
mod session;
mod shells;

pub use backend::PortableLauncher;
pub use env::person_env;
pub use error::{TerminalError, TerminalErrorCode};
pub use manager::Manager;
pub use pty::{Pty, PtyLauncher};
pub use session::{ExitLatch, Options, Session, Subscription, TerminalInfo};
pub(crate) use shells::look_path;
pub use shells::{ShellChoice, shells};
