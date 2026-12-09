//! Host ↔ wire provider conversions (contract §16.4).
//!
//! The protocol crate deliberately does not import the host provider types, so
//! every surface that moves provider data across the extension boundary shares
//! these helpers. Wire DTOs never carry credentials.

use crate::enums::ProviderErrorCode;
use crate::provider::{
    ProviderChunk, ProviderDescriptor, ProviderError as WireError, ProviderMessage,
    ProviderRequest, ProviderToolCall, ProviderToolSchema, ProviderUsage,
};
use crate::rawjson::RawJson;
use reasonix_contract::provider::{Message, Role, ToolCall};
use reasonix_provider::error::{ProviderError, STREAM_INTERRUPT_UPSTREAM_ERROR};
use reasonix_provider::port::{Chunk as PortChunk, ChunkType, Descriptor};
use reasonix_provider::request::{ChatCompletionRequest, EMPTY_OBJECT_SCHEMA, ToolSchema};
use reasonix_provider::usage::Usage;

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

/// Why a request could not cross the extension boundary.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RequestConversionError {
    /// A tool schema's parameters are not a JSON document the wire accepts.
    #[error("tool {name:?} parameters are not a JSON object: {detail}")]
    ToolParameters { name: String, detail: String },
    /// The wire request names a response format this host request cannot hold:
    /// `ChatCompletionRequest` has no response-format field and the encoder
    /// emits none, so a FromProtocol conversion would silently drop it.
    #[error("responseFormat.type {kind:?} has no provider-side request field")]
    ResponseFormatUnrepresentable { kind: String },
    /// The assembled wire request violates its own frozen invariants.
    #[error(transparent)]
    Invalid(#[from] crate::provider::ProviderValidationError),
}

/// Copies the host completion request onto the credential-free wire request.
///
/// `ProviderRequest` also carries `responseFormat`; the host request has no
/// such field, so a request built from the host can never put one on the wire.
pub fn request_to_protocol(
    request: &ChatCompletionRequest,
) -> Result<ProviderRequest, RequestConversionError> {
    let mut tools = Vec::with_capacity(request.tools.len());
    for tool in &request.tools {
        let source = if tool.parameters.trim().is_empty() {
            EMPTY_OBJECT_SCHEMA
        } else {
            tool.parameters.as_str()
        };
        let parameters =
            RawJson::parse(source).map_err(|err| RequestConversionError::ToolParameters {
                name: tool.name.clone(),
                detail: err.to_string(),
            })?;
        tools.push(ProviderToolSchema {
            name: tool.name.clone(),
            description: tool.description.clone(),
            parameters,
        });
    }
    let wire = ProviderRequest {
        messages: messages_to_protocol(&request.messages),
        tools,
        temperature: request.temperature,
        max_tokens: request.max_tokens,
        response_format: None,
    };
    wire.validate()?;
    Ok(wire)
}

/// Copies the wire request back onto the host completion request.
pub fn request_from_protocol(
    request: &ProviderRequest,
) -> Result<ChatCompletionRequest, RequestConversionError> {
    if let Some(format) = &request.response_format {
        return Err(RequestConversionError::ResponseFormatUnrepresentable {
            kind: format.type_.clone(),
        });
    }
    Ok(ChatCompletionRequest {
        messages: messages_from_protocol(&request.messages),
        tools: request
            .tools
            .iter()
            .map(|tool| ToolSchema {
                name: tool.name.clone(),
                description: tool.description.clone(),
                parameters: tool.parameters.get().to_owned(),
            })
            .collect(),
        temperature: request.temperature,
        max_tokens: request.max_tokens,
        effort_override: String::new(),
    })
}

/// Copies the host usage aggregate onto the wire chunk's usage shape.
pub fn usage_to_protocol(usage: &Usage) -> ProviderUsage {
    ProviderUsage {
        prompt_tokens: usage.prompt_tokens,
        completion_tokens: usage.completion_tokens,
        total_tokens: usage.total_tokens,
        cache_hit_tokens: usage.cache_hit_tokens,
        cache_miss_tokens: usage.cache_miss_tokens,
        reasoning_tokens: usage.reasoning_tokens,
        finish_reason: usage.finish_reason.clone(),
    }
}

/// Copies the wire usage shape back onto the host usage aggregate.
///
/// Cache-write accounting, reconstruction flags, and attempt counts have no
/// wire field: they never describe one extension-hosted completion.
pub fn usage_from_protocol(usage: &ProviderUsage) -> Usage {
    Usage {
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
    }
}

/// Copies a credential-free extension descriptor onto the host catalog shape.
///
/// `forcesThinking` and `default` are host catalog facts the extension wire
/// does not declare, so they stay unset on the converted descriptor.
pub fn descriptor_from_protocol(descriptor: &ProviderDescriptor) -> Descriptor {
    Descriptor {
        reference: descriptor.ref_.clone(),
        display_name: descriptor.display_name.clone(),
        model: descriptor.model.clone(),
        context_window: descriptor.context_window.clamp(0, i32::MAX as i64) as i32,
        pricing_currency: descriptor.pricing_currency.clone(),
        cache_hit_per_million: descriptor.cache_hit_per_million,
        input_per_million: descriptor.input_per_million,
        output_per_million: descriptor.output_per_million,
        vision: descriptor.vision,
        tools: descriptor.tools,
        reasoning: descriptor.reasoning,
        efforts: descriptor.efforts.clone(),
        default_effort: descriptor.default_effort.clone(),
        tool_call_reasoning: descriptor.tool_call_reasoning,
        reasoning_round_trip: descriptor.reasoning_round_trip,
        forces_thinking: false,
        default: false,
    }
}

/// Copies one wire chunk onto the host stream chunk, or names its failure.
///
/// A wire `error` chunk is a terminal failure, not a value: the host stream
/// surfaces it as an error so the agent's interruption recovery applies. The
/// producer redacts its message; the message is redacted again here at the
/// trust boundary.
pub fn chunk_from_protocol(
    provider: &str,
    chunk: &ProviderChunk,
) -> Result<PortChunk, ProviderError> {
    chunk
        .validate()
        .map_err(|err| decode_failure(provider, chunk, &err.to_string()))?;
    match chunk.type_ {
        crate::enums::ProviderChunkType::Text => Ok(PortChunk {
            r#type: ChunkType::Text,
            text: chunk.text.clone(),
            ..PortChunk::default()
        }),
        crate::enums::ProviderChunkType::Reasoning => Ok(PortChunk {
            r#type: ChunkType::Reasoning,
            text: chunk.text.clone(),
            signature: chunk.signature.clone(),
            ..PortChunk::default()
        }),
        crate::enums::ProviderChunkType::ToolCallStart => Ok(PortChunk {
            r#type: ChunkType::ToolCallStart,
            tool_call: Some(partial_call(chunk)),
            ..PortChunk::default()
        }),
        crate::enums::ProviderChunkType::ToolCallArgsDelta => Ok(PortChunk {
            r#type: ChunkType::ToolCallArgsDelta,
            tool_call: Some(partial_call(chunk)),
            arg_chars: i32::try_from(chunk.arg_chars).unwrap_or(i32::MAX),
            ..PortChunk::default()
        }),
        crate::enums::ProviderChunkType::ToolCall => Ok(PortChunk {
            r#type: ChunkType::ToolCall,
            tool_call: chunk
                .tool_call
                .as_ref()
                .map(|call| tool_calls_from_protocol(std::slice::from_ref(call)).remove(0)),
            ..PortChunk::default()
        }),
        crate::enums::ProviderChunkType::Usage => {
            let usage = chunk
                .usage
                .as_ref()
                .ok_or_else(|| decode_failure(provider, chunk, "usage chunk without usage"))?;
            Ok(PortChunk {
                r#type: ChunkType::Usage,
                usage: Some(usage_from_protocol(usage)),
                ..PortChunk::default()
            })
        }
        crate::enums::ProviderChunkType::Done => Ok(PortChunk {
            r#type: ChunkType::Done,
            ..PortChunk::default()
        }),
        crate::enums::ProviderChunkType::Error => Err(chunk_error(
            provider,
            chunk
                .error
                .as_ref()
                .ok_or_else(|| decode_failure(provider, chunk, "error chunk without error"))?,
        )),
    }
}

fn partial_call(chunk: &ProviderChunk) -> ToolCall {
    match &chunk.tool_call {
        Some(call) => ToolCall {
            id: call.id.clone(),
            name: call.name.clone(),
            ..ToolCall::default()
        },
        None => ToolCall::default(),
    }
}

fn chunk_error(provider: &str, error: &WireError) -> ProviderError {
    let message = crate::redact::redact_error_text(&error.message);
    match error.code {
        ProviderErrorCode::ProviderInterrupted => ProviderError::StreamInterrupted {
            reason: STREAM_INTERRUPT_UPSTREAM_ERROR.to_owned(),
            message,
        },
        ProviderErrorCode::ProviderFailed => ProviderError::StreamPayload {
            provider: provider.to_owned(),
            message,
            code: ProviderErrorCode::ProviderFailed.as_wire().to_owned(),
            kind: String::new(),
            param: String::new(),
        },
    }
}

fn decode_failure(provider: &str, chunk: &ProviderChunk, message: &str) -> ProviderError {
    let payload = serde_json::to_string(chunk)
        .map(|text| crate::redact::redact_error_text(&text))
        .unwrap_or_default();
    ProviderError::StreamDecode {
        provider: provider.to_owned(),
        payload,
        message: message.to_owned(),
    }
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

    fn host_request() -> ChatCompletionRequest {
        ChatCompletionRequest {
            messages: vec![host_message()],
            tools: vec![ToolSchema {
                name: "bash".into(),
                description: "run".into(),
                parameters: "{\"type\":\"object\",\"properties\":{}}".into(),
            }],
            temperature: Some(0.5),
            max_tokens: 1024,
            effort_override: "high".into(),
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

    #[test]
    fn the_request_carries_messages_tools_temperature_and_budget() {
        let wire = request_to_protocol(&host_request()).expect("request converts");
        assert_eq!(wire.messages.len(), 1);
        assert_eq!(wire.messages[0].content, "hi");
        assert_eq!(wire.tools[0].name, "bash");
        assert_eq!(
            wire.tools[0].parameters.get(),
            "{\"type\":\"object\",\"properties\":{}}"
        );
        assert_eq!(wire.temperature, Some(0.5));
        assert_eq!(wire.max_tokens, 1024);
        assert!(wire.response_format.is_none());

        let back = request_from_protocol(&wire).expect("request converts back");
        assert_eq!(back.messages[0].content, "hi");
        assert_eq!(back.tools[0].name, "bash");
        assert_eq!(
            back.tools[0].parameters,
            "{\"type\":\"object\",\"properties\":{}}"
        );
        assert_eq!(back.temperature, Some(0.5));
        assert_eq!(back.max_tokens, 1024);
        assert_eq!(back.effort_override, "");
    }

    #[test]
    fn an_empty_tool_schema_becomes_the_canonical_object_schema() {
        let mut request = host_request();
        request.tools[0].parameters.clear();
        let wire = request_to_protocol(&request).expect("request converts");
        assert_eq!(wire.tools[0].parameters.get(), EMPTY_OBJECT_SCHEMA);
    }

    #[test]
    fn a_tool_schema_that_is_not_json_is_refused_by_name() {
        let mut request = host_request();
        request.tools[0].parameters = "{not json".into();
        assert_eq!(
            request_to_protocol(&request),
            Err(RequestConversionError::ToolParameters {
                name: "bash".into(),
                detail: serde_json::from_str::<serde_json::Value>("{not json")
                    .unwrap_err()
                    .to_string(),
            })
        );
    }

    #[test]
    fn a_wire_response_format_has_no_host_request_field() {
        let wire = ProviderRequest {
            messages: Vec::new(),
            tools: Vec::new(),
            temperature: None,
            max_tokens: 0,
            response_format: Some(crate::provider::ProviderResponseFormat {
                type_: "json_object".into(),
            }),
        };
        assert_eq!(
            request_from_protocol(&wire).expect_err("the field has no host home"),
            RequestConversionError::ResponseFormatUnrepresentable {
                kind: "json_object".into(),
            }
        );
    }

    #[test]
    fn usage_round_trips_the_seven_wire_counters() {
        let usage = Usage {
            prompt_tokens: 10,
            completion_tokens: 5,
            total_tokens: 15,
            cache_hit_tokens: 4,
            cache_miss_tokens: 6,
            cache_write_tokens: 2,
            cache_write_billed_tokens: 1.5,
            reasoning_tokens: 3,
            finish_reason: "stop".into(),
            estimated: true,
            request_count: 2,
        };
        let wire = usage_to_protocol(&usage);
        assert_eq!(
            serde_json::to_value(&wire).unwrap(),
            serde_json::json!({
                "promptTokens": 10,
                "completionTokens": 5,
                "totalTokens": 15,
                "cacheHitTokens": 4,
                "cacheMissTokens": 6,
                "reasoningTokens": 3,
                "finishReason": "stop",
            })
        );
        let back = usage_from_protocol(&wire);
        assert_eq!(back.prompt_tokens, 10);
        assert_eq!(back.finish_reason, "stop");
        assert_eq!(back.cache_write_tokens, 0);
        assert_eq!(back.cache_write_billed_tokens, 0.0);
        assert!(!back.estimated);
        assert_eq!(back.request_count, 0);
    }

    #[test]
    fn the_descriptor_maps_every_declared_field_and_leaves_host_facts_unset() {
        let wire = ProviderDescriptor {
            ref_: "plugin/acme/model".into(),
            display_name: "Acme".into(),
            model: "acme-1".into(),
            context_window: 200_000,
            pricing_currency: "USD".into(),
            cache_hit_per_million: 0.1,
            input_per_million: 1.0,
            output_per_million: 2.0,
            vision: true,
            tools: true,
            reasoning: true,
            efforts: vec!["low".into(), "high".into()],
            default_effort: "high".into(),
            tool_call_reasoning: true,
            reasoning_round_trip: true,
        };
        let descriptor = descriptor_from_protocol(&wire);
        assert_eq!(descriptor.reference, "plugin/acme/model");
        assert_eq!(descriptor.model, "acme-1");
        assert_eq!(descriptor.context_window, 200_000);
        assert_eq!(descriptor.output_per_million, 2.0);
        assert_eq!(descriptor.efforts, vec!["low", "high"]);
        assert!(descriptor.tool_call_reasoning);
        assert!(descriptor.reasoning_round_trip);
        assert!(!descriptor.forces_thinking);
        assert!(!descriptor.default);
    }

    #[test]
    fn an_oversized_context_window_saturates_instead_of_wrapping() {
        let wire = ProviderDescriptor {
            ref_: "plugin/acme/model".into(),
            context_window: i64::MAX,
            ..Default::default()
        };
        assert_eq!(descriptor_from_protocol(&wire).context_window, i32::MAX);
    }

    #[test]
    fn every_value_chunk_maps_onto_its_host_type() {
        let text = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::Text,
                text: "hello".into(),
                ..Default::default()
            },
        )
        .expect("text chunk");
        assert_eq!(text.r#type, ChunkType::Text);
        assert_eq!(text.text, "hello");

        let reasoning = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::Reasoning,
                text: "why".into(),
                signature: "sig".into(),
                ..Default::default()
            },
        )
        .expect("reasoning chunk");
        assert_eq!(reasoning.r#type, ChunkType::Reasoning);
        assert_eq!(reasoning.signature, "sig");

        let start = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::ToolCallStart,
                tool_call: Some(ProviderToolCall {
                    id: "c1".into(),
                    name: "bash".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .expect("start chunk");
        assert_eq!(start.r#type, ChunkType::ToolCallStart);
        assert_eq!(start.tool_call.unwrap().name, "bash");

        let delta = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::ToolCallArgsDelta,
                tool_call: Some(ProviderToolCall {
                    id: "c1".into(),
                    name: "bash".into(),
                    ..Default::default()
                }),
                arg_chars: 12,
                ..Default::default()
            },
        )
        .expect("delta chunk");
        assert_eq!(delta.r#type, ChunkType::ToolCallArgsDelta);
        assert_eq!(delta.arg_chars, 12);

        let call = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::ToolCall,
                tool_call: Some(ProviderToolCall {
                    id: "c1".into(),
                    name: "bash".into(),
                    arguments: "{\"cmd\":\"ls\"}".into(),
                    thought_signature: "ts".into(),
                }),
                ..Default::default()
            },
        )
        .expect("tool call chunk");
        assert_eq!(call.r#type, ChunkType::ToolCall);
        assert_eq!(call.tool_call.unwrap().arguments, "{\"cmd\":\"ls\"}");

        let done = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::Done,
                ..Default::default()
            },
        )
        .expect("done chunk");
        assert_eq!(done.r#type, ChunkType::Done);
    }

    #[test]
    fn a_usage_chunk_carries_the_host_aggregate() {
        let chunk = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::Usage,
                usage: Some(ProviderUsage {
                    prompt_tokens: 10,
                    completion_tokens: 5,
                    total_tokens: 15,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .expect("usage chunk");
        assert_eq!(chunk.r#type, ChunkType::Usage);
        assert_eq!(chunk.usage.unwrap().total_tokens, 15);
    }

    #[test]
    fn an_usage_chunk_without_usage_is_a_decode_failure() {
        let err = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::Usage,
                ..Default::default()
            },
        )
        .expect_err("usage is required");
        assert!(matches!(err, ProviderError::StreamDecode { .. }), "{err:?}");
    }

    #[test]
    fn an_interrupted_chunk_becomes_a_stream_interruption() {
        let err = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::Error,
                error: Some(WireError {
                    code: ProviderErrorCode::ProviderInterrupted,
                    message: "sidecar died with key sk-live-abc123".into(),
                }),
                ..Default::default()
            },
        )
        .expect_err("error chunk is terminal");
        assert!(err.is_stream_interrupted(), "{err:?}");
        assert_eq!(
            err.stream_interrupt_reason(),
            STREAM_INTERRUPT_UPSTREAM_ERROR
        );
        let rendered = err.to_string();
        assert!(!rendered.contains("sk-live-abc123"), "{rendered}");
    }

    #[test]
    fn a_failed_chunk_keeps_the_domain_class_and_the_code() {
        let err = chunk_from_protocol(
            "acme",
            &ProviderChunk {
                type_: crate::enums::ProviderChunkType::Error,
                error: Some(WireError {
                    code: ProviderErrorCode::ProviderFailed,
                    message: "upstream 500".into(),
                }),
                ..Default::default()
            },
        )
        .expect_err("error chunk is terminal");
        assert!(!err.is_stream_interrupted(), "{err:?}");
        match err {
            ProviderError::StreamPayload {
                provider,
                code,
                message,
                ..
            } => {
                assert_eq!(provider, "acme");
                assert_eq!(code, "provider_failed");
                assert_eq!(message, "upstream 500");
            }
            other => panic!("unexpected failure {other:?}"),
        }
    }

    #[test]
    fn unknown_wire_fields_and_chunk_types_stay_rejected() {
        assert!(
            serde_json::from_str::<ProviderChunk>(r#"{"type":"text","bogus":1}"#).is_err(),
            "an unknown chunk field must not decode"
        );
        assert!(
            serde_json::from_str::<ProviderChunk>(r#"{"type":"provider_tool"}"#).is_err(),
            "an unknown chunk type must not decode"
        );
    }
}
