//! The draft→request normalisation and the confirmation facts a person is
//! shown (Go `internal/runtime/scheduler/{draft.go,facts.go}`).
//!
//! Opening the store and reading the configuration that pins a model belong to
//! the composition root (Go `open.go OpenUserStore`): everything config-shaped
//! crosses here as an injected seam, because this crate may not reach
//! `reasonix-config` (ADR-0001).

pub mod draft;
pub mod facts;

#[cfg(test)]
mod draft_tests;
#[cfg(test)]
mod facts_tests;

pub use draft::{Draft, DraftError};
pub use facts::{Facts, UserModels, facts_for, pin_model};
