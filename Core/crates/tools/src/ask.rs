//! The Asker seam a tool reaches through its call context (Go: the
//! `agent.Asker` carried in `context.Context` by `CallContext`). The tool
//! that asks owns the port; the host installs an implementation as one
//! typed binding, so `Core/crates/tools` never reaches up into the agent.

use std::sync::Arc;

use reasonix_contract::eventwire::ask::AskQuestion;

use crate::abi::CallContext;

/// One answer to a structured question (Go: `event.AskAnswer`; host-side
/// only — it never crosses the wire).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskAnswer {
    pub question_id: String,
    pub selected: Vec<String>,
    pub value: Option<serde_json::Value>,
}

/// What one ask resolved to. `timed_out` and `cancelled` are the host's own
/// causes, never an empty answer: they tell the model why no answer exists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AskOutcome {
    pub answers: Vec<AskAnswer>,
    pub timed_out: Option<std::time::Duration>,
    pub cancelled: bool,
    /// The host could not durably record the question before showing it, so
    /// nobody was asked (Go: `ask` fails with the `openBarrier` error); the
    /// string is the display cause, `Some` is the identity.
    pub unrecorded: Option<String>,
}

/// Puts structured questions to the user and blocks for the answers (Go:
/// `Asker`). A host with nobody to ask installs nothing, and the tool
/// leaves the decision unresolved instead of inventing an answer.
pub trait Asker: Send + Sync {
    fn ask(&self, questions: &[AskQuestion]) -> AskOutcome;
}

/// The asker bound to one call, when the host installed one.
pub fn asker_from(ctx: &CallContext) -> Option<Arc<dyn Asker>> {
    let value = ctx.value()?;
    if let Some(bindings) = value.downcast_ref::<crate::bindings::CallBindings>() {
        return bindings.asker.clone();
    }
    value.downcast_ref::<Arc<dyn Asker>>().cloned()
}
