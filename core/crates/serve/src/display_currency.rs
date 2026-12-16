//! The pinned-currency pane (Go `serve/display_currency_settings.go:12-13`,
//! answered by `control.DisplayCurrencySettings` at display_currency.go:25-33):
//! the read states the stored preference and the price cards a pinned currency
//! cannot show; the write stores a new one and announces it, which is what
//! rebinds the quote sink and every frontend ledger without a rebuild.
//!
//! Go gates neither arm on a host grant (`display_currency_settings.go` reads no
//! `s.grants`, unlike the sibling `default_mode_settings.go:16`), so this route
//! stays out of `GRANT_ROUTES` and out of both reach tables.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde::Deserialize;

use reasonix_config::Config;
use reasonix_config::RootEnv;
use reasonix_config::pricing::UnconvertedPrice;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::eventwire::notice::code::DISPLAY_CURRENCY;
use reasonix_session::turns::TurnController;

use crate::refuse::{self, Reason, refuse_response, save_refusal};
use crate::router::write_json;

/// Go's own cap on this body (`http.MaxBytesReader(w, r.Body, 4<<10)`).
const BODY_LIMIT: usize = 4 << 10;

/// The controller, absent when this route was published for a runtime that no
/// longer owns one (Go's retirement check), and the config file the preference
/// is read from and written to — the binding's own, so a host that bound a
/// temp home never touches the live one.
#[derive(Clone)]
struct CurrencyState {
    ctrl: Option<Arc<TurnController>>,
    binding: RootEnv,
}

/// The pane's answer (Go `DisplayCurrencySettings`): the stored preference in
/// the shell's own spelling, the file it came from, and the cards that
/// preference cannot price.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisplayCurrencySettings {
    mode: String,
    path: String,
    /// Always a list, empty rather than absent: a frontend must never read
    /// null as "unknown" (Go forces the nil at display_currency.go:29-31).
    unconverted: Vec<UnconvertedPrice>,
}

#[derive(Debug, Default, Deserialize)]
struct ModeBody {
    #[serde(default)]
    mode: String,
}

/// The pane's two verbs (Go `registerDisplayCurrencyRoutes`).
pub(crate) fn display_currency_routes(
    ctrl: Option<Arc<TurnController>>,
    binding: RootEnv,
) -> Router {
    Router::new()
        .route(
            "/display-currency",
            get(read_settings)
                .post(save_settings)
                .fallback(wrong_method),
        )
        .with_state(CurrencyState { ctrl, binding })
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// Go `displayCurrencySettings`: a read of the file alone, so no controller is
/// needed and the pane works with the runtime closed.
async fn read_settings(State(state): State<CurrencyState>) -> Response {
    let path = state.binding.user_config_load_path();
    match tokio::task::spawn_blocking(move || write_json(&settings_at(&path))).await {
        Ok(response) => response,
        Err(error) => refuse::http_error(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string()),
    }
}

/// The body Go builds at `display_currency.go:25-33`, read through the same
/// accessors the pane's own producer uses — never the raw `billing` field.
fn settings_at(path: &PathBuf) -> DisplayCurrencySettings {
    let config = Config::load_for_edit(path);
    let unconverted = config.unconverted_prices();
    DisplayCurrencySettings {
        mode: currency_display(&config.display_currency_pref()),
        path: path.to_string_lossy().into_owned(),
        unconverted,
    }
}

/// Go `currencyDisplay` (slash_settings.go:294-299): blank is the word `auto`,
/// anything else is the trimmed code uppercased — the casing the shell's
/// `"auto" | "CNY" | "USD"` union is spelled against.
fn currency_display(pref: &str) -> String {
    let trimmed = pref.trim();
    if trimmed.is_empty() {
        return "auto".to_owned();
    }
    trimmed.to_uppercase()
}

/// Go `ParseDisplayCurrency` (slash_settings.go:282-292). Deliberately narrower
/// than the config setter's normalizer, which also folds `RMB` and `CNH`: the
/// reference rejects them here, before any write, so a pane cannot store a
/// spelling the slash command refuses.
fn parse_display_currency(raw: &str) -> Option<String> {
    match raw.trim().to_uppercase().as_str() {
        "" | "AUTO" => Some(String::new()),
        "CNY" => Some("CNY".to_owned()),
        "USD" => Some("USD".to_owned()),
        _ => None,
    }
}

/// Go `saveDisplayCurrency`: parse, store, announce, and answer the fresh read.
async fn save_settings(State(state): State<CurrencyState>, request: Request) -> Response {
    let body: ModeBody = match refuse::read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(pref) = parse_display_currency(&body.mode) else {
        // Go's `saveFailed` carries the cause twice: the sentence for a log,
        // `params.detail` for the shell's own phrasing of this code.
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::with_detail(
                refuse::DISPLAY_CURRENCY_INVALID,
                format!(
                    "display currency: {:?} must be auto|CNY|USD",
                    body.mode.trim()
                ),
            ),
        );
    };
    let Some(ctrl) = state.ctrl.as_ref() else {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                refuse::DISPLAY_CURRENCY_RUNTIME_CHANGED,
                "this runtime no longer owns a live controller",
            ),
        );
    };
    let path = state.binding.user_config_load_path();
    let binding = state.binding.clone();
    let sink = ctrl.emit_sink();
    match tokio::task::spawn_blocking(move || save_at(&path, pref, &binding, sink)).await {
        Ok(response) => response,
        Err(error) => refuse::http_error(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string()),
    }
}

fn save_at(
    path: &PathBuf,
    pref: String,
    binding: &RootEnv,
    sink: Arc<dyn reasonix_agent::sink::Sink>,
) -> Response {
    let mut edit = Config::load_for_edit(path);
    // Go folds a setter rejection into the same refusal as a disk error
    // (display_currency_settings.go:39): by here the mode is one we accept.
    if let Err(error) = edit.set_display_currency(&pref) {
        return refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::with_detail(refuse::DISPLAY_CURRENCY_SAVE_FAILED, error.to_string()),
        );
    }
    if let Err(error) = edit.save_to_in(binding, path) {
        return save_refusal(refuse::DISPLAY_CURRENCY_SAVE_FAILED, &error);
    }
    // Go clears the cached wallet currency here; this build keeps no such
    // cache, and the sink below is what rebinds the quote context.
    sink.emit(Event {
        kind: "notice".to_owned(),
        level: "info".to_owned(),
        code: DISPLAY_CURRENCY.to_owned(),
        text: format!("display currency is now {}", currency_display(&pref)),
        detail: pref,
        ..Event::default()
    });
    write_json(&settings_at(path))
}

#[cfg(test)]
#[path = "display_currency_tests.rs"]
mod tests;
