//! The host provider port (Go: `internal/contract/provider`).
//!
//! This module defines the abstraction the agent and session call against; the
//! concrete OpenAI-compatible [`crate::Client`] adapts to it in a later slice.
//! The port lives one level above the adapters: it imports only this crate's
//! request/usage/error types and the contract's `ToolCall`, never session,
//! agent, or ext types.
//!
//! Grounding:
//! - `Provider` — Go `contract/provider/provider.go:536-543` (`Provider`).
//! - `Resolver` / `Descriptor` / `Selection` — Go
//!   `contract/provider/resolver.go:25-47`, `:62-65`, `:70-73`.
//! - `Chunk` / `ChunkType` — Go `contract/provider/chunk.go:8-19`, `:22-36`.

use std::future::Future;
use std::pin::Pin;

use reasonix_contract::provider::ToolCall;
use serde::{Deserialize, Serialize};

use crate::error::ProviderError;
use crate::request::ChatCompletionRequest;
use crate::usage::Usage;

/// Object-safe async pull for the next host chunk.
type ChunkFuture<'a> =
    Pin<Box<dyn Future<Output = Option<Result<Chunk, ProviderError>>> + Send + 'a>>;

/// Object-safe async start for one completion.
type ProviderFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Box<dyn ProviderStream>, ProviderError>> + Send + 'a>>;

/// Kind of one streamed increment (Go: `provider.ChunkType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkType {
    /// Text delta.
    #[default]
    Text,
    /// Thinking-mode reasoning delta, before the visible answer.
    Reasoning,
    /// A tool call has begun (`tool_call`: ID+Name; arguments still streaming).
    ToolCallStart,
    /// Progress while a call's arguments stream (`tool_call`: ID+Name;
    /// `arg_chars` cumulative).
    ToolCallArgsDelta,
    /// One complete tool call.
    ToolCall,
    /// Token usage for the completion.
    Usage,
    /// The completion finished normally.
    Done,
    /// An error occurred (`error` rides this variant).
    Error,
    /// A complete provider-issued Responses API output item for stateless
    /// replay (`responses_item`).
    ResponsesItem,
    /// A tool the provider ran server-side, already finished (`text` is the
    /// result).
    ProviderTool,
}

/// One streamed event (Go: `provider.Chunk`). Read the field matching
/// [`Chunk::r#type`]. This is a runtime event, not a wire DTO: `error` is a
/// typed in-memory failure and is not serialized.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Chunk {
    /// Which field of this chunk carries the payload.
    pub r#type: ChunkType,
    /// `Text`, `Reasoning`, `ProviderTool` (the result) content.
    pub text: String,
    /// `Reasoning`: opaque proof for the reasoning block (Anthropic thinking
    /// signature), when issued.
    pub signature: String,
    /// `Reasoning`: provider-issued reasoning item id; rides the final
    /// reasoning chunk of a turn.
    pub reasoning_id: String,
    /// `Reasoning`: final reasoning item status (e.g. `"completed"`).
    pub reasoning_status: String,
    /// `ToolCallStart` (ID+Name only), `ToolCallArgsDelta` (ID+Name), `ToolCall`
    /// (complete).
    pub tool_call: Option<ToolCall>,
    /// `ToolCallArgsDelta`: cumulative argument characters received for this
    /// call.
    pub arg_chars: i32,
    /// `ResponsesItem`: opaque validated Responses API output item.
    pub responses_item: serde_json::Value,
    /// `Usage`: token accounting for the completion.
    pub usage: Option<Usage>,
    /// `Error`: the typed stream failure.
    pub error: Option<ProviderError>,
}

/// Non-sensitive provider/model metadata shared across process boundaries
/// (Go: `provider.Descriptor`). It intentionally carries no endpoint,
/// credential, header, proxy, or environment-variable information.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Descriptor {
    /// Catalog reference (Go: `Ref`).
    #[serde(rename = "ref")]
    pub reference: String,
    /// Display name (Go: `DisplayName`).
    #[serde(rename = "displayName", default)]
    pub display_name: String,
    /// Model identifier (Go: `Model`).
    #[serde(default)]
    pub model: String,
    /// Context window in tokens (Go: `ContextWindow`).
    #[serde(rename = "contextWindow", default)]
    pub context_window: i32,
    /// Pricing currency (Go: `PricingCurrency`).
    #[serde(rename = "pricingCurrency", default)]
    pub pricing_currency: String,
    /// Cache-hit price per million tokens (Go: `CacheHitPerMillion`).
    #[serde(rename = "cacheHitPerMillion", default)]
    pub cache_hit_per_million: f64,
    /// Input price per million tokens (Go: `InputPerMillion`).
    #[serde(rename = "inputPerMillion", default)]
    pub input_per_million: f64,
    /// Output price per million tokens (Go: `OutputPerMillion`).
    #[serde(rename = "outputPerMillion", default)]
    pub output_per_million: f64,
    /// Vision-capable (Go: `Vision`).
    #[serde(default)]
    pub vision: bool,
    /// Exposes tools (Go: `Tools`).
    #[serde(default)]
    pub tools: bool,
    /// Reasons (Go: `Reasoning`).
    #[serde(default)]
    pub reasoning: bool,
    /// Supported effort depths (Go: `Efforts`).
    #[serde(default)]
    pub efforts: Vec<String>,
    /// Default effort (Go: `DefaultEffort`).
    #[serde(rename = "defaultEffort", default)]
    pub default_effort: String,
    /// Replays reasoning on assistant tool_calls turns (Go:
    /// `ToolCallReasoning`).
    #[serde(rename = "toolCallReasoning", default)]
    pub tool_call_reasoning: bool,
    /// Preserves raw reasoning on all assistant messages (Go:
    /// `ReasoningRoundTrip`).
    #[serde(rename = "reasoningRoundTrip", default)]
    pub reasoning_round_trip: bool,
    /// Even the lowest effort still reasons (Go: `ForcesThinking`).
    #[serde(rename = "forcesThinking", default)]
    pub forces_thinking: bool,
    /// The catalog's default model for new sessions (Go: `Default`).
    #[serde(default)]
    pub default: bool,
}

/// A catalog provider plus an optional session-local effort override (Go:
/// `provider.Selection`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Selection {
    /// Catalog reference (Go: `Ref`).
    #[serde(rename = "ref")]
    pub reference: String,
    /// Per-call effort override (Go: `Effort`); `None` leaves the default.
    pub effort: Option<String>,
}

/// One streamed completion, pulled incrementally (Go: the
/// `<-chan provider.Chunk` channel). Object-safe so a
/// `Box<dyn ProviderStream>` can sit behind a trait object; the pull itself
/// stays async through a boxed future.
pub trait ProviderStream: Send {
    /// The next chunk, or `None` when the completion ended cleanly. A
    /// terminal [`ChunkType::Error`] arrives through the stream; a transport
    /// cut may also surface as `Err`.
    fn next(&mut self) -> ChunkFuture<'_>;
}

/// A chat-capable model backend (Go: `provider.Provider`).
///
/// Object-safe: callers hold `Arc<dyn Provider>` / `Box<dyn Provider>` rather
/// than a concrete adapter.
pub trait Provider: Send + Sync {
    /// The provider instance name, e.g. `"deepseek"` / `"mimo"` (Go: `Name`).
    fn name(&self) -> &str;

    /// Starts a streaming completion (Go: `Stream`). Cancellation aborts the
    /// underlying request; a closed stream marks the end of the completion.
    fn stream<'a>(&'a self, req: &'a ChatCompletionRequest) -> ProviderFuture<'a>;
}

/// Resolves catalog selections to providers without exposing credential
/// material to callers (Go: `provider.Resolver`). Remote runtimes use a
/// broker-backed resolver; ordinary boots keep the local config-backed one.
pub trait Resolver: Send + Sync {
    /// The local machine's model list (Go: `Catalog`).
    fn catalog(&self) -> Vec<Descriptor>;

    /// Binds a selection to a provider (Go: `Resolve`). It performs no call:
    /// a provider that failed to build and one whose endpoint is unreachable
    /// are the same outage to a caller, and both surface where a turn reports
    /// them.
    fn resolve(&self, selection: &Selection) -> Result<Box<dyn Provider>, ProviderError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pull stream that ends immediately: the object-safety anchor for
    /// [`ProviderStream`] behind a `Box<dyn ProviderStream>`.
    struct UnitStream;

    impl ProviderStream for UnitStream {
        fn next(&mut self) -> ChunkFuture<'_> {
            Box::pin(async { None })
        }
    }

    /// A deterministic provider double; it proves [`Provider`] dyn-objects.
    struct StaticProvider {
        name: String,
    }

    impl Provider for StaticProvider {
        fn name(&self) -> &str {
            &self.name
        }

        fn stream<'a>(&'a self, _req: &'a ChatCompletionRequest) -> ProviderFuture<'a> {
            Box::pin(async {
                let stream: Box<dyn ProviderStream> = Box::new(UnitStream);
                Ok(stream)
            })
        }
    }

    /// A resolver double that pins one catalog entry to its provider.
    struct StaticResolver {
        descriptors: Vec<Descriptor>,
        provider: StaticProvider,
    }

    impl Resolver for StaticResolver {
        fn catalog(&self) -> Vec<Descriptor> {
            self.descriptors.clone()
        }

        fn resolve(&self, selection: &Selection) -> Result<Box<dyn Provider>, ProviderError> {
            if selection.reference.trim().is_empty() {
                return Err(crate::error::ProviderError::Api {
                    provider: self.provider.name.clone(),
                    status: 400,
                    body: "provider selection ref is required".to_owned(),
                    trace_id: String::new(),
                    tool_context: String::new(),
                });
            }
            Ok(Box::new(StaticProvider {
                name: self.provider.name.clone(),
            }))
        }
    }

    #[tokio::test]
    async fn provider_and_resolver_are_object_safe() {
        let resolver: Box<dyn Resolver> = Box::new(StaticResolver {
            descriptors: vec![Descriptor {
                reference: "deepseek/deepseek-chat".to_owned(),
                display_name: "DeepSeek Chat".to_owned(),
                model: "deepseek-chat".to_owned(),
                vision: true,
                tools: true,
                default: true,
                ..Descriptor::default()
            }],
            provider: StaticProvider {
                name: "deepseek".to_owned(),
            },
        });

        let catalog = resolver.catalog();
        assert_eq!(catalog[0].reference, "deepseek/deepseek-chat");

        let provider: Box<dyn Provider> = resolver
            .resolve(&Selection {
                reference: "deepseek/deepseek-chat".to_owned(),
                effort: None,
            })
            .expect("resolve the catalog entry");
        assert_eq!(provider.name(), "deepseek");
        assert!(
            provider
                .stream(&ChatCompletionRequest::default())
                .await
                .is_ok()
        );
    }

    #[test]
    fn descriptor_and_selection_round_trip_through_wire_json() {
        let descriptor = Descriptor {
            reference: "mimo/mimo-v2".to_owned(),
            display_name: "MiMo".to_owned(),
            context_window: 256_000,
            vision: false,
            efforts: vec!["low".to_owned(), "high".to_owned()],
            ..Descriptor::default()
        };
        let json = serde_json::to_value(&descriptor).unwrap();
        assert_eq!(json["ref"], "mimo/mimo-v2");
        assert_eq!(json["contextWindow"], 256_000);
        let back: Descriptor = serde_json::from_value(json).unwrap();
        assert_eq!(back, descriptor);

        let selection = Selection {
            reference: "mimo/mimo-v2".to_owned(),
            effort: Some("high".to_owned()),
        };
        let sel_json = serde_json::to_value(&selection).unwrap();
        assert_eq!(sel_json["ref"], "mimo/mimo-v2");
        assert_eq!(sel_json["effort"], "high");
        let sel_back: Selection = serde_json::from_value(sel_json).unwrap();
        assert_eq!(sel_back, selection);
    }
}
