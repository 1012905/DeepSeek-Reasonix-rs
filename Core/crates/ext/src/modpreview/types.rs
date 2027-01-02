//! Wire types describing one Claude Code mod's hooks module, ported from
//! `internal/ext/modpreview/types.go`.
//!
//! The listing is read from the module's syntax tree and is an aid, never a
//! guarantee: a module that imports code or builds names at run time does things
//! the listing cannot show, and says so. A module that could not be read carries
//! `listed: false` plus a reason, so the frontend says "not previewed" and never
//! "clean".
//!
//! Field names are the shell's (`GUI/desktop-tauri/src/port/plugin.ts`), held by
//! the `modpreview_wire_*` parity test in `Core/crates/ext/tests/`.

use serde::{Deserialize, Serialize};

/// One event name found in the module's source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Event {
    pub name: String,
    /// True when the name is not a literal: it cannot be listed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dynamic: bool,
}

/// One `$.<namespace>.<method>` use found in the source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Call {
    pub namespace: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub method: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dynamic: bool,
}

/// Code the module pulls in that the preview cannot see.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Import {
    pub spec: String,
    /// `static` (import), `require`, or `dynamic` (`import()`).
    pub kind: String,
}

/// A construct that defeats listing: eval, `new Function`, a computed member.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Finding {
    pub kind: String,
}

/// The kinds a [`Finding`] takes.
pub mod findings {
    pub const EVAL: &str = "eval";
    pub const FUNCTION_CTOR: &str = "function_ctor";
    pub const COMPUTED_MEMBER: &str = "computed_member";
    pub const API_ESCAPES: &str = "api_escapes";
    pub const ON_ESCAPES: &str = "on_escapes";
    pub const DESTRUCTURED_API: &str = "destructured_api";
    pub const NO_REGISTER: &str = "no_register";
}

/// The reasons a module is not listed at all. A module that could not be read is
/// not a module that is safe.
pub mod reasons {
    pub const TYPESCRIPT: &str = "typescript";
    pub const TOO_LARGE: &str = "too_large";
    pub const UNPARSEABLE: &str = "unparseable";
    pub const TIMEOUT: &str = "timeout";
    pub const UNSUPPORTED_MODULE: &str = "unsupported_module";
}

/// What the install preview shows about a mod's hooks module.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Preview {
    pub plugin: String,
    /// The path inside the package; [`Preview::sha256`] pins the exact bytes read.
    pub module: String,
    pub sha256: String,
    /// False when the module could not be read; [`Preview::reason`] says why and
    /// the lists below are empty.
    pub listed: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub events: Vec<Event>,
    pub api: Vec<Call>,
    pub imports: Vec<Import>,
    /// The constructs that make parts of the module unlistable.
    pub findings: Vec<Finding>,
    /// What the module takes from the session or puts into it, by the literal
    /// calls found. Empty means no such literal call, not that the module cannot.
    pub session: Vec<String>,
    /// Literal events this host never raises, named so the author is not surprised.
    pub unserved: Vec<String>,
}

impl Preview {
    /// A preview that names why nothing was listed. Every list is present and
    /// empty, so an unread module never reads as a clean one, and never reads as
    /// a module with no events.
    pub fn not_listed(plugin: &str, module: &str, reason: &str) -> Self {
        Preview {
            plugin: plugin.to_owned(),
            module: module.to_owned(),
            reason: reason.to_owned(),
            listed: false,
            ..Preview::default()
        }
    }
}
