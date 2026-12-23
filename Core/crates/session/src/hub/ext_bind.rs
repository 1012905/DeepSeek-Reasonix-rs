//! The extension-runtime execution seam (Go `addExtensionTools` in
//! `internal/assembly/boot/extension_tools.go`): the one place an `ext__` card
//! gains the right to run on a live sidecar.
//!
//! The declarations and the authority to dispatch both come from the composition
//! root through the session-owned [`ExtensionRuntimeDispatch`] port, which speaks
//! plain data, so the sidecar's wire types never enter this crate. The tools card
//! keeps its own two pure decisions — the `ext__` mint and the contract-digest
//! recheck — and reads the live declarations through this adapter to make the
//! second one.

use std::sync::Arc;

use reasonix_tools::builtin::{ExtensionCall, ExtensionDiscoveryTool, ExtensionHost, RuntimeTool};
use reasonix_tools::registry::Registry;
use reasonix_tools::wiring::register_extension_declarations;

use crate::seams::{
    ExtensionRuntimeDecl, ExtensionRuntimeDispatch, ExtensionRuntimePort, ExtensionToolDecl,
};

/// The host every `ext__` card of one session dispatches through.
struct PortedExtensionHost {
    dispatch: Arc<dyn ExtensionRuntimeDispatch>,
}

impl ExtensionHost for PortedExtensionHost {
    fn serves_tool(&self, plugin_id: &str, tool_name: &str) -> bool {
        self.dispatch.serves_tool(plugin_id, tool_name)
    }

    /// The live declarations, which is what makes the card's digest recheck mean
    /// something: a registration-time copy could never disagree with itself.
    fn declared_tools(&self, plugin_id: &str) -> Vec<RuntimeTool> {
        self.dispatch
            .declared_tools(plugin_id)
            .iter()
            .map(to_declaration)
            .collect()
    }

    fn call_tool(
        &self,
        plugin_id: &str,
        tool_name: &str,
        args: &serde_json::Value,
    ) -> Result<ExtensionCall, Box<dyn std::error::Error + Send + Sync>> {
        let answer = self.dispatch.call_tool(plugin_id, tool_name, args)?;
        Ok(ExtensionCall {
            is_error: answer.is_error,
            content: answer.content,
        })
    }

    fn ensure_ready(
        &self,
        plugin_id: &str,
    ) -> Result<Vec<RuntimeTool>, Box<dyn std::error::Error + Send + Sync>> {
        Ok(self
            .dispatch
            .ensure_ready(plugin_id)?
            .iter()
            .map(to_declaration)
            .collect())
    }
}

/// The port's answer for one tool, in the shape the card hashes and offers.
fn to_declaration(decl: &ExtensionToolDecl) -> RuntimeTool {
    RuntimeTool {
        name: decl.name.clone(),
        description: decl.description.clone(),
        input_schema: decl.input_schema.clone(),
        read_only: decl.read_only,
    }
}

/// The host that runs the registered declarations, or `None` when no composition
/// root installed a bridge. Unbound, the cards still reach the model and answer
/// with their own `seam-unwired` identity (Go's runtime before its host bound it).
pub(crate) fn extension_runtime_host(port: ExtensionRuntimePort) -> Option<Arc<dyn ExtensionHost>> {
    let dispatch = port.get()?;
    Some(Arc::new(PortedExtensionHost { dispatch }))
}

/// Registers each installed runtime's declarations onto a live registry, and adds
/// the `connect_ext__` discovery card for a runtime that may activate tools its
/// manifest never described (Go `addExtensionTools`' two loops). An empty list
/// leaves the built-in surface as the whole answer, and a runtime that declares
/// nothing contributes no card, so the catalog never lists what nothing can run.
pub(crate) fn mount_extension_runtimes(
    registry: &Registry,
    runtimes: &[ExtensionRuntimeDecl],
    host: Option<&Arc<dyn ExtensionHost>>,
) {
    for runtime in runtimes {
        let declarations: Vec<RuntimeTool> =
            runtime.declarations.iter().map(to_declaration).collect();
        register_extension_declarations(registry, &runtime.plugin_id, &declarations, host.cloned());
        if runtime.dynamic_tools {
            registry.add(Arc::new(ExtensionDiscoveryTool::new(
                runtime.plugin_id.clone(),
                host.cloned(),
            )));
        }
    }
}
