//! The durable record that a delegated execution existed.
//!
//! Parity target: `reference/.../internal/state/execjournal`
//! (docs/contracts/session-format.md 20.4).
//!
//! A transcript is appended when a turn ends, so a process that dies inside
//! one takes the whole turn with it. This journal is written before the work
//! becomes observable, the same order an adjudication barrier is recorded in.
//! An entry proves that work entered orchestration; it does not prove the work
//! started, ran, or can be resumed.

pub mod journal;
#[cfg(test)]
mod tests;

pub use journal::{
    DISPOSITION_ADOPTED, DISPOSITION_PENDING, Entry, ExecJournalError, INTERRUPTED_BEFORE_START,
    INTERRUPTED_DURING_EXECUTION, Opening, STATUS_OPEN, STATUS_QUEUED, STATUS_SETTLED,
    STATUS_STARTED, WorkerSpec, disown, history, interrupted, live, open, queue, start,
};
