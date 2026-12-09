//! TOOL-007: the target-access admission the session binds onto its agent.
//!
//! The policy is not re-derived here: the opened runtime hands over the
//! [`AssembledTools`] whose registry it dispatches through, and the seam runs
//! that assembly's own check. One object therefore answers both "what may
//! this runtime hold" (roots, reach, declared write paths) and "may this call
//! touch that target" — Go's `Options.CheckTargetAccess` over the workspace's
//! assembled policy.

use std::sync::Arc;

use reasonix_agent::seams::TargetAccessSeam;
use reasonix_tools::abi::{CallContext, Tool};
use reasonix_tools::wiring::AssembledTools;
use serde_json::Value;

/// The assembled policy adapted onto the agent's admission seam.
pub struct AssembledTargetAccess {
    assembled: Arc<AssembledTools>,
}

impl AssembledTargetAccess {
    pub fn new(assembled: Arc<AssembledTools>) -> Self {
        Self { assembled }
    }
}

impl TargetAccessSeam for AssembledTargetAccess {
    fn check(
        &self,
        tool: &dyn Tool,
        ctx: &CallContext,
        args: &Value,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.assembled.admit_tool(tool, ctx, args)
    }
}

/// A check over an explicit policy, for a caller that holds a registry and a
/// workspace but no [`AssembledTools`] (an embedded host or a test fixture).
/// Production opens bind [`AssembledTargetAccess`].
pub struct PolicyTargetAccess {
    check: reasonix_tools::builtin::target_access::TargetAccessCheck,
}

impl PolicyTargetAccess {
    pub fn new(check: reasonix_tools::builtin::target_access::TargetAccessCheck) -> Self {
        Self { check }
    }

    /// The ordinary session posture: writes confined to `workspace_root`.
    pub fn for_workspace(workspace_root: &str) -> Self {
        Self::new(
            reasonix_tools::builtin::target_access::TargetAccessCheck::new(
                vec![workspace_root.to_owned()],
                Vec::new(),
                Vec::new(),
                None,
            ),
        )
    }
}

impl TargetAccessSeam for PolicyTargetAccess {
    fn check(
        &self,
        tool: &dyn Tool,
        ctx: &CallContext,
        args: &Value,
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        self.check.check(tool, ctx, args)
    }
}
