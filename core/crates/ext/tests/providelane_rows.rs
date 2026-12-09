//! Provider lane conversions and wire shape (contract §16.4, §20 item 5), row
//! EXT-016.
//!
//! Go distinguishes a nil slice (JSON `null`/absent) from an empty slice
//! (JSON `[]`); extension SDKs observe the difference. These tests pin the
//! shapes this crate actually serializes: request arrays are always present
//! arrays, and an optional collection with nothing to send is omitted rather
//! than emitted as an empty array.

use reasonix_contract::provider::{Message, Role, ToolCall};
use reasonix_ext::enums::ProviderChunkType;
use reasonix_ext::provider::{ProviderChunk, ProviderDescriptor, ProviderMessage, ProviderRequest};
use reasonix_ext::providerconv::{
    messages_from_protocol, messages_to_protocol, tool_calls_to_protocol,
};

#[test]
fn an_empty_request_still_sends_arrays_not_null() {
    let request = ProviderRequest {
        messages: Vec::new(),
        tools: Vec::new(),
        temperature: None,
        max_tokens: 0,
        response_format: None,
    };
    let value = serde_json::to_value(&request).expect("request serializes");
    let messages = value.get("messages").expect("messages is present");
    let tools = value.get("tools").expect("tools is present");
    assert!(messages.is_array(), "messages stays an array, not null");
    assert!(tools.is_array(), "tools stays an array, not null");
    assert!(messages.as_array().unwrap().is_empty());
    assert!(tools.as_array().unwrap().is_empty());
}

#[test]
fn optional_message_chunk_and_descriptor_collections_are_absent_when_empty() {
    let message = ProviderMessage::default();
    let message_json = serde_json::to_value(&message).unwrap();
    assert!(message_json.get("tool_calls").is_none());
    assert!(message_json.get("images").is_none());

    let chunk = ProviderChunk {
        type_: ProviderChunkType::Text,
        ..Default::default()
    };
    let chunk_json = serde_json::to_value(&chunk).unwrap();
    assert!(chunk_json.get("toolCall").is_none());
    assert!(chunk_json.get("usage").is_none());
    assert!(chunk_json.get("error").is_none());

    let descriptor = ProviderDescriptor::default();
    let descriptor_json = serde_json::to_value(&descriptor).unwrap();
    assert!(descriptor_json.get("efforts").is_none());
}

#[test]
fn a_non_empty_message_carries_its_images_and_tool_calls_on_the_wire() {
    let host = Message {
        role: Role::ASSISTANT,
        content: "hi".into(),
        images: vec!["data:image/png;base64,AAA".into()],
        tool_calls: vec![ToolCall {
            id: "call-1".into(),
            name: "bash".into(),
            arguments: "{\"cmd\":\"ls\"}".into(),
            ..ToolCall::default()
        }],
        ..Message::default()
    };
    let wire = messages_to_protocol(&[host]);
    let json = serde_json::to_value(&wire[0]).unwrap();
    assert!(json.get("images").unwrap().is_array());
    assert!(json.get("tool_calls").unwrap().is_array());

    let back = messages_from_protocol(&wire);
    assert_eq!(back[0].images.len(), 1);
    assert_eq!(back[0].tool_calls.len(), 1);
    assert_eq!(back[0].tool_calls[0].name, "bash");
}

#[test]
fn an_empty_tool_call_list_converts_to_an_empty_wire_list() {
    let wire = tool_calls_to_protocol(&[]);
    assert!(wire.is_empty());
    let back = reasonix_ext::providerconv::tool_calls_from_protocol(&wire);
    assert!(back.is_empty());
}
