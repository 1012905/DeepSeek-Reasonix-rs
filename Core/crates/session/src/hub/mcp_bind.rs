//! The MCP execution authority (Go `bindMCPRuntime` in
//! `internal/assembly/boot/mcp_registration.go`): the one place a catalog card
//! gains the right to run on a live server.
//!
//! The registry hands adapters to this builder as plain `Arc<dyn Tool>`; the
//! composition root owns the connections. So the wrapper carries the server and
//! raw name read back off the card's own binding and forwards every call to the
//! session-owned [`McpDispatch`] port, which keeps the wire types out of here.

use std::any::Any;
use std::sync::Arc;

use reasonix_tools::abi::{CallContext, CapabilitySet, Tool, ToolResult};
use reasonix_tools::registry::{BindMcpFn, mcp_binding_for};

use crate::seams::{McpDispatch, McpDispatchPort};

/// An MCP card whose call runs on the live server behind the port.
struct DispatchedMcpTool {
    inner: Arc<dyn Tool>,
    server: String,
    raw_name: String,
    dispatch: Arc<dyn McpDispatch>,
}

impl Tool for DispatchedMcpTool {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn description(&self) -> &str {
        self.inner.description()
    }

    fn schema(&self) -> serde_json::Value {
        self.inner.schema()
    }

    fn execute(&self, _ctx: &CallContext, args: &serde_json::Value) -> ToolResult {
        self.dispatch
            .call(&self.server, &self.raw_name, args)
            .map_err(|err| Box::new(err) as Box<dyn std::error::Error + Send + Sync>)
    }

    fn read_only(&self) -> bool {
        self.inner.read_only()
    }

    /// The card's own capability set, so the binding, the aliases and the
    /// provider-visible name survive the wrap.
    fn capabilities(&self) -> CapabilitySet {
        self.inner.capabilities()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// The authority that binds `dispatch` onto every MCP adapter this registry
/// holds or later registers. `None` returns the identity authority: the cards
/// keep answering their own unbound-dispatch refusal.
pub(crate) fn mcp_execution_authority(port: McpDispatchPort) -> Option<BindMcpFn> {
    let dispatch = port.get()?;
    Some(Arc::new(move |tool: Arc<dyn Tool>| {
        if tool.as_any().downcast_ref::<DispatchedMcpTool>().is_some() {
            return tool;
        }
        let Some(binding) = mcp_binding_for(tool.as_ref()) else {
            return tool;
        };
        let wrapped: Arc<dyn Tool> = Arc::new(DispatchedMcpTool {
            server: binding.server,
            raw_name: binding.raw_name,
            inner: tool,
            dispatch: dispatch.clone(),
        });
        wrapped
    }))
}
