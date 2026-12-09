//! Host call bindings the loop installs for every tool call (Go
//! `agent.toolCallContext`): the live conversation, the addresses the user
//! wrote, and the per-call progress sink.
//!
//! The tools crate owns the ports; this crate owns the state behind them, so a
//! tool never reaches into the session.

use std::sync::Arc;

use reasonix_contract::provider::{Message, Role};
use reasonix_state::sessionstore::Session;
use reasonix_tools::transcript::TranscriptReader;
use reasonix_tools::video::{UserAddresses, addresses_in};

/// The conversation a call belongs to, read live from the session.
pub struct SessionTranscript(pub Arc<Session>);

impl TranscriptReader for SessionTranscript {
    fn transcript(&self) -> Vec<Message> {
        self.0.snapshot()
    }
}

/// Lists the https addresses the user typed: their raw text only, never host
/// context, a tool result, or the model's own words.
pub struct SessionUserAddresses(pub Arc<Session>);

impl UserAddresses for SessionUserAddresses {
    fn user_addresses(&self) -> Vec<String> {
        let mut out = Vec::new();
        for message in self.0.snapshot() {
            if message.role != Role::USER || message.host_authored || message.local_only {
                continue;
            }
            let text = if message.raw_content.is_empty() {
                message.content
            } else {
                message.raw_content
            };
            out.extend(addresses_in(&text));
        }
        out
    }
}
