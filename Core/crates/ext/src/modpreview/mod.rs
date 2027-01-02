//! Describes a Claude Code mod's hooks module from its syntax tree, for the
//! install preview. It reads; it never runs the module.
//!
//! Port of `internal/ext/modpreview` (`types.go`, `analyze.go`, `rootscan.go`,
//! `scan.go`). Go parses with `github.com/tdewolff/parse/v2/js`; the kernel stays
//! pure Rust and adds no dependency edge (ADR-0001 is frozen), so `lex.rs`,
//! `parse.rs` and `expr.rs` here are the module's own JavaScript reader, in the
//! house style of `reasonix_core::shellparse` and `tools::builtin::goscan`.

mod analyze;
mod ast;
mod expr;
mod lex;
mod parse;
mod rootscan;
mod scan;
pub mod types;

#[cfg(test)]
mod tests;

pub use analyze::{FINDING_HOOK_UNRESOLVED, MAX_SOURCE_BYTES, PARSE_BUDGET, analyze, analyze_with};
pub use types::{Call, Event, Finding, Import, Preview, findings, reasons};
