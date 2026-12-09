//! Streaming progress for a long-running call (tools.md §1.30; Go
//! `contract/tool/progress.go`).
//!
//! The sink is bound per call by the agent, so a chunk reaches the tool card
//! the call belongs to rather than whichever one is busiest.

use std::sync::Arc;

use crate::abi::CallContext;

/// Receives a chunk of a tool's combined output as it is produced.
pub type ProgressSink = Arc<dyn Fn(&str) + Send + Sync>;

/// The progress sink bound to this call, if the host installed one. A plain
/// context (headless tests, calls outside the run loop) carries none.
pub fn progress_from(ctx: &CallContext) -> Option<ProgressSink> {
    let value = ctx.value()?;
    if let Some(bindings) = value.downcast_ref::<crate::bindings::CallBindings>() {
        return bindings.progress.clone();
    }
    value.downcast_ref::<ProgressSink>().cloned()
}
