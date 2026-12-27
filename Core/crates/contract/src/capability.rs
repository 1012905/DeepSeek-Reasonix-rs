//! The workspace capability scope the shell reads: which project a capability
//! listing answers for (Go `internal/session/control/capability_scope.go:18-34`,
//! mirror `GUI/desktop-tauri/src/port/mcp.ts:75-87`).
//!
//! One declaration serves both surfaces that carry it. Go types the ACP
//! `session/info` tree with `control.CapabilityScope` — the same struct the HTTP
//! capability-scope read answers — so the kernel names it once here rather than
//! per frontend (AGENTS.md: the contract crate is the only place a wire field is
//! declared).

use serde::{Deserialize, Serialize};

/// Names the project a capability listing belongs to. The optional names are
/// Go's `omitempty` fields, so absence means nothing was read, not zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CapabilityScope {
    pub root: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub key: String,
    pub repo: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trees: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    pub overrides: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<bool>,
}

/// The `GET /capability-scope?all` envelope: the whole picker, under the one
/// name `capabilityScopes()` reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CapabilityScopeList {
    pub scopes: Vec<CapabilityScope>,
}
