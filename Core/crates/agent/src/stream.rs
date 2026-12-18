//! One provider completion collected from the chunk stream (Go: `stream`
//! + `streamedTurn`).
//!
//! Deltas reach the sink live (reasoning, text, partial tool dispatches)
//! while the complete tool calls accumulate in index order. Keeping the
//! result together makes the missing-reasoning / retry paths explicit: a
//! failed attempt commits nothing until a clean replacement is available.

use std::time::Instant;

use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::tool::Tool as WireTool;
use reasonix_contract::provider::ToolCall;
use reasonix_provider::Usage;
use reasonix_provider::port::{ChunkType, ProviderStream};

use crate::cancel::CancelToken;
use crate::sink::{Sink, issuer, kind};

/// One sampled attempt (Go: `streamedTurn`).
#[derive(Debug, Default)]
pub struct StreamedTurn {
    pub text: String,
    pub reasoning: String,
    /// Host-measured stream duration in milliseconds (Go: `thoughtMs`).
    pub thought_ms: i64,
    pub calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
    /// Peak streaming tool-argument size (Go: `maxArgChars`).
    pub max_arg_chars: usize,
    /// Whether a tool call began before the stream stopped.
    pub partial_tool_started: bool,
    pub err: Option<reasonix_provider::ProviderError>,
}

/// Consumes one [`ProviderStream`] to its terminal, emitting live deltas
/// (Go: `streamWithFrozen`'s chunk loop minus the extension/hook machines).
/// A turn cancellation counts as a stream failure carrying the partial
/// output, exactly as Go returns `ctx.Err()` from the chunk loop.
pub async fn consume_stream(
    mut stream: Box<dyn ProviderStream>,
    sink: &dyn Sink,
    attempt_id: &str,
    cancel: Option<&CancelToken>,
) -> StreamedTurn {
    let begin = Instant::now();
    let mut out = StreamedTurn::default();
    // One loop, three terminals: clean end, typed provider failure, caller
    // cancellation. A cancelled select arm answers None like a clean end
    // does, so the token's flag — not the wake — says which one happened.
    let mut terminal: Result<(), reasonix_provider::ProviderError> = Ok(());
    loop {
        let chunk = if let Some(token) = cancel {
            tokio::select! {
                biased;
                _ = token.wait() => None,
                chunk = stream.next() => chunk,
            }
        } else {
            stream.next().await
        };
        match chunk {
            None => {
                if cancel.is_some_and(|t| t.is_cancelled()) {
                    terminal = Err(reasonix_provider::ProviderError::Cancelled);
                }
                break;
            }
            Some(Err(err)) => {
                terminal = Err(err);
                break;
            }
            Some(Ok(chunk)) => match chunk.r#type {
                ChunkType::Text => {
                    out.text.push_str(&chunk.text);
                    sink.emit(Event {
                        kind: kind::TEXT.to_owned(),
                        text: chunk.text,
                        ..Event::default()
                    });
                }
                ChunkType::Reasoning => {
                    out.reasoning.push_str(&chunk.text);
                    sink.emit(Event {
                        kind: kind::REASONING.to_owned(),
                        text: chunk.text,
                        ..Event::default()
                    });
                }
                ChunkType::ToolCallStart => {
                    out.partial_tool_started = true;
                    if let Some(call) = &chunk.tool_call {
                        sink.emit(Event {
                            kind: kind::TOOL_DISPATCH.to_owned(),
                            tool: Some(partial_dispatch(&call.id, &call.name, attempt_id, 0)),
                            ..Event::default()
                        });
                    }
                }
                ChunkType::ToolCallArgsDelta => {
                    out.partial_tool_started = true;
                    let arg_chars = chunk.arg_chars as usize;
                    if arg_chars > out.max_arg_chars {
                        out.max_arg_chars = arg_chars;
                    }
                    if let Some(call) = &chunk.tool_call {
                        sink.emit(Event {
                            kind: kind::TOOL_DISPATCH.to_owned(),
                            tool: Some(partial_dispatch(
                                &call.id, &call.name, attempt_id, arg_chars,
                            )),
                            ..Event::default()
                        });
                    }
                }
                ChunkType::ToolCall => {
                    out.partial_tool_started = true;
                    if let Some(call) = chunk.tool_call {
                        if call.arguments.len() > out.max_arg_chars {
                            out.max_arg_chars = call.arguments.len();
                        }
                        out.calls.push(call);
                    }
                }
                ChunkType::Usage => {
                    out.usage = chunk.usage;
                }
                ChunkType::Done => break,
                _ => {}
            },
        }
    }
    out.thought_ms = begin.elapsed().as_millis().clamp(1, i64::MAX as u128) as i64;
    out.err = terminal.err();
    out
}

/// The early dispatch card (Go: the `ChunkToolCallStart` /
/// `ChunkToolCallArgsDelta` emit): id, name, liveness — never args.
fn partial_dispatch(id: &str, name: &str, attempt_id: &str, arg_chars: usize) -> WireTool {
    WireTool {
        id: id.to_owned(),
        name: name.to_owned(),
        read_only: false,
        partial: true,
        arg_chars: arg_chars as i64,
        attempt_id: attempt_id.to_owned(),
        issuer: issuer::MODEL.to_owned(),
        ..WireTool::default()
    }
}

#[cfg(test)]
mod seam_tests {
    use super::*;
    use reasonix_provider::ChatCompletionRequest;
    use reasonix_provider::port::{Chunk, ChunkType, Provider, ProviderStream};
    use std::pin::Pin;
    use std::sync::Arc;

    struct FixedStream(std::vec::IntoIter<Chunk>);

    impl ProviderStream for FixedStream {
        fn next(
            &mut self,
        ) -> Pin<
            Box<
                dyn std::future::Future<
                        Output = Option<Result<Chunk, reasonix_provider::ProviderError>>,
                    > + Send
                    + '_,
            >,
        > {
            Box::pin(async { self.0.next().map(Ok) })
        }
    }

    struct FixedProvider;

    impl Provider for FixedProvider {
        fn name(&self) -> &str {
            "seam-double"
        }

        fn stream<'a>(
            &'a self,
            _req: &'a ChatCompletionRequest,
        ) -> Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<Box<dyn ProviderStream>, reasonix_provider::ProviderError>,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async {
                let stream: Box<dyn ProviderStream> = Box::new(FixedStream(
                    vec![
                        Chunk {
                            r#type: ChunkType::Text,
                            text: "hello ".to_owned(),
                            ..Chunk::default()
                        },
                        Chunk {
                            r#type: ChunkType::Text,
                            text: "port".to_owned(),
                            ..Chunk::default()
                        },
                        Chunk {
                            r#type: ChunkType::Done,
                            ..Chunk::default()
                        },
                    ]
                    .into_iter(),
                ));
                Ok(stream)
            })
        }
    }

    #[tokio::test]
    async fn the_run_loop_consumes_the_provider_port_trait_object() {
        let provider: Arc<dyn Provider> = Arc::new(FixedProvider);
        let stream = provider
            .stream(&ChatCompletionRequest::default())
            .await
            .expect("seam double opens");
        let out = consume_stream(stream, &crate::sink::Discard, "t1", None).await;
        assert_eq!(out.text, "hello port");
        assert!(out.err.is_none());
    }
}
