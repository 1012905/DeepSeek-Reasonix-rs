//! The network pane's three verbs (Go `serve/network.go:14,:19,:37`, registered
//! at `hub_settings.go:31-33`): the read projects the stored proxy settings with
//! every credential masked, the write composes them back through the user
//! config, and the diagnose walks the live path to the active provider. The
//! probe machine is `reasonix_provider::diagnose`; the pane adds only the
//! `auth` row, because the selected entry and its key are the frontend's facts.
//!
//! The secret rides the user config, exactly where Go writes it
//! (`control/network.go:72-81`) and where `reasonix-config` already reads it back
//! (`[network.proxy].password`): no route through the provider API-key
//! credentials file exists here, because a second place a password lands is a
//! second place it can leak.

use std::path::Path;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde::Deserialize;

use reasonix_config::{Config, NetworkSettings, ProxyMode, ProxyTarget};
use reasonix_provider::ProbeParam;
use reasonix_provider::diagnose::{
    DiagnoseReport, Diagnosis, Probe, ProbeAdviceCode, ProbeClock, ProbeCode, ProbeStep,
    ProxyDecision, SystemClock, SystemPath, auth_status, diagnose_report,
};

use crate::refuse::{self, Reason, read_lenient, refuse_response, save_refusal};
use crate::router::{RouterState, method_not_allowed_response, write_json};
use crate::title_provider::proxy_endpoint_of;

/// Go's `registerMachineSettingsRoutes` proxy block: the read, the save and the
/// live probe, on the machine mux, so a window with no runtime open still
/// answers them.
pub(crate) fn network_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/network",
            get(read_network)
                .post(save_network)
                .fallback(method_not_allowed_response),
        )
        // Go registers the POST only (`hub_settings.go:33`), so any other verb
        // on this path is the family's own typed 405, not the hub fallthrough.
        .route(
            "/network/diagnose",
            post(diagnose_network).fallback(method_not_allowed_response),
        )
}

/// Go's fallback sentence for a config it cannot read (`control/network.go:37-40`).
const UNREADABLE: &str = "读不到配置";

/// Go's `config.Load` skips an absent file and fails only when the path cannot
/// be resolved or read, so the strict loader is its counterpart. Divergence: Go
/// warns and answers defaults for bytes that will not parse; this pane says so.
fn settings_at(path: &Path) -> NetworkSettings {
    match Config::load_strict(&[path]) {
        Ok(config) => config.network_settings(&config.default_model),
        Err(_) => NetworkSettings {
            mode: reasonix_config::ProxyMode::Auto.as_str().to_owned(),
            effective: UNREADABLE.to_owned(),
            ..NetworkSettings::default()
        },
    }
}

async fn read_network(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&settings_at(path))
}

/// The body carries the pane's fields plus the two arms the settings themselves
/// cannot state: a password to store, and a request to drop the stored one.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SaveBody {
    #[serde(flatten)]
    settings: NetworkSettings,
    password: String,
    clear_password: bool,
}

async fn save_network(State(state): State<RouterState>, request: Request<Body>) -> Response {
    let body = match read_lenient::<SaveBody>(request).await {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    // Go folds both answers into 400 `network.rejected`
    // (`serve/network.go:29-31`); a write the file refused is not the user's
    // mistake, so it keeps the shared save-failure identity instead.
    if let Err(error) =
        config.apply_network_input(&body.settings, &body.password, body.clear_password)
    {
        let detail = reasonix_config::redact_proxy_url(&error.to_string());
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::with_detail(refuse::NETWORK_REJECTED, detail),
        );
    }
    if let Err(error) = config.save_to_in(binding, path) {
        return save_refusal(refuse::SETTINGS_SAVE_FAILED, &error);
    }
    write_json(&settings_at(path))
}

/// Go's `diagnoseNetwork` deadline (`serve/network.go:39`): the failure being
/// diagnosed is often a hang, so the diagnosis cannot be allowed to hang too.
/// The walk is bounded per layer by the machine; what is left when it returns is
/// the auth ask's bound.
const DIAGNOSE_BUDGET: Duration = Duration::from_secs(30);

/// Go `serve/network.go:37-43`: the request body is ignored and the answer is
/// always 200 — every failure this verb can meet is a row, never a refusal,
/// because the pane's whole purpose is to show a red row.
async fn diagnose_network(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&diagnose_at(path).await)
}

/// Go `control/network.go:92-107`, the caller's shape: two reads that end the
/// answer where they sit, then the walk, then the auth row only when the walk
/// reached a green last layer.
async fn diagnose_at(path: &Path) -> DiagnoseReport {
    let clock = SystemClock::default();
    let config = match Config::load_strict(&[path]) {
        Ok(config) => config,
        Err(error) => {
            let detail = reasonix_config::redact_proxy_url(&error.to_string());
            let plan = Diagnosis::ConfigUnreadable { detail: &detail };
            return diagnose_report(&plan, &SystemPath, &clock).await;
        }
    };
    let reference = config.default_model.trim();
    let entry = (!reference.is_empty())
        .then(|| config.resolve_model(reference))
        .flatten();
    let Some(entry) = entry else {
        return no_provider(&clock).await;
    };
    let endpoint = entry.base_url.trim();
    if endpoint.is_empty() {
        return no_provider(&clock).await;
    }
    let (plan, dial_through) = proxy_plan(&config, endpoint);
    let mut report = diagnose_report(&plan, &SystemPath, &clock).await;
    // Go: `if len(probes) == 0 || !probes[len(probes)-1].OK { return probes }`.
    // The ordering is the contract: an unasked credential must not read as a
    // rejected one, and a broken lower layer makes any answer above it meaningless.
    if report.probes.last().is_some_and(|row| row.ok) {
        let left =
            DIAGNOSE_BUDGET.saturating_sub(Duration::from_millis(clock.now_ms().max(0) as u64));
        report
            .probes
            .push(auth_row(&entry, endpoint, dial_through, left).await);
    }
    report
}

/// Go `control/network.go:97-100`: nothing to reach, so no layer was asked.
async fn no_provider(clock: &SystemClock) -> DiagnoseReport {
    diagnose_report(&Diagnosis::NoProvider, &SystemPath, clock).await
}

/// The proxy ruling the walk diagnoses, plus the endpoint the auth ask dials
/// through. `Off` and `Direct` are separate rows because they are separate
/// readings of the same setting: one says the user turned the proxy off, the
/// other says this address was never the proxy's to carry.
fn proxy_plan<'a>(
    config: &Config,
    endpoint: &'a str,
) -> (Diagnosis<'a>, Option<reasonix_provider::ProxyEndpoint>) {
    let spec = config.network_proxy_spec();
    let getenv = |name: &str| std::env::var(name).unwrap_or_default();
    let off = ProxyMode::normalize(&spec.mode) == ProxyMode::Off;
    match spec.endpoint(ProxyTarget::from_url(endpoint), &getenv) {
        Err(error) => (
            Diagnosis::Walk {
                endpoint,
                proxy: ProxyDecision::Invalid {
                    detail: reasonix_config::redact_proxy_url(&error.to_string()),
                },
            },
            None,
        ),
        Ok(None) => (
            Diagnosis::Walk {
                endpoint,
                proxy: if off {
                    ProxyDecision::Off
                } else {
                    ProxyDecision::Direct
                },
            },
            None,
        ),
        Ok(Some(url)) => {
            // Go spells the `via` row with `RedactProxyURL` (diagnose.go:141,:146),
            // which keeps the username and masks the password, so the pane's
            // proxy row and its settings read cannot disagree.
            let redacted = reasonix_config::redact_proxy_url(&url.to_url());
            let dialed = proxy_endpoint_of(url);
            (
                Diagnosis::Walk {
                    endpoint,
                    proxy: ProxyDecision::Via {
                        endpoint: dialed.clone(),
                        redacted,
                    },
                },
                Some(dialed),
            )
        }
    }
}

/// Go `control/network.go:112-160`. The row is built here because the selected
/// entry and its key are the frontend's facts; the ask itself is the machine's.
/// A key is never written to a `detail`, a log, or the answer.
async fn auth_row(
    entry: &reasonix_config::ProviderEntry,
    endpoint: &str,
    proxy: Option<reasonix_provider::ProxyEndpoint>,
    budget: Duration,
) -> Probe {
    let clock = SystemClock::default();
    let mut row = Probe {
        step: ProbeStep::Auth,
        ok: false,
        detail: String::new(),
        duration_ms: 0,
        advice: None,
        code: None,
        advice_code: None,
        params: None,
    };
    if entry.base_url.trim().is_empty() {
        row.detail = "没有可用的模型配置".to_owned();
        row.code = Some(ProbeCode::AuthNoModel);
        return row;
    }
    let key = entry.resolved_api_key.trim();
    if key.is_empty() {
        row.detail = "没有找到 API key".to_owned();
        row.code = Some(ProbeCode::AuthNoKey);
        row.advice = Some("网络这一侧是通的，缺的是 key —— 去「模型」那页填".to_owned());
        row.advice_code = Some(ProbeAdviceCode::AuthNoKeyAdvice);
        row.duration_ms = clock.now_ms();
        return row;
    }
    match auth_status(endpoint, proxy.as_ref(), key, budget).await {
        // Go carries a transport failure with no code at all: the walk already
        // named the layer, and re-asking it here would invent a second one.
        Err(failure) => row.detail = failure.detail().to_owned(),
        Ok(status) => {
            let mut params = std::collections::BTreeMap::new();
            params.insert("status".to_owned(), ProbeParam::Number(i64::from(status)));
            row.duration_ms = clock.now_ms();
            row.params = Some(params);
            match status {
                401 | 403 => {
                    row.detail = format!("key 被拒了 — HTTP {status}");
                    row.code = Some(ProbeCode::AuthRejected);
                    row.advice = Some("网络通了，是 key 的问题，去「模型」那页换一个".to_owned());
                    row.advice_code = Some(ProbeAdviceCode::AuthRejectedAdvice);
                }
                500..=u16::MAX => {
                    row.detail = format!("对面出错了 — HTTP {status}");
                    row.code = Some(ProbeCode::AuthServerError);
                    row.advice = Some("不是你的配置问题，是服务端；过一会儿再试".to_owned());
                    row.advice_code = Some(ProbeAdviceCode::AuthServerErrorAdvice);
                }
                // Some endpoints answer 404 to /models and still work; the
                // credential was accepted either way, which is what this asks.
                _ => {
                    row.ok = true;
                    row.detail = format!("key 可用 — HTTP {status}");
                    row.code = Some(ProbeCode::AuthOk);
                }
            }
        }
    }
    row
}

#[cfg(test)]
#[path = "network_tests.rs"]
mod tests;
