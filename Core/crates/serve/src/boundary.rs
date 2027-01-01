//! The boundary panes' user-config writes (Go `serve/boundary.go`,
//! `plan_approval.go`, `default_mode_settings.go`): read the user file, validate
//! one small body, write it back. Go rebuilds the runtime after some of them;
//! this build has no in-place rebuild (`readmodels`), so a write a live session
//! would have to adopt says so instead of pretending the running one moved.
//!
//! The 403 an ungranted caller gets is not here: it rides `GRANT_ROUTES`, so the
//! route and every verb added later inherit one judgement.
//!
//! The window's own two machine routes ride the same registrations for a
//! different reason: they answer what this OS can do, and write no config.

use std::path::Path;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use reasonix_config::Config;
use reasonix_config::MutatorError;
use reasonix_config::RootEnv;
use reasonix_config::SaveError;
use reasonix_config::delta::PartialPeers;
use reasonix_config::root_load::{LoadForRootOptions, load_for_root};
use reasonix_platform::folder_picker::{self, FolderPickerError, Picked};
use reasonix_safety::sandbox::shell::{Shell as HostShell, ShellKind as HostShellKind};
use reasonix_session::peers::{PeerHost, PeerSwitches};
use reasonix_tools::builtin::descriptor_from_shell;
use reasonix_tools::shell::ShellName;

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
            "/shell",
            get(read_shell).post(save_shell).fallback(wrong_method),
        )
        .route(
            "/sandbox",
            get(read_sandbox).post(save_sandbox).fallback(wrong_method),
        )
        .route(
            "/browser-tools",
            get(read_browser_tools)
                .post(save_browser_tools)
                .fallback(wrong_method),
        )
        // Go registers the host pair on the window's own mux (hub.go:557-558);
        // `reach::host_only_split` is what turns a paired device away from them.
        .route(
            "/host/capabilities",
            get(read_host_capabilities).fallback(wrong_method),
        )
        .route(
            "/host/pick-folder",
            post(pick_local_folder).fallback(wrong_method),
        )
        .route(
            "/peers/settings",
            get(read_peers_settings)
                .post(save_peers_settings)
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

// ---------------------------------------------------------------------------
// /shell (Go frontend/serve/shell.go:10-11)
// ---------------------------------------------------------------------------

/// Go `ShellOption` (`session/control/shell.go:20-27`): one interpreter this machine has.
/// The identity comes from the descriptor a run would carry, never from the word
/// in the file, and `prefer` is the value `set_shell` takes back to select it.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ShellOptionView {
    name: String,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    supports_and_and: bool,
    prefer: &'static str,
}

/// Go `ShellSettings` (`session/control/shell.go:33-45`). `effective` is the interpreter a
/// command is handed to: the launch's resolution of `[tools.shell]`, which stays
/// the detected row while nothing is declared or the pin resolves to nothing.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ShellView {
    prefer: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    path: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    argv: Vec<String>,
    effective: ShellOptionView,
    auto: ShellOptionView,
    options: Vec<ShellOptionView>,
    platform: String,
}

/// Go `shellOption` (`session/control/shell.go:141-157`): only PowerShell answers its own
/// selection word, so a Git Bash row keeps `bash` as its `prefer`.
fn shell_option(shell: &HostShell) -> ShellOptionView {
    let descriptor = descriptor_from_shell(shell);
    ShellOptionView {
        name: descriptor
            .shell
            .map(|name| name.as_str().to_owned())
            .unwrap_or_default(),
        path: shell.path.clone(),
        version: descriptor
            .shell_version
            .map(|version| version.as_str().to_owned()),
        supports_and_and: descriptor.supports_and_and,
        prefer: match descriptor.shell {
            Some(ShellName::Pwsh) => "pwsh",
            Some(ShellName::PowerShell) => "powershell",
            _ => "bash",
        },
    }
}

/// The interpreters the bash tool could be handed. Go lists what
/// `sandbox.DetectShells()` finds; this build's installed-interpreter probe is the
/// terminal one, so a `cmd`, `wsl`, `zsh` or `fish` row is dropped: `set_shell`
/// has no word for it, and offering one draws a button that saves a refusal.
fn shell_options() -> Vec<ShellOptionView> {
    reasonix_platform::terminal::shells()
        .into_iter()
        .filter(|choice| matches!(choice.kind.as_str(), "bash" | "powershell" | "pwsh"))
        .map(|choice| {
            shell_option(&HostShell {
                kind: if choice.kind == "bash" {
                    HostShellKind::Bash
                } else {
                    HostShellKind::PowerShell
                },
                path: choice.path,
                launcher_args: choice.args.unwrap_or_default().join("\0"),
                ..HostShell::default()
            })
        })
        .collect()
}

/// Go `ShellSettings()` (`session/control/shell.go:49-82`): the declaration resolved by the seam
/// the launch binds its spec with, beside the detected row; Go's `Argv` is the
/// in-force shell's proven line (`session/control/shell.go:74-76`), reported here unproven.
fn shell_view(config: &Config) -> ShellView {
    let shell = &config.tools.shell;
    let prefer = shell.prefer.trim().to_lowercase();
    let auto = reasonix_safety::sandbox::shell::resolve_shell();
    let in_force = reasonix_session::hub::declared_shell_pin(
        &shell.prefer,
        &shell.path,
        &shell.args,
        config.sandbox.bash_mode(),
    )
    .and_then(|pin| pin.resolve())
    .unwrap_or_else(|| auto.clone());
    let launcher = in_force.args();
    let argv = if launcher.is_empty() {
        Vec::new()
    } else {
        std::iter::once(in_force.path.clone())
            .chain(launcher)
            .collect()
    };
    ShellView {
        prefer: if prefer.is_empty() {
            String::from("auto")
        } else {
            prefer
        },
        path: shell.path.trim().to_owned(),
        args: shell.args.clone(),
        argv,
        effective: shell_option(&in_force),
        auto: shell_option(&auto),
        options: shell_options(),
        platform: descriptor_from_shell(&auto).platform.unwrap_or_default(),
    }
}

/// Go `shellSettings` (`frontend/serve/shell.go:14-16`): what runs is not a secret a caller has
/// to earn, so the read carries no grant check on either side.
async fn read_shell(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&shell_view(&Config::load_for_edit(path)))
}

/// Go's cap on this body (`frontend/serve/shell.go:33`): one word, a path, and a launcher.
const SHELL_BODY_LIMIT: usize = 8 << 10;

#[derive(Deserialize)]
struct ShellBody {
    #[serde(default)]
    prefer: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    args: Vec<String>,
}

/// Go `saveShellSettings` (`frontend/serve/shell.go:23-46`): the grant rides the table, the file
/// is the state, and the answer names the rebinding `rebuildInPlace` would have
/// done rather than returning the fresh read as though the running tool had
/// adopted the pin.
async fn save_shell(State(state): State<RouterState>, request: Request) -> Response {
    let body: ShellBody = match read_lenient_bounded(request, SHELL_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    match config.set_shell(&body.prefer, &body.path, &body.args) {
        Ok(()) => {}
        // `edit_shell.go:13-29` has the one rejection, and the word is the
        // caller's mistake; any other error is this build's, not theirs.
        Err(error @ MutatorError::ShellPreferInvalid { .. }) => {
            return refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(refuse::SHELL_REJECTED, error.to_string()),
            );
        }
        Err(error) => {
            return refuse_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &Reason::new(refuse::INTERNAL_FAILED, error.to_string())
                    .with_param("detail", error.to_string()),
            );
        }
    }
    if let Err(error) = config.save_to_in(binding, path) {
        return save_refusal(refuse::SHELL_SAVE_FAILED, &error);
    }
    refuse_response(
        StatusCode::CONFLICT,
        &Reason::new(
            refuse::SHELL_REBUILD_UNAVAILABLE,
            "the interpreter was saved; it binds the next time this machine's runtime is assembled",
        ),
    )
}

// ---------------------------------------------------------------------------
// /sandbox (Go boundary.go:23-24, control/boundary.go:200-275)
// ---------------------------------------------------------------------------

/// Go `control.SandboxSettings` on the wire (control/boundary.go:63-91). The
/// `shadowedBy` half needs the project-layer comparison Go reads through
/// `shadowingConfig`, which has no Rust counterpart (the permissions pane's
/// ruling), so the view answers the file it writes and nothing about a layer
/// that outranks it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SandboxView {
    bash: String,
    network: bool,
    workspace_root: String,
    allow_write: Vec<String>,
    protect_changed_files: bool,
    effective_write_roots: Vec<String>,
    effective_bash: String,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    why_code: Option<String>,
    platform: String,
    path: String,
}

/// One availability read (Go `sandbox.AvailableFor`, sandbox.go:192, read
/// through the per-OS dispatch `safety::sandbox::default_engine` mirrors): the
/// GET's `why`, the code the reader says it in, and the bare remediation the
/// save's conflict names.
struct SandboxAvailability {
    available: bool,
    why: Option<String>,
    why_code: Option<String>,
    remediation: String,
}

fn unavailable(remediation: &str, code: &'static str) -> SandboxAvailability {
    SandboxAvailability {
        available: false,
        why: Some(format!(
            "{}{}",
            reasonix_safety::sandbox::UNAVAILABLE_PREFIX,
            remediation
        )),
        why_code: Some(code.to_owned()),
        remediation: remediation.to_owned(),
    }
}

/// Linux proves bubblewrap for this spec, macOS sandbox-exec, and a host with
/// neither backend answers the generic message with its platform's own code
/// (sandbox.go:202-216).
fn sandbox_availability(network: bool) -> SandboxAvailability {
    let spec = reasonix_safety::sandbox::Spec {
        mode: reasonix_safety::sandbox::MODE_ENFORCE.to_owned(),
        network,
        ..Default::default()
    };
    if cfg!(target_os = "linux") {
        match reasonix_safety::sandbox::bwrap::BwrapSandbox::new().availability(&spec) {
            Ok(_) => SandboxAvailability {
                available: true,
                why: None,
                why_code: None,
                remediation: String::new(),
            },
            Err(fault) => unavailable(fault.remediation(), fault.code()),
        }
    } else if cfg!(target_os = "macos") {
        match reasonix_safety::sandbox::seatbelt::SeatbeltSandbox::new().availability() {
            Ok(_) => SandboxAvailability {
                available: true,
                why: None,
                why_code: None,
                remediation: String::new(),
            },
            Err(fault) => unavailable(fault.remediation(), fault.code()),
        }
    } else {
        unavailable(
            "Set [sandbox] bash = \"off\" in config.toml / Settings -> Sandbox to run shell \
             commands unconfined on this platform.",
            reasonix_tools::builtin::bash_tool::default_unavailable_code(std::env::consts::OS),
        )
    }
}

/// Go `Controller.SandboxSettings` (control/boundary.go:200-227). The hub face
/// has no workspace root to merge a project layer over, so the effective half
/// answers Go's own degraded branch (control/boundary.go:218-221): the user
/// config alone, with Go's cwd fallback behind an unset root.
fn sandbox_view(config: &Config, binding: &RootEnv, path: &Path) -> SandboxView {
    let bash = if cfg!(windows) {
        // Windows takes windows_integrity, which the mode already reflects.
        config.sandbox.bash_mode().to_owned()
    } else {
        config.sandbox.bash.trim().to_owned()
    };
    let availability = sandbox_availability(config.sandbox.network);
    SandboxView {
        bash,
        network: config.sandbox.network,
        workspace_root: config.sandbox.workspace_root.trim().to_owned(),
        allow_write: config.sandbox.allow_write.clone(),
        protect_changed_files: config.tools.changed_files_protected(),
        effective_write_roots: reasonix_config::workspace_roots::session_write_roots(
            config, binding, "",
        ),
        effective_bash: config.sandbox.bash_mode().to_owned(),
        available: availability.available,
        why: availability.why,
        why_code: availability.why_code,
        platform: reasonix_platform::probe::os_name(std::env::consts::OS, std::env::consts::ARCH)
            .split('/')
            .next()
            .unwrap_or_default()
            .to_owned(),
        path: path.to_string_lossy().into_owned(),
    }
}

/// Go `sandboxSettings` (boundary.go:23): the read carries no grant — the pane
/// draws a jail it cannot change.
async fn read_sandbox(State(state): State<RouterState>) -> Response {
    let (path, binding) = state.appearance.config_target();
    write_json(&sandbox_view(&Config::load_for_edit(path), binding, path))
}

/// Go's cap on this body (`boundary.go:137`): the whole jail in one write.
const SANDBOX_BODY_LIMIT: usize = 32 << 10;

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SandboxBody {
    #[serde(default)]
    bash: String,
    #[serde(default)]
    network: bool,
    #[serde(default)]
    workspace_root: String,
    #[serde(default)]
    allow_write: Vec<String>,
    #[serde(default)]
    protect_changed_files: bool,
}

/// Go `saveSandboxSettings` (boundary.go:126-161) over
/// `control.SaveSandboxSettings` (control/boundary.go:231-274): the grant rides
/// the table, the file is the state, and the answer is the fresh read — this
/// build has no in-place rebuild, so a live session keeps the boundary it was
/// built with until it is replaced (the persist-only ruling).
async fn save_sandbox(State(state): State<RouterState>, request: Request) -> Response {
    let body: SandboxBody = match read_lenient_bounded(request, SANDBOX_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    let bash = body.bash.trim().to_lowercase();
    if !matches!(bash.as_str(), "" | "enforce" | "off") {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                refuse::SANDBOX_REJECTED,
                format!("sandbox bash {:?}: must be enforce|off", body.bash),
            ),
        );
    }
    // Only asking for the jail is refused where there is none: a file already
    // holding enforce keeps saving its other fields, and bash itself stays
    // refused at run time either way (control/boundary.go:248-252).
    if bash == "enforce" && config.sandbox.bash.trim() != "enforce" {
        let availability = sandbox_availability(true);
        if !availability.available {
            return refuse_response(
                StatusCode::CONFLICT,
                &Reason::new(
                    refuse::SANDBOX_UNAVAILABLE,
                    format!(
                        "{}: {}",
                        "bash sandbox requested but unavailable on this host",
                        availability.remediation
                    ),
                ),
            );
        }
    }
    // A new absolute entry is a standing write grant on this machine, so it is
    // judged before anything lands (control/boundary.go:257-267).
    for entry in &body.allow_write {
        let trimmed = entry.trim();
        if config
            .sandbox
            .allow_write
            .iter()
            .any(|saved| saved == trimmed)
        {
            continue;
        }
        let expanded = reasonix_config::expand_vars(trimmed);
        if !std::path::Path::new(&expanded).is_absolute() {
            continue;
        }
        if let Some(refusal) =
            reasonix_config::workspace_roots::folder_grant_refusal(binding, &expanded)
        {
            return refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(
                    refusal.as_str(),
                    "this folder cannot be granted write access",
                ),
            );
        }
    }
    let windows_integrity = cfg!(windows).then(|| bash == "enforce");
    let delta = reasonix_config::delta::LayerDelta {
        sandbox: Some(reasonix_config::delta::PartialSandbox {
            bash: Some(bash),
            network: Some(body.network),
            workspace_root: Some(body.workspace_root.trim().to_owned()),
            allow_write: Some(
                body.allow_write
                    .iter()
                    .map(|entry| entry.trim().to_owned())
                    .collect(),
            ),
            windows_integrity,
            ..Default::default()
        }),
        tools: Some(reasonix_config::delta::PartialTools {
            protect_changed_files: Some(body.protect_changed_files),
            ..Default::default()
        }),
        ..Default::default()
    };
    delta.apply(&mut config, false);
    if let Err(error) = config.save_to_in(binding, path) {
        return match error {
            // fail.go:139-141: a source that does not parse is its own conflict.
            SaveError::LoadedFromUnparsed { path, message } => refuse_response(
                StatusCode::CONFLICT,
                &Reason::unparsed_config(&path, &message),
            ),
            // Go's saveFailed call here names 400 (boundary.go:155): a config
            // write this handler reached is the caller's pane to retry, and the
            // detail carries the cause.
            other => refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(refuse::SANDBOX_REJECTED, other.to_string())
                    .with_param("detail", other.to_string()),
            ),
        };
    }
    write_json(&sandbox_view(&Config::load_for_edit(path), binding, path))
}

// ---------------------------------------------------------------------------
// /host/capabilities, /host/pick-folder (Go hub.go:557-558, hub_picker.go)
// ---------------------------------------------------------------------------

/// Go `hostCapabilities` (`hub_picker.go:44-49`). `addWorkspace` is the
/// path-based workspace API, a kernel capability rather than a host one, so it
/// stays true on a machine that cannot show a dialog.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HostCapabilitiesView {
    pick_folder: bool,
    add_workspace: bool,
}

/// The read answers from the platform's availability entry and nothing else:
/// asking the OS would put a modal window behind a page's first fetch.
async fn read_host_capabilities() -> Response {
    write_json(&HostCapabilitiesView {
        pick_folder: folder_picker::available(),
        add_workspace: true,
    })
}

/// Go's cap is none — the handler decodes whatever arrives. One body cannot
/// name more than a folder, so the read is bounded and an over-long body loses
/// `startIn` rather than the answer.
const PICK_BODY_LIMIT: usize = 4 << 10;

/// Go's `struct { StartIn string }` (`hub_picker.go:20-22`): a name the body
/// never gave is the empty string, which is the OS's own default folder.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct PickFolderBody {
    #[serde(default)]
    start_in: String,
}

/// Go ignores both a nil body and a failed decode (`hub_picker.go:23-25`), so a
/// page that posts nothing still gets a dialog rather than a 400.
async fn start_in_of(request: Request) -> String {
    read_lenient_bounded::<PickFolderBody>(request, PICK_BODY_LIMIT)
        .await
        .unwrap_or_default()
        .start_in
}

/// Go's success body (`hub_picker.go:36-38`): the one name the shell reads.
#[derive(Serialize)]
struct PickedFolderView {
    path: String,
}

/// Go `pickLocalFolderHTTP` (`hub_picker.go:19-39`). The dialog blocks for as
/// long as the person takes, so it runs off the runtime's threads.
async fn pick_local_folder(request: Request) -> Response {
    let start_in = start_in_of(request).await;
    let Ok(outcome) = tokio::task::spawn_blocking(move || folder_picker::pick(&start_in)).await
    else {
        return picker_failure("the folder picker stopped before it answered");
    };
    pick_response(outcome)
}

/// What each picker outcome is worth to the caller. A dismissal answers an empty
/// path: Go's script writes nothing and exits zero when the dialog is dismissed
/// (`hub_picker_windows.go:18`, `:24-28`), so its handler reaches the success arm
/// with `""` — declining a folder is not a broken machine.
fn pick_response(outcome: Result<Picked, FolderPickerError>) -> Response {
    match outcome {
        Ok(Picked::Selected(path)) => write_json(&PickedFolderView { path }),
        Ok(Picked::Cancelled) => write_json(&PickedFolderView {
            path: String::new(),
        }),
        // Go's `errors.Is(err, errFolderPickerUnsupported)` arm, and the same
        // sentence: the platform's `Unsupported` Display is Go's error text.
        Err(error @ FolderPickerError::Unsupported) => refuse_response(
            StatusCode::NOT_IMPLEMENTED,
            &Reason::new(refuse::PICKER_UNSUPPORTED, error.to_string()),
        ),
        Err(error) => picker_failure(&error.to_string()),
    }
}

fn picker_failure(detail: &str) -> Response {
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(refuse::PICKER_FAILED, detail.to_owned()),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;

    /// The status and the exact bytes a handler answered: the shell compares the
    /// body's names, not only their values.
    async fn answered(response: Response) -> (StatusCode, String) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body");
        (status, String::from_utf8(bytes.to_vec()).expect("utf-8"))
    }

    fn body_request(body: &'static str) -> Request {
        Request::builder()
            .method(axum::http::Method::POST)
            .uri("/host/pick-folder")
            .header("content-type", "application/json")
            .body(Body::from(body))
            .expect("request")
    }

    #[tokio::test]
    async fn a_body_that_says_anything_still_names_a_start() {
        for (body, want) in [
            (r#"{"startIn":"D:\\work"}"#, "D:\\work"),
            // Go decodes into a value it never checks (hub_picker.go:23-25), so
            // every case below asks the OS default rather than refusing.
            ("", ""),
            ("not json at all", ""),
            ("null", ""),
            ("{}", ""),
            (r#"{"startIn":7}"#, ""),
            (r#"{"elsewhere":"x"}"#, ""),
            (r#"{"startIn":"","unknown":1}"#, ""),
        ] {
            let got = start_in_of(body_request(body)).await;
            assert_eq!(got, want, "body {body:?}");
        }
    }

    /// The decoded value is what the producer is handed: it arrives as the one
    /// positional the script reads, after the fixed options and the fixed body.
    #[tokio::test]
    async fn the_named_start_reaches_the_producer_as_its_only_positional() {
        let argv = folder_picker::picker_argv(
            &start_in_of(body_request(r#"{"startIn":"D:\\work","ignored":true}"#)).await,
        );
        assert_eq!(argv.len(), 8, "seven fixed elements plus the caller's one");
        assert_eq!(argv[7], "D:\\work");
        assert!(
            !argv[6].contains("D:\\work"),
            "the script body stays the platform's bytes"
        );
    }

    #[tokio::test]
    async fn a_chosen_folder_answers_only_the_path_name() {
        let (status, body) = answered(pick_response(Ok(Picked::Selected(
            "D:\\work\\project".to_owned(),
        ))))
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body, "{\"path\":\"D:\\\\work\\\\project\"}\n",
            "Go's encoder writes the object and one newline"
        );
    }

    /// The settlement for a dismissal, read from Go's arms rather than invented:
    /// `hub_picker_windows.go:18` writes nothing and `:24-28` returns no error,
    /// so `hub_picker.go:35-38` answers `{"path": ""}` with a 200.
    #[tokio::test]
    async fn a_declined_dialog_is_an_empty_answer_and_not_a_failure() {
        let (status, body) = answered(pick_response(Ok(Picked::Cancelled))).await;
        assert_eq!(status, StatusCode::OK, "declining is not a failure");
        assert_eq!(body, "{\"path\":\"\"}\n");
        let parsed: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert!(
            parsed.get("code").is_none(),
            "the shell reads `body.path ?? \"\"` (port/hub.ts:655), so a refusal \
             envelope here would be a different answer: {parsed}"
        );
    }

    #[tokio::test]
    async fn an_os_without_a_dialog_refuses_by_its_own_code() {
        let (status, body) = answered(pick_response(Err(FolderPickerError::Unsupported))).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
        let parsed: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(parsed["code"], refuse::PICKER_UNSUPPORTED);
        assert_eq!(parsed["error"], "native folder picker is unavailable");
        assert!(
            parsed.get("params").is_none(),
            "Go passes nil params (hub_picker.go:28): {parsed}"
        );
    }

    /// A helper that never started and one that exited non-zero are two causes
    /// with one caller-facing answer: the picker produced no folder.
    #[tokio::test]
    async fn a_picker_that_failed_refuses_by_its_own_code() {
        for error in [
            FolderPickerError::Launch {
                reason: "program not found".to_owned(),
            },
            FolderPickerError::Exited { code: Some(1) },
        ] {
            let detail = error.to_string();
            let (status, body) = answered(pick_response(Err(error))).await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "body: {body}");
            let parsed: serde_json::Value = serde_json::from_str(&body).expect("json");
            assert_eq!(parsed["code"], refuse::PICKER_FAILED);
            assert_eq!(parsed["error"], detail, "Go carries err.Error() (:32)");
            assert!(parsed.get("params").is_none(), "body: {parsed}");
        }
    }

    #[tokio::test]
    async fn the_capability_read_names_the_two_booleans_and_no_folder() {
        let (status, body) = answered(read_host_capabilities().await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body,
            format!(
                "{{\"pickFolder\":{},\"addWorkspace\":true}}\n",
                folder_picker::available()
            )
        );
    }
}

// ---------------------------------------------------------------------------
// /peers/settings (Go peers.go:32-33, peersSettings :36-38, savePeersSettings :43-67)
// ---------------------------------------------------------------------------

/// Go's cap on this body (`peers.go:56`): the released-project list is the one
/// setting the pane edits whole, so it is read wider than a single-flag pane.
const PEER_BODY_LIMIT: usize = 64 << 10;

/// Go `control.PeerReleased` (`peer_settings.go:33-36`): the name is what the
/// pane shows beside the path it saves, derived from the path on every read.
#[derive(Serialize)]
struct PeerProjectView {
    name: String,
    path: String,
}

/// Go `control.PeersSettings` (`peer_settings.go:41-56`): the six fields the pane
/// edits, then the four that say where they live and when they take effect. The
/// names are snake_case because that is the encoding Go's struct tags emit.
#[derive(Serialize)]
struct PeersSettingsView {
    enabled: bool,
    dispatch: bool,
    release_projects: Vec<PeerProjectView>,
    max_dispatch_depth: i64,
    max_dispatched_sessions: i64,
    open_nested: bool,
    path: String,
    applies: &'static str,
    pending: bool,
    available: bool,
}

/// Go `peersSettingsFrom` (`peer_settings.go:84-99`): messaging off folds into
/// `dispatch`, and a hand-written negative ceiling reads as no ceiling rather
/// than as a negative chain. `available` is Go's "a peer spool exists" for this
/// launch, and `pending` is what that spool was opened with against what the file
/// now says — both are the kernel's judgement, projected here.
fn peers_settings_view(
    config: &Config,
    path: &Path,
    spool: Option<&PeerHost>,
) -> PeersSettingsView {
    let available = spool.is_some_and(|host| !host.spool().root().as_os_str().is_empty());
    let row = reasonix_session::peers::views::peers_settings_view(
        &peer_switches(&config.peers),
        &path.to_string_lossy(),
        spool.map(|host| (host.switches().enabled, host.switches().dispatch)),
        available,
    );
    PeersSettingsView {
        enabled: row.enabled,
        dispatch: row.dispatch,
        release_projects: row
            .release_projects
            .into_iter()
            .map(|project| PeerProjectView {
                name: project.name,
                path: project.path,
            })
            .collect(),
        max_dispatch_depth: row.max_dispatch_depth,
        max_dispatched_sessions: row.max_dispatched_sessions,
        open_nested: row.open_nested,
        path: row.path,
        applies: "next_turn",
        pending: row.pending,
        available: row.available,
    }
}

/// `[peers]` as the session side carries it, so the spool's comparison runs on
/// one shape. The ceilings travel as the file states them; the view floors them.
fn peer_switches(peers: &reasonix_config::PeersSection) -> PeerSwitches {
    PeerSwitches {
        enabled: peers.enabled,
        dispatch: peers.dispatch,
        release_projects: peers.release_projects.clone(),
        max_dispatch_depth: peers.max_dispatch_depth,
        max_dispatched_sessions: peers.max_dispatched_sessions,
        open_nested: peers.open_nested,
    }
}

/// Go `peersSettings` (`peers.go:36-38`): the read takes no grant check on either
/// side, so a window that cannot write still sees what it would change.
async fn read_peers_settings(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&peers_settings_view(
        &Config::load_for_edit(path),
        path,
        state.peers.as_deref(),
    ))
}

/// Go `savePeersSettings` (`peers.go:43-67`) with the two judgements of
/// `control.SavePeersSettings` (`peer_settings.go:105-123`) moved here, because
/// that is where Go's `refusePeer` (`peers.go:155-158`) reads them from: a
/// mutator that only stores cannot answer which of the two the caller broke.
async fn save_peers_settings(State(state): State<RouterState>, request: Request) -> Response {
    let body: PartialPeers = match read_lenient_bounded(request, PEER_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if body.enabled.is_none()
        && body.dispatch.is_none()
        && body.release_projects.is_none()
        && body.max_dispatch_depth.is_none()
        && body.max_dispatched_sessions.is_none()
        && body.open_nested.is_none()
    {
        return refuse::bad_body();
    }
    // Go's mutator walks the list before it reads a ceiling, so the project code
    // answers a body that breaks both.
    if let Some(projects) = &body.release_projects
        && !projects
            .iter()
            .all(|project| reasonix_core::filepath::is_abs(project))
    {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                refuse::PEER_INVALID_PROJECT,
                "a released project must be an absolute folder path",
            ),
        );
    }
    if body.max_dispatch_depth.is_some_and(|depth| depth < 0)
        || body.max_dispatched_sessions.is_some_and(|count| count < 0)
    {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                refuse::PEER_INVALID_CEILING,
                "a dispatch ceiling is a count of 0 or more",
            ),
        );
    }
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_peers(&body);
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&peers_settings_view(&config, path, state.peers.as_deref())),
        Err(error) => save_refusal(refuse::PEER_SETTINGS_UNWRITABLE, &error),
    }
}
