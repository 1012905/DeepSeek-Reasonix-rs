//! The boundary panes' user-config writes (Go `serve/boundary.go`,
//! `plan_approval.go`, `default_mode_settings.go`): read the user file, validate
//! one small body, write it back. Go rebuilds the runtime after some of them;
//! this build has no in-place rebuild (`readmodels`), so a write a live session
//! would have to adopt says so instead of pretending the running one moved.
//!
//! The 403 an ungranted caller gets is not here: it rides `GRANT_ROUTES`, so the
//! route and every verb added later inherit one judgement.

use std::path::Path;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::get;
use serde::{Deserialize, Serialize};

use reasonix_config::Config;

use crate::refuse::{self, Reason, read_lenient_bounded, refuse_response, save_refusal};
use crate::router::{RouterState, write_json};

/// Go's cap on each of these bodies (`MaxBytesReader(.., 4<<10)`): one flag, so
/// anything wider is a client mistake rather than a settings write.
const BODY_LIMIT: usize = 4 << 10;

/// The `[agent]` settings panes, each one key in the user file, so they share a
/// read-back and a refusal path.
pub(crate) fn boundary_routes() -> Router<RouterState> {
    Router::new().route(
        "/plan-approval",
        get(read_plan_approval)
            .post(save_plan_approval)
            .fallback(wrong_method),
    )
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

// ---------------------------------------------------------------------------
// /plan-approval (Go boundary.go:33-34, plan_approval.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.PlanApprovalSettings`): the flag and the
/// file it came from, because the repair advice names the file.
#[derive(Serialize)]
struct PlanApprovalView {
    auto: bool,
    path: String,
}

/// Go `config.PlanApprovalAuto`: the word in the file, matched the way the
/// setter spells it, so a hand-edited `AUTO` reads as what it writes.
fn plan_approval_auto(config: &Config) -> bool {
    config
        .agent
        .plan_approval
        .trim()
        .eq_ignore_ascii_case("auto")
}

fn plan_approval_view(config: &Config, path: &Path) -> PlanApprovalView {
    PlanApprovalView {
        auto: plan_approval_auto(config),
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_plan_approval(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&plan_approval_view(&Config::load_for_edit(path), path))
}

/// An absent `auto` is not `false`: Go decodes into a pointer so a body that
/// named nothing is refused instead of silently turning the setting off.
#[derive(Deserialize)]
struct PlanApprovalBody {
    auto: Option<bool>,
}

async fn save_plan_approval(State(state): State<RouterState>, request: Request) -> Response {
    let body: PlanApprovalBody = match read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(auto) = body.auto else {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(refuse::PLAN_APPROVAL_NO_CHOICE, "auto is required"),
        );
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_plan_approval(auto);
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&plan_approval_view(&config, path)),
        Err(error) => save_refusal(refuse::PLAN_APPROVAL_SAVE_FAILED, &error),
    }
}
