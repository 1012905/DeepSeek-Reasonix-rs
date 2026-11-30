//! One indexed document per searchable message part, and the digest over them.

use sha2::{Digest, Sha256};

use reasonix_contract::provider::{Message, Role};

use crate::memory::retrieval::Tokens;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct IndexedDocument {
    pub message: i64,
    pub part: i64,
    pub role: String,
    pub kind: String,
    pub tool: String,
    pub terms: String,
    pub count: i64,
}

pub fn document_digest(docs: &[IndexedDocument]) -> String {
    let mut hash = Sha256::new();
    for doc in docs {
        hash.update(doc.terms.as_bytes());
        hash.update([0u8]);
    }
    hash.finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn documents(messages: &[Message]) -> Vec<IndexedDocument> {
    let mut out = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let message_index = index as i64;
        let role = message.role.as_str().to_string();
        if message.role == Role::USER {
            let text = crate::sessionstore::preview::user_said_text(&message.content);
            push(&mut out, message_index, 0, &role, "user_text", "", &text);
        } else if message.role == Role::ASSISTANT {
            push(
                &mut out,
                message_index,
                0,
                &role,
                "assistant_text",
                "",
                &message.content,
            );
            for (part, call) in message.tool_calls.iter().enumerate() {
                let text = format!("{} {}", call.name, call.arguments);
                push(
                    &mut out,
                    message_index,
                    part as i64,
                    &role,
                    "tool_input",
                    &call.name,
                    &text,
                );
            }
        } else if message.role == Role::TOOL {
            // Both kinds are indexed so an explicit kind filter stays honest;
            // the default search kinds still exclude tool_output.
            let text = format!("{} {}", message.name, message.content);
            let lower = message.content.trim().to_lowercase();
            if lower.starts_with("error:")
                || lower.starts_with("blocked:")
                || lower.contains("permission denied")
            {
                push(
                    &mut out,
                    message_index,
                    0,
                    &role,
                    "tool_error",
                    &message.name,
                    &text,
                );
            }
            push(
                &mut out,
                message_index,
                0,
                &role,
                "tool_output",
                &message.name,
                &text,
            );
        }
    }
    out
}

fn push(
    out: &mut Vec<IndexedDocument>,
    message: i64,
    part: i64,
    role: &str,
    kind: &str,
    tool: &str,
    text: &str,
) {
    let terms = Tokens(text.trim());
    if terms.is_empty() {
        return;
    }
    out.push(IndexedDocument {
        message,
        part,
        role: role.to_string(),
        kind: kind.to_string(),
        tool: tool.to_string(),
        terms: terms.join(" "),
        count: terms.len() as i64,
    });
}
