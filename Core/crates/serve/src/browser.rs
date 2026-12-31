//! The browser family (Go `registerBrowserRoutes`, `browser_close.go:34-37`): the pane's
//! tabs, one page opened, one released. All three ride the runtime's own mux beside the
//! terminals (`terminals.go:27 registerWorkbenchRoutes`), and Go's `host_routes.go` names
//! none of them, so a paired device reaches them the way it reaches `/terminals`.
//!
//! The browser is the runtime's (Go `Controller.browser`), bound by whoever opens it, so
//! the window's tabs and the agent's are one list. Every answer the producer owns keeps
//! its identity in `params.cause`: an address the navigation guard refused stays tellable
//! apart from a browser that failed, which is what the caller acts on differently.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use reasonix_session::turns::TurnController;
use reasonix_tools::builtin::browser::{
    self as browser_tools, CODE_BROWSER_ENGINE_FAILED, CODE_BROWSER_ENGINE_MISSING,
    CODE_BROWSER_NAVIGATION_TIMEOUT, CODE_BROWSER_NETWORK_PATH, CODE_BROWSER_NO_SESSION,
    CODE_BROWSER_NO_TAB, CODE_BROWSER_OPEN_FAILED, CODE_BROWSER_PROFILE_BUSY,
    CODE_BROWSER_SCRIPT_TIMEOUT, CODE_BROWSER_TAB_CLOSED, CODE_BROWSER_URL_REFUSED,
    CODE_BROWSER_WAIT_TIMEOUT,
};
use serde::{Deserialize, Serialize};

use crate::refuse::{self, Reason, read_lenient_bounded, refuse_response};
use crate::router::write_json;

/// Go's cap on both bodies (`browser_open.go:16`, `browser_close.go:17`).
const BODY_LIMIT: usize = 8 << 10;

/// One tab as the window draws it (Go `browser.TabInfo`, mirrored by
/// `port/session.ts:80`'s `BrowserTab`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BrowserTab {
    id: String,
    target: String,
    url: String,
    title: String,
    active: bool,
}

/// The three, each answering a wrong method with the typed 405 envelope.
pub(crate) fn browser_routes(ctrl: Option<Arc<TurnController>>) -> Router {
    Router::new()
        .route("/browser/tabs", get(browser_tabs).fallback(wrong_method))
        .route("/browser/open", post(browser_open).fallback(wrong_method))
        .route("/browser/close", post(browser_close).fallback(wrong_method))
        .with_state(ctrl)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// The browser this runtime opened, `None` while it has none (Go's nil `c.browser`).
fn bound(ctrl: &Option<Arc<TurnController>>) -> Option<Arc<dyn browser_tools::BrowserHost>> {
    ctrl.as_deref().and_then(TurnController::browser_host)
}

/// Go `browserTabs` (`browser_tabs.go:8-10`): a session with no browser writes the
/// empty list, so the pane draws no tabs rather than unwrapping a refusal.
async fn browser_tabs(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    let tabs = browser_tools::tabs_snapshot(bound(&ctrl).as_ref());
    write_json(
        &tabs
            .iter()
            .map(|tab| BrowserTab {
                id: tab.id.clone(),
                target: tab.target.clone(),
                url: tab.url.clone(),
                title: tab.title.clone(),
                active: tab.active,
            })
            .collect::<Vec<BrowserTab>>(),
    )
}

/// What the window sends to open a page (`port/sse.ts:577`), and to release one
/// (`:580`). Go's zero-value semantics: a field the body omits is a zero.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct OpenBody {
    url: String,
    tab: String,
    new_tab: bool,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct CloseBody {
    tab: String,
}

/// Go `browserOpen` (`browser_open.go:13-43`): the engine's own codes travel, and
/// the guard's do too — Go folds `browser.url_refused` into `browser.open_failed`,
/// which reads the refused address as a broken browser and retries it.
async fn browser_open(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: Request,
) -> Response {
    let body = match read_lenient_bounded::<OpenBody>(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    if body.url.trim().is_empty() {
        return refuse::missing_field("url");
    }
    let host = bound(&ctrl);
    let opened = browser_tools::open_page(host.as_ref(), &body.url, &body.tab, body.new_tab);
    let tab = match opened {
        Ok(tab) => BrowserTab {
            id: tab.id,
            target: tab.target,
            url: tab.url,
            title: tab.title,
            active: tab.active,
        },
        Err(reason) => {
            let said = reason.to_string();
            let cause = reason.code.clone();
            let code = match cause.as_str() {
                CODE_BROWSER_ENGINE_MISSING => CODE_BROWSER_ENGINE_MISSING,
                CODE_BROWSER_ENGINE_FAILED => CODE_BROWSER_ENGINE_FAILED,
                CODE_BROWSER_PROFILE_BUSY => CODE_BROWSER_PROFILE_BUSY,
                CODE_BROWSER_URL_REFUSED => CODE_BROWSER_URL_REFUSED,
                CODE_BROWSER_NETWORK_PATH => CODE_BROWSER_NETWORK_PATH,
                _ => CODE_BROWSER_OPEN_FAILED,
            };
            let refusal = Reason::new(code, said.clone())
                .with_param("url", body.url.clone())
                .with_param("error", said)
                .with_param("cause", cause);
            return refuse_response(StatusCode::BAD_REQUEST, &refusal);
        }
    };
    write_json(&tab)
}

/// Go `browserClose` (`browser_close.go:14-32`): no body on success, and the code the
/// engine carried travels as `cause` under one wire identity.
async fn browser_close(
    State(ctrl): State<Option<Arc<TurnController>>>,
    request: Request,
) -> Response {
    let body = match read_lenient_bounded::<CloseBody>(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    if body.tab.trim().is_empty() {
        return refuse::missing_field("tab");
    }
    let host = bound(&ctrl);
    let rest = match browser_tools::close_page(host.as_ref(), &body.tab) {
        Ok(_) => {
            return Response::builder()
                .status(StatusCode::NO_CONTENT)
                .body(axum::body::Body::empty())
                .expect("a status-only answer builds");
        }
        Err(reason) => reason,
    };
    let said = rest.to_string();
    refuse_response(
        close_status(&rest.code),
        &Reason::new(crate::refuse::BROWSER_CLOSE_FAILED, said)
            .with_param("cause", rest.code.clone()),
    )
}

/// Go `browserCloseStatus` (`browser_close.go:39-63`): the producer's code decides the
/// status, and an identity with no arm here is a request the caller can still fix.
fn close_status(code: &str) -> StatusCode {
    match code {
        CODE_BROWSER_NO_SESSION | CODE_BROWSER_NO_TAB => StatusCode::NOT_FOUND,
        CODE_BROWSER_TAB_CLOSED => StatusCode::GONE,
        CODE_BROWSER_ENGINE_FAILED => StatusCode::BAD_GATEWAY,
        CODE_BROWSER_ENGINE_MISSING => StatusCode::SERVICE_UNAVAILABLE,
        CODE_BROWSER_PROFILE_BUSY => StatusCode::CONFLICT,
        CODE_BROWSER_WAIT_TIMEOUT | CODE_BROWSER_NAVIGATION_TIMEOUT | CODE_BROWSER_SCRIPT_TIMEOUT => {
            StatusCode::GATEWAY_TIMEOUT
        }
        _ => StatusCode::BAD_REQUEST,
    }
}
