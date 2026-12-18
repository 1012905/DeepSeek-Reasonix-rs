//! Host-side repair: the transaction records and the derived-state reset.
//!
//! Parity target: Go `internal/platform/repair` (derived.go, transaction.go,
//! mutation_lock.go). The update/restore machinery lands separately; this
//! slice owns the derived-state targets and their quarantine journal.

pub mod derived;
