//! Shared test utilities.
//!
//! Test-only crate: isolated user-state fixtures, golden-case
//! normalization, and mock providers. Never linked into shipped binaries;
//! exempt from the dependency-direction rules (AGENTS.md 4.2) and usable as
//! a dev-dependency by any crate.
//!
//! The isolation guard mutates the process environment, which the standard
//! library marks unsafe for exactly that reason, so the crate denies unsafe
//! code rather than forbidding it and allows it only where the environment is
//! changed.

#![deny(unsafe_code)]

pub mod isolation;
pub mod relay;
pub mod testscope;

pub use isolation::{Isolation, install_isolated_user_state, isolate_user_state};
pub use testscope::{HomeScope, install_home};
