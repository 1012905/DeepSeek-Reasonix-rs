//! The sealed configuration backup: Go's `internal/ext/configbackup`.
//!
//! A snapshot is a list of restorable items, each owned by one category a person
//! ticked at export, and it leaves the machine sealed: gzipped JSON, then
//! XChaCha20-Poly1305 under a key Argon2id derived from the passphrase. The
//! header carries the KDF parameters and is authenticated as associated data, so a
//! server that stores an envelope sees only its size.
//!
//! Restoring is two steps here too: [`plan::Planner::preview`] compares a
//! snapshot with the machine view the caller passes in and holds it under a plan
//! id, and [`plan::Planner::select`] takes that id plus the chosen items once.
//! Writing the chosen items is the caller's, because the writers live above this
//! crate.
//!
//! Not ported, and why: the collector (`collect.go`), the item writers
//! (`apply.go`) and the agent-preset catalog (`composition.go`) read and rewrite
//! the hook store, the skill walk and the credential store. ADR-0001 lets neither
//! `reasonix-config` nor `reasonix-ext` reach all of those, so the machine takes
//! that state as data instead of reaching for it.

pub mod consent;
pub mod describe;
pub mod envelope;
pub mod items;
pub mod paths;
pub mod plan;
pub mod snapshot;

pub use consent::{CONSENT_ENDPOINT, CONSENT_EXECUTES, CONSENT_IMPORTS, CONSENT_REPLACES_SECRET};
pub use envelope::{MAX_ENVELOPE_BYTES, MIN_PASSPHRASE_RUNES, open, seal};
pub use items::{HookConfig, hook_name, native_hook_name};
pub use paths::{PathRef, Roots, safe_join};
pub use plan::{
    ApplyRequest, LocalState, MAX_HELD_PLANS, PLAN_TTL, Plan, PlanItem, Planner, status,
};
pub use snapshot::{
    BackupError, Category, CategoryInfo, Item, Omission, Snapshot, categories, parse_categories,
};
