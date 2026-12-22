//! The worktree source read (`GET /workspace/worktree-sources`, Go
//! `workspace_source.go:24-41`, registered in `commit.go:25` on the per-Server
//! mux) and the two judgements the switch and the preparation trio share.
//!
//! The read never refuses: a pane asks whether isolation is possible and the
//! answer for every reason it is not — no grant, a conversation already
//! written, active work, a runtime that is itself a managed worktree — is the
//! same `{available:false, sourceRoot, sources:[]}`. Only the grant moves this
//! route, and it moves it to the same body, so the check lives in the handler
//! rather than in `host_grants::GRANT_ROUTES`, exactly as at Go's site.

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use reasonix_session::turns::TurnController;
use serde::{Deserialize, Serialize};

use crate::host_grants::HostGrants;
use crate::refuse;
use crate::router::write_json;

/// One branch to start an isolated workspace from, plus the drafts that have to
/// travel with it (Go `worktreeSelection`, `workspace_source.go:12-16`): the
/// switch body's `worktree` member and the preparation's `selection`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct WorktreeSelection {
    #[serde(rename = "ref")]
    pub(crate) r#ref: String,
    pub(crate) source_root: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) attachments: Vec<String>,
}

/// The read's answer (Go `worktreeSourcesView`, `workspace_source.go:18-22`):
/// the empty `sources` is a value, not an absence — a pane draws the branch
/// picker off it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeSources {
    available: bool,
    source_root: String,
    sources: Vec<WorktreeSource>,
}

/// One local or remote-tracking branch (Go `worktree.Source`): a choice of
/// where to start, never a checkout action.
#[derive(Debug, Serialize)]
struct WorktreeSource {
    r#ref: String,
    name: String,
    remote: bool,
    current: bool,
}

/// What the read looks at: this runtime's folder, its turn group, the grant
/// surface, and the binding that names the managed worktree root.
#[derive(Clone)]
pub(crate) struct SourcesTarget {
    pub(crate) root: String,
    pub(crate) ctrl: Option<Arc<TurnController>>,
    pub(crate) grants: HostGrants,
    pub(crate) binding: reasonix_config::RootEnv,
}

pub(crate) fn sources_routes(target: SourcesTarget) -> Router {
    Router::new()
        .route(
            "/workspace/worktree-sources",
            get(read).fallback(wrong_method),
        )
        .with_state(target)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// Go `workspaceSources`: the four-part gate first, then the two git reads.
async fn read(State(target): State<SourcesTarget>, request: Request) -> Response {
    let root = target.root.clone();
    let managed = target
        .binding
        .delivery_worktree_dir()
        .to_string_lossy()
        .into_owned();
    let gated = target.grants.at(&request).workspace_switch
        && empty_conversation(target.ctrl.as_ref())
        && !active_runtime_work(target.ctrl.as_ref())
        && !reasonix_platform::worktree::is_managed_path(&root, &managed);
    let Some(ctrl) = gated.then(|| target.ctrl.clone()).flatten() else {
        return write_json(&unavailable(root));
    };
    // Both probes run git, so they stay off the async workers (the same split
    // `workspace_files.rs:603` makes for the `canIsolate` flag).
    let outcome = tokio::task::spawn_blocking({
        let probe_root = root.clone();
        move || {
            // Go `workspaceRepo(ctl())`: the repository the session opened on,
            // with the folder itself as the fallback a probe answers
            // unavailable for.
            let repo = ctrl
                .git_repo("")
                .unwrap_or_else(|_| reasonix_platform::git::Repo {
                    dir: probe_root,
                    ..Default::default()
                });
            if !reasonix_platform::worktree::inspect(&repo, None).available {
                return Ok::<
                    (bool, Vec<reasonix_platform::worktree::Source>),
                    reasonix_platform::worktree::WorktreeError,
                >((false, Vec::new()));
            }
            Ok((true, reasonix_platform::worktree::sources(&repo, None)?))
        }
    })
    .await;
    let (available, sources) = match outcome {
        Ok(Ok(list)) => list,
        Ok(Err(err)) => {
            // Go `writeErr(w, 500, err)`: the listing failed, and an empty
            // picker would read as a repository with no branches.
            return refuse::write_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                &refuse::RefuseError::Plain(err.to_string()),
            );
        }
        Err(err) => {
            tracing::warn!("serve: worktree sources read task ended: {err}");
            return write_json(&unavailable(root));
        }
    };
    write_json(&WorktreeSources {
        available,
        source_root: root,
        sources: sources
            .into_iter()
            .map(|source| WorktreeSource {
                r#ref: source.r#ref,
                name: source.name,
                remote: source.remote,
                current: source.current,
            })
            .collect(),
    })
}

fn unavailable(source_root: String) -> WorktreeSources {
    WorktreeSources {
        available: false,
        source_root,
        sources: Vec::new(),
    }
}

/// Go `emptyConversation` (`workspace_source.go:43-50`): a log of nothing but
/// system messages is a session nobody has written in yet, which is what makes
/// an isolation request still about this conversation.
pub(crate) fn empty_conversation(ctrl: Option<&Arc<TurnController>>) -> bool {
    !ctrl.is_some_and(|ctrl| ctrl.session().has_content())
}

/// Go `controllerHasActiveRuntimeWork` (`serve.go:333-339`). Its third term —
/// a background-jobs count — has no kernel reader in this build, the gap
/// `settings_panes.rs:948` records for the same predicate.
pub(crate) fn active_runtime_work(ctrl: Option<&Arc<TurnController>>) -> bool {
    ctrl.is_some_and(|ctrl| ctrl.running() || ctrl.pending_prompt())
}
