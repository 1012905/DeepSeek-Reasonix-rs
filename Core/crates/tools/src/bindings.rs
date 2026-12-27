use std::sync::Arc;

use crate::abi::CallContext;
use crate::ask::Asker;
use crate::background::BackgroundStarter;
use crate::builtin::bgjobs::JobManager;
use crate::builtin::memory::MemoryRuntime;
use crate::builtin::plan::{PlanHost, PlanModeReader};
use crate::progress::ProgressSink;
use crate::transcript::TranscriptReader;
use crate::video::{NativeVideoSource, UserAddresses};

/// The replaceable call bindings composed by the agent loop.
///
/// Go carries these as independent context values. Rust's `CallContext` holds
/// one binding, so they travel together rather than displacing one another.
#[derive(Clone, Default)]
pub struct CallBindings {
    pub asker: Option<Arc<dyn Asker>>,
    pub jobs: Option<Arc<dyn JobManager>>,
    pub memory: Option<Arc<dyn MemoryRuntime>>,
    pub transcript: Option<Arc<dyn TranscriptReader>>,
    pub background: Option<Arc<dyn BackgroundStarter>>,
    pub progress: Option<ProgressSink>,
    pub native_video: Option<Arc<dyn NativeVideoSource>>,
    pub user_addresses: Option<Arc<dyn UserAddresses>>,
    /// The task-list state the plan tools judge against (Go `evidence.LatestTodos`).
    pub plan_host: Option<Arc<dyn PlanHost>>,
    /// The plan lifecycle reader (Go `planmode.Active`).
    pub plan_mode: Option<Arc<dyn PlanModeReader>>,
    /// The persisted parent session id a call runs under (Go
    /// `agent.ParentSession(ctx)`), which owns a child's archived record.
    pub parent_session: Option<String>,
    /// The provider-visible id of the call being executed (Go `parentID` from
    /// `agent.CallContext(ctx)`), which is how a child record is paired back to
    /// the call that opened it.
    pub parent_tool_call_id: Option<String>,
    /// The running turn's host-owned id (Go `delegation.TurnIdentity(ctx)`),
    /// which is what a mid-turn delegation is filed under.
    pub parent_turn: Option<String>,
}

impl CallBindings {
    pub fn into_context(self) -> CallContext {
        if self.asker.is_none()
            && self.jobs.is_none()
            && self.memory.is_none()
            && self.transcript.is_none()
            && self.background.is_none()
            && self.progress.is_none()
            && self.native_video.is_none()
            && self.user_addresses.is_none()
            && self.plan_host.is_none()
            && self.plan_mode.is_none()
            && self.parent_session.is_none()
            && self.parent_tool_call_id.is_none()
            && self.parent_turn.is_none()
        {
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
