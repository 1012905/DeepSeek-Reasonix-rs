//! Storage-safe copies of a transcript (Go `internal/contract/provider/redact.go`).
//!
//! A transcript that leaves the host goes through this mask; the model-visible
//! history never does, which is why the read returns a copy rather than editing
//! in place. Images are opaque data URLs and stay untouched.

use reasonix_core::secrets::redact;

use super::{MemoryCitation, Message, ToolCall};

/// The same mask over a whole transcript, leaving the caller's slice and its
/// messages untouched (Go `RedactMessages` over `RedactMessage`). Each masked
/// field is rebuilt on the copy: a read that edited through the shared slices
/// would rewrite the model-visible history mid-conversation.
pub fn redact_messages(msgs: &[Message]) -> Vec<Message> {
    msgs.iter()
        .map(|m| {
            let mut copy = m.clone();
            copy.content = redact(&copy.content);
            copy.reasoning_content = redact(&copy.reasoning_content);
            copy.original = redact(&copy.original);
            let calls = std::mem::take(&mut copy.tool_calls);
            if !calls.is_empty() {
                copy.tool_calls = calls
                    .into_iter()
                    .map(|call| ToolCall {
                        arguments: redact(&call.arguments),
                        diff: redact(&call.diff),
                        ..call
                    })
                    .collect();
            }
            let cites = std::mem::take(&mut copy.memory_citations);
            if !cites.is_empty() {
                copy.memory_citations = cites
                    .into_iter()
                    .map(|cite| MemoryCitation {
                        note: redact(&cite.note),
                        ..cite
                    })
                    .collect();
            }
            copy
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(content: &str) -> Message {
        Message {
            content: content.to_owned(),
            ..Message::default()
        }
    }

    #[test]
    fn the_mask_covers_every_textual_surface() {
        let secret = "token sk-abcdefghijklmnopqrstuvwxyz123456";
        let m = Message {
            reasoning_content: secret.to_owned(),
            original: secret.to_owned(),
            tool_calls: vec![ToolCall {
                arguments: secret.to_owned(),
                diff: secret.to_owned(),
                ..ToolCall::default()
            }],
            ..message(secret)
        };
        let out = redact_messages(std::slice::from_ref(&m));
        for text in [
            out[0].content.as_str(),
            out[0].reasoning_content.as_str(),
            out[0].original.as_str(),
            out[0].tool_calls[0].arguments.as_str(),
            out[0].tool_calls[0].diff.as_str(),
        ] {
            assert!(
                !text.contains("sk-abcdefghijklmnopqrstuvwxyz123456"),
                "unmasked: {text}"
            );
        }
    }

    #[test]
    fn a_citation_note_is_masked_and_its_coordinates_survive() {
        let cite = MemoryCitation {
            note: "Bearer ghp_abcdefghijklmnopqrstuvwxyz1234".to_owned(),
            line_start: 12,
            ..MemoryCitation::default()
        };
        let m = Message {
            memory_citations: vec![cite],
            ..message("nothing secret here")
        };
        let out = redact_messages(&[m]);
        assert!(
            !out[0].memory_citations[0]
                .note
                .contains("ghp_abcdefghijklmnopqrstuvwxyz1234"),
            "{}",
            out[0].memory_citations[0].note
        );
        assert_eq!(out[0].memory_citations[0].line_start, 12);
    }

    /// The hazard Go's comment names: a read that edited through the shared
    /// `ToolCalls` slice would rewrite the model-visible history mid-conversation.
    #[test]
    fn the_callers_slice_and_messages_are_never_mutated() {
        let secret = "password=hunter2hunter2";
        let m = Message {
            tool_calls: vec![ToolCall {
                arguments: secret.to_owned(),
                ..ToolCall::default()
            }],
            ..message(secret)
        };
        let msgs = vec![m];
        let out = redact_messages(&msgs);
        assert!(
            !out[0].content.contains("hunter2hunter2"),
            "{}",
            out[0].content
        );
        assert_eq!(
            msgs[0].content, secret,
            "the read masked the stored message"
        );
        assert_eq!(
            msgs[0].tool_calls[0].arguments, secret,
            "the read masked through the shared call slice"
        );
    }

    #[test]
    fn ordinary_text_passes_through_unchanged() {
        let text = "The number is seven, on line 3 of README.md.";
        assert_eq!(redact_messages(&[message(text)])[0].content, text);
    }
}
