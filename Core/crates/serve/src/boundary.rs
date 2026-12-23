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
use reasonix_config::RootEnv;
use reasonix_config::root_load::{LoadForRootOptions, load_for_root};

use crate::refuse::{self, Reason, read_lenient_bounded, refuse_response, save_refusal};
use crate::router::{RouterState, write_json};

/// Go's cap on each of these bodies (`MaxBytesReader(.., 4<<10)`): one flag, so
/// anything wider is a client mistake rather than a settings write.
const BODY_LIMIT: usize = 4 << 10;

/// Go's cap on the three display panes (`changed_files_settings.go:21`,
/// `fold_work_settings.go:21`, `turn_narration_settings.go:25`): one word each.
const PANE_BODY_LIMIT: usize = 1 << 10;

/// The user-file panes: each edits one key, so they share a read-back and a
/// refusal path. The `[agent]` four and the `[tools]` two decide what a turn may
/// do or reach, so they ride a grant; the display three only how a turn is drawn.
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
        .route(
            "/changed-files-settings",
            get(read_changed_files)
                .post(save_changed_files)
                .fallback(wrong_method),
        )
        .route(
            "/fold-work-settings",
            get(read_fold_work)
                .post(save_fold_work)
                .fallback(wrong_method),
        )
        .route(
            "/turn-narration-settings",
            get(read_turn_narration)
                .post(save_turn_narration)
                .fallback(wrong_method),
        )
        .route(
            "/present-files",
            get(read_present_files)
                .post(save_present_files)
                .fallback(wrong_method),
        )
        .route(
            "/browser-tools",
            get(read_browser_tools)
                .post(save_browser_tools)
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

// ---------------------------------------------------------------------------
// /changed-files-settings, /fold-work-settings (Go changed_files_settings.go,
// fold_work_settings.go) — two `[ui]` drawing flags, same shape
// ---------------------------------------------------------------------------

/// What each pane reads (Go `control.ChangedFilesSettings` / `FoldWorkSettings`):
/// the flag and the file holding it.
#[derive(Serialize)]
struct ChangedFilesView {
    show: bool,
    path: String,
}

#[derive(Serialize)]
struct FoldWorkView {
    fold: bool,
    path: String,
}

fn changed_files_view(config: &Config, path: &Path) -> ChangedFilesView {
    ChangedFilesView {
        show: config.ui.show_changed_files,
        path: path.to_string_lossy().into_owned(),
    }
}

fn fold_work_view(config: &Config, path: &Path) -> FoldWorkView {
    FoldWorkView {
        fold: config.ui.fold_turn_work,
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_changed_files(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&changed_files_view(&Config::load_for_edit(path), path))
}

async fn read_fold_work(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&fold_work_view(&Config::load_for_edit(path), path))
}

/// Go decodes one pointer and answers its shared `badBody` when it is nil
/// (changed_files_settings.go:21, fold_work_settings.go:21) — unlike the
/// `[agent]` panes, which spell a family `no_choice` code.
#[derive(Deserialize)]
struct ChangedFilesBody {
    show: Option<bool>,
}

#[derive(Deserialize)]
struct FoldWorkBody {
    fold: Option<bool>,
}

async fn save_changed_files(State(state): State<RouterState>, request: Request) -> Response {
    let body: ChangedFilesBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(show) = body.show else {
        return refuse::bad_body();
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_show_changed_files(show);
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&changed_files_view(&config, path)),
        Err(error) => save_refusal(refuse::CHANGED_FILES_SAVE_FAILED, &error),
    }
}

async fn save_fold_work(State(state): State<RouterState>, request: Request) -> Response {
    let body: FoldWorkBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(fold) = body.fold else {
        return refuse::bad_body();
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_fold_turn_work(fold);
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&fold_work_view(&config, path)),
        Err(error) => save_refusal(refuse::FOLD_WORK_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /turn-narration-settings (Go turn_narration_settings.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.TurnNarrationSettings`): the level as the
/// next turn carries it, never the raw key — Go reads the accessor for the same
/// reason (turn_narration_settings.go:21-24).
#[derive(Serialize)]
struct TurnNarrationView {
    level: &'static str,
    path: String,
}

fn turn_narration_view(config: &Config, path: &Path) -> TurnNarrationView {
    TurnNarrationView {
        level: config.turn_narration(),
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_turn_narration(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&turn_narration_view(&Config::load_for_edit(path), path))
}

/// Go's `Level string` plus the two-word vocabulary check
/// (turn_narration_settings.go:25): an unknown or absent level is the shared
/// bad body, so the normalization below never sees a stray word from here.
#[derive(Deserialize)]
struct TurnNarrationBody {
    #[serde(default)]
    level: String,
}

async fn save_turn_narration(State(state): State<RouterState>, request: Request) -> Response {
    let body: TurnNarrationBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if !matches!(
        body.level.as_str(),
        reasonix_config::TURN_NARRATION_BRIEF | reasonix_config::TURN_NARRATION_DETAILED
    ) {
        return refuse::bad_body();
    }
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_turn_narration(&body.level);
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&turn_narration_view(&config, path)),
        Err(error) => save_refusal(refuse::TURN_NARRATION_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /browser-tools, /present-files (Go boundary.go:25-28, browser_settings.go,
// present_files_settings.go)
// ---------------------------------------------------------------------------

/// Go `control.BrowserToolsSettings` (`browser_settings.go:8-12`): the switch, the
/// value this workspace's merge resolves to, and the file the switch writes.
#[derive(Serialize)]
struct BrowserToolsView {
    enabled: bool,
    effective: bool,
    path: String,
}

/// Go `control.PresentFilesSettings` (`present_files_settings.go:5-8`): a
/// user-file-only key, so no project merge can disagree and there is no
/// `effective` to answer.
#[derive(Serialize)]
struct PresentFilesView {
    enabled: bool,
    path: String,
}

/// Both bodies are the one field, so both share the absent-field refusal shape.
#[derive(Deserialize)]
struct ToolsSwitchBody {
    enabled: Option<bool>,
}

/// Go `ToolsConfig.BrowserToolsEnabled` (`browser.go:60-62`): an absent key is on,
/// so the pane reports the built-in state rather than an invented off.
fn browser_tools_enabled(config: &Config) -> bool {
    config.tools.browser_tools.unwrap_or(true)
}

fn browser_tools_view(
    config: &Config,
    path: &Path,
    binding: &RootEnv,
    root: &str,
) -> BrowserToolsView {
    let enabled = browser_tools_enabled(config);
    BrowserToolsView {
        effective: merged_browser_tools(binding, root, enabled),
        enabled,
        path: path.to_string_lossy().into_owned(),
    }
}

/// Go `browser_settings.go:22-26`: the workspace merge answers `effective`, and a
/// root with nothing to read falls back to the user switch rather than claiming a
/// merge the machine never resolved.
fn merged_browser_tools(binding: &RootEnv, root: &str, fallback: bool) -> bool {
    if root.trim().is_empty() {
        return fallback;
    }
    browser_tools_enabled(&load_for_root(
        binding,
        Path::new(root),
        LoadForRootOptions {
            with_project: true,
            migrate_on_disk: false,
        },
    ))
}

/// The runtime whose workspace answers `effective`: a local one, because a remote
/// runtime's root is a path on that host, not a file this load can open.
fn merge_root(state: &RouterState) -> String {
    state
        .hub
        .runtimes()
        .into_iter()
        .find(crate::machine::is_local)
        .map(|runtime| runtime.root)
        .unwrap_or_default()
}

async fn read_browser_tools(State(state): State<RouterState>) -> Response {
    let (path, binding) = state.appearance.config_target();
    let root = merge_root(&state);
    write_json(&browser_tools_view(
        &Config::load_for_edit(path),
        path,
        binding,
        &root,
    ))
}

async fn save_browser_tools(State(state): State<RouterState>, request: Request) -> Response {
    let body: ToolsSwitchBody = match read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(enabled) = body.enabled else {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(refuse::BROWSER_TOOLS_NO_ENABLED, "enabled is required"),
        );
    };
    let (path, binding) = state.appearance.config_target();
    let root = merge_root(&state);
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_browser_tools(enabled);
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&browser_tools_view(&config, path, binding, &root)),
        Err(error) => save_refusal(refuse::BROWSER_TOOLS_SAVE_FAILED, &error),
    }
}

fn present_files_view(config: &Config, path: &Path) -> PresentFilesView {
    PresentFilesView {
        enabled: config.tools.present_files,
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_present_files(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&present_files_view(&Config::load_for_edit(path), path))
}

async fn save_present_files(State(state): State<RouterState>, request: Request) -> Response {
    let body: ToolsSwitchBody = match read_lenient_bounded(request, BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(enabled) = body.enabled else {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(refuse::PRESENT_FILES_NO_ENABLED, "enabled is required"),
        );
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_present_files(enabled);
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&present_files_view(&config, path)),
        Err(error) => save_refusal(refuse::PRESENT_FILES_SAVE_FAILED, &error),
    }
}
