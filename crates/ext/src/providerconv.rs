//! Host ↔ wire provider conversions (contract §16.4).
//!
//! The protocol crate deliberately does not import the host provider types, so
//! every surface that moves provider data across the extension boundary shares
//! these helpers. Wire DTOs never carry credentials.

use crate::provider::{ProviderMessage, ProviderToolCall};
use reasonix_contract::provider::{Message, Role, ToolCall};

/// Copies host messages into their public wire form.
///
/// Local-only UI metadata (timings, citations, receipts) never belongs on the
/// wire and is dropped here.
pub fn messages_to_protocol(messages: &[Message]) -> Vec<ProviderMessage> {
    messages
        .iter()
        .map(|message| ProviderMessage {
            role: role_to_protocol(&message.role),
            content: message.content.clone(),
            images: message.images.clone(),
            reasoning_content: message.reasoning_content.clone(),
            reasoning_signature: message.reasoning_signature.clone(),
            tool_calls: tool_calls_to_protocol(&message.tool_calls),
            tool_call_id: message.tool_call_id.clone(),
            name: message.name.clone(),
        })
        .collect()
}

/// Copies wire messages back into host messages.
pub fn messages_from_protocol(messages: &[ProviderMessage]) -> Vec<Message> {
    messages
        .iter()
        .map(|message| Message {
            role: Role::new(message.role.as_wire()),
            content: message.content.clone(),
            images: message.images.clone(),
            reasoning_content: message.reasoning_content.clone(),
            reasoning_signature: message.reasoning_signature.clone(),
            tool_calls: tool_calls_from_protocol(&message.tool_calls),
            tool_call_id: message.tool_call_id.clone(),
            name: message.name.clone(),
            ..Message::default()
        })
        .collect()
}

/// Copies host tool calls into their provider-visible wire form.
pub fn tool_calls_to_protocol(calls: &[ToolCall]) -> Vec<ProviderToolCall> {
    calls
        .iter()
        .map(|call| ProviderToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
            thought_signature: call.thought_signature.clone(),
        })
        .collect()
}

/// Copies wire tool calls back into host tool calls.
pub fn tool_calls_from_protocol(calls: &[ProviderToolCall]) -> Vec<ToolCall> {
    calls
        .iter()
        .map(|call| ToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            arguments: call.arguments.clone(),
            thought_signature: call.thought_signature.clone(),
            ..ToolCall::default()
        })
        .collect()
}

fn role_to_protocol(role: &Role) -> crate::enums::ProviderRole {
    match role.as_str() {
        "user" => crate::enums::ProviderRole::User,
        "assistant" => crate::enums::ProviderRole::Assistant,
        "tool" => crate::enums::ProviderRole::Tool,
        _ => crate::enums::ProviderRole::System,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enums::ProviderRole;

    fn host_message() -> Message {
        Message {
            role: Role::ASSISTANT,
            content: "hi".into(),
            images: vec!["data:image/png;base64,AAA".into()],
            reasoning_content: "thinking".into(),
            reasoning_signature: "sig".into(),
            tool_calls: vec![ToolCall {
                id: "call-1".into(),
                name: "bash".into(),
                arguments: "{\"cmd\":\"ls\"}".into(),
                thought_signature: "ts".into(),
                ..ToolCall::default()
            }],
            tool_call_id: String::new(),
            name: String::new(),
            thought_ms: 42,
            host_authored: true,
            ..Message::default()
        }
    }

    #[test]
    fn messages_round_trip_and_drop_local_only_metadata() {
        let wire = messages_to_protocol(&[host_message()]);
        assert_eq!(wire.len(), 1);
        assert_eq!(wire[0].role, ProviderRole::Assistant);
        assert_eq!(wire[0].reasoning_signature, "sig");
        assert_eq!(wire[0].tool_calls[0].thought_signature, "ts");

        let json = serde_json::to_value(&wire[0]).unwrap();
        assert!(json.get("thoughtMs").is_none());
        assert!(json.get("host_authored").is_none());
        assert!(json.get("memoryCitations").is_none());

        let host = messages_from_protocol(&wire);
        assert_eq!(host[0].content, "hi");
        assert_eq!(host[0].role, Role::ASSISTANT);
        assert_eq!(host[0].tool_calls[0].name, "bash");
        assert_eq!(host[0].thought_ms, 0);
    }

    #[test]
    fn every_wire_role_maps_back_onto_a_host_role() {
        for role in ProviderRole::VARIANTS {
            let wire = ProviderMessage {
                role: *role,
                content: "x".into(),
                ..Default::default()
            };
            let host = messages_from_protocol(&[wire]);
            assert_eq!(host[0].role.as_str(), role.as_wire());
        }
    }

    #[test]
    fn tool_calls_keep_their_provider_identity() {
        let calls = tool_calls_to_protocol(&[ToolCall {
            id: "c1".into(),
            name: "read".into(),
            arguments: "{}".into(),
            ..ToolCall::default()
        }]);
        assert_eq!(calls[0].id, "c1");
        let back = tool_calls_from_protocol(&calls);
        assert_eq!(back[0].name, "read");
    }
}
