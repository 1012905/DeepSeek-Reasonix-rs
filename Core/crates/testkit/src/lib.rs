//! Shared test utilities.
//!
//! Test-only crate: isolated user-state fixtures, golden-case
//! normalization, mock providers, and an in-process SSH server. Never linked
//! into shipped binaries; exempt from the dependency-direction rules
//! (AGENTS.md 4.2) and usable as a dev-dependency by any crate.
//!
//! The isolation guard mutates the process environment, which the standard
//! library marks unsafe for exactly that reason, so the crate denies unsafe
//! code rather than forbidding it and allows it only where the environment is
//! changed.

#![deny(unsafe_code)]

pub mod isolation;
pub mod relay;
// Gated because russh is otherwise in no other consumer's graph: the fake is
// built only by the crates that dev-depend on it with this feature on.
#[cfg(feature = "sshtest")]
pub mod sftptest;
#[cfg(feature = "sshtest")]
pub mod sshtest;
pub mod testscope;

pub use isolation::{Isolation, install_isolated_user_state, isolate_user_state};
pub use testscope::{HomeScope, install_home};
