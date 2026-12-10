//! `POST /providers/probe`: identify an unsaved endpoint and list its chat
//! models (Go `internal/frontend/serve/providers.go` + `internal/model/catalog`).
//!
//! Read-only by contract: nothing here writes to the config, the credential
//! store, or any in-memory provider state. The draft key lives for this call
//! only and is scrubbed out of every detail string before a response leaves.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::post;
use bytes::Bytes;
use http_body::{Body as HttpBody, Frame};
use hyper::body::Incoming;
use hyper::rt::{Read as HyperRead, Write as HyperWrite};
use hyper::{Method, Request as HyperRequest, Uri};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::{Connected, Connection};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rustls::pki_types::ServerName;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tower::Service;

use reasonix_config::ProviderEntry;

use crate::refuse::{Reason, decode_body, refuse_response};
use crate::router::{RouterState, write_json};

/// Overall probe budget (Go `providerProbeTimeout`, providers.go:55).
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);
/// Per-listing-request budget inside that overall window.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Response body bound for a model listing (Go `fetchModelsMaxBody`, fetch_models.go:33).
const MAX_BODY: usize = 2 << 20;
/// Detail string cap in characters (Go `modelCheckDetailRunes`, provider_check.go:229).
const DETAIL_CAP: usize = 300;
/// Key shorter than this is not scrubbed: it cannot be a usable credential.
const MIN_KEY_LEN: usize = 8;

// ---------------------------------------------------------------------------
// Typed findings: the identity travels, never the message wording.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ProbeReason {
    AddressMissing,
    Unauthorized,
    PaymentRequired,
    RateLimited,
    PathNotFound,
    NoChatModels,
    UpstreamError,
    Timeout,
    Unreachable,
    RedirectRefused,
    NotCompatible,
    /// The failure is not a typed probe error.
    Failed,
}

impl ProbeReason {
    pub(super) fn code(self) -> &'static str {
        match self {
            ProbeReason::AddressMissing => "provider.probe.address_missing",
            ProbeReason::Unauthorized => "provider.probe.unauthorized",
            ProbeReason::PaymentRequired => "provider.probe.payment_required",
            ProbeReason::RateLimited => "provider.probe.rate_limited",
            ProbeReason::PathNotFound => "provider.probe.path_not_found",
            ProbeReason::NoChatModels => "provider.probe.no_chat_models",
            ProbeReason::UpstreamError => "provider.probe.upstream_error",
            ProbeReason::Timeout => "provider.probe.timeout",
            ProbeReason::Unreachable => "provider.probe.unreachable",
            ProbeReason::RedirectRefused => "provider.probe.redirect_refused",
            ProbeReason::NotCompatible => "provider.probe.not_compatible",
            ProbeReason::Failed => "provider.probe.failed",
        }
    }

    fn status(self) -> StatusCode {
        match self {
            ProbeReason::AddressMissing => StatusCode::BAD_REQUEST,
            ProbeReason::Unauthorized => StatusCode::UNAUTHORIZED,
            ProbeReason::PaymentRequired => StatusCode::PAYMENT_REQUIRED,
            ProbeReason::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            ProbeReason::PathNotFound => StatusCode::NOT_FOUND,
            ProbeReason::NoChatModels => StatusCode::UNPROCESSABLE_ENTITY,
            ProbeReason::UpstreamError => StatusCode::BAD_GATEWAY,
            ProbeReason::Timeout => StatusCode::GATEWAY_TIMEOUT,
            ProbeReason::Unreachable => StatusCode::BAD_GATEWAY,
            ProbeReason::RedirectRefused => StatusCode::BAD_GATEWAY,
            ProbeReason::NotCompatible => StatusCode::BAD_GATEWAY,
            ProbeReason::Failed => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    fn label(self) -> &'static str {
        match self {
            ProbeReason::AddressMissing => "address_missing",
            ProbeReason::Unauthorized => "unauthorized",
            ProbeReason::PaymentRequired => "payment_required",
            ProbeReason::RateLimited => "rate_limited",
            ProbeReason::PathNotFound => "path_not_found",
            ProbeReason::NoChatModels => "no_chat_models",
            ProbeReason::UpstreamError => "upstream_error",
            ProbeReason::Timeout => "timeout",
            ProbeReason::Unreachable => "unreachable",
            ProbeReason::RedirectRefused => "redirect_refused",
            ProbeReason::NotCompatible => "not_compatible",
            ProbeReason::Failed => "failed",
        }
    }

    // Narrower diagnoses win when several shapes fail together
    // (Go `probeReasonRank`, probe_failure.go:60-71).
    fn rank(self) -> u8 {
        match self {
            ProbeReason::RedirectRefused => 0,
            ProbeReason::NoChatModels => 1,
            ProbeReason::PaymentRequired => 2,
            ProbeReason::Unauthorized => 3,
            ProbeReason::RateLimited => 4,
            ProbeReason::UpstreamError => 5,
            ProbeReason::PathNotFound => 6,
            ProbeReason::Timeout => 7,
            ProbeReason::Unreachable => 8,
            ProbeReason::NotCompatible => 9,
            ProbeReason::AddressMissing | ProbeReason::Failed => 10,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct ProbeFailure {
    pub(super) reason: ProbeReason,
    pub(super) detail: String,
    pub(super) params: serde_json::Map<String, Value>,
    pub(super) body: String,
}

impl ProbeFailure {
    pub(super) fn new(
        reason: ProbeReason,
        detail: impl Into<String>,
        params: Option<(&str, Value)>,
    ) -> Self {
        let mut params_map = serde_json::Map::new();
        if let Some((key, value)) = params {
            params_map.insert(key.to_owned(), value);
        }
        Self {
            reason,
            detail: detail.into(),
            params: params_map,
            body: String::new(),
        }
    }
}

// ---------------------------------------------------------------------------
// Outbound seam. The real transport is the hyper/rustls client; tests inject a
// fake so no live network is touched.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct TransportResponse {
    status: u16,
    body: String,
    location: Option<String>,
}

#[derive(Debug, Clone)]
enum TransportFail {
    Timeout,
    Io(String),
}

trait ProbeTransport: Clone + Send + Sync + 'static {
    async fn get(
        &self,
        url: &str,
        auth: &AuthMode,
        key: &str,
    ) -> Result<TransportResponse, TransportFail>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AuthMode {
    /// Let the listing wire pick: Bearer, as the OpenAI-compatible default.
    Auto,
    Bearer,
    ApiKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Shape {
    kind: &'static str,
    auth: AuthMode,
}

// Tried in full rather than first-wins: a Bearer-accepting gateway answers both
// listing shapes, and stopping early would mislabel it (Go `probeShapes`,
// probe.go:64-68).
const SHAPES: [Shape; 3] = [
    Shape {
        kind: "openai",
        auth: AuthMode::Auto,
    },
    Shape {
        kind: "anthropic",
        auth: AuthMode::ApiKey,
    },
    Shape {
        kind: "anthropic",
        auth: AuthMode::Bearer,
    },
];

#[derive(Debug, Clone)]
struct ListedModel {
    id: String,
    endpoints: Vec<String>,
}

#[derive(Debug, Clone)]
struct Answered {
    shape: Shape,
    models: Vec<String>,
    at: String,
    declared: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProbeResponse {
    pub(super) kind: String,
    pub(super) base_url: String,
    pub(super) kinds: Vec<String>,
    pub(super) auth_header: bool,
    pub(super) models: Vec<String>,
    pub(super) default: String,
    pub(super) efforts: Vec<String>,
    pub(super) effort: String,
    pub(super) vision: Vec<String>,
    pub(super) ambiguous: bool,
    pub(super) no_proxy: bool,
}

// ---------------------------------------------------------------------------
// Core probe algorithm.
// ---------------------------------------------------------------------------

async fn probe_endpoint<T: ProbeTransport>(
    tx: &T,
    base: &str,
    key: &str,
) -> Result<ProbeResponse, ProbeFailure> {
    let base = base.trim().to_owned();
    if base.is_empty() {
        return Err(ProbeFailure::new(
            ProbeReason::AddressMissing,
            "an endpoint address is required",
            None,
        ));
    }

    let mut answered: Vec<Answered> = Vec::new();
    let mut worst: Option<ProbeFailure> = None;
    for shape in SHAPES {
        match list_chat_models(tx, shape, &base, key).await {
            Ok((models, at, declared)) => answered.push(Answered {
                shape,
                models,
                at,
                declared,
            }),
            Err(fail) => worst = keep_worse(worst, fail),
        }
    }

    if answered.is_empty() {
        return Err(worst.unwrap_or_else(|| {
            ProbeFailure::new(
                ProbeReason::NotCompatible,
                format!(
                    "{base} answered as neither an OpenAI- nor an Anthropic-compatible endpoint"
                ),
                Some(("address", Value::String(base.clone()))),
            )
        }));
    }

    let best = pick(&base, &answered);
    let resolved = resolve_chat_base(&base, &best.at);
    let declared: Vec<String> = answered
        .iter()
        .flat_map(|a| a.declared.iter().cloned())
        .collect();
    let kinds = merge_kinds(discovered_as(best.shape.kind), declared);

    let models = best.models.clone();
    let default = models[0].clone();

    // The effort ladder is read through the same entry-shaped contract a saved
    // provider is resolved through (Go `describe`, probe.go:192-207).
    let mut entry = ProviderEntry::default();
    entry.kind = best.shape.kind.to_owned();
    entry.base_url = resolved.clone();
    entry.auth_header = best.shape.auth == AuthMode::Bearer;
    entry.model = default.clone();
    let capability = reasonix_config::effort::effort_capability_for_entry(&entry);
    let (efforts, effort) = if capability.supported {
        (capability.levels.clone(), capability.default.clone())
    } else {
        (Vec::new(), String::new())
    };

    let vision = infer_vision_models(&resolved, best.shape.kind, &models);

    Ok(ProbeResponse {
        kind: best.shape.kind.to_owned(),
        base_url: resolved,
        kinds,
        auth_header: best.shape.auth == AuthMode::Bearer,
        models,
        default,
        efforts,
        effort,
        vision,
        ambiguous: answered.len() > 1,
        // The proxy-aware client pair is not ported yet; see plan notes.
        no_proxy: false,
    })
}

async fn list_chat_models<T: ProbeTransport>(
    tx: &T,
    shape: Shape,
    base: &str,
    key: &str,
) -> Result<(Vec<String>, String, Vec<String>), ProbeFailure> {
    let urls = fetch_url_candidates(base);
    let mut last: Option<ProbeFailure> = None;
    let mut first_hard: Option<ProbeFailure> = None;
    for url in urls {
        match fetch_listing(tx, shape, &url, key).await {
            Ok(listed) => {
                let chat: Vec<String> = listed
                    .iter()
                    .map(|m| m.id.clone())
                    .filter(|m| is_likely_chat_model(m))
                    .collect();
                if chat.is_empty() {
                    return Err(ProbeFailure::new(
                        ProbeReason::NoChatModels,
                        format!(
                            "{base} lists {} models, none of them chat models",
                            listed.len()
                        ),
                        Some(("count", Value::from(listed.len() as u64))),
                    ));
                }
                let declared = listed
                    .iter()
                    .flat_map(|m| m.endpoints.iter().cloned())
                    .collect();
                return Ok((chat, url, declared));
            }
            Err(fail) => {
                let miss = matches!(fail.reason, ProbeReason::PathNotFound);
                last = Some(fail.clone());
                if !miss && first_hard.is_none() {
                    first_hard = Some(fail);
                }
            }
        }
    }
    Err(first_hard.or(last).expect("a listing failure was recorded"))
}

async fn fetch_listing<T: ProbeTransport>(
    tx: &T,
    shape: Shape,
    url: &str,
    key: &str,
) -> Result<Vec<ListedModel>, ProbeFailure> {
    let resp = tx
        .get(url, &shape.auth, key)
        .await
        .map_err(classify_transport)?;

    if (300..400).contains(&resp.status) {
        let mut params = serde_json::Map::new();
        if let Some(target) = resp.location {
            params.insert("target".to_owned(), Value::String(target));
        }
        return Err(ProbeFailure {
            reason: ProbeReason::RedirectRefused,
            detail: "redirect refused".to_owned(),
            params,
            body: resp.body,
        });
    }
    if resp.status != 200 {
        return Err(classify_status(resp.status, resp.body));
    }

    let parsed: Value = serde_json::from_str(&resp.body).map_err(|_| {
        ProbeFailure::new(
            ProbeReason::Unreachable,
            "the listing body could not be decoded",
            None,
        )
    })?;
    let data = parsed
        .get("data")
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();

    let mut out: Vec<ListedModel> = data
        .iter()
        .filter_map(|row| {
            let id = row.get("id")?.as_str()?.trim().to_owned();
            if id.is_empty() {
                return None;
            }
            let endpoints = row
                .get("supported_endpoint_types")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|e| e.as_str())
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            Some(ListedModel { id, endpoints })
        })
        .collect();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}

fn classify_transport(fail: TransportFail) -> ProbeFailure {
    match fail {
        TransportFail::Timeout => {
            ProbeFailure::new(ProbeReason::Timeout, "the listing request timed out", None)
        }
        TransportFail::Io(message) => ProbeFailure::new(ProbeReason::Unreachable, message, None),
    }
}

fn classify_status(status: u16, body: String) -> ProbeFailure {
    let reason = match status {
        401 | 403 => ProbeReason::Unauthorized,
        402 => ProbeReason::PaymentRequired,
        429 => ProbeReason::RateLimited,
        404 | 405 => ProbeReason::PathNotFound,
        s if s >= 500 => ProbeReason::UpstreamError,
        _ => ProbeReason::NotCompatible,
    };
    let mut params = serde_json::Map::new();
    params.insert("status".to_owned(), Value::from(status));
    ProbeFailure {
        reason,
        detail: "the endpoint answered with an error status".to_owned(),
        params,
        body,
    }
}

fn keep_worse(best: Option<ProbeFailure>, next: ProbeFailure) -> Option<ProbeFailure> {
    match best {
        None => Some(next),
        Some(best) if next.reason.rank() < best.reason.rank() => Some(next),
        Some(best) => Some(best),
    }
}

/// Pick the answered shape: a compat-suffixed address or an all-Claude list
/// reads as Anthropic; otherwise the first shape that answered (Go `pick`,
/// probe.go:129-146).
fn pick<'a>(base: &str, answered: &'a [Answered]) -> &'a Answered {
    let anthropicish = strip_compat_suffix(base).is_some();
    for answered in answered {
        if answered.shape.kind == "anthropic" && (anthropicish || all_claude(&answered.models)) {
            return answered;
        }
    }
    answered
        .iter()
        .find(|a| a.shape.kind == "openai")
        .or(answered.first())
        .expect("the answered list is non-empty")
}

fn all_claude(models: &[String]) -> bool {
    !models.is_empty()
        && models
            .iter()
            .all(|m| m.trim().to_ascii_lowercase().starts_with("claude"))
}

// ---------------------------------------------------------------------------
// URL candidates and base resolution (Go `fetch.go`).
// ---------------------------------------------------------------------------

const COMPAT_SUFFIXES: [&str; 9] = [
    "/api/claudecode",
    "/api/anthropic",
    "/apps/anthropic",
    "/api/coding",
    "/claudecode",
    "/anthropic",
    "/step_plan",
    "/coding",
    "/claude",
];

fn fetch_url_candidates(base: &str) -> Vec<String> {
    let base = base.trim().trim_end_matches('/').to_owned();
    if base.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut push = |u: String| {
        if !out.contains(&u) {
            out.push(u);
        }
    };

    if ends_with_version_segment(&base) {
        push(format!("{base}/models"));
        if !base.ends_with("/v1") {
            push(format!("{base}/v1/models"));
        }
    } else {
        push(format!("{base}/models"));
        push(format!("{base}/v1/models"));
    }
    if let Some(stripped) = strip_compat_suffix(&base) {
        let root = stripped.trim_end_matches('/').to_owned();
        push(format!("{root}/models"));
        push(format!("{root}/v1/models"));
    }
    out
}

fn ends_with_version_segment(raw: &str) -> bool {
    let last = raw.rsplit('/').next().unwrap_or(raw);
    if last.len() < 2 || !last.starts_with('v') {
        return false;
    }
    last[1..].chars().all(|c| c.is_ascii_digit())
}

fn strip_compat_suffix(base: &str) -> Option<String> {
    COMPAT_SUFFIXES
        .iter()
        .find_map(|suffix| base.strip_suffix(suffix).map(str::to_owned))
}

/// A listing that answered only under `{base}/v1/models` means the typed base
/// is missing its version segment (Go `ResolveChatBase`, fetch.go:99-105).
fn resolve_chat_base(typed: &str, answered: &str) -> String {
    let base = typed.trim().trim_end_matches('/').to_owned();
    if !base.is_empty()
        && answered == format!("{base}/v1/models")
        && !ends_with_version_segment(&base)
    {
        format!("{base}/v1")
    } else {
        typed.trim().to_owned()
    }
}

// ---------------------------------------------------------------------------
// Protocol catalog grouping (Go `protocol.go:45-55, 120-132`).
// ---------------------------------------------------------------------------

const DISPLAY_ORDER: [&str; 5] = ["openai", "responses", "anthropic", "gemini", "typesafe"];

fn discovered_as(kind: &str) -> Vec<String> {
    match kind {
        "openai" | "responses" => vec!["openai".to_owned(), "responses".to_owned()],
        "anthropic" => vec!["anthropic".to_owned()],
        "gemini" => vec!["gemini".to_owned()],
        "typesafe" => vec!["typesafe".to_owned()],
        _ => Vec::new(),
    }
}

fn normalize_declared(raw: &str) -> Option<&'static str> {
    let resolved = crate::providers::protocols::resolve_kind(raw);
    if !crate::providers::protocols::is_supported_kind(&resolved) {
        return None;
    }
    match resolved.as_str() {
        "openai" => Some("openai"),
        "responses" => Some("responses"),
        "anthropic" => Some("anthropic"),
        "gemini" => Some("gemini"),
        "typesafe" => Some("typesafe"),
        _ => None,
    }
}

fn merge_kinds(discovered: Vec<String>, declared: Vec<String>) -> Vec<String> {
    let mut merged = discovered;
    for raw in declared {
        if let Some(kind) = normalize_declared(&raw)
            && !merged.iter().any(|s| s == kind)
        {
            merged.push(kind.to_owned());
        }
    }
    merged.sort_by_key(|kind| {
        DISPLAY_ORDER
            .iter()
            .position(|ordered| ordered == &kind.as_str())
            .unwrap_or(usize::MAX)
    });
    merged
}

// ---------------------------------------------------------------------------
// Model name heuristics (Go `chat_model.go`, `vision.go`).
// ---------------------------------------------------------------------------

const NON_CHAT_TOKENS: [&str; 12] = [
    "asr",
    "stt",
    "tts",
    "whisper",
    "embedding",
    "embeddings",
    "embed",
    "moderation",
    "rerank",
    "reranker",
    "dall",
    "transcription",
];
const NON_CHAT_COMPOUNDS: [&str; 3] = ["text-embedding", "text-to-speech", "speech-to-text"];

fn is_likely_chat_model(model: &str) -> bool {
    let model = model.trim();
    if model.is_empty() {
        return false;
    }
    let lower = model.to_ascii_lowercase();
    if NON_CHAT_COMPOUNDS.iter().any(|c| lower.contains(c)) {
        return false;
    }
    let tokens: Vec<&str> = lower
        .split(['-', '_', '.', '/', ':'])
        .filter(|t| !t.is_empty())
        .collect();
    !tokens.iter().any(|token| NON_CHAT_TOKENS.contains(token))
}

const MIMO_VISION_MODELS: [&str; 2] = ["mimo-v2.5", "mimo-v2-omni"];
const DEEPSEEK_IMAGE_MODELS: [&str; 3] = [
    "deepseek-flash",
    "deepseek-v4-flash",
    "deepseek-v4-flash-vision-exp",
];

fn is_likely_vision_model(model: &str) -> bool {
    let model = model.trim();
    if model.is_empty() {
        return false;
    }
    let lower = model.to_ascii_lowercase();
    if MIMO_VISION_MODELS.contains(&lower.as_str()) {
        return true;
    }
    let tokens: Vec<&str> = lower
        .split(['-', '_', '.', '/', ':'])
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.contains(&"audio") {
        return false;
    }
    if lower.starts_with("gpt-4o") {
        return true;
    }
    tokens
        .iter()
        .any(|token| matches!(*token, "vl" | "vision" | "visual" | "multimodal" | "omni"))
}

fn infer_vision_models(base_url: &str, _kind: &str, models: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for model in models {
        if !is_likely_chat_model(model) || !is_likely_vision_model(model) {
            continue;
        }
        // The DeepSeek official API stays authoritative over a persisted
        // vendor-wide flag (Go `CanConfigureVision`, vision.go:69-77).
        if reasonix_contract::provider::is_deepseek_endpoint(base_url)
            && !DEEPSEEK_IMAGE_MODELS.contains(&model.trim().to_ascii_lowercase().as_str())
        {
            continue;
        }
        out.push(model.clone());
    }
    out
}

// ---------------------------------------------------------------------------
// Key scrubbing and response shaping.
// ---------------------------------------------------------------------------

pub(super) fn scrub_key(text: &str, key: &str) -> String {
    let key = key.trim();
    let mut out = text.to_owned();
    if key.len() >= MIN_KEY_LEN {
        let forms = [
            key.to_owned(),
            query_escape(key),
            path_escape(key),
            json_quote(key),
        ];
        for form in forms {
            if !form.is_empty() {
                out = out.replace(&form, "***");
            }
        }
    }
    let cleaned: String = out
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut runes = collapsed.chars().collect::<Vec<_>>();
    let truncated = runes.len() > DETAIL_CAP;
    if truncated {
        runes.truncate(DETAIL_CAP);
    }
    let mut text: String = runes.into_iter().collect();
    if truncated {
        text.push('…');
    }
    text
}

fn query_escape(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            ' ' => '+'.to_string(),
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') => c.to_string(),
            c => format!("%{:02X}", c as u32),
        })
        .collect()
}

fn path_escape(raw: &str) -> String {
    raw.chars()
        .map(|c| match c {
            c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~') => c.to_string(),
            c => format!("%{:02X}", c as u32),
        })
        .collect()
}

fn json_quote(raw: &str) -> String {
    serde_json::to_string(raw)
        .ok()
        .map(|quoted| quoted.trim_matches('"').to_owned())
        .unwrap_or_default()
}

fn fail_response(fail: ProbeFailure, key: &str) -> Response {
    let detail = scrub_key(&fail.detail, key);
    let body = scrub_key(&fail.body, key);
    let message = match (detail.is_empty(), body.is_empty()) {
        (true, true) => format!("probe: {}", fail.reason.label()),
        (false, true) => format!("probe: {}: {detail}", fail.reason.label()),
        (true, false) => format!("probe: {}: {body}", fail.reason.label()),
        (false, false) => format!("probe: {}: {detail}: {body}", fail.reason.label()),
    };
    let mut reason = Reason::new(fail.reason.code(), message);
    for (param_key, value) in fail.params {
        reason = reason.with_param(&param_key, value);
    }
    refuse_response(fail.reason.status(), &reason)
}

// ---------------------------------------------------------------------------
// Route.
// ---------------------------------------------------------------------------

#[derive(Default, Deserialize)]
#[serde(default)]
struct ProbeRequest {
    #[serde(rename = "baseUrl")]
    base_url: String,
    #[serde(rename = "apiKey")]
    api_key: String,
}

pub(crate) fn routes() -> Router<RouterState> {
    Router::new().route(
        "/providers/probe",
        post(probe_handler).fallback(crate::providers::wrong_method),
    )
}

/// One probe against the real transport, inside the overall budget. Shared
/// with `/providers/check`, which re-runs the add flow against a saved source.
pub(super) async fn run_probe(
    base_url: &str,
    api_key: &str,
) -> Result<ProbeResponse, ProbeFailure> {
    let transport = RealTransport::new().map_err(|err| {
        ProbeFailure::new(
            ProbeReason::Failed,
            format!("probe transport could not be built: {err}"),
            None,
        )
    })?;
    match tokio::time::timeout(PROBE_TIMEOUT, probe_endpoint(&transport, base_url, api_key)).await {
        Ok(outcome) => outcome,
        Err(_) => Err(ProbeFailure::new(
            ProbeReason::Timeout,
            "probe timed out",
            None,
        )),
    }
}

async fn probe_handler(State(_state): State<RouterState>, request: Request<Body>) -> Response {
    let req: ProbeRequest = match decode_body(request.into_body()).await {
        Ok(req) => req,
        Err(_) => return crate::refuse::bad_body(),
    };

    match run_probe(&req.base_url, &req.api_key).await {
        Ok(probe) => write_json(&probe),
        Err(fail) => fail_response(fail, &req.api_key),
    }
}

// ---------------------------------------------------------------------------
// Real outbound client: hyper legacy over a hand-wired TCP+rustls connector,
// the same crypto line as `updater/transport.rs`, without its host allow-list.
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ProbeConnector {
    tls: Arc<rustls::ClientConfig>,
}

impl ProbeConnector {
    fn new() -> io::Result<Self> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
            .map_err(|err| io::Error::other(format!("rustls: {err}")))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self {
            tls: Arc::new(config),
        })
    }
}

impl Service<Uri> for ProbeConnector {
    type Response = ProbeConnIo;
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<ProbeConnIo, io::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let tls = self.tls.clone();
        Box::pin(async move {
            let scheme = dst.scheme_str().unwrap_or("https");
            let host = dst
                .host()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no host"))?
                .to_owned();
            let port = dst
                .port_u16()
                .unwrap_or(if scheme == "https" { 443 } else { 80 });
            let addr = tokio::net::lookup_host((host.as_str(), port))
                .await?
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no addresses"))?;
            let tcp = TcpStream::connect(addr).await?;
            tcp.set_nodelay(true).ok();
            let conn = if scheme != "https" {
                ProbeConn::Plain(tcp)
            } else {
                let server_name = ServerName::try_from(host.clone()).map_err(|err| {
                    io::Error::new(io::ErrorKind::InvalidInput, format!("dns name: {err}"))
                })?;
                let connector = tokio_rustls::TlsConnector::from(tls);
                let session = connector.connect(server_name, tcp).await?;
                ProbeConn::Tls(Box::new(session))
            };
            Ok(ProbeConnIo {
                io: TokioIo::new(conn),
            })
        })
    }
}

enum ProbeConn {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for ProbeConn {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ProbeConn::Plain(s) => Pin::new(s).poll_read(cx, buf),
            ProbeConn::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for ProbeConn {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            ProbeConn::Plain(s) => Pin::new(s).poll_write(cx, buf),
            ProbeConn::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ProbeConn::Plain(s) => Pin::new(s).poll_flush(cx),
            ProbeConn::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            ProbeConn::Plain(s) => Pin::new(s).poll_shutdown(cx),
            ProbeConn::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
        }
    }
}

struct ProbeConnIo {
    io: TokioIo<ProbeConn>,
}

impl HyperRead for ProbeConnIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_read(cx, buf)
    }
}

impl HyperWrite for ProbeConnIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().io).poll_write(cx, buf)
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().io).poll_shutdown(cx)
    }
}

impl Connection for ProbeConnIo {
    fn connected(&self) -> Connected {
        Connected::new()
    }
}

/// A single empty request body for the GET listing calls.
struct OnceBody(Option<Bytes>);

impl HttpBody for OnceBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        Poll::Ready(self.0.take().map(|data| Ok(Frame::data(data))))
    }

    fn is_end_stream(&self) -> bool {
        self.0.is_none()
    }
}

#[derive(Clone)]
struct RealTransport {
    client: Client<ProbeConnector, OnceBody>,
}

impl RealTransport {
    fn new() -> io::Result<Self> {
        let connector = ProbeConnector::new()?;
        Ok(Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
        })
    }
}

impl ProbeTransport for RealTransport {
    async fn get(
        &self,
        url: &str,
        auth: &AuthMode,
        key: &str,
    ) -> Result<TransportResponse, TransportFail> {
        let uri: Uri = url
            .parse()
            .map_err(|_| TransportFail::Io("invalid listing URL".to_owned()))?;
        let mut builder = HyperRequest::builder().method(Method::GET).uri(uri);
        builder = builder.header("accept", "application/json");
        let trimmed = key.trim();
        if !trimmed.is_empty() {
            match auth {
                AuthMode::Bearer => {
                    builder = builder.header("authorization", format!("Bearer {trimmed}"));
                }
                AuthMode::ApiKey => {
                    builder = builder.header("x-api-key", trimmed);
                }
                AuthMode::Auto => {
                    builder = builder.header("authorization", format!("Bearer {trimmed}"));
                }
            }
        }
        let request = builder
            .body(OnceBody(None))
            .map_err(|_| TransportFail::Io("build listing request".to_owned()))?;
        let response =
            match tokio::time::timeout(REQUEST_TIMEOUT, self.client.request(request)).await {
                Ok(response) => response.map_err(|err| TransportFail::Io(err.to_string()))?,
                Err(_) => return Err(TransportFail::Timeout),
            };
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = read_bounded(response.into_body())
            .await
            .map_err(|err| TransportFail::Io(err.to_string()))?;
        Ok(TransportResponse {
            status,
            body: String::from_utf8_lossy(&body).into_owned(),
            location,
        })
    }
}

async fn read_bounded(body: Incoming) -> Result<Vec<u8>, io::Error> {
    let mut body = body;
    let mut out = Vec::new();
    loop {
        let frame = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
        match frame {
            None => break,
            Some(Err(err)) => return Err(io::Error::other(err)),
            Some(Ok(frame)) => {
                let Ok(data) = frame.into_data() else {
                    continue;
                };
                out.extend_from_slice(&data);
                if out.len() > MAX_BODY {
                    return Err(io::Error::other("listing body exceeds the bound"));
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "probe_tests.rs"]
mod tests;
