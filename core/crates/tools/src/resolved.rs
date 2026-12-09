//! Resolved calls and proxy tools (tools.md §1.37; Go
//! `contract/tool/resolved.go`).
//!
//! A proxy such as `use_capability` maps a model-visible call onto a real
//! target *before* permission, hooks and evidence run. The provider transcript
//! keeps the proxy name; everything that judges the call reads the target.

use std::sync::Arc;

use serde_json::Value;

use crate::abi::{CallContext, Capability, Tool};

/// The real target behind a proxy tool.
///
/// `target` is `None` for resolve-only metadata (inspect, decline,
/// unavailable), where resolution already produced the final answer.
#[derive(Default)]
pub struct ResolvedCall {
    /// Proxy tool name provider tool-call matching shows.
    pub display_name: String,
    /// Real tool name for permission, hooks and evidence.
    pub target_name: String,
    /// Arguments to hand the target.
    pub args: Value,
    /// The concrete tool to execute.
    pub target: Option<Arc<dyn Tool>>,
    /// The effective read-only flag for the resolved target.
    pub read_only: bool,
    /// `inspect` | `call` | `decline`, for audit surfaces.
    pub proxy_action: String,
    /// Capability catalog id being acted on.
    pub capability_id: String,
    /// Resolution produced the final result without running a target tool.
    pub skip_execute: bool,
    /// A `call` whose final read-only result the host produced and checked
    /// during resolution.
    pub host_completed: bool,
    /// Precomputed result when `skip_execute` is set.
    pub result: String,
    /// A host-proven unavailable capability.
    pub unavailable: bool,
    /// The host-proven failure detail behind `unavailable`.
    pub unavailable_reason: String,
    /// Host refusal identity for a skip-execute policy denial.
    pub refusal_code: String,
    /// Applies a resolve-only state transition after the host checked the
    /// resolved call; a resolver mutates no host state before it runs.
    pub commit: Option<ResolvedCommit>,
}

/// The resolve-only state transition a proxy hands the host.
pub type ResolvedCommit =
    Box<dyn FnOnce() -> Result<(), Box<dyn std::error::Error + Send + Sync>> + Send>;

impl std::fmt::Debug for ResolvedCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedCall")
            .field("display_name", &self.display_name)
            .field("target_name", &self.target_name)
            .field("read_only", &self.read_only)
            .field("proxy_action", &self.proxy_action)
            .field("capability_id", &self.capability_id)
            .field("skip_execute", &self.skip_execute)
            .field("target", &self.target.as_ref().map(|t| t.name()))
            .finish_non_exhaustive()
    }
}

impl ResolvedCall {
    /// Whether execution still has to run the target tool.
    pub fn executes_target(&self) -> bool {
        !self.skip_execute && self.target.is_some()
    }
}

/// Maps a model-visible call onto its real target.
pub trait CallResolver: Capability {
    fn resolve_call(
        &self,
        ctx: &CallContext,
        args: &Value,
    ) -> Result<ResolvedCall, Box<dyn std::error::Error + Send + Sync>>;
}

/// A proxy that can say which arguments it forwards without resolving.
/// Replaying a stored transcript needs it because resolution has effects.
pub trait TargetArgsReader: Capability {
    fn target_args(&self, args: &Value) -> Value;
}
