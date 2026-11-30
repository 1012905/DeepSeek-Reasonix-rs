use std::sync::Arc;

use crate::abi::CallContext;
use crate::ask::Asker;
use crate::builtin::memory::MemoryRuntime;

/// The replaceable call bindings composed by the agent loop.
///
/// Go carries these as independent context values. Rust's `CallContext` holds
/// one binding, so they travel together rather than displacing one another.
#[derive(Clone, Default)]
pub struct CallBindings {
    pub asker: Option<Arc<dyn Asker>>,
    pub memory: Option<Arc<dyn MemoryRuntime>>,
}

impl CallBindings {
    pub fn into_context(self) -> CallContext {
        if self.asker.is_none() && self.memory.is_none() {
            return CallContext::new();
        }
        CallContext::new().with_value(Arc::new(self))
    }
}

impl CallContext {
    /// Shadows an ancestor memory queue while preserving every other binding.
    pub fn without_memory(&self) -> Self {
        if let Some(bindings) = self
            .value()
            .and_then(|value| value.downcast_ref::<CallBindings>())
        {
            let mut child = bindings.clone();
            child.memory = None;
            return child.into_context();
        }
        if self
            .value()
            .is_some_and(|value| value.downcast_ref::<Arc<dyn MemoryRuntime>>().is_some())
        {
            return Self::new();
        }
        self.clone()
    }
}
