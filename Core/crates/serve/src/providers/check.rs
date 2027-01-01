//! `POST /providers/check` and `POST /providers/check/model`, plus the
//! health-settings pair: asking a saved source what it still is, whether one
//! exact model id answers a turn, and whether the desktop runs those checks
//! at all.
//!
//! A check writes nothing anywhere — it is the add flow's probe re-run against
//! what is saved, laid over the form's unsaved state. A refusal is a finding,
//! not a request failure: the row has to say what went wrong, and a bare status
//! code would leave it with nothing to show.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use reasonix_contract::provider::{Message, Role};
use reasonix_provider::error::ProviderError;
use reasonix_provider::request::{ChatCompletionRequest, ToolSchema};
use reasonix_provider::stream::Chunk;
use serde::{Deserialize, Serialize};

use super::probe::{PROBE_TIMEOUT, ProbeFailure, run_probe, scrub_key};
use super::protocols::{answers_for, answers_match, is_supported_kind, resolve_kind};
use crate::refuse::{Reason, RefuseError, decode_body, refuse_response, write_err};
use crate::router::{RouterState, write_json};

/// The check finding (Go `providerCheck`). `code` is the dotted identity the
/// add flow's refusals use; `detail` is the endpoint's own words, for display,
/// and never an input to it.
#[derive(Debug, Default, Serialize, PartialEq, Eq)]
struct CheckView {
    ok: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    kind: String,
    #[serde(rename = "baseUrl", skip_serializing_if = "String::is_empty")]
    base_url: String,
    matches: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    models: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    vision: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    ambiguous: bool,
    #[serde(rename = "noProxy", skip_serializing_if = "is_false")]
    no_proxy: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    target: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    params: BTreeMap<String, i64>,
    #[serde(rename = "httpStatus", skip_serializing_if = "is_zero_u16")]
    http_status: u16,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_zero_u16(value: &u16) -> bool {
    *value == 0
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CheckRequest {
    name: String,
    #[serde(rename = "baseUrl")]
    base_url: String,
    #[serde(rename = "apiKey")]
    api_key: String,
    kind: String,
}

fn finding(fail: &ProbeFailure, key: &str) -> CheckView {
    let mut params = BTreeMap::new();
    let mut target = String::new();
    let mut http_status = 0u16;
    for (name, value) in &fail.params {
        match (name.as_str(), value) {
            ("target", serde_json::Value::String(host)) => target = host.clone(),
            (_, serde_json::Value::Number(number)) => {
                if let Some(n) = number.as_i64() {
                    if name == "status" {
                        http_status = u16::try_from(n).unwrap_or(0);
                    }
                    params.insert(name.clone(), n);
                }
            }
            _ => {}
        }
    }
    // A refused redirect says where it wanted to go; what it answered with
    // belongs to the other host and would only confuse the sentence.
    let detail = if target.is_empty() {
        scrub_key(&fail.body, key)
    } else {
        String::new()
    };
    CheckView {
        code: fail.reason.code().to_owned(),
        target,
        params,
        http_status,
        detail,
        ..CheckView::default()
    }
}

/// Scheme, host and port of an address, so a draft pointing somewhere else is
/// told apart from one that only adds a path.
fn origin(raw: &str) -> Option<(String, String, String)> {
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit('@').next().unwrap_or_default();
    let (host, port) = match host_port.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => {
            (host.to_owned(), port.to_owned())
        }
        _ => (
            host_port.to_owned(),
            match scheme.to_ascii_lowercase().as_str() {
                "https" => "443".to_owned(),
                _ => "80".to_owned(),
            },
        ),
    };
    if host.is_empty() {
        return None;
    }
    Some((scheme.to_ascii_lowercase(), host.to_ascii_lowercase(), port))
}

fn same_origin(left: &str, right: &str) -> bool {
    match (origin(left), origin(right)) {
        (Some(left), Some(right)) => left == right,
        _ => left.trim() == right.trim(),
    }
}

pub(super) fn resolve_key(credentials_path: &Path, slot: &str) -> String {
    let slot = slot.trim();
    if slot.is_empty() {
        return String::new();
    }
    reasonix_config::env_file_value(credentials_path, slot)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .or_else(|| {
            std::env::var(slot)
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_default()
}

/// Why a check could not be attempted at all, as opposed to what it found.
#[derive(Debug)]
enum CheckError {
    NotFound(String),
    KeyOriginChanged,
    NoModelPicked,
    KindUnsupported(String),
    DecisionUnsupported,
    ConfigUnavailable,
    ConfigWrite(String),
}

fn check_error_response(error: CheckError) -> Response {
    match error {
        CheckError::NotFound(name) => crate::refuse::not_found("provider", &name),
        CheckError::KeyOriginChanged => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                "provider.key_origin_changed",
                "the address is on another origin than the saved key; type the key for it",
            ),
        ),
        CheckError::NoModelPicked => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("provider.no_models_picked", "a model ID is required"),
        ),
        CheckError::KindUnsupported(kind) => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new("provider.kind_unsupported", "unsupported provider kind")
                .with_param("kind", kind),
        ),
        CheckError::DecisionUnsupported => refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::new(
                "provider.check.decision_unsupported",
                "this build has no decision-wire check; a listing probe would prove nothing about it",
            ),
        ),
        CheckError::ConfigUnavailable => refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::new(
                "provider.config_unavailable",
                "no writable user config resolved in this profile",
            ),
        ),
        CheckError::ConfigWrite(message) => write_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &RefuseError::Plain(message),
        ),
    }
}

async fn apply_check(
    config_path: &Path,
    credentials_path: &Path,
    request: &CheckRequest,
) -> Result<CheckView, CheckError> {
    let name = request.name.trim().to_owned();
    let config = super::load_config(config_path);
    let Some(saved) = config.provider(&name).cloned() else {
        return Err(CheckError::NotFound(name));
    };
    let draft_base_url = request.base_url.trim().to_owned();
    let draft_key = request.api_key.trim().to_owned();
    let draft_kind = request.kind.trim().to_ascii_lowercase();
    let saved_key = resolve_key(credentials_path, &saved.api_key_env);

    // A draft address on another origin must not borrow the saved credential:
    // with no key typed, the probe would resolve the saved one and send it to
    // wherever the form now points.
    if !draft_base_url.is_empty()
        && draft_key.is_empty()
        && (!saved.api_key_env.trim().is_empty() || !saved_key.is_empty())
        && !same_origin(&saved.base_url, &draft_base_url)
    {
        return Err(CheckError::KeyOriginChanged);
    }

    let base_url = if draft_base_url.is_empty() {
        saved.base_url.clone()
    } else {
        draft_base_url
    };
    let mut kind = resolve_kind(&saved.kind);
    if !draft_kind.is_empty() {
        if !is_supported_kind(&draft_kind) {
            return Err(CheckError::KindUnsupported(draft_kind));
        }
        kind = resolve_kind(&draft_kind);
    }
    if answers_for(&kind) == "decision" {
        return Err(CheckError::DecisionUnsupported);
    }
    let key = if draft_key.is_empty() {
        saved_key
    } else {
        draft_key
    };

    match run_probe(&base_url, &key).await {
        Err(fail) => Ok(finding(&fail, &key)),
        Ok(probe) => Ok(CheckView {
            ok: true,
            base_url: if probe.base_url.trim() == base_url.trim() {
                String::new()
            } else {
                probe.base_url.clone()
            },
            matches: answers_match(&kind, &probe.kind),
            kind: probe.kind.clone(),
            models: probe.models.clone(),
            vision: probe.vision.clone(),
            ambiguous: probe.ambiguous,
            no_proxy: probe.no_proxy,
            ..CheckView::default()
        }),
    }
}

// ---------------------------------------------------------------------------
// Model check
// ---------------------------------------------------------------------------

/// One deliberate, billable check of one exact model id (Go
/// `providerModelCheckRequest`). Listing and calling are separate facts, so
/// the ask names the model itself rather than a catalog row.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct ModelCheckRequest {
    name: String,
    model: String,
    #[serde(rename = "baseUrl")]
    base_url: String,
    #[serde(rename = "apiKey")]
    api_key: String,
    kind: String,
    #[serde(rename = "authHeader")]
    auth_header: Option<bool>,
    #[serde(rename = "noProxy")]
    no_proxy: Option<bool>,
}

/// The check verdict (Go `providerModelCheck`). `status` is the three-way
/// answer, `reason` the class beneath it, and `detail` the endpoint's own
/// words — for display, never an input to status or reason.
#[derive(Debug, Default, Serialize)]
struct ModelCheckView {
    model: String,
    status: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    reason: String,
    #[serde(rename = "httpStatus", skip_serializing_if = "is_zero_u16")]
    http_status: u16,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
}

/// A remote address gets the listing probe's wait; an engine on this machine
/// may still be loading weights, so its first request waits three times as
/// long (Go `modelCheckRemoteTimeout` / `modelCheckLocalTimeout`).
const MODEL_CHECK_REMOTE: Duration = PROBE_TIMEOUT;
const MODEL_CHECK_LOCAL: Duration = Duration::from_secs(3 * PROBE_TIMEOUT.as_secs());

/// A timeout against the machine's own address is named as such: the host
/// knows where it asked, and the cause to look at there is the engine, not
/// the network (Go `reasonLocalTimeout`).
const REASON_LOCAL_TIMEOUT: &str = "local_timeout";

/// The smallest tool an endpoint can be offered, byte for byte (Go
/// `probeTool`). The check carries one because Reasonix is an agent: a model
/// that answers chat and refuses tools cannot run a turn here.
const PROBE_TOOL_SCHEMA: &str = r#"{"type":"object","properties":{},"additionalProperties":false}"#;

/// Why the model check came back the way it did. `ToolsUnsupported` is
/// established by observation — the same request succeeds once the tools
/// array is removed — never by reading words out of the refusal.
#[derive(Debug)]
enum ModelCheckOutcome {
    Available,
    ToolsUnsupported,
    Failed(ProviderError),
}

async fn apply_model_check(
    config_path: &Path,
    credentials_path: &Path,
    request: &ModelCheckRequest,
) -> Result<ModelCheckView, CheckError> {
    let model = request.model.trim().to_owned();
    if model.is_empty() {
        return Err(CheckError::NoModelPicked);
    }
    let config = super::load_config(config_path);
    let name = request.name.trim().to_owned();
    let draft_base_url = request.base_url.trim().to_owned();
    let draft_key = request.api_key.trim().to_owned();
    let mut candidate = match config.provider(&name).cloned() {
        Some(entry) => {
            // A draft address on another origin must not borrow the saved
            // credential: with no key typed, the check would resolve the
            // saved one and send it to wherever the form now points.
            if !draft_base_url.is_empty()
                && draft_key.is_empty()
                && (!entry.api_key_env.trim().is_empty()
                    || !resolve_key(credentials_path, &entry.api_key_env).is_empty())
                && !same_origin(&entry.base_url, &draft_base_url)
            {
                return Err(CheckError::KeyOriginChanged);
            }
            entry
        }
        None => {
            if draft_base_url.is_empty() {
                return Err(CheckError::NotFound(name));
            }
            // An unsaved source with an address is checkable in place (Go
            // names it `probe`): nothing to borrow, so only the typed key
            // travels.
            let mut candidate = reasonix_config::provider::ProviderEntry::default();
            candidate.name = "probe".to_owned();
            candidate.kind = "openai".to_owned();
            candidate
        }
    };
    candidate.base_url = if draft_base_url.is_empty() {
        candidate.base_url.clone()
    } else {
        draft_base_url.clone()
    };
    let draft_kind = request.kind.trim().to_ascii_lowercase();
    if !draft_kind.is_empty() {
        if !is_supported_kind(&draft_kind) {
            return Err(CheckError::KindUnsupported(draft_kind));
        }
        candidate.kind = draft_kind;
    }
    if answers_for(&resolve_kind(&candidate.kind)) == "decision" {
        return Err(CheckError::DecisionUnsupported);
    }
    candidate.model = model;
    if let Some(value) = request.auth_header {
        candidate.auth_header = value;
    }
    if let Some(value) = request.no_proxy {
        candidate.no_proxy = value;
    }
    let key = if draft_key.is_empty() {
        resolve_key(credentials_path, &candidate.api_key_env)
    } else {
        draft_key
    };
    Ok(finish_model_check(&config, &candidate, &key).await)
}

/// Builds the one-shot client the check dials through and runs it to a
/// verdict. A client this build cannot produce is the build-failure arm (Go
/// `boot.NewProviderWithProxy` error): `unknown`/`rejected` with no detail —
/// nothing was dialed, so there are no endpoint words to show.
async fn finish_model_check(
    config: &reasonix_config::Config,
    candidate: &reasonix_config::provider::ProviderEntry,
    key: &str,
) -> ModelCheckView {
    let view = |status: &str, reason: &str, http_status: u16, detail: &str| ModelCheckView {
        model: candidate.model.clone(),
        status: status.to_owned(),
        reason: reason.to_owned(),
        http_status,
        detail: detail.to_owned(),
    };
    // A noProxy request survives only a custom proxy: the env/auto decision
    // is what the flag means to decline (Go `netclient.ModeCustom`).
    let proxy = if candidate.no_proxy && config.network_proxy_spec().mode != "custom" {
        None
    } else {
        match crate::title_provider::proxy_endpoint(config, &candidate.base_url) {
            Ok(proxy) => proxy,
            Err(_) => return view("unknown", "rejected", 0, ""),
        }
    };
    let mut client_config = reasonix_provider::config::ClientConfig::new(
        &candidate.name,
        &candidate.base_url,
        &candidate.model,
    );
    client_config.api_key = key.to_owned();
    client_config.key_env = candidate.api_key_env.clone();
    client_config.thinking = candidate.thinking.clone();
    client_config.reasoning_protocol = candidate.reasoning_protocol.clone();
    client_config.headers = candidate.headers.clone();
    client_config.vision = candidate.vision;
    client_config.vision_detail = candidate.vision_detail.clone();
    client_config.max_output_tokens = candidate.max_output_tokens;
    client_config.idle_timeout_seconds = candidate.idle_timeout_seconds.max(0) as u64;
    client_config.chat_url = candidate.chat_url.clone();
    client_config.request_url = candidate.request_url.clone();
    client_config.proxy = proxy;
    let client = match reasonix_provider::config::build_client(&client_config) {
        Ok(client) => client,
        Err(_) => return view("unknown", "rejected", 0, ""),
    };
    let limit = if loopback_endpoint(&candidate.base_url) {
        MODEL_CHECK_LOCAL
    } else {
        MODEL_CHECK_REMOTE
    };
    let deadline = tokio::time::Instant::now() + limit;
    match run_model_check(&client, deadline).await {
        ModelCheckOutcome::Available => view("available", "", 0, ""),
        ModelCheckOutcome::ToolsUnsupported => view("unavailable", "tools", 0, ""),
        ModelCheckOutcome::Failed(error) => {
            let (status, reason, http_status) = classify_model_check(&error);
            let reason = local_timeout_name(reason, &candidate.base_url);
            view(
                status,
                reason,
                http_status,
                &model_check_detail(&error, key),
            )
        }
    }
}

async fn run_model_check(
    client: &reasonix_provider::Client,
    deadline: tokio::time::Instant,
) -> ModelCheckOutcome {
    let first = match tokio::time::timeout_at(deadline, probe_provider_model(client, true)).await {
        Ok(Ok(())) => return ModelCheckOutcome::Available,
        Ok(Err(error)) => error,
        Err(_) => return ModelCheckOutcome::Failed(timeout_of()),
    };
    // A credential or a rate limit refuses the retry for the same reason it
    // refused the first, so only a rejection of the request body earns the
    // extra call.
    if classify_model_check(&first).1 != "rejected" {
        return ModelCheckOutcome::Failed(first);
    }
    if tokio::time::Instant::now() < deadline
        && let Ok(Ok(())) =
            tokio::time::timeout_at(deadline, probe_provider_model(client, false)).await
    {
        return ModelCheckOutcome::ToolsUnsupported;
    }
    ModelCheckOutcome::Failed(first)
}

fn timeout_of() -> ProviderError {
    ProviderError::Timeout {
        message: "provider model check timed out".to_owned(),
    }
}

/// The check's one dial: a one-token completion with the user text "OK", with
/// or without the probe tool, proved by any protocol event the stream carries.
async fn probe_provider_model(
    client: &reasonix_provider::Client,
    with_tools: bool,
) -> Result<(), ProviderError> {
    let request = ChatCompletionRequest {
        messages: vec![Message {
            role: Role::USER,
            content: "OK".to_owned(),
            ..Message::default()
        }],
        tools: if with_tools {
            vec![ToolSchema {
                name: "reasonix_probe".to_owned(),
                description: "Connectivity probe. Do not call it.".to_owned(),
                parameters: PROBE_TOOL_SCHEMA.to_owned(),
            }]
        } else {
            Vec::new()
        },
        temperature: None,
        max_tokens: 1,
        effort_override: String::new(),
    };
    let mut stream = client.stream(&request).await?;
    let mut proved = false;
    while let Some(item) = stream.next().await {
        // A stream that both proved and failed is a failure: Go returns the
        // error chunk the moment it arrives, ahead of any earlier proof.
        let chunk = match item {
            Ok(chunk) => chunk,
            Err(error) => return Err(error),
        };
        match chunk {
            Chunk::Done | Chunk::Usage(_) => proved = true,
            Chunk::Text(text) | Chunk::Reasoning(text) if !text.is_empty() => proved = true,
            Chunk::ToolCallStart { .. } | Chunk::ToolCallArgsDelta { .. } | Chunk::ToolCall(_) => {
                proved = true
            }
            _ => {}
        }
    }
    if proved {
        Ok(())
    } else {
        Err(ProviderError::Config {
            message: "provider model check ended without a protocol result".to_owned(),
        })
    }
}

/// The verdict table (Go `classifyProviderModelCheck`). Rust's provider error
/// taxonomy already is the identity: auth, api, stream payload, interruption,
/// timeout — the classes the desktop's reason union carries.
fn classify_model_check(error: &ProviderError) -> (&'static str, &'static str, u16) {
    match error {
        ProviderError::Auth { status, .. } => ("unknown", "auth", *status),
        ProviderError::Api { status, body, .. } => {
            let identity = model_error_identity(body);
            match status {
                429 => ("unknown", "rate_limited", *status),
                408 | 504 => ("unknown", "timeout", *status),
                _ if identity == "not_found" => ("unavailable", "not_found", *status),
                _ if identity == "rejected" => ("unavailable", "rejected", *status),
                500..=599 => ("unknown", "network", *status),
                _ => ("unknown", "rejected", *status),
            }
        }
        ProviderError::StreamPayload {
            code, kind, param, ..
        } => {
            match model_identity(code, kind, param) {
                "not_found" => return ("unavailable", "not_found", 0),
                "rejected" => return ("unavailable", "rejected", 0),
                _ => {}
            }
            if rate_limit_identity(code, kind) {
                return ("unknown", "rate_limited", 0);
            }
            ("unknown", "rejected", 0)
        }
        ProviderError::Timeout { .. } | ProviderError::Cancelled => ("unknown", "timeout", 0),
        ProviderError::StreamInterrupted { .. } => ("unknown", "network", 0),
        _ => ("unknown", "rejected", 0),
    }
}

/// The model identity an API error body names, from either envelope (Go
/// `modelErrorIdentity`).
fn model_error_identity(body: &str) -> String {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return String::new();
    };
    let inner = value.get("error").and_then(|error| error.as_object());
    let text_of = |object: &serde_json::Map<String, serde_json::Value>, name: &str| {
        object
            .get(name)
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let (code, kind, param) = match inner {
        Some(object) => (
            text_of(object, "code"),
            text_of(object, "type"),
            text_of(object, "param"),
        ),
        None => (String::new(), String::new(), String::new()),
    };
    let (code, kind, param) = if code.is_empty() && kind.is_empty() && param.is_empty() {
        let top = value.as_object();
        match top {
            Some(object) => (
                text_of(object, "code"),
                text_of(object, "type"),
                text_of(object, "param"),
            ),
            None => (String::new(), String::new(), String::new()),
        }
    } else {
        (code, kind, param)
    };
    model_identity(&code, &kind, &param).to_owned()
}

/// The one model-error vocabulary the check reads (Go `modelIdentity`). The
/// shapes are settled vendor spellings read as JSON, not words in a sentence.
fn model_identity(code: &str, kind: &str, param: &str) -> &'static str {
    let code = code.trim().to_ascii_lowercase();
    let kind = kind.trim().to_ascii_lowercase();
    let param = param.trim().to_ascii_lowercase();
    if code == "model_not_found"
        || code == "model_not_found_error"
        || code == "unknown_model"
        || kind == "model_not_found"
    {
        return "not_found";
    }
    if param == "model" {
        return "rejected";
    }
    if kind == "not_found_error" {
        return "not_found";
    }
    ""
}

fn rate_limit_identity(code: &str, kind: &str) -> bool {
    let code = code.trim().to_ascii_lowercase();
    let kind = kind.trim().to_ascii_lowercase();
    code == "rate_limit_exceeded" || code == "rate_limit_error" || kind == "rate_limit_error"
}

/// Whether the address is this machine (Go `loopbackEndpoint`): localhost by
/// name, or a loopback IP, either scheme.
fn loopback_endpoint(base_url: &str) -> bool {
    let Some((_, host, _)) = origin(base_url) else {
        return false;
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// What the endpoint said, as one printable, bounded line with the probe key
/// removed (Go `modelCheckDetail`): the body an auth or API error carried, or
/// the message a bad stream frame carried.
fn model_check_detail(error: &ProviderError, key: &str) -> String {
    let text = match error {
        ProviderError::Auth { body, .. } => body.clone(),
        ProviderError::Api { body, .. } => body.clone(),
        ProviderError::StreamPayload { message, .. } => message.clone(),
        _ => String::new(),
    };
    scrub_key(&text, key)
}

fn local_timeout_name<'a>(reason: &'a str, base_url: &str) -> &'a str {
    if reason == "timeout" && loopback_endpoint(base_url) {
        return REASON_LOCAL_TIMEOUT;
    }
    reason
}

// ---------------------------------------------------------------------------
// Health settings
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
struct HealthSettingsView {
    enabled: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct HealthSettingsRequest {
    enabled: bool,
}

fn read_health_settings(config_path: &Path) -> HealthSettingsView {
    HealthSettingsView {
        enabled: super::load_config(config_path)
            .desktop
            .provider_health_checks,
    }
}

/// `[desktop] provider_health_checks` is written by surgery, like the rest of
/// this family, so every other key in the file survives the write.
fn write_health_settings(
    config_path: &Path,
    request: &HealthSettingsRequest,
) -> Result<HealthSettingsView, CheckError> {
    if config_path.as_os_str().is_empty() {
        return Err(CheckError::ConfigUnavailable);
    }
    let text = std::fs::read_to_string(config_path).unwrap_or_default();
    let updated = reasonix_config::surgery::upsert_toml_section_key(
        &text,
        "desktop",
        "provider_health_checks",
        &format!("provider_health_checks = {}", request.enabled),
    );
    reasonix_config::write_config_file(config_path, updated.as_bytes(), true)
        .map_err(|error| CheckError::ConfigWrite(error.to_string()))?;
    Ok(read_health_settings(config_path))
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

pub(crate) fn routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/providers/check",
            post(check).fallback(super::wrong_method),
        )
        .route(
            "/providers/check/model",
            post(check_model).fallback(super::wrong_method),
        )
        .route(
            "/providers/health/settings",
            get(health_settings)
                .post(save_health_settings)
                .fallback(super::wrong_method),
        )
}

async fn check(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match decode_body::<CheckRequest>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    match apply_check(&state.config_path, &state.credentials_path, &body).await {
        Ok(view) => write_json(&view),
        Err(error) => check_error_response(error),
    }
}

async fn check_model(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match decode_body::<ModelCheckRequest>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    match apply_model_check(&state.config_path, &state.credentials_path, &body).await {
        Ok(view) => write_json(&view),
        Err(error) => check_error_response(error),
    }
}

async fn health_settings(State(state): State<RouterState>) -> Response {
    write_json(&read_health_settings(&state.config_path))
}

async fn save_health_settings(
    State(state): State<RouterState>,
    request: Request<Body>,
) -> Response {
    let body = match decode_body::<HealthSettingsRequest>(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return crate::refuse::bad_body(),
    };
    match write_health_settings(&state.config_path, &body) {
        Ok(view) => write_json(&view),
        Err(error) => check_error_response(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::probe::ProbeReason;

    fn seed(config_path: &Path) {
        std::fs::write(
            config_path,
            concat!(
                "default_model = \"deepseek/pro\"\n\n",
                "[[providers]]\n",
                "name = \"deepseek\"\n",
                "kind = \"openai\"\n",
                "base_url = \"https://api.deepseek.com\"\n",
                "models = [\"pro\"]\n",
                "default = \"pro\"\n",
                "api_key_env = \"DEEPSEEK_API_KEY\"\n",
            ),
        )
        .expect("fixture");
    }

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(future)
    }

    async fn model_check(
        config_path: &Path,
        request: ModelCheckRequest,
    ) -> Result<ModelCheckView, CheckError> {
        apply_model_check(config_path, &config_path.with_file_name(".env"), &request).await
    }

    #[test]
    fn an_unknown_source_is_a_typed_404() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) =
            (tmp.path().join("config.toml"), tmp.path().join(".env"));
        seed(&config_path);
        let error = block_on(apply_check(
            &config_path,
            &credentials_path,
            &CheckRequest {
                name: "nope".to_owned(),
                ..CheckRequest::default()
            },
        ))
        .expect_err("refused");
        assert_eq!(check_error_response(error).status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_draft_on_another_origin_may_not_borrow_the_saved_key() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) =
            (tmp.path().join("config.toml"), tmp.path().join(".env"));
        seed(&config_path);
        std::fs::write(&credentials_path, "DEEPSEEK_API_KEY=sk-saved\n").expect("env fixture");

        let error = block_on(apply_check(
            &config_path,
            &credentials_path,
            &CheckRequest {
                name: "deepseek".to_owned(),
                base_url: "https://elsewhere.example/v1".to_owned(),
                ..CheckRequest::default()
            },
        ))
        .expect_err("refused");
        assert_eq!(check_error_response(error).status(), StatusCode::CONFLICT);
    }

    #[test]
    fn a_typed_key_in_the_draft_makes_the_new_origin_checkable() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) =
            (tmp.path().join("config.toml"), tmp.path().join(".env"));
        seed(&config_path);
        std::fs::write(&credentials_path, "DEEPSEEK_API_KEY=sk-saved\n").expect("env fixture");

        let refused = block_on(apply_check(
            &config_path,
            &credentials_path,
            &CheckRequest {
                name: "deepseek".to_owned(),
                base_url: "https://elsewhere.example/v1".to_owned(),
                api_key: "sk-typed".to_owned(),
                kind: "not-a-wire".to_owned(),
            },
        ))
        .expect_err("refused");
        assert_eq!(
            check_error_response(refused).status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn a_decision_wire_is_refused_rather_than_probed_as_a_listing() {
        let tmp = crate::test_support::tempdir();
        let (config_path, credentials_path) =
            (tmp.path().join("config.toml"), tmp.path().join(".env"));
        seed(&config_path);

        let error = block_on(apply_check(
            &config_path,
            &credentials_path,
            &CheckRequest {
                name: "deepseek".to_owned(),
                kind: "typesafe".to_owned(),
                ..CheckRequest::default()
            },
        ))
        .expect_err("refused");
        assert_eq!(
            check_error_response(error).status(),
            StatusCode::NOT_IMPLEMENTED
        );
    }

    #[test]
    fn a_finding_carries_the_typed_code_and_never_the_key() {
        let fail = ProbeFailure::new(ProbeReason::Unauthorized, "nope", None);
        let view = finding(&fail, "sk-secret-value");
        assert!(!view.ok);
        assert_eq!(view.code, "provider.probe.unauthorized");
        assert!(!view.detail.contains("sk-secret-value"));
    }

    #[test]
    fn a_redirect_finding_names_the_host_and_leaves_its_words_out() {
        let mut params = serde_json::Map::new();
        params.insert(
            "target".to_owned(),
            serde_json::Value::String("evil.example".to_owned()),
        );
        let fail = ProbeFailure {
            reason: ProbeReason::RedirectRefused,
            detail: "redirect refused".to_owned(),
            params,
            body: "body from the other host".to_owned(),
        };
        let view = finding(&fail, "");
        assert_eq!(view.code, "provider.probe.redirect_refused");
        assert_eq!(view.target, "evil.example");
        assert!(view.detail.is_empty());
    }

    #[test]
    fn an_endpoint_status_reaches_both_the_finding_and_its_params() {
        let fail = ProbeFailure::new(
            ProbeReason::RateLimited,
            "rate limited",
            Some(("status", serde_json::Value::from(429u16))),
        );
        let view = finding(&fail, "");
        assert_eq!(view.http_status, 429);
        assert_eq!(view.params.get("status"), Some(&429));
    }

    #[test]
    fn a_wire_sharing_the_listing_shape_is_not_a_change() {
        assert!(answers_match("responses", "openai"));
        assert!(answers_match("openai", "openai"));
        assert!(!answers_match("openai", "anthropic"));
        assert!(!answers_match("openai", "no-such-wire"));
    }

    #[test]
    fn the_health_setting_round_trips_through_the_user_config() {
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("config.toml");
        std::fs::write(&config_path, "language = \"en\"\n").expect("fixture");

        assert!(!read_health_settings(&config_path).enabled);
        let saved = write_health_settings(&config_path, &HealthSettingsRequest { enabled: true })
            .expect("saved");
        assert!(saved.enabled);

        let text = std::fs::read_to_string(&config_path).expect("config");
        assert!(text.contains("language = \"en\""), "other keys survive");
        let reloaded =
            reasonix_config::Config::load(std::slice::from_ref(&config_path)).expect("reloads");
        assert!(reloaded.desktop.provider_health_checks);

        let off = write_health_settings(&config_path, &HealthSettingsRequest { enabled: false })
            .expect("saved");
        assert!(!off.enabled);
    }

    fn empty_model_request() -> ModelCheckRequest {
        ModelCheckRequest {
            name: "deepseek".to_owned(),
            ..ModelCheckRequest::default()
        }
    }

    #[test]
    fn an_empty_model_id_is_a_typed_400() {
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("config.toml");
        seed(&config_path);

        let error =
            block_on(model_check(&config_path, empty_model_request())).expect_err("refused");
        let response = check_error_response(error);
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = block_on(axum::body::to_bytes(response.into_body(), 4096)).expect("body");
        let json: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
        assert_eq!(json["code"], "provider.no_models_picked");
    }

    #[test]
    fn an_unknown_source_without_an_address_is_a_typed_404() {
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("config.toml");
        seed(&config_path);

        let error = block_on(model_check(
            &config_path,
            ModelCheckRequest {
                name: "nope".to_owned(),
                model: "some-model".to_owned(),
                ..ModelCheckRequest::default()
            },
        ))
        .expect_err("refused");
        assert_eq!(check_error_response(error).status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_draft_on_another_origin_may_not_borrow_the_saved_key_for_a_dial() {
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("config.toml");
        seed(&config_path);
        std::fs::write(
            config_path.with_file_name(".env"),
            "DEEPSEEK_API_KEY=sk-saved\n",
        )
        .expect("env fixture");

        let error = block_on(model_check(
            &config_path,
            ModelCheckRequest {
                name: "deepseek".to_owned(),
                model: "pro".to_owned(),
                base_url: "https://elsewhere.example/v1".to_owned(),
                ..ModelCheckRequest::default()
            },
        ))
        .expect_err("refused");
        assert_eq!(check_error_response(error).status(), StatusCode::CONFLICT);
    }

    #[test]
    fn a_decision_wire_is_refused_before_any_dial() {
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("config.toml");
        seed(&config_path);

        let error = block_on(model_check(
            &config_path,
            ModelCheckRequest {
                name: "deepseek".to_owned(),
                model: "pro".to_owned(),
                kind: "typesafe".to_owned(),
                ..ModelCheckRequest::default()
            },
        ))
        .expect_err("refused");
        assert_eq!(
            check_error_response(error).status(),
            StatusCode::NOT_IMPLEMENTED
        );
    }

    #[test]
    fn an_unsupported_kind_is_refused_before_any_dial() {
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("config.toml");
        seed(&config_path);

        let error = block_on(model_check(
            &config_path,
            ModelCheckRequest {
                name: "deepseek".to_owned(),
                model: "pro".to_owned(),
                kind: "not-a-wire".to_owned(),
                ..ModelCheckRequest::default()
            },
        ))
        .expect_err("refused");
        assert_eq!(
            check_error_response(error).status(),
            StatusCode::BAD_REQUEST
        );
    }

    /// The verdict table over the provider error taxonomy: each variant lands
    /// on the desktop's reason union the way Go's classifier does.
    #[test]
    fn the_verdict_table_reads_the_provider_taxonomy() {
        let auth = ProviderError::Auth {
            provider: "p".to_owned(),
            key_env: String::new(),
            key_source: String::new(),
            status: 401,
            has_key: true,
            body: "{\"error\":{\"message\":\"bad key\"}}".to_owned(),
        };
        assert_eq!(classify_model_check(&auth), ("unknown", "auth", 401));

        let rate = ProviderError::Api {
            provider: "p".to_owned(),
            status: 429,
            body: String::new(),
            trace_id: String::new(),
            tool_context: String::new(),
        };
        assert_eq!(
            classify_model_check(&rate),
            ("unknown", "rate_limited", 429)
        );

        let missing = ProviderError::Api {
            provider: "p".to_owned(),
            status: 404,
            body: "{\"error\":{\"code\":\"model_not_found\"}}".to_owned(),
            trace_id: String::new(),
            tool_context: String::new(),
        };
        assert_eq!(
            classify_model_check(&missing),
            ("unavailable", "not_found", 404)
        );

        let rejected = ProviderError::Api {
            provider: "p".to_owned(),
            status: 400,
            body: "{\"error\":{\"message\":\"no\"}}".to_owned(),
            trace_id: String::new(),
            tool_context: String::new(),
        };
        assert_eq!(
            classify_model_check(&rejected),
            ("unknown", "rejected", 400)
        );

        let down = ProviderError::Api {
            provider: "p".to_owned(),
            status: 502,
            body: String::new(),
            trace_id: String::new(),
            tool_context: String::new(),
        };
        assert_eq!(classify_model_check(&down), ("unknown", "network", 502));

        let stream = ProviderError::StreamPayload {
            provider: "p".to_owned(),
            message: "nope".to_owned(),
            code: "model_not_found".to_owned(),
            kind: String::new(),
            param: String::new(),
        };
        assert_eq!(
            classify_model_check(&stream),
            ("unavailable", "not_found", 0)
        );

        let stream_rate = ProviderError::StreamPayload {
            provider: "p".to_owned(),
            message: "slow".to_owned(),
            code: String::new(),
            kind: "rate_limit_error".to_owned(),
            param: String::new(),
        };
        assert_eq!(
            classify_model_check(&stream_rate),
            ("unknown", "rate_limited", 0)
        );

        let stream_other = ProviderError::StreamPayload {
            provider: "p".to_owned(),
            message: "nope".to_owned(),
            code: String::new(),
            kind: String::new(),
            param: String::new(),
        };
        assert_eq!(
            classify_model_check(&stream_other),
            ("unknown", "rejected", 0)
        );

        let timeout = ProviderError::Timeout {
            message: "late".to_owned(),
        };
        assert_eq!(classify_model_check(&timeout), ("unknown", "timeout", 0));

        let interrupted = ProviderError::StreamInterrupted {
            reason: "cut".to_owned(),
            message: "cut".to_owned(),
        };
        assert_eq!(
            classify_model_check(&interrupted),
            ("unknown", "network", 0)
        );

        let decode = ProviderError::StreamDecode {
            provider: "p".to_owned(),
            payload: "not json".to_owned(),
            message: "bad".to_owned(),
        };
        assert_eq!(classify_model_check(&decode), ("unknown", "rejected", 0));
    }

    #[test]
    fn the_detail_is_the_endpoint_s_words_with_the_probe_key_removed() {
        let error = ProviderError::Api {
            provider: "p".to_owned(),
            status: 400,
            body: "key sk-live-secret-123 rejected".to_owned(),
            trace_id: String::new(),
            tool_context: String::new(),
        };
        let detail = model_check_detail(&error, "sk-live-secret-123");
        assert!(!detail.contains("sk-live-secret-123"), "{detail}");
        assert!(detail.contains("***"), "{detail}");

        let timeout = ProviderError::Timeout {
            message: "late".to_owned(),
        };
        assert_eq!(model_check_detail(&timeout, "sk-live-secret-123"), "");
    }

    #[test]
    fn a_local_address_is_named_as_one() {
        assert!(loopback_endpoint("http://127.0.0.1:11434/v1"));
        assert!(loopback_endpoint("http://localhost:11434"));
        assert!(loopback_endpoint("http://[::1]:11434"));
        assert!(!loopback_endpoint("https://api.deepseek.com"));
        assert_eq!(
            local_timeout_name("timeout", "http://127.0.0.1:11434"),
            "local_timeout"
        );
        assert_eq!(
            local_timeout_name("timeout", "https://api.deepseek.com"),
            "timeout"
        );
        assert_eq!(local_timeout_name("auth", "http://127.0.0.1:11434"), "auth");
    }

    /// The raw answer one check dial expects, with or without the tools
    /// array: the reject body is a vendor-shaped 400, the pass body a
    /// minimal SSE stream.
    const TOOLS_REJECT_BODY: &str = r#"{"error":{"message":"tools not supported","type":"invalid_request_error","param":"tools"}}"#;

    fn reject_response() -> String {
        format!(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            TOOLS_REJECT_BODY.len(),
            TOOLS_REJECT_BODY
        )
    }

    const STREAM_OK: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"OK\"}}]}\n\ndata: [DONE]\n\n";

    /// One engine: every dial carrying the probe tool is rejected, every dial
    /// without one streams (Go's `errToolsUnsupported` observation).
    async fn engine_without_tools() -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            let header_end = buf
                                .windows(4)
                                .position(|window| window == b"\r\n\r\n")
                                .map(|at| at + 4);
                            if let Some(at) = header_end {
                                let length = buf[..at]
                                    .split(|b| *b == b'\n')
                                    .rev()
                                    .find_map(|line| {
                                        let line =
                                            String::from_utf8_lossy(line).to_ascii_lowercase();
                                        line.strip_prefix("content-length:")?
                                            .trim()
                                            .parse::<usize>()
                                            .ok()
                                    })
                                    .unwrap_or(0);
                                if buf.len() >= at + length {
                                    break;
                                }
                            }
                        }
                    }
                }
                let with_tools = buf.windows(14).any(|window| window == b"reasonix_probe");
                let canned = if with_tools {
                    reject_response()
                } else {
                    STREAM_OK.to_owned()
                };
                let _ = sock.write_all(canned.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        format!("http://{addr}")
    }

    /// A model that answers chat but refuses the tools array is unavailable
    /// for a reason named by re-asking without the array, not by its wording.
    #[tokio::test]
    async fn an_endpoint_that_refuses_tools_is_named_by_the_retry() {
        let base_url = engine_without_tools().await;
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("config.toml");

        let view = model_check(
            &config_path,
            ModelCheckRequest {
                model: "local-model".to_owned(),
                base_url,
                ..ModelCheckRequest::default()
            },
        )
        .await
        .expect("checked");
        assert_eq!(view.status, "unavailable");
        assert_eq!(view.reason, "tools");
        assert_eq!(view.http_status, 0);
    }

    /// The pass arm: the same dial through the real client proves the model
    /// available with no reason carried.
    #[tokio::test]
    async fn a_streaming_model_is_available() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let mut buf = vec![0u8; 8192];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(STREAM_OK.as_bytes()).await;
            let _ = sock.shutdown().await;
        });
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("config.toml");

        let view = model_check(
            &config_path,
            ModelCheckRequest {
                model: "local-model".to_owned(),
                base_url: format!("http://{addr}"),
                ..ModelCheckRequest::default()
            },
        )
        .await
        .expect("checked");
        assert_eq!(view.model, "local-model");
        assert_eq!(view.status, "available");
        assert_eq!(view.reason, "");
        assert_eq!(view.http_status, 0);
        assert_eq!(view.detail, "");
    }

    /// A hard rejection of both dials (tools and no tools) keeps the endpoint's
    /// own words in the detail, status unknown and reason rejected.
    #[tokio::test]
    async fn a_rejecting_endpoint_reports_rejected_with_its_words() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = vec![0u8; 8192];
                let _ = sock.read(&mut buf).await;
                let _ = sock.write_all(reject_response().as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        let tmp = crate::test_support::tempdir();
        let config_path = tmp.path().join("config.toml");

        let view = model_check(
            &config_path,
            ModelCheckRequest {
                model: "local-model".to_owned(),
                base_url: format!("http://{addr}"),
                ..ModelCheckRequest::default()
            },
        )
        .await
        .expect("checked");
        assert_eq!(view.status, "unknown");
        assert_eq!(view.reason, "rejected");
        assert_eq!(view.http_status, 400);
        assert!(
            view.detail.contains("tools not supported"),
            "{}",
            view.detail
        );
    }
}
