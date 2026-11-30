use std::sync::Arc;

use serde_json::Value;

use crate::builtin::memory::{MemoryRecord, MemorySaveRequest};

/// The session-owned memory collaborators one tool call may reach.
///
/// The default methods preserve Go-nil semantics: a call may still save or
/// archive, but it cannot hold a suggestion, consume a claim, or notify a queue.
pub trait MemoryRuntime: Send + Sync {
    fn queue_memory(&self, _note: &str, _delivered: &[MemoryRecord]) {}
    fn suggest_memory(&self, _candidate: MemorySaveRequest) -> Option<String> {
        None
    }
    fn claim_auto_memory_write(&self, _args: &Value) -> bool {
        false
    }
    fn allow_low_risk_remember(&self, _args: &Value) -> bool {
        false
    }
    fn clear_auto_memory_writes(&self) {}
}

/// The memory runtime bound to this call, if the host installed one.
pub fn memory_runtime_from(ctx: &crate::abi::CallContext) -> Option<Arc<dyn MemoryRuntime>> {
    let value = ctx.value()?;
    if let Some(bindings) = value.downcast_ref::<crate::bindings::CallBindings>() {
        return bindings.memory.clone();
    }
    value.downcast_ref::<Arc<dyn MemoryRuntime>>().cloned()
}
