//! The window/desktop config panes this lane mounts (W2c): the tray and
//! notification switches the hub host mux carries, the trace-export, mods and
//! surface-slot panes the runtime mux carries, and the web-access pane the
//! machine-settings mux carries. Each handler reads and writes the user file
//! the appearance route binds, and answers with the view rendered from what
//! it saved.
//!
//! Rust has no live push channel to running sinks (Go's `Notifications.Store`
//! and `Tray.ApplyTrayPrefs`): a save rides the next read, which is what the
//! disk watch takes per pass.

use std::collections::BTreeMap;
use std::path::Path;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use reasonix_agent::web::SearxngProbe;
use reasonix_config::mutator::bounds;
use reasonix_config::notifications::{NotificationsSection, PhoneNotificationsSection};
use reasonix_config::web_access::{
    KNOWN_FETCH_BACKENDS, KNOWN_SEARCH_BACKENDS, PAID_WEB_BACKENDS, normalize_web_backends,
    validate_searxng_url,
};
use reasonix_config::{Config, mutator};

use crate::providers::listing::slot_has_key;
use crate::refuse::{
    self, MODS_INVALID_BUDGET, MODS_WITHHELD, NOTIFICATIONS_REJECTED,
    OBSERVABILITY_ENDPOINT_CREDENTIALS, OBSERVABILITY_ENDPOINT_INVALID,
    OBSERVABILITY_HEADER_ENV_INVALID, OBSERVABILITY_HEADER_INVALID, OBSERVABILITY_SAVE_FAILED,
    PEER_SETTINGS_UNWRITABLE, Reason, SURFACE_TOO_MANY_SLOTS, TRAY_REJECTED,
    WEB_ACCESS_BAD_SEARXNG_URL, WEB_ACCESS_SAVE_FAILED, WEB_ACCESS_UNKNOWN_BACKEND,
    read_lenient_bounded, refuse_response,
};
use crate::router::{RouterState, write_json, write_json_cached};

/// Go's cap on every body these panes take (`tray.go:166`,
/// `observability.go:31`, `mods.go:35`, `web_access_settings.go:24`).
const PANE_BODY_LIMIT: usize = 4 << 10;

/// The tray and notification switches (Go `registerTrayRoutes` `tray.go:160`
/// and `registerNotifyRoutes` `notifications.go:42`): the hub's host mux,
/// mounted once — a kernel reached over the network would fire on its own
/// machine rather than the watcher's, which the reach table answers for.
pub(crate) fn host_window_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/tray/prefs",
            get(read_tray_prefs)
                .put(write_tray_prefs)
                .fallback(wrong_method),
        )
        .route(
            "/notifications",
            get(read_notify_prefs)
                .put(write_notify_prefs)
                .fallback(wrong_method),
        )
}

/// The trace-export, mods and surface-slot panes (Go
/// `registerObservabilityRoutes` `observability.go:10`, `registerModRoutes`
/// `mods.go:24`, `registerSurfaceRoutes`' slot pair `surfaces.go:21-22`): the
/// runtime mux, so a pane reaches them beside the session it configures.
pub(crate) fn runtime_window_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/observability",
            get(read_observability)
                .post(save_observability)
                .fallback(wrong_method),
        )
        .route(
            "/mods/settings",
            get(read_mods_settings)
                .post(save_mods_settings)
                .fallback(wrong_method),
        )
        .route(
            "/surfaces",
            get(read_surface_slots)
                .post(assign_surface_slot)
                .fallback(wrong_method),
        )
}

/// The web-access pane (Go `registerWebAccessRoutes`
/// `web_access_settings.go:14-16`), which rides the machine-settings mux.
pub(crate) fn web_access_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/web-access-settings",
            get(read_web_access)
                .post(save_web_access)
                .fallback(wrong_method),
        )
        .route(
            "/web-access-settings/probe",
            post(probe_searxng).fallback(wrong_method),
        )
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

// ---------------------------------------------------------------------------
// /tray/prefs (Go tray.go:100-176)
// ---------------------------------------------------------------------------

/// What a window can be asked about its own status icon. `icon` is what the
/// setting asks for; `live` is whether this launch has one — the two differ
/// only until the next launch, and a panel showing both can say so.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TrayPrefsView {
    icon: bool,
    live: bool,
    close_to_tray: bool,
}

/// This build owns no tray host: the shell owns the icon, and nothing is live
/// until it puts one up and says so. `icon` and `closeToTray` are the file's
/// answers, which the shell reads at its next launch.
fn tray_prefs_view(config: &Config) -> TrayPrefsView {
    TrayPrefsView {
        icon: config.desktop_tray() != "off",
        live: false,
        close_to_tray: config.desktop_close_behavior() == "background",
    }
}

async fn read_tray_prefs(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&tray_prefs_view(&Config::load_for_edit(path)))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrayPrefsBody {
    #[serde(default)]
    icon: bool,
    #[serde(default)]
    close_to_tray: bool,
}

async fn write_tray_prefs(State(state): State<RouterState>, request: Request) -> Response {
    let body: TrayPrefsBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    // No icon, no backgrounding (tray.go:131-134): the icon half is decided
    // here; the live half is the shell's own, which re-reads the file at
    // launch — the one state this must never produce stays guarded there.
    let close_to_tray = body.close_to_tray && body.icon;
    let (tray_mode, behavior) = if body.icon {
        ("auto", if close_to_tray { "background" } else { "quit" })
    } else {
        ("off", "quit")
    };
    if let Err(error) = config.set_desktop_tray(tray_mode) {
        return tray_refusal(error);
    }
    if let Err(error) = config.set_desktop_close_behavior(behavior) {
        return tray_refusal(error);
    }
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&tray_prefs_view(&config)),
        Err(error) => tray_refusal(error),
    }
}

/// Go answers every tray save failure with one 409 (`tray.go:171-174`): a
/// switch that did not become what was asked for, not a server fault.
fn tray_refusal(error: impl std::fmt::Display) -> Response {
    refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(TRAY_REJECTED, error.to_string()),
    )
}

// ---------------------------------------------------------------------------
// /notifications (Go notifications.go:46-118)
// ---------------------------------------------------------------------------

/// The desktop notifications this window sends on the machine's behalf.
/// `enabled` gates the other five, which are what is worth interrupting for.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NotifyPrefsView {
    enabled: bool,
    turn_done: bool,
    approval: bool,
    ask: bool,
    feedback_reply: bool,
    disk_low: bool,
    sound: bool,
    phone: PhoneNotifyPrefsView,
}

/// Only the kind of occasion and a count are ever sent to a phone: the master
/// switch and which occasions it reports are the desktop's to decide.
#[derive(Serialize, Clone, Copy, Default, Deserialize)]
#[serde(default)]
struct PhoneNotifyPrefsView {
    enabled: bool,
    approval: bool,
    input: bool,
    error: bool,
}

fn notify_prefs_view(config: &Config) -> NotifyPrefsView {
    let n = &config.notifications;
    NotifyPrefsView {
        enabled: n.enabled,
        turn_done: n.turn_done,
        approval: n.approval_request,
        ask: n.ask_request,
        feedback_reply: n.feedback_reply,
        disk_low: n.disk_low,
        sound: n.sound,
        phone: PhoneNotifyPrefsView {
            enabled: n.phone.enabled,
            approval: n.phone.approval,
            input: n.phone.input,
            error: n.phone.error,
        },
    }
}

async fn read_notify_prefs(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&notify_prefs_view(&Config::load_for_edit(path)))
}

/// The whole section, decoded plainly: a page written before phone
/// notifications existed omits `phone`, which is kept as the file has it
/// rather than read as all off (`notifications.go:96-111`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NotifyPrefsBody {
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    turn_done: bool,
    #[serde(default)]
    approval: bool,
    #[serde(default)]
    ask: bool,
    #[serde(default)]
    feedback_reply: bool,
    #[serde(default)]
    disk_low: bool,
    #[serde(default)]
    sound: bool,
    phone: Option<PhoneNotifyPrefsView>,
}

async fn write_notify_prefs(State(state): State<RouterState>, request: Request) -> Response {
    // Go has no bounded read here (`notifications.go:102`); the crate's bounded
    // one is the recorded divergence — stricter, never weaker.
    let body: NotifyPrefsBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(_) => return refuse::missing_field("enabled"),
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    let phone = body
        .phone
        .map_or(config.notifications.phone.clone(), |phone| {
            PhoneNotificationsSection {
                enabled: phone.enabled,
                approval: phone.approval,
                input: phone.input,
                error: phone.error,
            }
        });
    config.set_notifications(NotificationsSection {
        enabled: body.enabled,
        turn_done: body.turn_done,
        approval_request: body.approval,
        ask_request: body.ask,
        feedback_reply: body.feedback_reply,
        disk_low: body.disk_low,
        sound: body.sound,
        phone,
    });
    match config.save_to_in(binding, path) {
        // Go answers from a fresh read of the file (`notifications.go:92`), so
        // the response is what the next read would answer too.
        Ok(()) => write_json(&notify_prefs_view(&Config::load_for_edit(path))),
        Err(error) => refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(NOTIFICATIONS_REJECTED, error.to_string()),
        ),
    }
}

// ---------------------------------------------------------------------------
// /observability (Go observability.go)
// ---------------------------------------------------------------------------

/// The user file's `[observability.otlp]` table. `headerEnvSet` says the named
/// variable has a value now; the value itself is never read back.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ObservabilitySettingsView {
    enabled: bool,
    endpoint: String,
    header_name: String,
    header_env: String,
    service_name: String,
    header_env_set: bool,
    path: String,
    applies: &'static str,
}

/// The export is built when a session opens, so a save reaches new sessions
/// only — the same applies word every pane of this family answers.
fn observability_view(config: &Config, path: &Path) -> ObservabilitySettingsView {
    let otlp = &config.observability.otlp;
    ObservabilitySettingsView {
        enabled: otlp.enabled,
        endpoint: otlp.endpoint.clone(),
        header_name: otlp.header_name.clone(),
        header_env: otlp.header_env.clone(),
        service_name: otlp.service_name.clone(),
        // Go reads `ResolveCredentialForRoot`, the process environment the
        // variable names: presence only, never the value.
        header_env_set: !otlp.header_env.trim().is_empty()
            && std::env::var(otlp.header_env.trim()).is_ok_and(|value| !value.trim().is_empty()),
        path: path.to_string_lossy().into_owned(),
        applies: "next_session",
    }
}

async fn read_observability(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&observability_view(&Config::load_for_edit(path), path))
}

/// A partial update: an absent field stays as the file has it.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ObservabilityPatchBody {
    enabled: Option<bool>,
    endpoint: Option<String>,
    header_name: Option<String>,
    header_env: Option<String>,
    service_name: Option<String>,
}

async fn save_observability(State(state): State<RouterState>, request: Request) -> Response {
    let body: ObservabilityPatchBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let config = Config::load_for_edit(path);
    // The patch is judged against a scratch config first
    // (`observability_edit.go:9-14`): a value the export could not use saves
    // nothing and answers the file's current table.
    let mut edit = Config::default();
    edit.observability.otlp = config.observability.otlp.clone();
    if let Err(error) = apply_observability_patch(&mut edit, &body) {
        return observability_refusal(error);
    }
    let mut config = config;
    config.observability.otlp = edit.observability.otlp;
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&observability_view(&config, path)),
        Err(error) => save_failed_refusal(OBSERVABILITY_SAVE_FAILED, error),
    }
}

fn apply_observability_patch(
    edit: &mut Config,
    body: &ObservabilityPatchBody,
) -> Result<(), mutator::MutatorError> {
    if let Some(endpoint) = &body.endpoint {
        edit.set_otlp_endpoint(endpoint)?;
    }
    if let Some(name) = &body.header_name {
        edit.set_otlp_header_name(name.trim())?;
    }
    if let Some(env) = &body.header_env {
        edit.set_otlp_header_env(env.trim())?;
    }
    if let Some(enabled) = body.enabled {
        edit.observability.otlp.enabled = enabled;
    }
    if let Some(service) = &body.service_name {
        edit.observability.otlp.service_name = service.trim().to_owned();
    }
    Ok(())
}

/// The config layer's four typed identities, mapped one refusal each
/// (`observability.go:44-55`); anything else is the write the file refused.
fn observability_refusal(error: mutator::MutatorError) -> Response {
    let (code, message) = match error {
        mutator::MutatorError::OtlpEndpointInvalid => (
            OBSERVABILITY_ENDPOINT_INVALID,
            "the endpoint must be an http or https address with a host",
        ),
        mutator::MutatorError::OtlpEndpointCredentials => (
            OBSERVABILITY_ENDPOINT_CREDENTIALS,
            "the endpoint must not carry credentials, a query or a fragment",
        ),
        mutator::MutatorError::OtlpHeaderInvalid => (
            OBSERVABILITY_HEADER_INVALID,
            "that is not a usable header name",
        ),
        mutator::MutatorError::OtlpHeaderEnvInvalid => (
            OBSERVABILITY_HEADER_ENV_INVALID,
            "the credential variable must start with OTEL_ or REASONIX_OTEL_",
        ),
        error => return save_failed_refusal(OBSERVABILITY_SAVE_FAILED, error),
    };
    refuse_response(StatusCode::BAD_REQUEST, &Reason::new(code, message))
}

fn save_failed_refusal(code: &'static str, error: impl std::fmt::Display) -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(code, error.to_string()),
    )
}

// ---------------------------------------------------------------------------
// /mods/settings (Go mods.go + control/mods.go:99-131)
// ---------------------------------------------------------------------------

/// The user file's `[mods]` table. `available` says the switch can be turned
/// on; until it can, saving `enabled=true` is refused.
#[derive(Serialize)]
struct ModsSettingsView {
    enabled: bool,
    hook_budget_ms: i64,
    path: String,
    available: bool,
    applies: &'static str,
}

fn mods_settings_view(config: &Config, path: &Path) -> ModsSettingsView {
    ModsSettingsView {
        enabled: config.mods.enabled,
        // A hand-edited negative reads as the default (`mods.go:88`).
        hook_budget_ms: config.mods.hook_budget_ms.max(0),
        path: path.to_string_lossy().into_owned(),
        // No mods runner exists in this build yet: the switch is not available
        // to turn on, the state the ledger row records until one lands.
        available: false,
        applies: "next_session",
    }
}

async fn read_mods_settings(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&mods_settings_view(&Config::load_for_edit(path), path))
}

#[derive(Deserialize)]
struct ModsPatchBody {
    enabled: Option<bool>,
    hook_budget_ms: Option<i64>,
}

async fn save_mods_settings(State(state): State<RouterState>, request: Request) -> Response {
    let body: ModsPatchBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if body.enabled.is_none() && body.hook_budget_ms.is_none() {
        return refuse::bad_body();
    }
    let (path, binding) = state.appearance.config_target();
    if let Some(budget) = body.hook_budget_ms
        && !(0..=bounds::MODS_HOOK_BUDGET_MAX_MS).contains(&budget)
    {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                MODS_INVALID_BUDGET,
                format!(
                    "a hook budget is 0 to {} milliseconds",
                    bounds::MODS_HOOK_BUDGET_MAX_MS
                ),
            ),
        );
    }
    if body.enabled == Some(true) {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                MODS_WITHHELD,
                "the Claude Code mods switch is not available yet",
            ),
        );
    }
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_mods(
        body.enabled.unwrap_or(config.mods.enabled),
        body.hook_budget_ms.unwrap_or(config.mods.hook_budget_ms),
    );
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&mods_settings_view(&config, path)),
        // The write behind `[mods]` is the one the peer settings share
        // (`mods.go:55` names the same code), so a failed write speaks it.
        Err(error) => save_failed_refusal(PEER_SETTINGS_UNWRITABLE, error),
    }
}

// ---------------------------------------------------------------------------
// /surfaces (Go surfaces.go:21-78)
// ---------------------------------------------------------------------------

/// Go `maxSurfaceSlots` (`surfaces.go:24`): placements live in a hand-edited
/// file, so the writer — not only the reader — bounds the map.
const MAX_SURFACE_SLOTS: usize = 64;

/// The `{slots}` map the shell reads (Go `writeJSONCached` at
/// `surfaces.go:26-33`); a config that will not load answers empty rather
/// than failing, which is where each extension's own suggestion applies.
#[derive(Serialize)]
struct SurfaceSlotsView {
    slots: BTreeMap<String, String>,
}

async fn read_surface_slots(State(state): State<RouterState>, headers: HeaderMap) -> Response {
    let (path, _) = state.appearance.config_target();
    let config = Config::load_for_edit(path);
    write_json_cached(
        &headers,
        &SurfaceSlotsView {
            slots: config.desktop.surface_slots,
        },
    )
}

#[derive(Deserialize)]
struct SurfaceSlotBody {
    surface: Option<String>,
    slot: Option<String>,
}

/// Go `assignSurfaceSlot`: an empty slot is the user taking the placement back
/// out of the chrome — a real choice, so it removes the entry. The ceiling
/// counts new surfaces only: re-assigning a recorded one never fails on size.
async fn assign_surface_slot(State(state): State<RouterState>, request: Request) -> Response {
    let body: SurfaceSlotBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let surface = body.surface.unwrap_or_default();
    let surface = surface.trim();
    let slot = body.slot.unwrap_or_default();
    let slot = slot.trim();
    // The names are a frontend's own vocabulary, so this end checks only that
    // they are names (`surfaces.go:50-55`).
    if surface.is_empty() || surface.len() > 128 || slot.len() > 64 {
        return refuse::missing_field("surface");
    }
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    if slot.is_empty() {
        config.desktop.surface_slots.remove(surface);
    } else {
        if !config.desktop.surface_slots.contains_key(surface)
            && config.desktop.surface_slots.len() >= MAX_SURFACE_SLOTS
        {
            return refuse_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                &Reason::new(
                    SURFACE_TOO_MANY_SLOTS,
                    "too many surface placements are recorded; clear one first",
                )
                .with_param("limit", MAX_SURFACE_SLOTS),
            );
        }
        config
            .desktop
            .surface_slots
            .insert(surface.to_owned(), slot.to_owned());
    }
    match config.save_to_in(binding, path) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        // Go `surfaces.go:70-72`: the write failure is the catch-all 500.
        Err(error) => refuse::http_error(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string()),
    }
}

// ---------------------------------------------------------------------------
// /web-access-settings (Go web_access_settings.go)
// ---------------------------------------------------------------------------

/// Where web_search and web_fetch may send things, as the user file holds it,
/// with the choices a window can offer. The lists are ordered: the first
/// backend is tried first, and a paid one only after the ones before failed.
#[derive(Serialize)]
struct WebAccessView {
    search_backends: Vec<String>,
    searxng_url: String,
    search_paid_allowed: Vec<String>,
    fetch_backends: Vec<String>,
    fetch_paid_allowed: Vec<String>,
    known_search_backends: Vec<&'static str>,
    known_fetch_backends: Vec<&'static str>,
    paid_backends: Vec<&'static str>,
    deepseek_api_ready: bool,
    video_url_passthrough: bool,
    path: String,
}

/// Whether a configured provider reaches the official DeepSeek API with a key
/// (`deepseek_api.go:17-31`): https, `api.deepseek.com`, no port, no user.
fn deepseek_api_ready(config: &Config, credentials_path: &Path) -> bool {
    config.providers.iter().any(|entry| {
        let raw = entry.base_url.trim();
        let Some((scheme, rest)) = raw.split_once("://") else {
            return false;
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        if !scheme.eq_ignore_ascii_case("https")
            || !authority.eq_ignore_ascii_case("api.deepseek.com")
            || authority.contains('@')
            || authority.contains(':')
        {
            return false;
        }
        !entry.requires_api_key() || slot_has_key(credentials_path, &entry.api_key_env)
    })
}

fn web_access_view(config: &Config, credentials_path: &Path, path: &Path) -> WebAccessView {
    WebAccessView {
        search_backends: config.tools.web_search_backends.clone(),
        searxng_url: config.tools.searxng_url.clone(),
        search_paid_allowed: config.tools.web_search_paid_allowed.clone(),
        fetch_backends: config.tools.web_fetch_backends.clone(),
        fetch_paid_allowed: config.tools.web_fetch_paid_allowed.clone(),
        known_search_backends: KNOWN_SEARCH_BACKENDS.to_vec(),
        known_fetch_backends: KNOWN_FETCH_BACKENDS.to_vec(),
        paid_backends: PAID_WEB_BACKENDS.to_vec(),
        deepseek_api_ready: deepseek_api_ready(config, credentials_path),
        video_url_passthrough: config.tools.video_url_passthrough,
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_web_access(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    let config = Config::load_for_edit(path);
    write_json(&web_access_view(&config, &state.credentials_path, path))
}

/// Carries only the fields a request set; the rest stay as the file has them.
/// An empty list is a value: it switches the chain off.
#[derive(Deserialize)]
struct WebAccessPatchBody {
    search_backends: Option<Vec<String>>,
    searxng_url: Option<String>,
    search_paid_allowed: Option<Vec<String>>,
    fetch_backends: Option<Vec<String>>,
    fetch_paid_allowed: Option<Vec<String>>,
    video_url_passthrough: Option<bool>,
}

/// The four lists the patch names, normalized whole before any of it is
/// written (`web_access_settings.go:66-72`), so a refused request leaves the
/// file as it was.
struct NormalizedLists {
    search: Option<Vec<String>>,
    search_paid: Option<Vec<String>>,
    fetch: Option<Vec<String>>,
    fetch_paid: Option<Vec<String>>,
}

fn normalized_lists(body: &WebAccessPatchBody) -> Result<NormalizedLists, mutator::MutatorError> {
    Ok(NormalizedLists {
        search: body
            .search_backends
            .as_ref()
            .map(|list| normalize_web_backends(list, &KNOWN_SEARCH_BACKENDS))
            .transpose()?,
        search_paid: body
            .search_paid_allowed
            .as_ref()
            .map(|list| normalize_web_backends(list, &PAID_WEB_BACKENDS))
            .transpose()?,
        fetch: body
            .fetch_backends
            .as_ref()
            .map(|list| normalize_web_backends(list, &KNOWN_FETCH_BACKENDS))
            .transpose()?,
        fetch_paid: body
            .fetch_paid_allowed
            .as_ref()
            .map(|list| normalize_web_backends(list, &PAID_WEB_BACKENDS))
            .transpose()?,
    })
}

async fn save_web_access(State(state): State<RouterState>, request: Request) -> Response {
    let body: WebAccessPatchBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if body.search_backends.is_none()
        && body.searxng_url.is_none()
        && body.search_paid_allowed.is_none()
        && body.fetch_backends.is_none()
        && body.fetch_paid_allowed.is_none()
        && body.video_url_passthrough.is_none()
    {
        return refuse::bad_body();
    }
    let lists = match normalized_lists(&body) {
        Ok(lists) => lists,
        Err(error) => return web_access_refusal(error),
    };
    if let Some(searxng_url) = &body.searxng_url
        && !searxng_url.trim().is_empty()
        && let Err(error) = validate_searxng_url(searxng_url)
    {
        return web_access_refusal(error);
    }

    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    if let Some(list) = lists.search {
        config.tools.web_search_backends = list;
    }
    if let Some(list) = lists.search_paid {
        config.tools.web_search_paid_allowed = list;
    }
    if let Some(list) = lists.fetch {
        config.tools.web_fetch_backends = list;
    }
    if let Some(list) = lists.fetch_paid {
        config.tools.web_fetch_paid_allowed = list;
    }
    if let Some(url) = &body.searxng_url {
        config.tools.searxng_url = url.trim().to_owned();
    }
    if let Some(passthrough) = body.video_url_passthrough {
        config.tools.video_url_passthrough = passthrough;
    }
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&web_access_view(&config, &state.credentials_path, path)),
        Err(error) => save_failed_refusal(WEB_ACCESS_SAVE_FAILED, error),
    }
}

/// Go `probeSearxng` (`web_access_settings.go:51-66`): one test search to the
/// SearXNG address already saved. The request names no address, so the probe
/// can only reach what the user saved, and a window saves the field first.
async fn probe_searxng(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    let path = path.to_path_buf();
    let outcome = tokio::task::spawn_blocking(move || {
        let config = Config::load_for_edit(&path);
        reasonix_agent::web::probe_searxng(&config.tools.searxng_url)
    })
    .await
    .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()));
    let probe: SearxngProbe = match outcome {
        Ok(probe) => probe,
        // The dial itself names why an instance did not answer; only an
        // address that never validated is a refused request (Go maps
        // `config.ErrBadSearxngURL` the same way the save arm does).
        Err(_) => return web_access_refusal(mutator::MutatorError::BadSearxngUrl),
    };
    write_json(&probe)
}

fn web_access_refusal(error: mutator::MutatorError) -> Response {
    match error {
        mutator::MutatorError::WebBackendUnknown { name } => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                WEB_ACCESS_UNKNOWN_BACKEND,
                format!("unknown web backend {name:?}"),
            )
            .with_param("backend", name),
        ),
        mutator::MutatorError::BadSearxngUrl => refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                WEB_ACCESS_BAD_SEARXNG_URL,
                "searxng_url must be an http(s) address with a host, without credentials, query or fragment",
            ),
        ),
        error => save_failed_refusal(WEB_ACCESS_SAVE_FAILED, error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reasonix_config::RenderScope;

    #[test]
    fn the_views_carry_every_field_the_window_reads() {
        let mut config = Config::default();
        config.notifications.enabled = true;
        config.notifications.phone.approval = true;
        config.tools.web_search_backends = vec!["searxng".to_owned()];
        let notify = serde_json::to_value(notify_prefs_view(&config)).expect("notify view");
        for key in [
            "enabled",
            "turnDone",
            "approval",
            "ask",
            "feedbackReply",
            "diskLow",
            "sound",
            "phone",
        ] {
            assert!(notify.get(key).is_some(), "notify view misses {key}");
        }
        let tray = serde_json::to_value(tray_prefs_view(&config)).expect("tray view");
        for key in ["icon", "live", "closeToTray"] {
            assert!(tray.get(key).is_some(), "tray view misses {key}");
        }
        let observability =
            serde_json::to_value(observability_view(&config, Path::new("C:/u/reasonix.toml")))
                .expect("observability view");
        for key in [
            "enabled",
            "endpoint",
            "headerName",
            "headerEnv",
            "serviceName",
            "headerEnvSet",
            "path",
            "applies",
        ] {
            assert!(observability.get(key).is_some(), "view misses {key}");
        }
        let mods = serde_json::to_value(mods_settings_view(&config, Path::new("C:/u/r.toml")))
            .expect("mods view");
        for key in ["enabled", "hook_budget_ms", "path", "available", "applies"] {
            assert!(mods.get(key).is_some(), "mods view misses {key}");
        }
        let web = serde_json::to_value(web_access_view(
            &config,
            Path::new("C:/u/credentials"),
            Path::new("C:/u/r.toml"),
        ))
        .expect("web view");
        for key in [
            "search_backends",
            "searxng_url",
            "search_paid_allowed",
            "fetch_backends",
            "fetch_paid_allowed",
            "known_search_backends",
            "known_fetch_backends",
            "paid_backends",
            "deepseek_api_ready",
            "video_url_passthrough",
            "path",
        ] {
            assert!(web.get(key).is_some(), "web view misses {key}");
        }
    }

    #[test]
    fn the_saved_sections_render_back_for_the_scope_they_write() {
        let mut config = Config::default();
        config.set_notifications(NotificationsSection {
            enabled: true,
            ..Default::default()
        });
        config.set_mods(false, 1_500);
        let body =
            reasonix_config::render_scope::render_toml_for_scope(&config, RenderScope::User, "x");
        assert!(body.contains("[notifications]"));
        assert!(body.contains("hook_budget_ms = 1500"));
    }

    /// `deepseek_api_ready` names the official endpoint and the store slot it
    /// reads (`deepseek_api.go:17-31`): the answer is the credential file's,
    /// so the test stands its own store instead of the process one.
    #[test]
    fn the_deepseek_api_readiness_answers_the_credential_store() {
        let dir = tempfile::tempdir().expect("credentials temp dir");
        let store = dir.path().join("credentials.env");
        std::fs::write(&store, "DEEPSEEK_WINDOW_TEST_KEY=sk-x\n").expect("key written");
        let mut config = Config::default();
        let mut entry = reasonix_config::ProviderEntry::default();
        entry.name = "deepseek".to_owned();
        entry.kind = "deepseek".to_owned();
        entry.base_url = "https://api.deepseek.com".to_owned();
        entry.api_key_env = "DEEPSEEK_WINDOW_TEST_KEY".to_owned();
        config.providers.push(entry);
        assert!(deepseek_api_ready(&config, &store));
        assert!(!deepseek_api_ready(&config, &dir.path().join("absent.env")));

        // The port check is the authority, not the spelling: same host over a
        // port or a userinfo is not the official endpoint.
        config.providers[0].base_url = "https://api.deepseek.com:8443".to_owned();
        assert!(!deepseek_api_ready(&config, &store));
    }
}
