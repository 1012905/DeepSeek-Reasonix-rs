//! The person's own terminals over the platform PTY seam — the pane-mux family
//! `internal/frontend/serve/terminals.go` registers, which a paired device
//! never reaches (`host_routes.go:29-37`, carried in `reach::HOST_ONLY_ROUTES`).
//!
//! One `Manager` per local runtime (Go `Server.terminals`), built on first
//! touch and torn down when its pane closes (`hub_close.go:29`, wired from
//! `router::close_runtime`). `GUI/desktop-tauri/src/port/terminal.ts` and
//! `port/sse_terminal.ts` are the shell-side oracle for these shapes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, post};
use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::refuse::{self, Reason};
use crate::router::write_json;

/// Go `terminalInputLimit` (terminals.go:23): the open and the input body cap.
const INPUT_LIMIT: usize = 1 << 16;
/// Go terminals.go:145 — the resize body's own 1KiB cap.
const RESIZE_LIMIT: usize = 1 << 10;

/// The terminals of every pane this process serves, keyed by runtime id. The
/// manager behind a pane is built on first touch and dies with the pane.
pub(crate) struct PaneTerminals {
    launcher: Option<Arc<dyn reasonix_platform::terminal::PtyLauncher>>,
    panes: Mutex<HashMap<String, Arc<reasonix_platform::terminal::Manager>>>,
}

impl Default for PaneTerminals {
    fn default() -> Self {
        Self::new(None)
    }
}

impl PaneTerminals {
    /// The production registry; `launcher` is the test seam standing in for
    /// the machine's pseudo-terminals (`RouterConfig.terminals_launcher`).
    pub(crate) fn new(launcher: Option<Arc<dyn reasonix_platform::terminal::PtyLauncher>>) -> Self {
        Self {
            launcher,
            panes: Mutex::new(HashMap::new()),
        }
    }

    fn pane(&self, id: &str) -> Arc<reasonix_platform::terminal::Manager> {
        let mut panes = self.panes.lock().unwrap_or_else(|e| e.into_inner());
        Arc::clone(panes.entry(id.to_owned()).or_insert_with(|| {
            Arc::new(match &self.launcher {
                Some(launcher) => {
                    reasonix_platform::terminal::Manager::with_launcher(Arc::clone(launcher))
                }
                None => reasonix_platform::terminal::Manager::new(),
            })
        }))
    }

    /// Go `hub_close.go:29` — a local pane's shells die with its runtime; a
    /// remote pane's live on the host that forwarded it (HOST-073).
    pub(crate) fn close_pane(&self, id: &str) {
        if let Some(manager) = self
            .panes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
        {
            manager.close_all();
        }
    }
}

/// What one pane's family carries: the shared registry, the runtime it serves,
/// and the workspace folder its shells start in (Go `s.ctl().WorkspaceRoot()`).
#[derive(Clone)]
pub(crate) struct TerminalPane {
    registry: Arc<PaneTerminals>,
    pane: String,
    root: String,
}

impl TerminalPane {
    pub(crate) fn new(registry: Arc<PaneTerminals>, pane: String, root: String) -> Self {
        Self {
            registry,
            pane,
            root,
        }
    }
}

/// The pane dispatch keeps the runtime's own `{id}` in the params map, so this
/// family names its segment `{terminal}` and reads a struct, not a scalar.
#[derive(Deserialize)]
struct TerminalPath {
    terminal: String,
}

/// The pane-mux family (Go `registerTerminalRoutes`, terminals.go:25-34); the
/// stream joins with its slice.
pub(crate) fn terminals_routes(pane: TerminalPane) -> Router {
    Router::new()
        .route(
            "/terminals/shells",
            get(terminal_shells).fallback(wrong_method),
        )
        .route(
            "/terminals",
            get(terminal_list)
                .post(terminal_open)
                .fallback(wrong_method),
        )
        .route(
            "/terminals/{terminal}",
            delete(terminal_close).fallback(wrong_method),
        )
        .route(
            "/terminals/{terminal}/restart",
            post(terminal_restart).fallback(wrong_method),
        )
        .route(
            "/terminals/{terminal}/resize",
            post(terminal_resize).fallback(wrong_method),
        )
        .route(
            "/terminals/{terminal}/input",
            post(terminal_input).fallback(wrong_method),
        )
        .with_state(pane)
}

async fn wrong_method() -> Response {
    crate::refuse::method_not_allowed()
}

/// Go `terminalShells` (terminals.go:60-65).
async fn terminal_shells() -> Response {
    write_json(&reasonix_platform::terminal::shells())
}

/// Go `terminalList` (terminals.go:67-72): this pane's open terminals, oldest
/// first; a pane that opened none answers `[]`.
async fn terminal_list(State(pane): State<TerminalPane>) -> Response {
    write_json(&pane.registry.pane(&pane.pane).list())
}

/// What the window sends when it opens a terminal (`port/sse_terminal.ts:12`).
/// Go's zero-value semantics: a missing field is a zero.
#[derive(Deserialize, Default)]
#[serde(default)]
struct OpenBody {
    shell: String,
    cols: u16,
    rows: u16,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ResizeBody {
    cols: u16,
    rows: u16,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct InputBody {
    data: String,
}

/// Go's bare `json.Decode`: unknown fields ignored, trailing bytes unread.
fn lenient<T: DeserializeOwned>(raw: &[u8]) -> Result<T, ()> {
    serde_ignored::deserialize(&mut serde_json::Deserializer::from_slice(raw), |_| {})
        .map_err(|_| ())
}

/// Go `refuseTerminal` (terminals.go:38-53): the producer's code decides the
/// status, never the sentence.
fn terminal_refusal(err: reasonix_platform::terminal::TerminalError) -> Response {
    use reasonix_platform::terminal::TerminalErrorCode as Code;
    let (status, code) = match err.code() {
        Some(Code::NotFound) => (StatusCode::NOT_FOUND, refuse::TERMINAL_NOT_FOUND),
        Some(Code::ShellMissing) => (StatusCode::BAD_REQUEST, refuse::TERMINAL_SHELL_MISSING),
        Some(Code::Exited) => (StatusCode::CONFLICT, refuse::TERMINAL_EXITED),
        Some(Code::Limit) => (StatusCode::CONFLICT, refuse::TERMINAL_LIMIT),
        Some(Code::Unsupported) => (StatusCode::NOT_IMPLEMENTED, refuse::TERMINAL_UNSUPPORTED),
        Some(Code::StartFailed) | None => (
            StatusCode::INTERNAL_SERVER_ERROR,
            refuse::TERMINAL_START_FAILED,
        ),
    };
    refuse::refuse_response(status, &Reason::new(code, err.to_string()))
}

/// Go `terminalOpen` (terminals.go:76-110): the shell the person picked, or
/// their best one, in the runtime's workspace folder.
async fn terminal_open(State(pane): State<TerminalPane>, request: Request) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), INPUT_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return refuse::bad_body(),
    };
    // Go tolerates an empty stream here (io.EOF) and opens the best shell;
    // a whitespace-only body is Go's whitespace-only decode, also EOF.
    let body_blank = std::str::from_utf8(&raw)
        .map(|body| body.trim().is_empty())
        .unwrap_or(false);
    let req: OpenBody = if body_blank {
        OpenBody::default()
    } else {
        match lenient(&raw) {
            Ok(req) => req,
            Err(_) => return refuse::bad_body(),
        }
    };
    let Some(choice) = reasonix_platform::terminal::shells()
        .into_iter()
        .find(|choice| req.shell.is_empty() || choice.kind == req.shell)
    else {
        return refuse::refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                refuse::TERMINAL_SHELL_MISSING,
                "that shell is not on this machine",
            ),
        );
    };
    let env: Vec<String> = std::env::vars()
        .map(|(key, value)| format!("{key}={value}"))
        .collect();
    match pane
        .registry
        .pane(&pane.pane)
        .open(reasonix_platform::terminal::Options {
            shell: choice.path,
            args: choice.args.unwrap_or_default(),
            name: choice.name,
            dir: pane.root.clone(),
            env: reasonix_platform::terminal::person_env(&env),
            cols: req.cols,
            rows: req.rows,
        }) {
        Ok(session) => write_json(&session.info()),
        Err(err) => terminal_refusal(err),
    }
}

/// Go `terminalClose` (terminals.go:112-121).
async fn terminal_close(
    State(pane): State<TerminalPane>,
    Path(path): Path<TerminalPath>,
) -> Response {
    match pane.registry.pane(&pane.pane).close(&path.terminal) {
        Ok(()) => write_json(&serde_json::json!({ "ok": true })),
        Err(err) => terminal_refusal(err),
    }
}

/// Go `terminalRestart` (terminals.go:123-136): no body; the session id
/// serves again on a fresh shell with its replay ring kept.
async fn terminal_restart(
    State(pane): State<TerminalPane>,
    Path(path): Path<TerminalPath>,
) -> Response {
    let manager = pane.registry.pane(&pane.pane);
    let restarted = manager.get(&path.terminal).and_then(|session| {
        session.restart()?;
        Ok(session)
    });
    match restarted {
        Ok(session) => write_json(&session.info()),
        Err(err) => terminal_refusal(err),
    }
}

/// Go `terminalResize` (terminals.go:138-159): a body past the 1KiB cap is a
/// bad body before the terminal is even looked up; the dimensions are the
/// seam's to clamp.
async fn terminal_resize(
    State(pane): State<TerminalPane>,
    Path(path): Path<TerminalPath>,
    request: Request,
) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), RESIZE_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return refuse::bad_body(),
    };
    let Ok(req) = lenient::<ResizeBody>(&raw) else {
        return refuse::bad_body();
    };
    let manager = pane.registry.pane(&pane.pane);
    let resized = manager.get(&path.terminal).and_then(|session| {
        session.resize(req.cols, req.rows)?;
        Ok(())
    });
    match resized {
        Ok(()) => write_json(&serde_json::json!({ "ok": true })),
        Err(err) => terminal_refusal(err),
    }
}

/// Go `terminalInput` (terminals.go:162-182): the keystrokes as they were typed.
async fn terminal_input(
    State(pane): State<TerminalPane>,
    Path(path): Path<TerminalPath>,
    request: Request,
) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), INPUT_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return refuse::bad_body(),
    };
    let Ok(req) = lenient::<InputBody>(&raw) else {
        return refuse::bad_body();
    };
    let manager = pane.registry.pane(&pane.pane);
    let written = manager.get(&path.terminal).and_then(|session| {
        session.write(req.data.as_bytes())?;
        Ok(())
    });
    match written {
        Ok(()) => write_json(&serde_json::json!({ "ok": true })),
        Err(err) => terminal_refusal(err),
    }
}

#[cfg(test)]
#[path = "terminals_tests.rs"]
mod tests;
