//! Preset declarations and the catalog over them (Go `internal/state/agentpreset`).
//!
//! Two roots hold them: `<state>/agent-presets` for the user scope and
//! `<workspace>/.reasonix/agent-presets` for the project scope, each with a
//! `definitions/<name>.json` per identity, and `<state>/agent-presets/settings.json`
//! for the choice. Declaration contents are read through a descriptor-relative
//! jail; the scope's own listing is read by name.

mod catalog;
mod jail;
mod store;

#[cfg(test)]
mod catalog_tests;
#[cfg(test)]
mod jail_tests;
#[cfg(test)]
mod store_tests;

pub use catalog::{Catalog, Choice};
pub use store::{PresetError, Store, write_json_file};
