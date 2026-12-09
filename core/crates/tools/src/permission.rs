//! Permission projection (tools.md §1.31; Go `contract/tool/permission_args.go`).
//!
//! Authorization can turn on host state the arguments do not carry — the site
//! a browser call acts on. The gate reads the projection; the call itself, its
//! hooks and its evidence keep the arguments as sent.

use serde_json::Value;

use crate::abi::{CallContext, Capability, Tool};

/// A tool whose authorization reads a projection of its arguments.
pub trait PermissionProjector: Capability {
    /// What the permission gate reads in place of the sent arguments.
    fn permission_args(&self, ctx: &CallContext, args: &Value) -> Value;
}

/// What the gate reads for a call to `tool`.
pub fn permission_args(tool: &dyn Tool, ctx: &CallContext, args: &Value) -> Value {
    tool.capabilities()
        .get::<dyn PermissionProjector>()
        .map_or_else(|| args.clone(), |p| p.permission_args(ctx, args))
}
