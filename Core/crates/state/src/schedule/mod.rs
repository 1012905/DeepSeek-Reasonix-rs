//! The durable store and budget policy for scheduled runs.
//!
//! One machine-wide manifest holds schedules and run records, so a claim, its
//! dedup key, and its budget charge commit in one atomic write under one
//! transaction lock. This module starts no process: it decides whether a slot may
//! start ([`Store::claim`]), records what it cost ([`Store::finish`], [`Store::reap`]),
//! and refuses what the policy forbids. Policy arrives resolved by the caller;
//! reading configuration or resolving path roots is not this crate's job.
//!
//! Only the latest slot of a schedule can be claimed, so a slot missed while
//! nothing ticked is never made up. A run claimed but not yet holding its lease is
//! presumed dead after [`REAP_GRACE`]; a start slower than that is reaped wrongly,
//! and [`Store::mark_running`] then returns [`Error::RunSettled`], which the
//! supervisor must read as "do not run". The interval floor
//! ([`ABSOLUTE_MIN_INTERVAL_MINUTES`]) is a guard against a typo burning quota, not
//! the 60-minute default.
//!
//! The confirmed digest is unkeyed, and no key would change that: an unconfined
//! writer can read any key in the account. On Windows, with the sandbox off, under
//! yolo, and for MCP and plugin processes, anything that can write this directory
//! can forge a confirmed schedule, so a frontend must not present "you confirmed
//! this" as tamper-proof there.

#[macro_use]
mod wire;

mod budget;
mod claim;
mod error;
mod ops;
mod policy;
mod process;
mod result;
mod runlease;
mod store;
mod trigger;
mod types;

pub use budget::{DAY_SECONDS, Outcome, WEEK_SECONDS, admit, charge_for};
pub use claim::{MAX_SKIPS, REAP_GRACE, RUN_RETENTION_SECONDS, should_reap};
pub use error::{BudgetReason, Error, Tightened};
pub use ops::CreateRequest;
pub use policy::{ABSOLUTE_MIN_INTERVAL_MINUTES, Ignored, Overrides, Policy, resolve};
pub use result::{
    MAX_REPORT_BYTES, MAX_RESULT_PENDING, MAX_RESULTS, Pending, Posture, RunResult, clip_report,
};
pub use store::Store;
pub use trigger::{MIN_AT_LEAD_SECONDS, digest, is_slot, latest_slot, trigger_id};
pub use types::{
    Budget, Confirmation, Grant, MAX_LABEL_RUNES, MAX_MANIFEST_BYTES, MAX_PROMPT_BYTES, MAX_RUNS,
    Manifest, Model, Run, SCHEMA_VERSION, Schedule, Target, Trigger,
};
pub use wire::{
    CONFIRMED_BY_HUMAN, CONFIRMED_VIA_TERMINAL, PauseReason, RunState, SkipReason, Status,
    TriggerKind,
};

#[cfg(test)]
mod budget_tests;
#[cfg(test)]
mod claim_tests;
#[cfg(test)]
mod create_tests;
#[cfg(test)]
mod durability_tests;
#[cfg(test)]
mod policy_tests;
#[cfg(test)]
mod process_tests;
#[cfg(test)]
mod result_tests;
#[cfg(test)]
mod support;
