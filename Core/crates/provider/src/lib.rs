//! Model provider adapters.
//!
//! Parity target: `reference/.../internal/model/openai` — the
//! OpenAI-compatible `/chat/completions` client: request encoding (byte-exact
//! per vendor dialect), SSE stream decoding, usage normalization, and typed
//! error classification. TLS is rustls only (AGENTS.md 3.3).
//! Contents land slice by slice (see `docs/parity/LEDGER.md`).

#![forbid(unsafe_code)]

pub mod client;
pub mod completion;
pub mod config;
pub mod diagnose;
pub mod effort;
pub mod error;
pub mod port;
pub mod proxy;
pub mod request;
pub mod stream;
pub mod think;
pub mod tls;
pub mod transport;
pub mod usage;
pub mod vendor;
pub mod web;
pub mod wire;

pub use client::{ChunkStream, Client};
pub use completion::{CompletionResponse, decode_completion};
pub use config::{ClientConfig, DEFAULT_STREAM_IDLE_TIMEOUT, MAX_IDLE_TIMEOUT_SECONDS};
pub use diagnose::{
    DiagnoseReport, Diagnosis, LAYER_DEADLINE, Probe, ProbeAdviceCode, ProbeClock, ProbeCode,
    ProbeFailure, ProbeParam, ProbePath, ProbeRequest, ProbeStep, ProxyDecision, SystemClock,
    SystemPath, Target, auth_status, diagnose, diagnose_network, diagnose_report,
};
pub use error::{
    ProviderError, STREAM_INTERRUPT_CONNECTION_RESET, STREAM_INTERRUPT_IDLE_TIMEOUT,
    STREAM_INTERRUPT_PREMATURE_EOF, STREAM_INTERRUPT_UPSTREAM_ERROR,
};
pub use port::{Descriptor, Provider, ProviderStream, Resolver, Selection};
pub use proxy::{Dialed, Dialer, Endpoint as ProxyEndpoint, Scheme as ProxyScheme};
pub use request::{ChatCompletionRequest, ToolSchema};
pub use stream::{Chunk, StreamDecoder};
pub use think::ThinkSplitter;
pub use tls::{TlsError, bundled_anchors, client_config, client_config_from, root_store};
pub use usage::{Usage, WireUsage};
pub use vendor::{
    deepseek_prefix_chat_url, deepseek_takes_images, is_deepseek, is_gemini, is_kimi, is_mimo,
    is_minimax, is_minimax_flash, is_ollama_cloud, is_openai, is_zhipu, match_vendor_host,
    resolve_chat_url,
};
