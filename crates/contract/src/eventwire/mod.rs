//! Mirrors `internal/contract/eventwire` — the shared frontend JSON contract
//! for kernel events. `eventwire_manifest.json` is generated from the Go wire
//! types by reflection and is the field-set authority both parity gates read.

pub mod approval;
pub mod ask;
pub mod event;
pub mod extension;
pub mod guardian;
pub mod lease;
pub mod notice;
pub mod notice_payload;
pub mod receipt;
pub mod tool;
pub mod usage;
pub mod vocab;

/// The stable wire name of every kernel event kind, in `event.Kind` iota order
/// (`internal/contract/event/event.go:30-167`, mapped in
/// `internal/contract/eventwire/kinds.go:26-61`). The table lives once in
/// [`crate::event::WIRE_NAMES`]; positional order is wire-stable: new kinds are
/// appended above `KindCount`, never inserted.
pub const KIND_NAMES: &[&str] = &crate::event::WIRE_NAMES;

/// Field-set authority for both parity gates: generated from the Go wire types
/// by reflection at recording time, read by the Rust and TS parity tests.
pub const MANIFEST: &str = include_str!("../eventwire_manifest.json");

pub(crate) mod util {
    // Go's omitempty: a false bool carries nothing a reader needs.
    pub fn is_false(v: &bool) -> bool {
        !*v
    }
    pub fn is_zero<T: Default + PartialEq>(v: &T) -> bool {
        *v == T::default()
    }
}
