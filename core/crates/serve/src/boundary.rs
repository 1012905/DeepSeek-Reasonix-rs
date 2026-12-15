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
    Router::new()
        .route(
            "/plan-approval",
            get(read_plan_approval)
                .post(save_plan_approval)
                .fallback(wrong_method),
        )
        .route(
            "/default-mode",
            get(read_default_mode)
                .post(save_default_mode)
                .fallback(wrong_method),
        )
        .route(
            "/subagent-claims",
            get(read_subagent_claims)
                .post(save_subagent_claims)
                .fallback(wrong_method),
        )
        .route(
            "/write-lease",
            get(read_write_lease)
                .post(save_write_lease)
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

// ---------------------------------------------------------------------------
// /default-mode (Go boundary.go:35-36, default_mode_settings.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.DefaultModeSettings`): whether a new
/// conversation starts in plan mode, and the file that records it.
#[derive(Serialize)]
struct DefaultModeView {
    plan: bool,
    path: String,
}

fn default_mode_view(config: &Config, path: &Path) -> DefaultModeView {
    DefaultModeView {
        plan: reasonix_config::default_plan_mode(&config.agent.default_mode),
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_default_mode(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&default_mode_view(&Config::load_for_edit(path), path))
}

/// Go `defaultModeSettings` decodes `{"plan": *bool}`: an absent field is a
/// refusal, not an instruction to switch the mode off.
#[derive(Deserialize)]
struct DefaultModeBody {
    plan: Option<bool>,
}

async fn save_default_mode(State(state): State<RouterState>, request: Request) -> Response {
    let body: DefaultModeBody = match read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(plan) = body.plan else {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(refuse::DEFAULT_MODE_NO_CHOICE, "plan is required"),
        );
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    let mode = if plan { "plan" } else { "normal" };
    // Go folds a setter rejection into the same save refusal as a disk error
    // (default_mode_settings.go:31): by here the choice is one we accept.
    if let Err(error) = config.set_default_mode(mode) {
        return refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(refuse::DEFAULT_MODE_SAVE_FAILED, error.to_string())
                .with_param("detail", error.to_string()),
        );
    }
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&default_mode_view(&config, path)),
        Err(error) => save_refusal(refuse::DEFAULT_MODE_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /subagent-claims (Go boundary.go:29-30, subagent_claims.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.SubagentClaimsSettings`): how a sub-agent
/// that declared no `write_paths` holds its claim, and the file that says so.
#[derive(Serialize)]
struct SubagentClaimsView {
    optimistic: bool,
    path: String,
}

/// Go `config.SubagentClaimsOptimistic` / `WriteLeaseOptimistic`: the one word
/// that reads as optimistic, matched the way the setters spell it.
fn claims_optimistic(raw: &str) -> bool {
    raw.trim().eq_ignore_ascii_case("optimistic")
}

fn subagent_claims_view(config: &Config, path: &Path) -> SubagentClaimsView {
    SubagentClaimsView {
        optimistic: claims_optimistic(&config.agent.subagent_claims),
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_subagent_claims(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&subagent_claims_view(&Config::load_for_edit(path), path))
}

/// Go `saveSubagentClaimsSettings` (boundary.go:215-225) decodes `*bool`, so an
/// absent field is a refusal rather than the strict default.
#[derive(Deserialize)]
struct SubagentClaimsBody {
    optimistic: Option<bool>,
}

async fn save_subagent_claims(State(state): State<RouterState>, request: Request) -> Response {
    let body: SubagentClaimsBody = match read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(optimistic) = body.optimistic else {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(refuse::SUBAGENT_CLAIMS_NO_CHOICE, "optimistic is required"),
        );
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_subagent_claims(optimistic);
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&subagent_claims_view(&config, path)),
        Err(error) => save_refusal(refuse::SUBAGENT_CLAIMS_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /write-lease (Go boundary.go:31-32, write_lease_settings.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.WriteLeaseSettings`): both values, because
/// one pane edits the claim word and the wait that bounds it.
#[derive(Serialize)]
struct WriteLeaseView {
    optimistic: bool,
    // The shell's `WriteLeaseSettings.maxWaitMinutes` (port/boundary.ts:121-125).
    #[serde(rename = "maxWaitMinutes")]
    max_wait_minutes: i64,
    path: String,
}

fn write_lease_view(config: &Config, path: &Path) -> WriteLeaseView {
    WriteLeaseView {
        optimistic: claims_optimistic(&config.agent.write_lease),
        // Go `WriteLeaseMaxWait` floors the stored minutes at zero, so a
        // hand-written negative reads as "no limit" rather than a negative wait.
        max_wait_minutes: config.agent.write_lease_max_wait_minutes.max(0),
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_write_lease(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&write_lease_view(&Config::load_for_edit(path), path))
}

/// Go's body is two independent pointers (boundary.go:251-254): naming either
/// one is a save, naming neither is a refusal. The shell sends the camelCase
/// spelling of the wait.
#[derive(Deserialize)]
struct WriteLeaseBody {
    optimistic: Option<bool>,
    #[serde(rename = "maxWaitMinutes")]
    max_wait_minutes: Option<i64>,
}

async fn save_write_lease(State(state): State<RouterState>, request: Request) -> Response {
    let body: WriteLeaseBody = match read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if body.optimistic.is_none() && body.max_wait_minutes.is_none() {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                refuse::WRITE_LEASE_NO_CHOICE,
                "optimistic or maxWaitMinutes is required",
            ),
        );
    }
    if let Some(minutes) = body.max_wait_minutes
        && minutes < 0
    {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                refuse::WRITE_LEASE_BAD_WAIT,
                "maxWaitMinutes cannot be negative",
            ),
        );
    }
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    if let Some(optimistic) = body.optimistic {
        config.set_write_lease(optimistic);
    }
    if let Some(minutes) = body.max_wait_minutes {
        config.set_write_lease_max_wait_minutes(minutes);
    }
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&write_lease_view(&config, path)),
        Err(error) => save_refusal(refuse::WRITE_LEASE_SAVE_FAILED, &error),
    }
}
