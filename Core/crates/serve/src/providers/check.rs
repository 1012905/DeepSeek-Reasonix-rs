//! `POST /providers/check` and the health-settings pair: asking a saved source
//! what it still is, and whether the desktop runs those checks at all.
//!
//! A check writes nothing anywhere — it is the add flow's probe re-run against
//! what is saved, laid over the form's unsaved state. A refusal is a finding,
//! not a request failure: the row has to say what went wrong, and a bare status
//! code would leave it with nothing to show.

use std::collections::BTreeMap;
use std::path::Path;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use super::probe::{ProbeFailure, run_probe, scrub_key};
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
}
