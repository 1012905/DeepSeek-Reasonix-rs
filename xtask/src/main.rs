//! Repository automation (not part of any shipped binary).
//!
//! Usage (AGENTS.md 8.6):
//!     cargo xtask parity --check    validate docs/parity/LEDGER.md
//!     cargo xtask deps  --check     enforce the crate dependency direction (ADR-0001)
//!     cargo xtask lint              repository standards ratchet

#![forbid(unsafe_code)]

mod coverage;
mod deps;
mod ledger;
mod lint;
mod manifest;
mod panic_stats;
mod ports;
mod release;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        Some((cmd, rest)) => match cmd.as_str() {
            "coverage" => coverage::run(rest),
            "parity" => ledger::run(rest),
            "deps" => deps::run(rest),
            "lint" => lint::run(rest),
            "ports" => ports::run(rest),
            "release" => release::run(rest),
            "panic-stats" => panic_stats::run(rest),
            _ => usage(),
        },
        None => usage(),
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: cargo xtask <parity|deps|lint|ports|release|coverage|panic-stats> [--check]");
    ExitCode::FAILURE
}
