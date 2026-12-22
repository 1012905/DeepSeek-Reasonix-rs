//! Persistent session state: the file-backed session store and the SQLite
//! surface.
//!
//! Parity target: `reference/.../internal/state`. The on-disk session
//! format (transcripts, event logs, sidecars, checkpoints, memory, inbox)
//! is frozen in `docs/contracts/session-format.md`; the SQLite
//! contract is frozen in `docs/contracts/state.md`. Writes must stay
//! idempotent and backward-compatible with data created by the reference
//! implementation (AGENTS.md 6.4).
//!
//! Contents land slice by slice (see `docs/parity/LEDGER.md`).

#![forbid(unsafe_code)]

pub mod agentpreset;
pub mod checkpoint;
pub mod execgraph;
pub mod execjournal;
pub mod historycatalog;
pub mod instruction;
pub mod memory;
pub mod projectiondb;
pub mod relocation;
pub mod rescue;
pub mod schedule;
pub mod sessioninbox;
pub mod sessionstore;
pub mod store;
pub mod usagecatalog;
pub mod workspacelist;
