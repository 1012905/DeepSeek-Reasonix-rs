//! The persisted-history-safe repair entry point (Go: `normalize.go`).
//!
//! Load runs this so a session written by an older build, or cut short
//! mid-turn, is corrected in memory before anything reads it; the repairs
//! reach disk on the next save, and a session only ever read stays
//! unmodified. Well-formed histories borrow instead of allocating, so the
//! provider prefix-cache key cannot move.

use std::borrow::Cow;

use reasonix_contract::provider::{Message, normalize_session_messages};

/// Repairs a loaded conversation (Go: `NormalizeSession`). Wire-only cleanup
/// such as dropping standalone tool messages is deliberately not applied.
pub fn normalize_session(msgs: &[Message]) -> Cow<'_, [Message]> {
    normalize_session_messages(msgs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_contract::provider::Role;

    #[test]
    fn a_well_formed_history_borrows_instead_of_reallocating() {
        let msgs = vec![
            Message {
                role: Role::SYSTEM,
                content: "sys".to_string(),
                ..Message::default()
            },
            Message {
                role: Role::USER,
                content: "ask".to_string(),
                ..Message::default()
            },
            Message {
                role: Role::ASSISTANT,
                content: "reply".to_string(),
                ..Message::default()
            },
        ];
        assert!(matches!(
            normalize_session(&msgs),
            Cow::Borrowed(borrowed) if std::ptr::eq(borrowed.as_ptr(), msgs.as_ptr())
        ));
    }

    #[test]
    fn an_orphan_tool_result_is_repaired_not_dropped() {
        // Dropping is wire cleanup, which the persisted path must not do: a
        // stored tool message with no call still has to survive the load.
        let msgs = vec![Message {
            role: Role::TOOL,
            tool_call_id: "orphan".to_string(),
            content: "answer".to_string(),
            ..Message::default()
        }];
        let out = normalize_session(&msgs);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].role, Role::TOOL);
    }

    #[test]
    fn an_unanswered_call_is_closed_so_the_history_replays() {
        let msgs = vec![
            Message {
                role: Role::USER,
                content: "ask".to_string(),
                ..Message::default()
            },
            Message {
                role: Role::ASSISTANT,
                tool_calls: vec![reasonix_contract::provider::ToolCall {
                    id: "c1".to_string(),
                    name: "read_file".to_string(),
                    ..Default::default()
                }],
                ..Message::default()
            },
        ];
        let out = normalize_session(&msgs);
        assert!(
            out.iter()
                .any(|m| m.role == Role::TOOL && m.tool_call_id == "c1"),
            "the call must be answered before the history is sent again"
        );
    }
}
