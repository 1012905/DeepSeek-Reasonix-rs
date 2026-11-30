//! The conversation a call belongs to (tools.md §1.26; Go
//! `contract/tool/transcript.go`).
//!
//! Offered to a tool that reasons about the whole conversation rather than one
//! position. The reader returns a copy, so the canonical transcript never
//! leaves its owner.

use std::sync::Arc;

use reasonix_contract::provider::Message;

use crate::abi::CallContext;

/// The active conversation, as a tool sees it.
pub trait TranscriptReader: Send + Sync {
    /// A copy of the conversation, oldest first.
    fn transcript(&self) -> Vec<Message>;
}

/// The reader bound to this call, when the host installed one.
pub fn transcript_reader_from(ctx: &CallContext) -> Option<Arc<dyn TranscriptReader>> {
    let value = ctx.value()?;
    if let Some(bindings) = value.downcast_ref::<crate::bindings::CallBindings>() {
        return bindings.transcript.clone();
    }
    value.downcast_ref::<Arc<dyn TranscriptReader>>().cloned()
}
