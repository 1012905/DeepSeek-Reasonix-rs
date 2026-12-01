//! Work that outlives the call asking for it (tools.md §1.27; Go
//! `contract/tool/background.go`).
//!
//! The starter returns the host-minted id the model addresses the job by; the
//! layer that owns the job registry mints it, so a tool above that layer can
//! hand a long wait down without owning the registry.

use std::sync::Arc;

use crate::abi::CallContext;

/// One promoted run: writes its own progress, then answers the job's result.
pub type BackgroundRun = Box<
    dyn FnOnce(&mut dyn std::io::Write) -> Result<String, Box<dyn std::error::Error + Send + Sync>>
        + Send,
>;

/// Starts work that outlives the call and names it.
pub trait BackgroundStarter: Send + Sync {
    /// Runs `run` as a background job of `kind`, labelled `label`, and returns
    /// the host-minted id.
    fn start(&self, kind: &str, label: &str, run: BackgroundRun) -> String;
}

/// The starter bound to this call, when the host installed one.
pub fn background_starter_from(ctx: &CallContext) -> Option<Arc<dyn BackgroundStarter>> {
    let value = ctx.value()?;
    if let Some(bindings) = value.downcast_ref::<crate::bindings::CallBindings>() {
        return bindings.background.clone();
    }
    value.downcast_ref::<Arc<dyn BackgroundStarter>>().cloned()
}
