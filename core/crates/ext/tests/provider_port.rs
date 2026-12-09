//! The extension provider port (contract §16.2-16.4), row EXT-016.
//!
//! These tests drive the production link through the public ext API: a live
//! resolver resolves a `plugin/<plugin>/...` ref, the stream opens with the
//! wire request the §16.4 adapter built, sidecar chunks route through the
//! frozen table, and the consumer sees host port values and typed failures.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reasonix_contract::provider::{Message, Role, ToolCall};
use reasonix_ext::dispatch::ClientError;
use reasonix_ext::enums::{ProviderChunkType, ProviderErrorCode};
use reasonix_ext::error::ErrorReason;
use reasonix_ext::provider::{
    ProviderChunk, ProviderDescriptor, ProviderError as WireError, ProviderRequest,
    ProviderToolCall, StreamChunkParams, StreamEndParams, StreamOpenParams,
};
use reasonix_ext::providerconv::usage_to_protocol;
use reasonix_ext::providerext::{ExtensionProviders, ProviderClient, Resolver};
use reasonix_provider::error::ProviderError;
use reasonix_provider::port::{
    Chunk, ChunkType, Descriptor, Provider, ProviderStream, Resolver as PortResolver, Selection,
};
use reasonix_provider::request::{ChatCompletionRequest, ToolSchema};
use reasonix_provider::usage::{CompletionTokensDetails, WireUsage, normalize_usage};

struct TestClient {
    plugin: String,
    crashed: AtomicBool,
    accepted: AtomicBool,
    declared: Vec<ProviderDescriptor>,
    opened: Mutex<Vec<StreamOpenParams>>,
    cancelled: Mutex<Vec<String>>,
    open_error: Mutex<Option<Box<dyn Fn() -> ClientError + Send + Sync>>>,
}

impl TestClient {
    fn new(plugin: &str) -> Arc<Self> {
        Arc::new(Self {
            plugin: plugin.to_owned(),
            crashed: AtomicBool::new(false),
            accepted: AtomicBool::new(true),
            declared: vec![plugin_descriptor()],
            opened: Mutex::new(Vec::new()),
            cancelled: Mutex::new(Vec::new()),
            open_error: Mutex::new(None),
        })
    }

    fn fail_open_with(&self, error: impl Fn() -> ClientError + Send + Sync + 'static) {
        *self.open_error.lock().expect("error mutex") = Some(Box::new(error));
    }

    fn last_open(&self) -> StreamOpenParams {
        self.opened
            .lock()
            .expect("open mutex")
            .last()
            .cloned()
            .expect("one stream opened")
    }
}

impl ProviderClient for TestClient {
    fn plugin_id(&self) -> &str {
        &self.plugin
    }

    fn crashed(&self) -> bool {
        self.crashed.load(Ordering::SeqCst)
    }

    fn handshake_providers(&self) -> Vec<ProviderDescriptor> {
        self.declared.clone()
    }

    fn provider_catalog(&self) -> Result<Vec<ProviderDescriptor>, ClientError> {
        Ok(self.declared.clone())
    }

    fn stream_open(&self, params: StreamOpenParams) -> Result<bool, ClientError> {
        if let Some(error) = self.open_error.lock().expect("error mutex").as_ref() {
            return Err(error());
        }
        self.opened.lock().expect("open mutex").push(params);
        Ok(self.accepted.load(Ordering::SeqCst))
    }

    fn stream_cancel(&self, stream_id: &str) {
        self.cancelled
            .lock()
            .expect("cancel mutex")
            .push(stream_id.to_owned());
    }
}

fn base_descriptor() -> ProviderDescriptor {
    ProviderDescriptor {
        ref_: "base/model".into(),
        display_name: "Base".into(),
        model: "base-1".into(),
        ..Default::default()
    }
}

fn plugin_descriptor() -> ProviderDescriptor {
    ProviderDescriptor {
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
    }
}

fn resolver_with(client: Arc<TestClient>) -> Arc<Resolver> {
    let clients = Arc::new(move || vec![Arc::clone(&client) as Arc<dyn ProviderClient>]);
    Arc::new(
        Resolver::new(vec![base_descriptor()], clients, &BTreeMap::new())
            .expect("no conflicting provider refs"),
    )
}

fn request() -> ChatCompletionRequest {
    ChatCompletionRequest {
        messages: vec![Message {
            role: Role::USER,
            content: "hi".into(),
            ..Message::default()
        }],
        tools: vec![ToolSchema {
            name: "bash".into(),
            description: "run".into(),
            parameters: "{\"type\":\"object\"}".into(),
        }],
        temperature: Some(0.2),
        max_tokens: 64,
        effort_override: "high".into(),
    }
}

fn chunk_params(stream_id: &str, seq: i64, chunk: ProviderChunk) -> StreamChunkParams {
    StreamChunkParams {
        stream_id: stream_id.to_owned(),
        seq,
        chunk,
        generation: 0,
        epoch: String::new(),
    }
}

fn text(text: &str) -> ProviderChunk {
    ProviderChunk {
        type_: ProviderChunkType::Text,
        text: text.into(),
        ..Default::default()
    }
}

fn usage_chunk(usage: reasonix_ext::provider::ProviderUsage) -> ProviderChunk {
    ProviderChunk {
        type_: ProviderChunkType::Usage,
        usage: Some(usage),
        ..Default::default()
    }
}

fn error_chunk(code: ProviderErrorCode, message: &str) -> ProviderChunk {
    ProviderChunk {
        type_: ProviderChunkType::Error,
        error: Some(WireError {
            code,
            message: message.into(),
        }),
        ..Default::default()
    }
}

async fn next_chunk(stream: &mut Box<dyn ProviderStream>) -> Option<Result<Chunk, ProviderError>> {
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("the stream answers")
}

#[test]
fn the_merged_catalog_reaches_the_host_port() {
    let client = TestClient::new("acme");
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(resolver);

    let catalog = PortResolver::catalog(&providers);
    assert_eq!(catalog.len(), 2, "base entry plus the sidecar's entry");
    let base = catalog
        .iter()
        .find(|descriptor| descriptor.reference == "base/model")
        .expect("base entry");
    assert_eq!(base.display_name, "Base");
    assert_eq!(base.model, "base-1");
    assert!(
        !base.default,
        "an extension adapter never promotes a catalog entry to the default"
    );

    let plugin = catalog
        .iter()
        .find(|descriptor| descriptor.reference == "plugin/acme/model")
        .expect("sidecar entry");
    assert_eq!(plugin.model, "acme-1");
    assert_eq!(plugin.context_window, 200_000);
    assert_eq!(plugin.output_per_million, 2.0);
    assert_eq!(plugin.efforts, vec!["low", "high"]);
    assert!(plugin.vision && plugin.tools && plugin.reasoning);
}

#[test]
fn an_extension_ref_resolves_to_the_sidecar_and_a_host_ref_is_refused() {
    let client = TestClient::new("acme");
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(resolver);

    let provider = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "plugin/acme/model".into(),
            effort: Some("high".into()),
        },
    )
    .expect("the sidecar declares the ref");
    assert_eq!(provider.name(), "plugin");

    let missing = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "plugin/other/model".into(),
            effort: None,
        },
    )
    .err()
    .expect("an undeclared ref is refused");
    assert!(missing.to_string().contains("is not running"), "{missing}");

    let base = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "base/model".into(),
            effort: None,
        },
    )
    .err()
    .expect("no host resolver is wired");
    assert!(base.to_string().contains("host catalog ref"), "{base}");
}

#[tokio::test]
async fn a_live_extension_call_opens_with_the_wire_request_and_streams_typed_chunks() {
    let client = TestClient::new("acme");
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(Arc::clone(&resolver));
    let provider = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "plugin/acme/model".into(),
            effort: Some("high".into()),
        },
    )
    .expect("the sidecar declares the ref");

    let mut stream = provider
        .stream(&request())
        .await
        .expect("the sidecar opens");
    let opened = client.last_open();
    assert_eq!(opened.provider_ref, "plugin/acme/model");
    assert_eq!(opened.model, "acme-1");
    assert_eq!(opened.effort, "high");
    assert_eq!(opened.seq_base, 1);
    assert_eq!(opened.request.max_tokens, 64);
    assert_eq!(opened.request.messages[0].content, "hi");
    assert_eq!(
        opened.request.tools[0].parameters.get(),
        "{\"type\":\"object\"}"
    );
    assert!(opened.request.response_format.is_none());
    assert!(
        opened.stream_id.starts_with("es_"),
        "the host mints the stream id"
    );

    let normalized = normalize_usage(&WireUsage {
        prompt_tokens: 10,
        completion_tokens: 5,
        total_tokens: 15,
        prompt_cache_hit_tokens: 4,
        prompt_cache_miss_tokens: 6,
        completion_tokens_details: Some(CompletionTokensDetails {
            reasoning_tokens: 2,
        }),
        ..Default::default()
    });
    let wire_usage = usage_to_protocol(&normalized);

    let stream_id = opened.stream_id.clone();
    let routing = {
        let resolver = Arc::clone(&resolver);
        let stream_id = stream_id.clone();
        let wire_usage = wire_usage.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(2)).await;
            resolver.route_chunk(&chunk_params(&stream_id, 1, text("he")));
            resolver.route_chunk(&chunk_params(&stream_id, 2, text("llo")));
            resolver.route_chunk(&chunk_params(
                &stream_id,
                3,
                ProviderChunk {
                    type_: ProviderChunkType::Reasoning,
                    text: "why".into(),
                    signature: "sig".into(),
                    ..Default::default()
                },
            ));
            resolver.route_chunk(&chunk_params(
                &stream_id,
                4,
                ProviderChunk {
                    type_: ProviderChunkType::ToolCallStart,
                    tool_call: Some(ProviderToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ));
            resolver.route_chunk(&chunk_params(
                &stream_id,
                5,
                ProviderChunk {
                    type_: ProviderChunkType::ToolCallArgsDelta,
                    tool_call: Some(ProviderToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        ..Default::default()
                    }),
                    arg_chars: 12,
                    ..Default::default()
                },
            ));
            resolver.route_chunk(&chunk_params(
                &stream_id,
                6,
                ProviderChunk {
                    type_: ProviderChunkType::ToolCall,
                    tool_call: Some(ProviderToolCall {
                        id: "c1".into(),
                        name: "bash".into(),
                        arguments: "{\"cmd\":\"ls\"}".into(),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ));
            resolver.route_chunk(&chunk_params(&stream_id, 7, usage_chunk(wire_usage)));
            resolver.route_chunk(&chunk_params(
                &stream_id,
                8,
                ProviderChunk {
                    type_: ProviderChunkType::Done,
                    ..Default::default()
                },
            ));
            resolver.route_end(&StreamEndParams {
                stream_id,
                last_seq: 8,
                error: String::new(),
                interrupted: false,
            });
        })
    };

    let first = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("text");
    assert_eq!(first.r#type, ChunkType::Text);
    assert_eq!(first.text, "he");
    let second = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("text");
    assert_eq!(second.text, "llo");

    let reasoning = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("reasoning");
    assert_eq!(reasoning.r#type, ChunkType::Reasoning);
    assert_eq!(reasoning.text, "why");
    assert_eq!(reasoning.signature, "sig");

    let start = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("start");
    assert_eq!(start.r#type, ChunkType::ToolCallStart);
    assert_eq!(start.tool_call.expect("call").name, "bash");

    let delta = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("delta");
    assert_eq!(delta.r#type, ChunkType::ToolCallArgsDelta);
    assert_eq!(delta.arg_chars, 12);

    let call = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("call");
    assert_eq!(call.r#type, ChunkType::ToolCall);
    let call = call.tool_call.expect("call");
    assert_eq!(call.id, "c1");
    assert_eq!(call.arguments, "{\"cmd\":\"ls\"}");

    let usage = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("usage");
    assert_eq!(usage.r#type, ChunkType::Usage);
    assert_eq!(
        usage.usage.expect("usage"),
        normalized,
        "the provider's own normalization survives the wire unchanged"
    );

    let done = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("done");
    assert_eq!(done.r#type, ChunkType::Done);
    assert!(next_chunk(&mut stream).await.is_none(), "a clean end stops");

    routing.await.expect("the router finishes");
}

#[tokio::test]
async fn a_missing_tail_chunk_expires_as_a_typed_interruption() {
    let client = TestClient::new("acme");
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(Arc::clone(&resolver));
    let provider = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "plugin/acme/model".into(),
            effort: None,
        },
    )
    .expect("the sidecar declares the ref");
    let mut stream = provider
        .stream(&request())
        .await
        .expect("the sidecar opens");
    let stream_id = client.last_open().stream_id;

    resolver.route_chunk(&chunk_params(&stream_id, 1, text("partial")));
    resolver.route_end(&StreamEndParams {
        stream_id: stream_id.clone(),
        last_seq: 3,
        error: String::new(),
        interrupted: false,
    });
    resolver.expire_gaps();

    let text_chunk = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("text");
    assert_eq!(text_chunk.text, "partial");
    let failure = next_chunk(&mut stream)
        .await
        .expect("the terminal")
        .expect_err("interrupted");
    assert!(failure.is_stream_interrupted(), "{failure:?}");
    assert_eq!(
        failure.stream_interrupt_reason(),
        "upstream_error",
        "the host names extension interruptions as upstream failures"
    );
    assert!(
        failure.to_string().contains("missing chunk 2 of 3"),
        "{failure}"
    );
    assert!(next_chunk(&mut stream).await.is_none());
}

#[tokio::test]
async fn a_reported_failure_is_a_domain_failure_not_an_interruption() {
    let client = TestClient::new("acme");
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(Arc::clone(&resolver));
    let provider = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "plugin/acme/model".into(),
            effort: None,
        },
    )
    .expect("the sidecar declares the ref");
    let mut stream = provider
        .stream(&request())
        .await
        .expect("the sidecar opens");
    let stream_id = client.last_open().stream_id;

    resolver.route_chunk(&chunk_params(&stream_id, 1, text("partial")));
    resolver.route_end(&StreamEndParams {
        stream_id,
        last_seq: 1,
        error: "upstream 500".into(),
        interrupted: false,
    });

    let text_chunk = next_chunk(&mut stream)
        .await
        .expect("a chunk")
        .expect("text");
    assert_eq!(text_chunk.text, "partial");
    let failure = next_chunk(&mut stream)
        .await
        .expect("the terminal")
        .expect_err("failed");
    assert!(!failure.is_stream_interrupted(), "{failure:?}");
    assert!(matches!(failure, ProviderError::StreamPayload { .. }));
    assert!(failure.to_string().contains("upstream 500"), "{failure}");
}

#[tokio::test]
async fn an_error_chunk_keeps_the_producer_code() {
    let client = TestClient::new("acme");
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(Arc::clone(&resolver));
    let provider = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "plugin/acme/model".into(),
            effort: None,
        },
    )
    .expect("the sidecar declares the ref");

    let mut interrupted = provider
        .stream(&request())
        .await
        .expect("the sidecar opens");
    let stream_id = client.last_open().stream_id;
    resolver.route_chunk(&chunk_params(
        &stream_id,
        1,
        error_chunk(ProviderErrorCode::ProviderInterrupted, "key sk-live-abc123"),
    ));
    resolver.route_end(&StreamEndParams {
        stream_id: stream_id.clone(),
        last_seq: 1,
        error: String::new(),
        interrupted: false,
    });
    let failure = next_chunk(&mut interrupted)
        .await
        .expect("the terminal")
        .expect_err("interrupted");
    assert!(failure.is_stream_interrupted(), "{failure:?}");
    let rendered = failure.to_string();
    assert!(!rendered.contains("sk-live-abc123"), "{rendered}");

    let mut failed = provider
        .stream(&request())
        .await
        .expect("the sidecar opens");
    let stream_id = client.last_open().stream_id;
    resolver.route_chunk(&chunk_params(
        &stream_id,
        1,
        error_chunk(ProviderErrorCode::ProviderFailed, "model unavailable"),
    ));
    resolver.route_end(&StreamEndParams {
        stream_id,
        last_seq: 1,
        error: String::new(),
        interrupted: false,
    });
    let failure = next_chunk(&mut failed)
        .await
        .expect("the terminal")
        .expect_err("failed");
    assert!(!failure.is_stream_interrupted(), "{failure:?}");
    match failure {
        ProviderError::StreamPayload { code, .. } => assert_eq!(code, "provider_failed"),
        other => panic!("unexpected failure {other:?}"),
    }
}

#[tokio::test]
async fn open_failures_keep_their_typed_classes() {
    let client = TestClient::new("acme");
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(Arc::clone(&resolver));
    let provider = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "plugin/acme/model".into(),
            effort: None,
        },
    )
    .expect("the sidecar declares the ref");

    client.crashed.store(true, Ordering::SeqCst);
    let failure = provider
        .stream(&request())
        .await
        .err()
        .expect("crashed sidecar");
    assert!(failure.is_stream_interrupted(), "{failure:?}");
    assert!(
        failure
            .to_string()
            .contains("extension sidecar acme crashed"),
        "{failure}"
    );

    client.crashed.store(false, Ordering::SeqCst);
    client.accepted.store(false, Ordering::SeqCst);
    let failure = provider
        .stream(&request())
        .await
        .err()
        .expect("declined stream");
    assert!(!failure.is_stream_interrupted(), "{failure:?}");
    match failure {
        ProviderError::StreamPayload {
            provider,
            code,
            message,
            ..
        } => {
            assert_eq!(provider, "acme");
            assert_eq!(code, "provider_failed");
            assert!(message.contains("declined provider stream"), "{message}");
        }
        other => panic!("unexpected failure {other:?}"),
    }
}

#[test]
fn unknown_wire_fields_stay_rejected_at_the_boundary() {
    assert!(
        serde_json::from_str::<StreamChunkParams>(
            r#"{"streamId":"s","seq":1,"chunk":{"type":"text"},"bogus":1}"#
        )
        .is_err()
    );
    assert!(
        serde_json::from_str::<ProviderDescriptor>(r#"{"ref":"plugin/acme/model","bogus":1}"#)
            .is_err()
    );
    assert!(
        serde_json::from_str::<ProviderRequest>(
            r#"{"messages":[],"tools":[],"maxTokens":0,"bogus":1}"#
        )
        .is_err()
    );
}

#[test]
fn base_refs_delegate_to_the_host_resolver_when_one_is_wired() {
    struct HostResolver;
    impl PortResolver for HostResolver {
        fn catalog(&self) -> Vec<Descriptor> {
            Vec::new()
        }
        fn resolve(&self, _: &Selection) -> Result<Box<dyn Provider>, ProviderError> {
            Err(ProviderError::Config {
                message: "host resolver owns base refs".into(),
            })
        }
    }

    let client = TestClient::new("acme");
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(resolver).with_base(Arc::new(HostResolver));
    let error = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "base/model".into(),
            effort: None,
        },
    )
    .err()
    .expect("the host resolver answers");
    assert!(
        error.to_string().contains("host resolver owns base refs"),
        "{error}"
    );
}

#[tokio::test]
async fn a_typed_connection_failure_keeps_its_frozen_reason() {
    use reasonix_ext::sidecar::client::ClientError as SidecarError;

    let client = TestClient::new("acme");
    client.fail_open_with(|| {
        Box::new(SidecarError::Unavailable {
            reason: ErrorReason::ProviderInterrupted,
            detail: "sidecar died".into(),
        })
    });
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(resolver);
    let provider = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "plugin/acme/model".into(),
            effort: None,
        },
    )
    .expect("the sidecar declares the ref");

    let failure = provider
        .stream(&request())
        .await
        .err()
        .expect("open failed");
    assert!(failure.is_stream_interrupted(), "{failure:?}");
    assert!(failure.to_string().contains("sidecar died"), "{failure}");

    client.fail_open_with(|| {
        Box::new(SidecarError::Protocol {
            reason: ErrorReason::InvalidParams,
            detail: "bad params".into(),
        })
    });
    let failure = provider
        .stream(&request())
        .await
        .err()
        .expect("open failed");
    assert!(!failure.is_stream_interrupted(), "{failure:?}");
    match failure {
        ProviderError::StreamPayload { code, message, .. } => {
            assert_eq!(code, "invalid_params");
            assert!(message.contains("bad params"), "{message}");
        }
        other => panic!("unexpected failure {other:?}"),
    }
}

#[tokio::test]
async fn dropping_an_unfinished_stream_cancels_it_on_the_sidecar() {
    let client = TestClient::new("acme");
    let resolver = resolver_with(Arc::clone(&client));
    let providers = ExtensionProviders::new(resolver);
    let provider = PortResolver::resolve(
        &providers,
        &Selection {
            reference: "plugin/acme/model".into(),
            effort: None,
        },
    )
    .expect("the sidecar declares the ref");

    let stream = provider
        .stream(&request())
        .await
        .expect("the sidecar opens");
    let stream_id = client.last_open().stream_id;
    drop(stream);
    assert_eq!(
        client.cancelled.lock().expect("cancel mutex").as_slice(),
        std::slice::from_ref(&stream_id),
        "a caller cancellation reaches the owning sidecar"
    );
}

#[test]
fn the_tool_call_wire_shape_carries_the_provider_identity() {
    let requested = request();
    let wire = reasonix_ext::providerconv::request_to_protocol(&requested).expect("converts");
    assert_eq!(wire.messages[0].tool_calls.len(), 0);
    assert_eq!(wire.tools[0].name, "bash");

    let call = ToolCall {
        id: "c1".into(),
        name: "bash".into(),
        arguments: "{}".into(),
        ..ToolCall::default()
    };
    let calls = reasonix_ext::providerconv::tool_calls_to_protocol(&[call]);
    assert_eq!(calls[0].id, "c1");
}
