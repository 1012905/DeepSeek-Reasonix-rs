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
use axum::extract::State;
use axum::response::Response;
use axum::routing::get;

use crate::router::write_json;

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

/// What one pane's family carries: the shared registry and the runtime it
/// serves. The workspace folder its shells start in joins with the open verb.
#[derive(Clone)]
pub(crate) struct TerminalPane {
    registry: Arc<PaneTerminals>,
    pane: String,
}

impl TerminalPane {
    pub(crate) fn new(registry: Arc<PaneTerminals>, pane: String) -> Self {
        Self { registry, pane }
    }
}

/// The pane-mux family (Go `registerTerminalRoutes`, terminals.go:25-34): the
/// read side this wave answers, plus the write verbs as they land.
pub(crate) fn terminals_routes(pane: TerminalPane) -> Router {
    Router::new()
        .route(
            "/terminals/shells",
            get(terminal_shells).fallback(wrong_method),
        )
        .route("/terminals", get(terminal_list).fallback(wrong_method))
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

#[cfg(test)]
#[path = "terminals_tests.rs"]
mod tests;
