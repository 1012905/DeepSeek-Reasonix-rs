//! `POST /providers/health`: what a saved source still answers, with no
//! completion and no write behind it (Go `serve/provider_health.go` over
//! `model/providerhealth`).
//!
//! The two halves of the reading stay apart on purpose: an endpoint that lists
//! its models is reachable, which says nothing about whether the account can
//! still generate, and a balance the wallet endpoint confirms says nothing about
//! the listing. A source with no credential is a finding, never a refusal — the
//! pane has to say which of the two the person has to fix.
//!
//! Go holds each read for a minute (`providerhealth/cache.go`); this one answers
//! fresh per call, so the coalescing that keeps a second open of the picker free
//! is not ported. Each step carries Go's own probe budget, and the two run in
//! sequence, which is the same ceiling the control's single window gave them.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::response::Response;
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use reasonix_config::Config;

use crate::balance::WalletFailure;
use crate::refuse::{decode_body, not_found};
use crate::router::{RouterState, write_json};

use super::check::resolve_key;
use super::probe::{ProbeFailure, ProbeReason, run_probe};
use super::protocols::can_list_models;

/// Go's per-probe window in `providerhealth/check.go`, and the whole read is
/// twice that, which is the window `control.ProviderHealth` set around both.
const STEP_BUDGET: Duration = Duration::from_secs(6);

/// Go `providerhealth.Reading`. Every key travels on every arm: the shell maps a
/// missing field onto the same label as an unknown one, and the difference
/// between "no balance endpoint was declared" and "the balance could not be
/// read" is the difference between two things to do.
#[derive(Debug, Serialize, PartialEq, Eq)]
struct Reading {
    connection: &'static str,
    wallet: &'static str,
    #[serde(rename = "checkedAt")]
    checked_at: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct HealthRequest {
    name: String,
}

pub(crate) fn routes() -> Router<RouterState> {
    Router::new().route(
        "/providers/health",
        post(health).fallback(super::wrong_method),
    )
}

async fn health(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let Ok(body) = decode_body::<HealthRequest>(request.into_body()).await else {
        return crate::refuse::bad_body();
    };
    let name = body.name.trim();
    let config = super::load_config(&state.config_path);
    match read(&config, &state.credentials_path, name).await {
        Some(reading) => write_json(&reading),
        None => not_found("provider", name),
    }
}

/// The reading for one saved source, or `None` when the name is not one this
/// desktop can probe: an unsaved source and a source the access list withholds
/// are the same absence to the pane, and neither is worth a round trip.
async fn read(config: &Config, credentials: &Path, name: &str) -> Option<Reading> {
    if !config.desktop.provider_health_checks {
        return Some(Reading {
            connection: "disabled",
            wallet: "unknown",
            checked_at: 0,
        });
    }
    let saved = config
        .provider(name)
        .filter(|_| offered(config, name))
        .cloned()?;
    let key = resolve_key(credentials, &saved.api_key_env);
    let declared_balance = !saved.balance_url.trim().is_empty();
    let mut reading = Reading {
        connection: "unknown",
        wallet: if declared_balance {
            "unknown"
        } else {
            "unsupported"
        },
        checked_at: 0,
    };
    if saved.requires_api_key() && key.is_empty() {
        // A source the Checker was reached for carries its moment, even one the
        // credential answers for; only the pane that never checks reports none.
        return Some(Reading {
            connection: "missing_key",
            checked_at: now_millis(),
            ..reading
        });
    }
    if can_list_models(&saved.kind) {
        reading.connection = listing_state(&saved.base_url, &key).await;
    }
    if declared_balance {
        reading.wallet = wallet_state(&saved.balance_url, &saved.balance_format, &key).await;
    }
    reading.checked_at = now_millis();
    Some(reading)
}

/// Go `Config.ProviderAdded`: no list is every source, an explicit list is only
/// its members.
fn offered(config: &Config, name: &str) -> bool {
    config
        .desktop
        .provider_access
        .as_ref()
        .is_none_or(|access| access.iter().any(|listed| listed == name))
}

async fn listing_state(base: &str, key: &str) -> &'static str {
    match tokio::time::timeout(STEP_BUDGET, run_probe(base, key)).await {
        Err(_) => "timeout",
        Ok(Ok(_)) => "reachable",
        Ok(Err(fail)) => connection_state(&fail),
    }
}

/// Go `connectionState`, read from the identity the probe carries rather than
/// from its sentence. The status ladder only speaks when the endpoint answered
/// with one; every other finding is already named by the reason.
fn connection_state(fail: &ProbeFailure) -> &'static str {
    if let Some(status) = status_of(fail) {
        return status_state(status, &fail.body);
    }
    match fail.reason {
        ProbeReason::RedirectRefused => "redirect_refused",
        ProbeReason::Timeout => "timeout",
        ProbeReason::Unreachable => "unreachable",
        // Go's listing does not filter by chat model, so a relay that names only
        // embeddings answered: it is reachable, and whether it can generate is
        // the other half of the reading.
        ProbeReason::NoChatModels => "reachable",
        _ => "unknown",
    }
}

fn status_of(fail: &ProbeFailure) -> Option<u16> {
    fail.params
        .get("status")
        .and_then(Value::as_u64)
        .and_then(|status| u16::try_from(status).ok())
}

fn status_state(status: u16, body: &str) -> &'static str {
    if quota_exhausted(body) {
        return "quota_exhausted";
    }
    match status {
        401 | 403 => "auth",
        402 => "payment_required",
        429 => "rate_limited",
        408 | 504 => "timeout",
        500.. => "unreachable",
        _ => "unknown",
    }
}

/// Go `quotaExhausted`: the envelope's own machine-readable fields, not its
/// prose. A body that is not an OpenAI-shaped error object proves nothing.
fn quota_exhausted(body: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    let Some(error) = value.get("error") else {
        return false;
    };
    error
        .get("code")
        .and_then(Value::as_str)
        .filter(|code| *code == "insufficient_quota")
        .is_some()
        || error
            .get("type")
            .and_then(Value::as_str)
            .filter(|kind| *kind == "insufficient_quota")
            .is_some()
}

async fn wallet_state(url: &str, declared: &str, key: &str) -> &'static str {
    let read = crate::balance::fetch(url, declared.trim(), key);
    match tokio::time::timeout(STEP_BUDGET, read).await {
        Err(_) => "unknown",
        Ok(Ok(balance)) => {
            if balance.available {
                "available"
            } else {
                "insufficient"
            }
        }
        Ok(Err((WalletFailure::Unauthorized, _))) => "auth",
        Ok(Err(_)) => "unknown",
    }
}

fn now_millis() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn failure(reason: ProbeReason, status: Option<u64>, body: &str) -> ProbeFailure {
        let mut params = serde_json::Map::new();
        if let Some(status) = status {
            params.insert("status".to_owned(), json!(status));
        }
        ProbeFailure {
            reason,
            detail: String::new(),
            params,
            body: body.to_owned(),
        }
    }

    /// The status ladder is Go's, arm for arm, including the quota read that
    /// outranks it and the two timeouts a status can carry.
    #[test]
    fn each_status_lands_on_the_state_the_reference_names() {
        for (status, want) in [
            (401, "auth"),
            (403, "auth"),
            (402, "payment_required"),
            (429, "rate_limited"),
            (408, "timeout"),
            (504, "timeout"),
            (500, "unreachable"),
            (503, "unreachable"),
            (404, "unknown"),
            (400, "unknown"),
        ] {
            let fail = failure(ProbeReason::Unauthorized, Some(status), "");
            assert_eq!(connection_state(&fail), want, "status {status}");
        }
    }

    /// A finding with no status is named by its reason: the transport's own
    /// timeout, a refused redirect, a socket that never opened, and a listing
    /// that answered with no chat model in it.
    #[test]
    fn a_statusless_finding_keeps_its_own_identity() {
        for (reason, want) in [
            (ProbeReason::RedirectRefused, "redirect_refused"),
            (ProbeReason::Timeout, "timeout"),
            (ProbeReason::Unreachable, "unreachable"),
            (ProbeReason::NoChatModels, "reachable"),
            (ProbeReason::AddressMissing, "unknown"),
            (ProbeReason::Failed, "unknown"),
        ] {
            let fail = failure(reason, None, "");
            assert_eq!(connection_state(&fail), want, "{reason:?}");
        }
    }

    #[test]
    fn the_quota_is_read_from_the_envelope_fields() {
        for body in [
            r#"{"error":{"code":"insufficient_quota"}}"#,
            r#"{"error":{"type":"insufficient_quota"}}"#,
            r#"{"error":{"code":"insufficient_quota","message":"no credit left"}}"#,
        ] {
            assert!(quota_exhausted(body), "{body}");
            assert_eq!(status_state(429, body), "quota_exhausted", "{body}");
        }
        for body in [
            "",
            "not json",
            r#"{"error":{"message":"insufficient_quota reached"}}"#,
            r#"{"error":"insufficient_quota"}}"#,
            r#"{"error":{"code":"rate_limit_exceeded"}}"#,
            r#"{"code":"insufficient_quota"}"#,
        ] {
            assert!(!quota_exhausted(body), "{body}");
        }
    }

    /// The desktop's access list decides "saved" alongside the entry table: no
    /// list is every source, an explicit list is only its members, and an empty
    /// one is none of them.
    #[test]
    fn the_access_list_decides_which_saved_source_is_probed() {
        let mut config = Config::default();
        assert!(offered(&config, "anything"));
        config.desktop.provider_access = Some(vec!["listed".to_owned()]);
        assert!(offered(&config, "listed"));
        assert!(!offered(&config, "unlisted"));
        config.desktop.provider_access = Some(Vec::new());
        assert!(
            !offered(&config, "listed"),
            "an explicit empty list is none"
        );
    }
}
