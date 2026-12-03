//! Port equivalence: the same canned SSE response drained through the concrete
//! [`reasonix_provider::Client`] and through an `Arc<dyn Provider>` returns the
//! same observable sequence (Go: `provider.Provider` / `provider.Stream`). The
//! assertion pins behavior parity, not the mere existence of the trait.

use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use reasonix_provider::config::{ClientConfig, build_client};
use reasonix_provider::error::ProviderError;
use reasonix_provider::port::{Chunk as HostChunk, ChunkType, Provider};
use reasonix_provider::stream::Chunk;
use reasonix_provider::{ChatCompletionRequest, Client};

/// HTTP/1.1 response with chunked transfer framing around the given frames.
fn chunked_sse(frames: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n",
    );
    for frame in frames {
        let line = format!("data: {frame}\n\n");
        out.extend_from_slice(format!("{:x}\r\n", line.len()).into_bytes().as_slice());
        out.extend_from_slice(line.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"0\r\n\r\n");
    out
}

/// HTTP/1.1 response with a fixed Content-Length body.
fn full(status: &str, content_type: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// One-shot HTTP server on 127.0.0.1; answers its single accepted connection.
async fn canned_server(response: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.expect("accept");
        let mut buf = vec![0u8; 65536];
        let _ = sock.read(&mut buf).await;
        sock.write_all(&response).await.ok();
        sock.shutdown().await.ok();
    });
    format!("http://{addr}")
}

fn client_for(base: &str) -> Client {
    let mut cfg = ClientConfig::new("relay", base, "m");
    cfg.api_key = "k".to_owned();
    build_client(&cfg).expect("build client")
}

fn req() -> ChatCompletionRequest {
    ChatCompletionRequest {
        messages: vec![reasonix_contract::provider::Message {
            role: reasonix_contract::provider::Role::USER,
            content: "hi".to_owned(),
            ..Default::default()
        }],
        ..ChatCompletionRequest::default()
    }
}

/// Observable summary of one chunk, side-channel agnostic.
#[derive(Debug, PartialEq, Clone)]
enum Summary {
    Text(String),
    Reasoning(String),
    ToolCallStart {
        id: String,
        name: String,
    },
    ToolCallArgsDelta {
        id: String,
        name: String,
        arg_chars: usize,
    },
    ToolCall {
        id: String,
        name: String,
    },
    Usage {
        prompt: i64,
    },
    Done,
}

fn concrete_summary(chunk: Chunk) -> Summary {
    match chunk {
        Chunk::Text(text) => Summary::Text(text),
        Chunk::Reasoning(text) => Summary::Reasoning(text),
        Chunk::ToolCallStart { id, name } => Summary::ToolCallStart { id, name },
        Chunk::ToolCallArgsDelta {
            id,
            name,
            arg_chars,
        } => Summary::ToolCallArgsDelta {
            id,
            name,
            arg_chars,
        },
        Chunk::ToolCall(tool_call) => Summary::ToolCall {
            id: tool_call.id,
            name: tool_call.name,
        },
        Chunk::Usage(usage) => Summary::Usage {
            prompt: usage.prompt_tokens,
        },
        Chunk::Done => Summary::Done,
    }
}

fn host_summary(chunk: HostChunk) -> Summary {
    match chunk.r#type {
        ChunkType::Text => Summary::Text(chunk.text),
        ChunkType::Reasoning => Summary::Reasoning(chunk.text),
        ChunkType::ToolCallStart => {
            let tc = chunk.tool_call.expect("start carries id+name");
            Summary::ToolCallStart {
                id: tc.id,
                name: tc.name,
            }
        }
        ChunkType::ToolCallArgsDelta => {
            let tc = chunk.tool_call.expect("delta carries id+name");
            Summary::ToolCallArgsDelta {
                id: tc.id,
                name: tc.name,
                arg_chars: chunk.arg_chars as usize,
            }
        }
        ChunkType::ToolCall => {
            let tc = chunk.tool_call.expect("complete call");
            Summary::ToolCall {
                id: tc.id,
                name: tc.name,
            }
        }
        ChunkType::Usage => Summary::Usage {
            prompt: chunk
                .usage
                .expect("usage chunk carries usage")
                .prompt_tokens,
        },
        ChunkType::Done => Summary::Done,
        other => panic!("unexpected host chunk kind: {other:?}"),
    }
}

fn canned_frames() -> Vec<&'static str> {
    vec![
        r#"{"choices":[{"delta":{"reasoning_content":"think"}}]}"#,
        r#"{"choices":[{"delta":{"content":"hi there"}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"lookup","arguments":"{\"q\":"}}]}}]}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a\"}"}}]}}]}"#,
        r#"{"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}"#,
        "[DONE]",
    ]
}

#[tokio::test]
async fn port_stream_matches_concrete_client_sequence() {
    let response = chunked_sse(&canned_frames());
    let base_a = canned_server(response.clone()).await;
    let base_b = canned_server(response).await;

    let concrete = client_for(&base_a);
    let provider: Arc<dyn Provider> = Arc::new(client_for(&base_b));

    assert_eq!(concrete.name(), provider.name());

    let mut concrete_stream = concrete.stream(&req()).await.expect("concrete stream");
    let mut port_stream = provider.stream(&req()).await.expect("port stream");

    let mut concrete_seq = Vec::new();
    while let Some(item) = concrete_stream.next().await {
        concrete_seq.push(concrete_summary(item.expect("no concrete error")));
    }

    let mut port_seq = Vec::new();
    while let Some(item) = port_stream.next().await {
        port_seq.push(host_summary(item.expect("no port error")));
    }

    assert_eq!(port_seq, concrete_seq, "port and concrete streams diverged");
}

#[tokio::test]
async fn port_stream_matches_concrete_client_error() {
    let response = full(
        "402 Payment Required",
        "application/json",
        r#"{"error":"Insufficient Balance"}"#,
    );
    let base_a = canned_server(response.clone()).await;
    let base_b = canned_server(response).await;

    let concrete = client_for(&base_a);
    let provider: Arc<dyn Provider> = Arc::new(client_for(&base_b));

    let concrete_err = concrete.stream(&req()).await.expect_err("concrete 402");
    let port_err = match provider.stream(&req()).await {
        Err(err) => err,
        Ok(_) => panic!("port 402 must fail"),
    };

    match (&concrete_err, &port_err) {
        (
            ProviderError::Api {
                status: ca,
                body: cb,
                ..
            },
            ProviderError::Api {
                status: pa,
                body: pb,
                ..
            },
        ) => {
            assert_eq!(ca, pa);
            assert_eq!(cb, pb);
        }
        other => panic!("both sides must surface the same Api error: {other:?}"),
    }
}
