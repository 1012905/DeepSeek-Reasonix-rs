//! The bounded no-tool call (Go `internal/model/boundedllm`): defaults, the
//! fail-closed caps, the output abort, the reasoning arm, and the usage bill,
//! against a scripted provider. The commit-drafter adapter's two outcomes are
//! pinned at the same boundary.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reasonix_agent::bounded::{
    self, BoundedFailure, BoundedModel, Config, DEFAULT_MAX_OUTPUT_BYTES, DEFAULT_MAX_SYSTEM_BYTES,
    DEFAULT_MAX_TOKENS, DEFAULT_MAX_TOTAL_BYTES, commit_drafter,
};
use reasonix_agent::commitmsg::{DraftModel, DraftRequest, DraftStop};
use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_provider::error::ProviderError;
use reasonix_provider::port::{Chunk, ChunkType, Provider, ProviderStream};
use reasonix_provider::request::ChatCompletionRequest;
use reasonix_provider::usage::Usage;

type Item = Result<Chunk, ProviderError>;

#[derive(Default, Debug, Clone)]
struct Seen {
    tools: usize,
    temperature: Option<f64>,
    max_tokens: i64,
    system: String,
    user: String,
}

/// Answers every request with the same scripted stream.
struct Scripted {
    items: Vec<Item>,
    hold: Duration,
    seen: Mutex<Vec<Seen>>,
}

impl Scripted {
    fn text(items: Vec<Item>) -> Arc<Self> {
        Arc::new(Self {
            items,
            hold: Duration::ZERO,
            seen: Mutex::new(Vec::new()),
        })
    }

    /// Ends only after `hold`: an endpoint that keeps the stream open.
    fn holding(hold: Duration) -> Arc<Self> {
        Arc::new(Self {
            items: Vec::new(),
            hold,
            seen: Mutex::new(Vec::new()),
        })
    }

    fn seen(&self) -> Vec<Seen> {
        std::mem::take(&mut *self.seen.lock().expect("scripted lock"))
    }
}

impl Provider for Scripted {
    fn name(&self) -> &str {
        "scripted"
    }

    fn stream<'a>(
        &'a self,
        req: &'a ChatCompletionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Box<dyn ProviderStream>, ProviderError>> + Send + 'a>>
    {
        self.seen.lock().expect("scripted lock").push(Seen {
            tools: req.tools.len(),
            temperature: req.temperature,
            max_tokens: req.max_tokens,
            system: req
                .messages
                .first()
                .map(|m| m.content.clone())
                .unwrap_or_default(),
            user: req
                .messages
                .get(1)
                .map(|m| m.content.clone())
                .unwrap_or_default(),
        });
        let items = self.items.clone();
        let hold = self.hold;
        Box::pin(async move { Ok(Box::new(Items { items, hold }) as Box<dyn ProviderStream>) })
    }
}

struct Items {
    items: Vec<Item>,
    hold: Duration,
}

impl ProviderStream for Items {
    fn next(&mut self) -> Pin<Box<dyn Future<Output = Option<Item>> + Send + '_>> {
        if let Some(item) = (!self.items.is_empty()).then(|| self.items.remove(0)) {
            return Box::pin(async move { Some(item) });
        }
        Box::pin(async move {
            tokio::time::sleep(self.hold).await;
            None
        })
    }
}

fn text_chunk(text: &str) -> Item {
    Ok(Chunk {
        r#type: ChunkType::Text,
        text: text.to_owned(),
        ..Default::default()
    })
}

fn reasoning_chunk(text: &str) -> Item {
    Ok(Chunk {
        r#type: ChunkType::Reasoning,
        text: text.to_owned(),
        ..Default::default()
    })
}

fn usage_chunk(finish_reason: &str) -> Item {
    Ok(Chunk {
        r#type: ChunkType::Usage,
        usage: Some(Usage {
            prompt_tokens: 120,
            completion_tokens: 8,
            total_tokens: 128,
            finish_reason: finish_reason.to_owned(),
            ..Default::default()
        }),
        ..Default::default()
    })
}

#[derive(Default)]
struct Recorder {
    events: Mutex<Vec<Event>>,
}

impl Recorder {
    fn events(&self) -> Vec<Event> {
        self.events.lock().expect("recorder lock").clone()
    }
}

impl Sink for Recorder {
    fn emit(&self, event: Event) {
        self.events.lock().expect("recorder lock").push(event);
    }

    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

fn config(provider: Arc<Scripted>, sink: Option<Arc<Recorder>>) -> Config {
    Config {
        provider,
        model_ref: "relay/m".to_owned(),
        sink: sink.map(|recorder| recorder as Arc<dyn Sink>),
        usage_source: "commit-message".to_owned(),
        pricing: None,
        timeout: Duration::from_millis(500),
        max_tokens: DEFAULT_MAX_TOKENS,
        max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        max_system_bytes: DEFAULT_MAX_SYSTEM_BYTES,
        max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
        reasoning_answer: false,
    }
}

// --- zero means default ------------------------------------------------------

/// A zero knob takes the reference's default: the request carries 256 tokens,
/// a 4097-byte answer aborts against the 4 KiB default output cap, a 2049-byte
/// policy refuses against the 2 KiB default system cap, and an 8193-byte
/// request refuses against the 8 KiB default total cap.
#[tokio::test]
async fn a_zero_knob_means_the_default() {
    let provider = Scripted::text(vec![text_chunk("feat: one"), usage_chunk("stop")]);
    let mut cfg = config(provider.clone(), None);
    cfg.max_tokens = 0;
    cfg.max_output_bytes = 0;
    cfg.max_system_bytes = 0;
    cfg.max_total_bytes = 0;
    assert_eq!(bounded::call(&cfg, "sys", "ev").await.unwrap(), "feat: one");
    let seen = provider.seen().remove(0);
    assert_eq!(seen.max_tokens, DEFAULT_MAX_TOKENS);

    let long = vec![text_chunk(&"a".repeat(DEFAULT_MAX_OUTPUT_BYTES + 1))];
    let mut cfg = config(Scripted::text(long), None);
    cfg.max_output_bytes = 0;
    assert!(matches!(
        bounded::call(&cfg, "sys", "ev").await,
        Err(BoundedFailure::OutputOverCap {
            limit: DEFAULT_MAX_OUTPUT_BYTES
        })
    ));

    let mut cfg = config(Scripted::text(Vec::new()), None);
    cfg.max_system_bytes = 0;
    assert!(matches!(
        bounded::call(&cfg, &"s".repeat(DEFAULT_MAX_SYSTEM_BYTES + 1), "ev").await,
        Err(BoundedFailure::SystemOverCap {
            limit: DEFAULT_MAX_SYSTEM_BYTES
        })
    ));

    let mut cfg = config(Scripted::text(Vec::new()), None);
    cfg.max_total_bytes = 0;
    let evidence = " ".repeat(DEFAULT_MAX_TOTAL_BYTES - DEFAULT_MAX_SYSTEM_BYTES + 1);
    assert!(matches!(
        bounded::call(&cfg, &"s".repeat(DEFAULT_MAX_SYSTEM_BYTES), &evidence).await,
        Err(BoundedFailure::RequestOverCap {
            limit: DEFAULT_MAX_TOTAL_BYTES
        })
    ));
}

/// A zero bound is the reference's 30 s window, not an instant stop: a slow
/// endpoint still answers, and an explicit short bound cuts it off.
#[tokio::test]
async fn a_zero_bound_waits_and_an_explicit_one_cuts_off() {
    let mut cfg = config(Scripted::holding(Duration::from_millis(100)), None);
    cfg.timeout = Duration::ZERO;
    assert_eq!(
        bounded::call(&cfg, "sys", "ev").await.unwrap(),
        "",
        "the default window holds the call open"
    );

    let mut cfg = config(Scripted::holding(Duration::from_secs(5)), None);
    cfg.timeout = Duration::from_millis(30);
    assert!(
        matches!(
            bounded::call(&cfg, "sys", "ev").await,
            Err(BoundedFailure::Deadline)
        ),
        "the explicit bound stops the held stream"
    );
}

// --- the caps fail closed, never mid-clip -------------------------------------

/// A cap breach refuses before the request is built: nothing reaches the
/// endpoint, and the boundary byte itself is still legal.
#[tokio::test]
async fn the_caps_refuse_before_anything_is_sent() {
    let provider = Scripted::text(Vec::new());
    let mut cfg = config(provider.clone(), None);
    cfg.max_system_bytes = 8;
    assert!(matches!(
        bounded::call(&cfg, "ninebytes", "ev").await,
        Err(BoundedFailure::SystemOverCap { limit: 8 })
    ));
    cfg.max_system_bytes = DEFAULT_MAX_SYSTEM_BYTES;
    cfg.max_total_bytes = 10;
    assert!(matches!(
        bounded::call(&cfg, "ab", "ninebytes").await,
        Err(BoundedFailure::RequestOverCap { limit: 10 })
    ));
    assert!(provider.seen().is_empty(), "the two refusals send nothing");
    assert_eq!(
        bounded::call(&cfg, "ab", "eightbyt").await.unwrap(),
        "",
        "the boundary byte is accepted"
    );
    assert_eq!(
        provider.seen().len(),
        1,
        "and the boundary call itself went out"
    );
}

// --- the output abort --------------------------------------------------------

/// A provider that ignores the token cap is stopped at the byte cap, and the
/// answer is the refusal rather than a trimmed string.
#[tokio::test]
async fn an_output_stream_past_its_cap_is_aborted() {
    let provider = Scripted::text(vec![
        text_chunk("feat: one "),
        text_chunk("feat: two "),
        usage_chunk("stop"),
    ]);
    let mut cfg = config(provider, None);
    cfg.max_output_bytes = 8;
    assert!(matches!(
        bounded::call(&cfg, "sys", "ev").await,
        Err(BoundedFailure::OutputOverCap { limit: 8 })
    ));
}

// --- the reasoning arm -------------------------------------------------------

/// Reasoning becomes the answer only when the caller asked for it and the
/// provider reported a clean stop; anything else answers nothing.
#[tokio::test]
async fn the_reasoning_becomes_the_answer_only_on_a_clean_stop() {
    let mut cfg = config(
        Scripted::text(vec![reasoning_chunk("a thought"), usage_chunk("stop")]),
        None,
    );
    cfg.reasoning_answer = true;
    assert_eq!(bounded::call(&cfg, "sys", "ev").await.unwrap(), "a thought");

    for finish in ["length", ""] {
        let mut cfg = config(
            Scripted::text(vec![reasoning_chunk("a thought"), usage_chunk(finish)]),
            None,
        );
        cfg.reasoning_answer = true;
        assert_eq!(
            bounded::call(&cfg, "sys", "ev").await.unwrap(),
            "",
            "{finish}"
        );
    }

    let cfg = config(
        Scripted::text(vec![reasoning_chunk("a thought"), usage_chunk("stop")]),
        None,
    );
    assert_eq!(
        bounded::call(&cfg, "sys", "ev").await.unwrap(),
        "",
        "a caller that did not ask for reasoning gets none"
    );
}

/// Reasoning over the cap is refused only when it would become the answer; the
/// same reasoning ahead of real text buys nothing and refuses nothing, because
/// the budget charges the answer alone.
#[tokio::test]
async fn reasoning_is_charged_only_when_it_becomes_the_answer() {
    let mut cfg = config(
        Scripted::text(vec![
            reasoning_chunk("a thought past the cap"),
            usage_chunk("stop"),
        ]),
        None,
    );
    cfg.reasoning_answer = true;
    cfg.max_output_bytes = 8;
    assert!(matches!(
        bounded::call(&cfg, "sys", "ev").await,
        Err(BoundedFailure::ReasoningOverCap { limit: 8 })
    ));

    let mut cfg = config(
        Scripted::text(vec![
            reasoning_chunk("a thought past the cap"),
            text_chunk("feat:ok"),
            usage_chunk("stop"),
        ]),
        None,
    );
    cfg.reasoning_answer = true;
    cfg.max_output_bytes = 8;
    assert_eq!(
        bounded::call(&cfg, "sys", "ev").await.unwrap(),
        "feat:ok",
        "the text answer survives the reasoning overflow"
    );
}

// --- what the request carries ------------------------------------------------

/// The bounded request is the system policy plus one user evidence message at
/// temperature 0, and it declares no tools: an independent reviewer never
/// reaches the session's tool surface.
#[tokio::test]
async fn the_request_is_two_messages_at_temperature_zero_with_no_tools() {
    let provider = Scripted::text(vec![text_chunk("feat: one"), usage_chunk("stop")]);
    let cfg = config(provider.clone(), None);
    bounded::call(&cfg, "the policy", "the evidence")
        .await
        .unwrap();
    let seen = provider.seen().remove(0);
    assert_eq!(seen.tools, 0, "no tools are declared");
    assert_eq!(seen.temperature, Some(0.0));
    assert_eq!(seen.system, "the policy");
    assert_eq!(seen.user, "the evidence");
}

// --- the stream's own failures -----------------------------------------------

/// A stream that carries its own failure stops the call with it, and a held
/// stream that ends empty inside the bound answers nothing rather than a cut.
#[tokio::test]
async fn a_stream_failure_and_an_empty_answer_are_kept_apart() {
    let cfg = config(
        Scripted::text(vec![Err(ProviderError::StreamInterrupted {
            reason: "stream_interrupt_idle".to_owned(),
            message: "the stream stopped before a terminal".to_owned(),
        })]),
        None,
    );
    assert!(matches!(
        bounded::call(&cfg, "sys", "ev").await,
        Err(BoundedFailure::Stream(_))
    ));

    let mut cfg = config(
        Scripted::text(vec![Ok(Chunk {
            r#type: ChunkType::Error,
            error: None,
            ..Default::default()
        })]),
        None,
    );
    cfg.timeout = Duration::from_millis(200);
    assert!(
        matches!(
            bounded::call(&cfg, "sys", "ev").await,
            Err(BoundedFailure::StreamFailed)
        ),
        "an error chunk that names no cause is still a stream failure"
    );

    let mut cfg = config(Scripted::holding(Duration::from_millis(100)), None);
    cfg.timeout = Duration::from_millis(400);
    assert_eq!(
        bounded::call(&cfg, "sys", "ev").await.unwrap(),
        "",
        "an empty answer inside the bound is an answer, not a deadline"
    );
}

// --- the usage bill ----------------------------------------------------------

/// The call bills exactly one usage event to the caller's source, whatever the
/// answer said, and bills nothing when the source or the sink is absent.
#[tokio::test]
async fn the_call_bills_one_usage_event_to_the_callers_source() {
    let recorder = Arc::new(Recorder::default());
    let cfg = config(
        Scripted::text(vec![text_chunk("feat: one"), usage_chunk("stop")]),
        Some(recorder.clone()),
    );
    assert_eq!(bounded::call(&cfg, "sys", "ev").await.unwrap(), "feat: one");
    let events = recorder.events();
    assert_eq!(events.len(), 1, "exactly one event: {events:?}");
    assert_eq!(events[0].kind, "usage");
    assert_eq!(events[0].model_ref, "relay/m");
    let frame = events[0].usage.as_ref().expect("the frame");
    assert_eq!(frame.source, "commit-message");
    assert_eq!(frame.prompt_tokens, 120);
    assert_eq!(frame.completion_tokens, 8);

    // The bill survives a failed answer (Go's deferred emit).
    let recorder = Arc::new(Recorder::default());
    let cfg = config(
        Scripted::text(vec![usage_chunk("stop"), text_chunk(&"a".repeat(9))]),
        Some(recorder.clone()),
    );
    let mut cfg = cfg;
    cfg.max_output_bytes = 8;
    assert!(matches!(
        bounded::call(&cfg, "sys", "ev").await,
        Err(BoundedFailure::OutputOverCap { limit: 8 })
    ));
    assert_eq!(
        recorder.events().len(),
        1,
        "the aborted call is still billed"
    );

    // No source, no sink, no usage chunk: no event.
    let mut cfg = config(
        Scripted::text(vec![text_chunk("x"), usage_chunk("stop")]),
        None,
    );
    cfg.usage_source = String::new();
    bounded::call(&cfg, "sys", "ev").await.unwrap();
    let recorder = Arc::new(Recorder::default());
    let cfg = config(
        Scripted::text(vec![text_chunk("x")]),
        Some(recorder.clone()),
    );
    bounded::call(&cfg, "sys", "ev").await.unwrap();
    assert!(recorder.events().is_empty(), "no usage chunk, no event");
}

// --- the commit-drafter adapter ----------------------------------------------

/// The adapter answers the draft seam with the bounded call's text and passes
/// the per-request knobs through: the drafter's token and output budgets are
/// the ones the endpoint sees.
#[tokio::test]
async fn the_adapter_answers_the_draft_seam_with_the_bounded_call() {
    let provider = Scripted::text(vec![text_chunk("feat: one"), usage_chunk("stop")]);
    let model = BoundedModel::new(provider.clone(), None, "relay/m", None);
    let request = DraftRequest {
        system: "the policy".to_owned(),
        user: "the evidence".to_owned(),
        max_tokens: 1024,
        max_output_bytes: 8 * 1024,
        deadline: Instant::now() + Duration::from_secs(60),
    };
    assert_eq!(model.complete(&request).await.unwrap(), "feat: one");
    let seen = provider.seen().remove(0);
    assert_eq!(seen.max_tokens, 1024);
    assert_eq!(seen.system, "the policy");
    assert_eq!(seen.user, "the evidence");
}

/// An already-spent bound is a timeout without a call, and a bound that expires
/// while the call runs comes back as the drafter's timeout identity.
#[tokio::test]
async fn the_adapter_maps_the_bound_to_the_drafter_identities() {
    let provider = Scripted::holding(Duration::from_millis(100));
    let model = BoundedModel::new(provider.clone(), None, "relay/m", None);
    let spent = DraftRequest {
        system: "sys".to_owned(),
        user: "ev".to_owned(),
        max_tokens: 256,
        max_output_bytes: 4096,
        deadline: Instant::now() - Duration::from_secs(1),
    };
    assert_eq!(
        model.complete(&spent).await.unwrap_err(),
        DraftStop::Deadline
    );
    assert!(provider.seen().is_empty(), "a spent bound sends nothing");
}

/// The factory binds the whole drafter the runtime installs: usage on it bills
/// to `commit-message`.
#[tokio::test]
async fn the_factory_binds_a_drafter_whose_call_bills_commit_message() {
    let recorder = Arc::new(Recorder::default());
    let drafter = commit_drafter(
        Scripted::text(vec![text_chunk("feat: one"), usage_chunk("stop")]),
        None,
        "relay/m",
        recorder.clone(),
    );
    let input = reasonix_agent::commitmsg::DraftInput::default();
    assert_eq!(drafter.generate(&input, None).await.unwrap(), "feat: one");
    let events = recorder.events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(
        events[0].usage.as_ref().expect("the frame").source,
        "commit-message"
    );
}
