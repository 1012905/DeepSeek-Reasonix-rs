//! Workspace trust decisions (`POST /workspace-trust`, Go routes.go:75
//! `s.workspaceTrust`) and the read side this build adds.
//!
//! The reference registers the route on the runtime's own mux, so its handler
//! reads that runtime's workspace root and records the answer in the home's
//! `project-grants.json` — the record `reasonix trust` writes too. This module
//! is mounted from [`crate::router::runtime_routes`], which makes the bare path
//! answer for `routeDefault`'s first local runtime and `/rt/{id}/workspace-trust`
//! for the pane's own folder.
//!
//! `GET /workspace-trust` has no reference route: contract §1.1 registers only
//! the POST. It is NEW in this build (recorded as a divergence in contract §8)
//! and answers the recorded state, so a window can render the notice without
//! staging a prompt.

use std::path::PathBuf;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde::{Deserialize, Serialize};

use reasonix_config::WorkspaceTrust;
use reasonix_config::project_grants::ProjectGrantStore;

use crate::refuse::{self, BAD_VALUE, Reason, WORKSPACE_TRUST_UNAVAILABLE};
use crate::router::write_json;

/// The 400's sentence. The value a client sent is never echoed — it would
/// reach a log and a translation as text the client chose.
pub(crate) const TRUST_INVALID: &str = "trust must be \"trusted\" or \"declined\"";
/// The 500's sentence. The store's own account names a path under the user's
/// home, so it goes to the log and never onto the wire.
pub(crate) const TRUST_UNAVAILABLE: &str = "the workspace trust decision could not be saved";
/// The read side's word for "no recorded answer". The persisted spelling is the
/// empty string; an empty `trust` would read as a missing field, not a state.
pub(crate) const TRUST_UNDECIDED: &str = "undecided";

/// Where one mounted route looks: the grant record's home and the folder it
/// decides. The root is frozen when the runtime mux is built (Go
/// `Server.workspaceRoot`), so a pane's prefix can never decide another
/// runtime's folder.
#[derive(Debug, Clone)]
pub(crate) struct TrustTarget {
    pub(crate) home: PathBuf,
    pub(crate) root: String,
}

pub(crate) fn trust_routes(home: PathBuf, root: String) -> Router {
    Router::new()
        .route(
            "/workspace-trust",
            get(read_trust).post(decide_trust).fallback(wrong_method),
        )
        .with_state(TrustTarget { home, root })
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct TrustBody {
    trust: String,
}

#[derive(Debug, Serialize)]
struct TrustAnswer {
    trust: &'static str,
}

/// Go `s.workspaceTrust`: one of the two recorded answers, written under the
/// runtime's own workspace root. Undecided is not an answer this route takes —
/// forgetting a decision is `reasonix trust --revoke`'s job, and an empty field
/// is a malformed request.
async fn decide_trust(State(target): State<TrustTarget>, request: Request) -> Response {
    let body: TrustBody = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(_) => return refuse::bad_body(),
    };
    let trust = match WorkspaceTrust::validate(&body.trust) {
        Ok(WorkspaceTrust::Trusted) => WorkspaceTrust::Trusted,
        Ok(WorkspaceTrust::Declined) => WorkspaceTrust::Declined,
        Ok(WorkspaceTrust::Undecided) => return refuse::missing_field("trust"),
        Err(_) => return invalid_trust(),
    };
    let store = ProjectGrantStore::new(&target.home);
    let root = target.root;
    // The record is a locked file (docs/kernel-rs/AGENTS.md 10.3): the write
    // does not belong on an async worker.
    let written = tokio::task::spawn_blocking(move || store.set_trust(&root, trust)).await;
    match written {
        Ok(Ok(())) => write_json(&TrustAnswer {
            trust: trust.as_str(),
        }),
        Ok(Err(err)) => {
            tracing::warn!("serve: workspace trust write failed: {err}");
            unavailable()
        }
        Err(err) => {
            tracing::warn!("serve: workspace trust write task ended: {err}");
            unavailable()
        }
    }
}

/// NEW (not in the Go contract): the recorded answer for this runtime's folder.
/// A missing or unreadable record is the store's best-effort `undecided` — the
/// same judgement the trust gate makes, which costs a prompt, never an approval.
async fn read_trust(State(target): State<TrustTarget>) -> Response {
    let store = ProjectGrantStore::new(&target.home);
    let root = target.root;
    let trust = match tokio::task::spawn_blocking(move || store.workspace_trust(&root)).await {
        Ok(trust) => trust,
        Err(err) => {
            tracing::warn!("serve: workspace trust read task ended: {err}");
            return unavailable();
        }
    };
    write_json(&TrustAnswer {
        trust: wire_trust(trust),
    })
}

fn invalid_trust() -> Response {
    refuse::refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(BAD_VALUE, TRUST_INVALID)
            .with_param("field", "trust")
            .with_param("allowed", serde_json::json!(["trusted", "declined"])),
    )
}

fn unavailable() -> Response {
    refuse::refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(WORKSPACE_TRUST_UNAVAILABLE, TRUST_UNAVAILABLE),
    )
}

/// The read side's word for a recorded state: `WorkspaceTrust::as_str` answers
/// the empty string for undecided, which is the persisted spelling and not a
/// wire answer.
fn wire_trust(trust: WorkspaceTrust) -> &'static str {
    match trust {
        WorkspaceTrust::Trusted => WorkspaceTrust::TRUSTED,
        WorkspaceTrust::Declined => WorkspaceTrust::DECLINED,
        WorkspaceTrust::Undecided => TRUST_UNDECIDED,
    }
}

#[cfg(test)]
#[path = "trust_routes_tests.rs"]
mod tests;
