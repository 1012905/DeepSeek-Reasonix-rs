//! The bounded no-tool model call (Go `internal/model/boundedllm`): one
//! independent host reviewer request, deliberately isolated from the main
//! conversation — no tools, no session history, a single temperature-0 request
//! with hard time/output budgets, and usage attributed to the caller's own
//! source. The caller parses its own contract out of the raw answer.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use reasonix_contract::eventwire::vocab::usage_source;
use reasonix_contract::pricing::RateCard;
use reasonix_contract::provider::{Message, Role};
use reasonix_provider::request::ChatCompletionRequest;
use reasonix_provider::usage::Usage;
use reasonix_provider::{Provider, ProviderError};

use crate::commitmsg::{
    DraftModel, DraftRequest, DraftStop, Generator, MAX_SYSTEM_BYTES, MAX_TOTAL_BYTES,
};
use crate::sink::Sink;
use crate::usage::emit_turn_usage;

// Go boundedllm defaults; each zero in the config means the default, and
// every cap fails closed rather than mid-clipping the request or the answer.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_TOKENS: i64 = 256;
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 4 * 1024;
pub const DEFAULT_MAX_SYSTEM_BYTES: usize = 2 * 1024;
pub const DEFAULT_MAX_TOTAL_BYTES: usize = 8 * 1024;

/// Why a bounded call produced nothing. The variant is the identity a caller
/// branches on (Go's error strings).
#[derive(Debug)]
pub enum BoundedFailure {
    /// The fixed policy outgrew its cap.
    SystemOverCap { limit: usize },
    /// Policy plus evidence outgrew the total cap; the request is refused,
    /// never trimmed to fit.
    RequestOverCap { limit: usize },
    /// The stream would not start.
    Start(Box<ProviderError>),
    /// The stream carried its own failure.
    Stream(Box<ProviderError>),
    /// A stream error chunk named no cause.
    StreamFailed,
    /// The output outgrew its cap mid-stream; the request is aborted.
    OutputOverCap { limit: usize },
    /// Reasoning accepted as the answer outgrew the output cap.
    ReasoningOverCap { limit: usize },
    /// The whole-call bound expired.
    Deadline,
}

impl fmt::Display for BoundedFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BoundedFailure::SystemOverCap { limit } => {
                write!(f, "bounded call system policy exceeds {limit} bytes")
            }
            BoundedFailure::RequestOverCap { limit } => {
                write!(f, "bounded call request exceeds {limit} bytes")
            }
            BoundedFailure::Start(err) => write!(f, "bounded call failed to start: {err}"),
            BoundedFailure::Stream(err) => write!(f, "bounded call stream failed: {err}"),
            BoundedFailure::StreamFailed => f.write_str("bounded call stream error"),
            BoundedFailure::OutputOverCap { limit } => {
                write!(f, "bounded call output exceeded {limit} bytes")
            }
            BoundedFailure::ReasoningOverCap { limit } => {
                write!(f, "bounded call reasoning exceeded {limit} bytes")
            }
            BoundedFailure::Deadline => f.write_str("bounded call ran past its bound"),
        }
    }
}

impl std::error::Error for BoundedFailure {}

/// One bounded call's policy and accounting hooks (Go `boundedllm.Config`).
pub struct Config {
    /// The model endpoint.
    pub provider: Arc<dyn Provider>,
    /// The canonical `provider/model` label on the emitted usage event.
    pub model_ref: String,
    /// Receives the billable usage event; `None` disables emission.
    pub sink: Option<Arc<dyn Sink>>,
    /// Labels the emitted usage; empty means no usage event (Go `UsageSource`).
    pub usage_source: String,
    /// The rate card the usage event prices with (Go `Pricing`).
    pub pricing: Option<RateCard>,
    /// Bounds the whole call; zero is [`DEFAULT_TIMEOUT`].
    pub timeout: Duration,
    /// Caps the completion; zero (or negative) is [`DEFAULT_MAX_TOKENS`].
    pub max_tokens: i64,
    /// Aborts the stream once the output exceeds it; zero is
    /// [`DEFAULT_MAX_OUTPUT_BYTES`].
    pub max_output_bytes: usize,
    /// Hard cap on the fixed system policy; zero is [`DEFAULT_MAX_SYSTEM_BYTES`].
    pub max_system_bytes: usize,
    /// Hard cap on system plus evidence; zero is [`DEFAULT_MAX_TOTAL_BYTES`].
    pub max_total_bytes: usize,
    /// Returns the reasoning stream when the visible answer is empty; only for
    /// callers whose contract extracts its answer from structure.
    pub reasoning_answer: bool,
}

/// Runs one bounded no-tool request: system policy plus a single user evidence
/// message, temperature 0, capped completion, streamed output collected up to
/// the output cap (Go `boundedllm.Call`).
pub async fn call(cfg: &Config, system: &str, evidence: &str) -> Result<String, BoundedFailure> {
    let timeout = if cfg.timeout.is_zero() {
        DEFAULT_TIMEOUT
    } else {
        cfg.timeout
    };
    let max_tokens = if cfg.max_tokens <= 0 {
        DEFAULT_MAX_TOKENS
    } else {
        cfg.max_tokens
    };
    let max_output_bytes = non_zero(cfg.max_output_bytes, DEFAULT_MAX_OUTPUT_BYTES);
    let max_system_bytes = non_zero(cfg.max_system_bytes, DEFAULT_MAX_SYSTEM_BYTES);
    let max_total_bytes = non_zero(cfg.max_total_bytes, DEFAULT_MAX_TOTAL_BYTES);
    if system.len() > max_system_bytes {
        return Err(BoundedFailure::SystemOverCap {
            limit: max_system_bytes,
        });
    }
    if system.len() + evidence.len() > max_total_bytes {
        return Err(BoundedFailure::RequestOverCap {
            limit: max_total_bytes,
        });
    }
    let request = ChatCompletionRequest {
        messages: vec![
            Message {
                role: Role::SYSTEM,
                content: system.to_owned(),
                ..Message::default()
            },
            Message {
                role: Role::USER,
                content: evidence.to_owned(),
                ..Message::default()
            },
        ],
        tools: Vec::new(),
        temperature: Some(0.0),
        max_tokens,
        effort_override: String::new(),
    };
    let deadline = tokio::time::Instant::now() + timeout;
    let mut usage: Option<Usage> = None;
    let outcome = drain(cfg, &request, deadline, max_output_bytes, &mut usage).await;
    // The bill runs whatever the answer says: a call that cost tokens and
    // returned nothing is still on it (Go's deferred emit).
    if let (Some(sink), false) = (&cfg.sink, cfg.usage_source.is_empty())
        && let Some(usage) = usage.as_ref()
    {
        emit_turn_usage(
            sink.as_ref(),
            usage,
            &cfg.model_ref,
            &cfg.usage_source,
            cfg.pricing,
        );
    }
    outcome
}

/// Drains one completion against the bound, keeping whatever usage arrived so
/// the emit above still sees it on a failed answer.
async fn drain(
    cfg: &Config,
    request: &ChatCompletionRequest,
    deadline: tokio::time::Instant,
    max_output_bytes: usize,
    usage: &mut Option<Usage>,
) -> Result<String, BoundedFailure> {
    let mut stream = tokio::select! {
        _ = tokio::time::sleep_until(deadline) => return Err(BoundedFailure::Deadline),
        started = cfg.provider.stream(request) => started.map_err(Box::new).map_err(BoundedFailure::Start)?,
    };
    let mut text = String::new();
    let mut reasoning = ReasoningAnswer::new(cfg.reasoning_answer, max_output_bytes);
    loop {
        let item = tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return Err(BoundedFailure::Deadline),
            item = stream.next() => item,
        };
        let Some(chunk) = item else { break };
        let chunk = chunk.map_err(Box::new).map_err(BoundedFailure::Stream)?;
        match chunk.r#type {
            reasonix_provider::port::ChunkType::Text => {
                text.push_str(&chunk.text);
                if text.len() > max_output_bytes {
                    // Dropping the stream aborts the request the port owns,
                    // which is Go's cancel() on the way out.
                    return Err(BoundedFailure::OutputOverCap {
                        limit: max_output_bytes,
                    });
                }
            }
            reasonix_provider::port::ChunkType::Reasoning => reasoning.add(&chunk.text),
            reasonix_provider::port::ChunkType::Usage => *usage = chunk.usage,
            reasonix_provider::port::ChunkType::Error => {
                return Err(match chunk.error {
                    Some(err) => BoundedFailure::Stream(Box::new(err)),
                    None => BoundedFailure::StreamFailed,
                });
            }
            _ => {}
        }
    }
    // A stream that ended after the bound with nothing collected is a cut, not
    // an empty answer (Go's live-context arm).
    if text.is_empty() && tokio::time::Instant::now() >= deadline {
        return Err(BoundedFailure::Deadline);
    }
    if text.is_empty() {
        return reasoning.answer(usage.as_ref());
    }
    Ok(text)
}

fn non_zero(value: usize, default: usize) -> usize {
    if value == 0 { default } else { value }
}

/// Holds the reasoning stream of a caller that accepts it as the answer. It is
/// charged against the output budget only when it becomes one, so a model that
/// reasons at length before writing content is not refused (Go
/// `reasoningAnswer`).
struct ReasoningAnswer {
    keep: bool,
    limit: usize,
    text: String,
    overflow: bool,
}

impl ReasoningAnswer {
    fn new(keep: bool, limit: usize) -> Self {
        Self {
            keep,
            limit,
            text: String::new(),
            overflow: false,
        }
    }

    fn add(&mut self, s: &str) {
        if !self.keep || self.overflow {
            return;
        }
        self.text.push_str(s);
        if self.text.len() > self.limit {
            self.overflow = true;
            self.text.clear();
        }
    }

    /// The reasoning is the answer only on a clean stop: a truncated stream's
    /// reasoning is unfinished thought, not an answer (Go `answer`).
    fn answer(self, usage: Option<&Usage>) -> Result<String, BoundedFailure> {
        let clean_stop = usage.is_some_and(|usage| usage.finish_reason == "stop");
        if !self.keep || !clean_stop {
            return Ok(String::new());
        }
        if self.overflow {
            return Err(BoundedFailure::ReasoningOverCap { limit: self.limit });
        }
        Ok(self.text)
    }
}

/// The model side of the commit drafter (Go `commitmsg.New` over
/// `boundedllm.Call`): one bounded call per draft, usage billed to
/// `commit-message` on the session's own sink.
pub struct BoundedModel {
    provider: Arc<dyn Provider>,
    pricing: Option<RateCard>,
    model_ref: String,
    sink: Option<Arc<dyn Sink>>,
}

impl BoundedModel {
    pub fn new(
        provider: Arc<dyn Provider>,
        pricing: Option<RateCard>,
        model_ref: &str,
        sink: Option<Arc<dyn Sink>>,
    ) -> Self {
        Self {
            provider,
            pricing,
            model_ref: model_ref.to_owned(),
            sink,
        }
    }
}

impl DraftModel for BoundedModel {
    fn complete<'a>(
        &'a self,
        request: &'a DraftRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, DraftStop>> + Send + 'a>>
    {
        Box::pin(async move {
            // The drafter owns the window: an already-spent bound is a timeout
            // without a call, and what is left is the bound the call gets.
            let remaining = request
                .deadline
                .checked_duration_since(std::time::Instant::now());
            let Some(remaining) = remaining.filter(|left| !left.is_zero()) else {
                return Err(DraftStop::Deadline);
            };
            let config = Config {
                provider: self.provider.clone(),
                model_ref: self.model_ref.clone(),
                sink: self.sink.clone(),
                usage_source: usage_source::COMMIT_MESSAGE.to_owned(),
                pricing: self.pricing,
                timeout: remaining,
                max_tokens: i64::from(request.max_tokens),
                max_output_bytes: request.max_output_bytes,
                max_system_bytes: MAX_SYSTEM_BYTES,
                max_total_bytes: MAX_TOTAL_BYTES,
                reasoning_answer: false,
            };
            match call(&config, &request.system, &request.user).await {
                Ok(text) => Ok(text),
                Err(BoundedFailure::Deadline) => Err(DraftStop::Deadline),
                Err(_) => Err(DraftStop::Failed),
            }
        })
    }
}

/// The drafter a runtime opens with (Go `side_models.go` `commitMessenger`):
/// the session's own provider and sink write the proposal through one bounded
/// call.
pub fn commit_drafter(
    provider: Arc<dyn Provider>,
    pricing: Option<RateCard>,
    model_ref: &str,
    sink: Arc<dyn Sink>,
) -> Arc<dyn crate::commitmsg::CommitDrafter> {
    let model: Arc<dyn DraftModel> =
        Arc::new(BoundedModel::new(provider, pricing, model_ref, Some(sink)));
    Arc::new(Generator::new(Some(model)))
}
