//! Host ↔ wire provider conversions (contract §16.4).
//!
//! The protocol crate deliberately does not import the host provider types, so
//! every surface that moves provider data across the extension boundary shares
//! these helpers. Wire DTOs never carry credentials.

use crate::enums::{ProviderChunkType, ProviderErrorCode};
use crate::provider::{
    ProviderChunk, ProviderDescriptor, ProviderMessage, ProviderRequest, ProviderToolCall,
    ProviderToolSchema, ProviderUsage,
};
use crate::rawjson::RawJson;
use reasonix_contract::provider::{Message, Role, ToolCall};
use reasonix_core::secrets::redact_credentials;
use reasonix_provider::port::{Chunk, ChunkType};
use reasonix_provider::{
    ChatCompletionRequest, Descriptor, ProviderError as HostProviderError,
    STREAM_INTERRUPT_UPSTREAM_ERROR, ToolSchema, Usage,
};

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

/// Copies a host completion request into the credential-free wire form the
/// host sends to an extension-hosted provider (Go `RequestToProtocol`).
///
/// The host port model carries no response-shape constraint; the wire
/// `responseFormat` field therefore has nothing to round-trip and is omitted.
pub fn request_to_protocol(host: &ChatCompletionRequest) -> ProviderRequest {
    let tools = host
        .tools
        .iter()
        .map(|schema| ProviderToolSchema {
            name: schema.name.clone(),
            description: schema.description.clone(),
            parameters: schema_parameters_to_protocol(&schema.parameters),
        })
        .collect();
    ProviderRequest {
        messages: messages_to_protocol(&host.messages),
        tools,
        temperature: host.temperature,
        max_tokens: host.max_tokens,
        response_format: None,
    }
}

/// Copies a wire request back into a host provider request (Go
/// `RequestFromProtocol`).
pub fn request_from_protocol(wire: &ProviderRequest) -> ChatCompletionRequest {
    let tools = wire
        .tools
        .iter()
        .map(|schema| ToolSchema {
            name: schema.name.clone(),
            description: schema.description.clone(),
            parameters: schema.parameters.get().to_owned(),
        })
        .collect();
    ChatCompletionRequest {
        messages: messages_from_protocol(&wire.messages),
        tools,
        temperature: wire.temperature,
        max_tokens: wire.max_tokens,
        effort_override: String::new(),
    }
}

/// Copies host token accounting into its wire form; `None` stays `None` (Go
/// `UsageToProtocol`).
pub fn usage_to_protocol(usage: Option<&Usage>) -> Option<ProviderUsage> {
    let usage = usage?;
    Some(ProviderUsage {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        total_tokens: usage.total_tokens,
        cache_hit_tokens: usage.cache_hit_tokens,
        cache_miss_tokens: usage.cache_miss_tokens,
        reasoning_tokens: usage.reasoning_tokens,
        finish_reason: usage.finish_reason.clone(),
    })
}

/// Copies wire token accounting back into host [`Usage`] (Go
/// `UsageFromProtocol`). Host-only aggregates (cache-write split, the
/// estimated/request-count bookkeeping) have no wire counterpart and reset to
/// their zero value.
pub fn usage_from_protocol(usage: Option<&ProviderUsage>) -> Option<Usage> {
    let usage = usage?;
    Some(Usage {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        total_tokens: usage.total_tokens,
        cache_hit_tokens: usage.cache_hit_tokens,
        cache_miss_tokens: usage.cache_miss_tokens,
        cache_write_tokens: 0,
        cache_write_billed_tokens: 0.0,
        reasoning_tokens: usage.reasoning_tokens,
        finish_reason: usage.finish_reason.clone(),
        estimated: false,
        request_count: 0,
    })
}

/// Copies an extension's provider catalog entry into the host descriptor form
/// (Go `DescriptorFromProtocol`). Wire-only absent facts default on the host
/// side; the descriptor never carries credentials either direction.
pub fn descriptor_from_protocol(wire: ProviderDescriptor) -> Descriptor {
    Descriptor {
        reference: wire.ref_,
        display_name: wire.display_name,
        model: wire.model,
        context_window: i32::try_from(wire.context_window).unwrap_or(i32::MAX),
        pricing_currency: wire.pricing_currency,
        cache_hit_per_million: wire.cache_hit_per_million,
        input_per_million: wire.input_per_million,
        output_per_million: wire.output_per_million,
        vision: wire.vision,
        tools: wire.tools,
        reasoning: wire.reasoning,
        efforts: wire.efforts,
        default_effort: wire.default_effort,
        tool_call_reasoning: wire.tool_call_reasoning,
        reasoning_round_trip: wire.reasoning_round_trip,
        forces_thinking: false,
        default: false,
    }
}

/// Converts one inbound extension stream chunk to the host chunk type (Go
/// `ChunkFromProtocol`). The sidecar is treated as untrusted: error messages
/// are defensively redacted again at this boundary, and a
/// `provider_interrupted` code maps to the stream-interrupted failure so the
/// agent's interruption recovery applies.
pub fn chunk_from_protocol(wire: ProviderChunk) -> Chunk {
    Chunk {
        r#type: chunk_type_from_protocol(wire.type_),
        text: wire.text,
        signature: wire.signature,
        reasoning_id: String::new(),
        reasoning_status: String::new(),
        tool_call: wire.tool_call.map(|call| ToolCall {
            id: call.id,
            name: call.name,
            arguments: call.arguments,
            thought_signature: call.thought_signature,
            ..ToolCall::default()
        }),
        arg_chars: i32::try_from(wire.arg_chars).unwrap_or(i32::MAX),
        responses_item: serde_json::Value::Null,
        usage: usage_from_protocol(wire.usage.as_ref()),
        error: wire.error.map(chunk_error_from_protocol),
    }
}

fn chunk_type_from_protocol(kind: ProviderChunkType) -> ChunkType {
    match kind {
        ProviderChunkType::Text => ChunkType::Text,
        ProviderChunkType::Reasoning => ChunkType::Reasoning,
        ProviderChunkType::ToolCallStart => ChunkType::ToolCallStart,
        ProviderChunkType::ToolCallArgsDelta => ChunkType::ToolCallArgsDelta,
        ProviderChunkType::ToolCall => ChunkType::ToolCall,
        ProviderChunkType::Usage => ChunkType::Usage,
        ProviderChunkType::Done => ChunkType::Done,
        ProviderChunkType::Error => ChunkType::Error,
    }
}

fn chunk_error_from_protocol(wire: crate::provider::ProviderError) -> HostProviderError {
    let message = redact_credentials(&wire.message);
    if wire.code == ProviderErrorCode::ProviderInterrupted {
        HostProviderError::StreamInterrupted {
            reason: STREAM_INTERRUPT_UPSTREAM_ERROR.to_owned(),
            message,
        }
    } else {
        HostProviderError::Api {
            provider: String::new(),
            status: 0,
            body: message,
            trace_id: String::new(),
            tool_context: String::new(),
        }
    }
}

fn schema_parameters_to_protocol(parameters: &str) -> RawJson {
    let trimmed = parameters.trim();
    let source = if trimmed.is_empty() {
        reasonix_provider::request::EMPTY_OBJECT_SCHEMA
    } else {
        trimmed
    };
    RawJson::parse(source).unwrap_or_else(|_| {
        RawJson::parse(reasonix_provider::request::EMPTY_OBJECT_SCHEMA)
            .expect("empty-object schema parses")
    })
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

    use crate::provider::{ProviderChunk, ProviderDescriptor, ProviderUsage};
    use reasonix_provider::port::ChunkType;
    use reasonix_provider::{
        ChatCompletionRequest, Descriptor, ProviderError as HostProviderError, Usage,
    };

    fn host_request() -> ChatCompletionRequest {
        ChatCompletionRequest {
            messages: vec![host_message()],
            tools: vec![ToolSchema {
                name: "bash".into(),
                description: "run".into(),
                parameters: "{\"type\":\"object\"}".into(),
            }],
            temperature: Some(0.5),
            max_tokens: 1024,
            effort_override: String::new(),
        }
    }

    #[test]
    fn request_round_trips_messages_tools_and_sampling() {
        let wire = request_to_protocol(&host_request());
        assert_eq!(wire.messages.len(), 1);
        assert_eq!(wire.tools[0].name, "bash");
        assert_eq!(wire.temperature, Some(0.5));
        assert_eq!(wire.max_tokens, 1024);
        assert!(wire.response_format.is_none());

        let host = request_from_protocol(&wire);
        assert_eq!(host.messages.len(), 1);
        assert_eq!(host.messages[0].content, "hi");
        assert_eq!(host.tools[0].name, "bash");
        assert_eq!(host.tools[0].parameters, "{\"type\":\"object\"}");
        assert_eq!(host.temperature, Some(0.5));
        assert_eq!(host.max_tokens, 1024);
    }

    #[test]
    fn empty_tool_parameters_fall_back_to_the_object_schema() {
        let mut host = host_request();
        host.tools[0].parameters = String::new();
        let wire = request_to_protocol(&host);
        assert_eq!(
            wire.tools[0].parameters.get(),
            reasonix_provider::request::EMPTY_OBJECT_SCHEMA
        );
    }

    #[test]
    fn usage_round_trips_and_nil_stays_none() {
        assert!(usage_to_protocol(None).is_none());
        assert!(usage_from_protocol(None).is_none());

        let host = Usage {
            prompt_tokens: 10,
            completion_tokens: 6,
            total_tokens: 16,
            cache_hit_tokens: 4,
            cache_miss_tokens: 6,
            reasoning_tokens: 2,
            finish_reason: "stop".into(),
            ..Usage::default()
        };
        let wire = usage_to_protocol(Some(&host)).expect("host usage maps");
        assert_eq!(wire.prompt_tokens, 10);
        assert_eq!(wire.cache_hit_tokens, 4);
        let back = usage_from_protocol(Some(&wire)).expect("wire usage maps");
        assert_eq!(back, host);
    }

    #[test]
    fn descriptor_maps_the_credential_free_fields() {
        let wire = ProviderDescriptor {
            ref_: "plugin/acme/model".into(),
            display_name: "Acme".into(),
            model: "acme-1".into(),
            context_window: 256_000,
            vision: true,
            tools: true,
            efforts: vec!["low".into(), "high".into()],
            ..Default::default()
        };
        let host: Descriptor = descriptor_from_protocol(wire);
        assert_eq!(host.reference, "plugin/acme/model");
        assert_eq!(host.display_name, "Acme");
        assert_eq!(host.context_window, 256_000);
        assert!(host.vision);
        assert_eq!(host.efforts, vec!["low", "high"]);
        // Wire-absent host facts default off on the host side.
        assert!(!host.forces_thinking);
        assert!(!host.default);
    }

    #[test]
    fn chunk_maps_kind_text_tool_call_and_usage() {
        let wire = ProviderChunk {
            type_: ProviderChunkType::ToolCall,
            text: String::new(),
            signature: String::new(),
            tool_call: Some(crate::provider::ProviderToolCall {
                id: "call-1".into(),
                name: "bash".into(),
                arguments: "{\"cmd\":\"ls\"}".into(),
                thought_signature: String::new(),
            }),
            arg_chars: 18,
            usage: Some(ProviderUsage::default()),
            error: None,
            generation: 0,
            epoch: String::new(),
        };
        let host = chunk_from_protocol(wire);
        assert_eq!(host.r#type, ChunkType::ToolCall);
        assert_eq!(host.tool_call.as_ref().expect("tool call").id, "call-1");
        assert_eq!(host.arg_chars, 18);
        assert!(host.usage.is_some());
        assert!(host.error.is_none());
    }

    #[test]
    fn interrupted_chunk_maps_to_the_interrupted_stream_failure() {
        let wire = ProviderChunk {
            type_: ProviderChunkType::Error,
            error: Some(crate::provider::ProviderError {
                code: ProviderErrorCode::ProviderInterrupted,
                message: "upstream cut".into(),
            }),
            ..Default::default()
        };
        let host = chunk_from_protocol(wire);
        match host.error.expect("error chunk carries a failure") {
            HostProviderError::StreamInterrupted { reason, message } => {
                assert_eq!(reason, STREAM_INTERRUPT_UPSTREAM_ERROR);
                assert_eq!(message, "upstream cut");
            }
            other => panic!("expected interrupted stream failure, got {other:?}"),
        }
    }

    #[test]
    fn error_messages_are_defensively_redacted_at_the_boundary() {
        let wire = ProviderChunk {
            type_: ProviderChunkType::Error,
            error: Some(crate::provider::ProviderError {
                code: ProviderErrorCode::ProviderFailed,
                message: "auth rejected api_key=sk-leaked-secret-value-123456".into(),
            }),
            ..Default::default()
        };
        let host = chunk_from_protocol(wire);
        let HostProviderError::Api { body, .. } = host.error.expect("error") else {
            panic!("expected api failure");
        };
        assert!(!body.contains("sk-leaked-secret-value-123456"), "{body}");
    }
}
