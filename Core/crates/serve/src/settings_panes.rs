//! The settings family's fourteen routes (Go `serve/persona_settings.go`,
//! `ask_timeout_settings.go`, `session_ref_settings.go`,
//! `progress_watch_settings.go`, `feedback_level_notice.go`,
//! `changed_settings.go`, `tool_settings.go`, `config_file.go`,
//! `config_problem.go`, `settings.go:20-35, :121-176`, `plan.go:34-44` and
//! `effort_switch.go`): a config pane reads one family of the user config,
//! validates a small body, and writes it back through the same load-edit-save
//! seam the boundary panes use. None rebuilds a runtime: every one of these is
//! read again at its next use, so the write stands on its own — including the
//! repair, which Go follows with a live `rebuildInPlace` (config_file.go:39)
//! this build does not port.
//!
//! `/preset`, `/effort` and `/plan` are the family's three session-state verbs:
//! their write lands on the runtime's turn group, not the file, and the
//! dispatch resolved which runtime the request rode in on.
//!
//! The renders these writes persist live in `reasonix-config`'s
//! `render_toml_for_scope`; a family whose render is missing answers a save
//! with a file the next read contradicts, which is why the render deltas landed
//! in the same change.
//!
//! The 403 an ungranted caller gets is not here: the guard lives once over
//! `host_grants.rs`'s declared table, and the Go check site each row ports is
//! cited on the row.

use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use reasonix_config::effort::{effort_capability_for_entry, normalize_effort};
use reasonix_contract::agentpreset;
use reasonix_session::turns::TurnController;
use serde::{Deserialize, Serialize};

use reasonix_agent::approval;
use reasonix_config::Config;
use reasonix_config::mutator::MutatorError;

use crate::refuse::{self, Reason, read_lenient_bounded, refuse_response, save_refusal};
use crate::router::{RouterState, write_json};

/// Go `MaxBytesReader(.., 128<<10)` on the persona save (`persona_settings.go:31`):
/// the one pane whose body may be large, because a persona is prose.
const PERSONA_BODY_LIMIT: usize = 128 << 10;

/// Go's cap on the three single-number bodies (`ask_timeout_settings.go:26`,
/// `session_ref_settings.go:26`, `feedback_level_notice.go:21`).
const PANE_BODY_LIMIT: usize = 1 << 10;

/// Go's cap on the progress-watch body (`progress_watch_settings.go:30`): a
/// three-field object, with room the reference leaves for named switches.
const WATCH_BODY_LIMIT: usize = 4 << 10;

/// Go's cap on the tools body (`tool_settings.go:23`): a name and a flag.
const TOOLS_BODY_LIMIT: usize = 4 << 10;

/// The panes and their verbs, in the order the Go handlers mount them.
pub(crate) fn settings_pane_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/persona",
            get(read_persona).post(save_persona).fallback(wrong_method),
        )
        .route(
            "/ask-timeout",
            get(read_ask_timeout)
                .post(save_ask_timeout)
                .fallback(wrong_method),
        )
        .route(
            "/session-ref-settings",
            get(read_session_ref)
                .post(save_session_ref)
                .fallback(wrong_method),
        )
        .route(
            "/progress-watch",
            get(read_progress_watch)
                .post(save_progress_watch)
                .fallback(wrong_method),
        )
        .route(
            "/feedback-level-notices",
            get(read_feedback_notices)
                .post(save_feedback_notices)
                .fallback(wrong_method),
        )
        .route(
            "/settings-changed",
            get(read_changed_settings).fallback(wrong_method),
        )
        .route("/tools", get(read_tools).fallback(wrong_method))
        .route(
            "/tools/disabled",
            post(save_tool_disabled).fallback(wrong_method),
        )
        .route(
            "/config/problem",
            get(read_config_problem).fallback(wrong_method),
        )
        .route("/config/repair", post(repair_config).fallback(wrong_method))
        .route(
            "/tool-approval-mode",
            post(save_tool_approval_mode).fallback(wrong_method),
        )
        .route("/plan", post(save_plan_mode).fallback(wrong_method))
        .route("/preset", post(save_preset).fallback(wrong_method))
        .route("/effort", post(save_effort).fallback(wrong_method))
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// Which write side the request's runtime carries for the session-state
/// verbs. A dispatch that already resolved the runtime carries it here;
/// the bare face (no runtime in the path) resolves its own at handler time.
#[derive(Clone)]
pub(crate) enum SessionWriteSide {
    /// A kernel turn group the verbs write (the runtime's own).
    Kernel(Arc<TurnController>),
    /// The runtime exists but carries no kernel turn group: the host admits
    /// its turns itself, so no kernel-side state can move.
    Adopted,
    /// No runtime answers this dispatch.
    NoRuntime,
}

fn adopted_refusal() -> Response {
    refuse::http_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "session state is not part of this build",
    )
}

fn local_runtime_refusal() -> Response {
    refuse_response(
        StatusCode::SERVICE_UNAVAILABLE,
        &Reason::new(
            refuse::LOCAL_RUNTIME_REQUIRED,
            "open a local session to read this machine's settings",
        ),
    )
}

/// Projects the resolved write side onto the answer the sibling refusals
/// already spell: an adopted runtime cannot save kernel-side state, and a
/// dispatch with no runtime has none to read this machine's settings from.
#[allow(clippy::result_large_err)] // the typed boundary error is shared, not boxed per call
fn session_write_side(
    request: &Request,
    state: &RouterState,
) -> Result<Arc<TurnController>, Response> {
    let carried = request.extensions().get::<SessionWriteSide>().cloned();
    let resolved = match carried {
        Some(resolved) => resolved,
        None => {
            // The bare face: the local runtime's turn group, the same rule
            // the machine mux pins — a remote runtime is never this
            // machine's settings (machine.rs is_local).
            let local = state
                .hub
                .runtimes()
                .into_iter()
                .find(|rt| rt.host.trim().is_empty());
            match local.map(|rt| {
                state
                    .hub
                    .turn_controller(reasonix_session::model::RuntimeId(rt.id.clone()))
            }) {
                Some(Some(ctrl)) => SessionWriteSide::Kernel(ctrl),
                Some(None) => SessionWriteSide::Adopted,
                None => SessionWriteSide::NoRuntime,
            }
        }
    };
    match resolved {
        SessionWriteSide::Kernel(ctrl) => Ok(ctrl),
        SessionWriteSide::Adopted => Err(adopted_refusal()),
        SessionWriteSide::NoRuntime => Err(local_runtime_refusal()),
    }
}

// ---------------------------------------------------------------------------
// /persona (Go persona_settings.go)
// ---------------------------------------------------------------------------

/// Go `persona.Preset`: a fill-the-editor starting point. Saving persists the
/// literal fields, never an id, so applying one is an edit, not a selection.
#[derive(Serialize)]
struct PersonaPresetView {
    id: &'static str,
    prefix: &'static str,
    suffix: &'static str,
    include_runtime_context: bool,
}

/// Go `persona.Presets()` (`presets.go:17-59`), verbatim and in page order.
const PERSONA_PRESETS: [PersonaPresetView; 4] = [
    PersonaPresetView {
        id: "engineer",
        prefix: "You are a rigorous staff engineer. Verify before you claim: read the code, run the check, and report what you observed rather than what should happen. Make the smallest correct change, and state the residual risk and what you did not verify.",
        suffix: "",
        include_runtime_context: true,
    },
    PersonaPresetView {
        id: "concise",
        prefix: "",
        suffix: "Reply tersely: no preamble, no restating the request, no summary of what you just did. Prefer code and short bullets to paragraphs, and use the fewest words that stay unambiguous.",
        include_runtime_context: true,
    },
    PersonaPresetView {
        id: "mentor",
        prefix: "You are a patient teacher guiding someone through this codebase. Explain the reasoning behind each change, connect it to the concepts involved, and surface the trade-offs instead of hiding them.",
        suffix: "Give the trade-offs and your recommendation, then leave the decision to the user; do not take over choices that are theirs to make.",
        include_runtime_context: true,
    },
    PersonaPresetView {
        id: "critic",
        prefix: "",
        suffix: "Act as an adversarial reviewer. Before approving anything, name the failure mode you looked for and the evidence that rules it out; when you cannot, say so and request the specific check that would settle it.",
        include_runtime_context: true,
    },
];

/// What the pane reads (Go `control.PersonaSettings`): the stored persona
/// normalized, the file it lives in, and the built-in starting points.
#[derive(Serialize)]
struct PersonaView {
    prefix: String,
    suffix: String,
    include_runtime_context: bool,
    path: String,
    presets: &'static [PersonaPresetView],
}

/// Go `PersonaConfig.RuntimeContextEnabled`: absent means enabled.
fn persona_view(config: &Config, path: &Path) -> PersonaView {
    let persona = reasonix_config::mutator::normalize_persona(&config.agent.persona);
    PersonaView {
        prefix: persona.prefix,
        suffix: persona.suffix,
        include_runtime_context: persona.include_runtime_context.unwrap_or(true),
        path: path.to_string_lossy().into_owned(),
        presets: &PERSONA_PRESETS,
    }
}

async fn read_persona(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&persona_view(&Config::load_for_edit(path), path))
}

/// Go decodes strings plainly and the flag through a pointer: a client that
/// omits it keeps the default instead of saving a false it never showed.
#[derive(Deserialize)]
struct PersonaBody {
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    suffix: String,
    include_runtime_context: Option<bool>,
}

async fn save_persona(State(state): State<RouterState>, request: Request) -> Response {
    let body: PersonaBody = match read_lenient_bounded(request, PERSONA_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    match config.set_persona(&body.prefix, &body.suffix, body.include_runtime_context) {
        Ok(()) => {}
        // An oversized persona is the user's value, so it is not a save failure;
        // no other mutator error can leave this setter.
        Err(error @ MutatorError::PersonaTooLarge) => {
            return refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(refuse::PERSONA_TOO_LARGE, error.to_string()),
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
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&persona_view(&config, path)),
        Err(error) => save_refusal(refuse::INTERNAL_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /ask-timeout (Go ask_timeout_settings.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.AskTimeoutSettings`): the stored seconds, or
/// zero with `invalid` set when the file holds a value nothing can apply.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AskTimeoutView {
    seconds: i64,
    #[serde(skip_serializing_if = "str::is_empty")]
    invalid: &'static str,
    default_seconds: i64,
    min_seconds: i64,
    max_seconds: i64,
    path: String,
}

fn ask_timeout_view(config: &Config, path: &Path) -> AskTimeoutView {
    use reasonix_config::mutator::{self, bounds};
    let stored = config.agent.ask_timeout_seconds;
    let (seconds, invalid) = if mutator::validate_ask_timeout(&stored.to_string()).is_ok() {
        (stored, "")
    } else {
        (0, "ask_timeout.out_of_range")
    };
    AskTimeoutView {
        seconds,
        invalid,
        default_seconds: bounds::ASK_TIMEOUT_DEFAULT,
        min_seconds: bounds::ASK_TIMEOUT_MIN,
        max_seconds: bounds::ASK_TIMEOUT_MAX,
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_ask_timeout(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&ask_timeout_view(&Config::load_for_edit(path), path))
}

/// Go decodes `{"seconds": *int}`: an unparseable body and a body without the
/// choice take the same `badBody` arm, never read as off.
#[derive(Deserialize)]
struct AskTimeoutBody {
    seconds: Option<i64>,
}

async fn save_ask_timeout(State(state): State<RouterState>, request: Request) -> Response {
    let body: AskTimeoutBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(seconds) = body.seconds else {
        return refuse::bad_body();
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    if let Err(error) = config.set_ask_timeout_seconds(seconds) {
        return pane_refusal(
            &error,
            refuse::ASK_TIMEOUT_OUT_OF_RANGE,
            refuse::ASK_TIMEOUT_SAVE_FAILED,
        );
    }
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&ask_timeout_view(&config, path)),
        Err(error) => save_refusal(refuse::ASK_TIMEOUT_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /session-ref-settings (Go session_ref_settings.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.SessionRefSettings`): the resolved limit and
/// the bounds a posted value must lie in.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionRefView {
    tokens: i64,
    default_tokens: i64,
    min_tokens: i64,
    max_tokens: i64,
    path: String,
}

fn session_ref_view(config: &Config, path: &Path) -> SessionRefView {
    use reasonix_config::mutator::bounds;
    SessionRefView {
        tokens: config.session_ref_tokens(),
        default_tokens: bounds::SESSION_REF_TOKENS_DEFAULT,
        min_tokens: bounds::SESSION_REF_TOKENS_MIN,
        max_tokens: bounds::SESSION_REF_TOKENS_MAX,
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_session_ref(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&session_ref_view(&Config::load_for_edit(path), path))
}

/// Go decodes `{"tokens": *int}`: an unparseable body and a body without the
/// number take the same `badBody` arm, never read as the default.
#[derive(Deserialize)]
struct SessionRefBody {
    tokens: Option<i64>,
}

async fn save_session_ref(State(state): State<RouterState>, request: Request) -> Response {
    let body: SessionRefBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(tokens) = body.tokens else {
        return refuse::bad_body();
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    if let Err(error) = config.set_session_ref_tokens(tokens) {
        return pane_refusal(
            &error,
            refuse::SESSION_REF_OUT_OF_RANGE,
            refuse::SESSION_REF_SAVE_FAILED,
        );
    }
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&session_ref_view(&config, path)),
        Err(error) => save_refusal(refuse::SESSION_REF_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /progress-watch (Go progress_watch_settings.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.ProgressWatchSettings`): the section with
/// its zero switches resolved to the built-in defaults.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProgressWatchView {
    pause: bool,
    rounds: i64,
    token_multiple: i64,
    default_rounds: i64,
    default_token_multiple: i64,
    path: String,
}

fn progress_watch_view(config: &Config, path: &Path) -> ProgressWatchView {
    use reasonix_config::progress_watch::{
        DEFAULT_PROGRESS_WATCH_ROUNDS, DEFAULT_PROGRESS_WATCH_TOKEN_MULTIPLE,
    };
    ProgressWatchView {
        pause: config.progress_watch.pause,
        rounds: config.progress_watch.rounds(),
        token_multiple: config.progress_watch.token_multiple(),
        default_rounds: DEFAULT_PROGRESS_WATCH_ROUNDS,
        default_token_multiple: DEFAULT_PROGRESS_WATCH_TOKEN_MULTIPLE,
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_progress_watch(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&progress_watch_view(&Config::load_for_edit(path), path))
}

/// Go decodes `control.ProgressWatchSettings` itself, so a missing field is the
/// zero value — which the validator admits as "the built-in default" — and the
/// body's spelling is camelCase (`tokenMultiple`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProgressWatchBody {
    pause: bool,
    rounds: i64,
    token_multiple: i64,
}

async fn save_progress_watch(State(state): State<RouterState>, request: Request) -> Response {
    let body: ProgressWatchBody = match read_lenient_bounded(request, WATCH_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    // The retry budget is the loop-guard's own setting and is not on this pane;
    // set_progress_watch carries the stored value so saving never clears it.
    if let Err(error) = config.set_progress_watch(body.pause, body.rounds, body.token_multiple) {
        return pane_refusal(
            &error,
            refuse::PROGRESS_WATCH_OUT_OF_RANGE,
            refuse::PROGRESS_WATCH_SAVE_FAILED,
        );
    }
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&progress_watch_view(&config, path)),
        Err(error) => save_refusal(refuse::PROGRESS_WATCH_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /feedback-level-notices (Go feedback_level_notice.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.FeedbackLevelNoticeSettings`).
#[derive(Serialize)]
struct FeedbackNoticesView {
    enabled: bool,
    path: String,
}

fn feedback_notices_view(config: &Config, path: &Path) -> FeedbackNoticesView {
    FeedbackNoticesView {
        enabled: config.ui.feedback_level_notices,
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_feedback_notices(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&feedback_notices_view(&Config::load_for_edit(path), path))
}

/// Go decodes `{"enabled": *bool}`: an unparseable body and a body without the
/// flag take the same `badBody` arm.
#[derive(Deserialize)]
struct FeedbackNoticesBody {
    enabled: Option<bool>,
}

async fn save_feedback_notices(State(state): State<RouterState>, request: Request) -> Response {
    let body: FeedbackNoticesBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(enabled) = body.enabled else {
        return refuse::bad_body();
    };
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.ui.feedback_level_notices = enabled;
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&feedback_notices_view(&config, path)),
        Err(error) => save_refusal(refuse::FEEDBACK_LEVEL_NOTICES_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /settings-changed (Go changed_settings.go)
// ---------------------------------------------------------------------------

/// What the pane reads (Go `control.ChangedSettings`): the user-file keys that
/// differ from the shipped defaults, so a person can see what they have changed
/// from one place.
#[derive(Serialize)]
struct ChangedSettingsView {
    keys: Vec<String>,
    path: String,
}

async fn read_changed_settings(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&changed_settings_view(&Config::load_for_edit(path), path))
}

/// Go `settings.Changed` walks the declared setting ids and reads both configs
/// through the same declared surface (`settings.go:301-312`). This build has no
/// such declared machine yet, so the projection walks the user render — the
/// write surface every pane's save goes through — and reports the dotted keys
/// where it differs from the defaults' render. A key the render cannot carry is
/// a key no pane can have written, so it cannot be changed from here either.
fn changed_settings_view(config: &Config, path: &Path) -> ChangedSettingsView {
    use reasonix_config::render_scope::render_toml_for_scope;
    let rendered: toml::Value = toml::from_str(&render_toml_for_scope(
        config,
        reasonix_config::RenderScope::User,
        &path.to_string_lossy(),
    ))
    .unwrap_or(toml::Value::Table(toml::Table::new()));
    let defaults: toml::Value = toml::from_str(&render_toml_for_scope(
        &Config::default(),
        reasonix_config::RenderScope::User,
        &path.to_string_lossy(),
    ))
    .unwrap_or(toml::Value::Table(toml::Table::new()));
    let mut keys = Vec::new();
    collect_changed_keys(&rendered, &defaults, String::new(), &mut keys);
    keys.sort();
    ChangedSettingsView {
        keys,
        path: path.to_string_lossy().into_owned(),
    }
}

fn collect_changed_keys(
    rendered: &toml::Value,
    defaults: &toml::Value,
    prefix: String,
    keys: &mut Vec<String>,
) {
    let (Some(rendered), Some(defaults)) = (rendered.as_table(), defaults.as_table()) else {
        return;
    };
    for (name, value) in rendered {
        let key = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}.{name}")
        };
        match defaults.get(name) {
            // A section the defaults render never carries is changed whole, but
            // it is named leaf by leaf: Go's declared ids are the dotted keys a
            // person can act on, and one bare `agent` names nothing.
            None if value.is_table() => {
                collect_changed_keys(value, &toml::Value::Table(toml::Table::new()), key, keys)
            }
            None => keys.push(key),
            Some(same) if same == value => {}
            Some(same) if same.is_table() && value.is_table() => {
                collect_changed_keys(value, same, key, keys);
            }
            Some(_) => keys.push(key),
        }
    }
}

// ---------------------------------------------------------------------------
// /tools and /tools/disabled (Go tool_settings.go)
// ---------------------------------------------------------------------------

/// Go `control.ToolSetting`: one removal row. `requiredBy`/`byProject` stay
/// unset — this build reads the user file alone, so it cannot claim a live
/// registry's requirement or a project file's removal.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolSettingView {
    name: String,
    description: String,
    disabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    required_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    by_project: Option<bool>,
}

/// Go `control.ToolSettings` (`control/tool_settings.go:17-39`): the removals
/// the user file carries, sorted, with the file they live in.
#[derive(Serialize)]
struct ToolSettingsView {
    tools: Vec<ToolSettingView>,
    path: String,
}

fn tools_view(config: &Config, path: &Path) -> ToolSettingsView {
    let mut tools: Vec<ToolSettingView> = config
        .tools
        .disabled
        .iter()
        .map(|name| ToolSettingView {
            name: name.clone(),
            description: String::new(),
            disabled: true,
            required_by: None,
            by_project: None,
        })
        .collect();
    tools.sort_by(|a, b| a.name.cmp(&b.name));
    ToolSettingsView {
        tools,
        path: path.to_string_lossy().into_owned(),
    }
}

async fn read_tools(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&tools_view(&Config::load_for_edit(path), path))
}

/// Go `badValue`'s no-choice arm (tool_settings.go:31-34): the field is in the
/// message, so the code carries the family.
fn tools_no_choice() -> Response {
    refuse_response(
        StatusCode::BAD_REQUEST,
        &Reason::new(refuse::TOOLS_NO_CHOICE, "name and disabled are required"),
    )
}

/// Go decodes strings plainly (`Name` defaults to ""), so a body without the
/// choice reaches the `no_choice` arm instead of a parse failure.
#[derive(Deserialize)]
struct ToolDisableBody {
    #[serde(default)]
    name: String,
    disabled: Option<bool>,
}

async fn save_tool_disabled(State(state): State<RouterState>, request: Request) -> Response {
    let body: ToolDisableBody = match read_lenient_bounded(request, TOOLS_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(disabled) = body.disabled else {
        return tools_no_choice();
    };
    let name = body.name.trim();
    if name.is_empty() {
        return tools_no_choice();
    }
    // A tool a host feature needs stays: 409 with the feature's own id
    // (tool_settings.go:37-40), read from the tool's declaration, not a list.
    if disabled && let Some(by) = reasonix_tools::builtin_host_required_by(name) {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                refuse::TOOLS_HOST_REQUIRED,
                "this tool is needed by another feature",
            )
            .with_param("tool", name)
            .with_param("by", by.as_str()),
        );
    }
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    config.set_tool_disabled(name, disabled);
    match config.save_to_in(binding, path) {
        Ok(()) => write_json(&tools_view(&config, path)),
        Err(error) => save_refusal(refuse::TOOLS_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// /config/problem and /config/repair (Go config_file.go, config_problem.go)
// ---------------------------------------------------------------------------

/// Go `control.ConfigProblem` (config_problem.go): the file the loader refused,
/// mirrored field for field. `detail` is the file's own sentence.
#[derive(Serialize)]
struct ConfigProblemView {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    excerpt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repair: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recovered: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

fn config_problem_view(config: &Config) -> Option<ConfigProblemView> {
    let file = config.unparsed()?;
    let present = |text: &str| (!text.is_empty()).then(|| text.to_owned());
    Some(ConfigProblemView {
        path: file.path.clone(),
        line: (file.line > 0).then_some(file.line),
        key: present(&file.key),
        excerpt: present(&file.excerpt),
        repair: present(&file.repair),
        recovered: present(&file.recovered),
        detail: Some(file.to_string()),
    })
}

async fn read_config_problem(State(state): State<RouterState>) -> Response {
    let (path, _) = state.appearance.config_target();
    write_json(&config_problem_view(&Config::load_for_edit(path)))
}

/// Go `repairConfigFile`'s response (config_file.go:29-43), which sends a map
/// literal the shell reads as `{backup, problem}`.
#[derive(Serialize)]
struct ConfigRepairView {
    backup: String,
    problem: Option<ConfigProblemView>,
}

async fn repair_config(State(state): State<RouterState>) -> Response {
    let (path, binding) = state.appearance.config_target();
    let _guard = state.appearance.write_lock();
    match reasonix_config::repair_unparsed_config(binding, path, true) {
        Ok(backup) => write_json(&ConfigRepairView {
            backup: backup.to_string_lossy().into_owned(),
            problem: config_problem_view(&Config::load_for_edit(path)),
        }),
        Err(error) => refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new(refuse::CONFIG_NOT_REPAIRABLE, error.to_string())
                .with_param("detail", error.to_string()),
        ),
    }
}

// ---------------------------------------------------------------------------
// /tool-approval-mode (Go settings.go:121-176)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ApprovalModeBody {
    mode: String,
}

async fn save_tool_approval_mode(State(state): State<RouterState>, request: Request) -> Response {
    let body: ApprovalModeBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    let Some(canonical) = approval::parse_mode(&body.mode) else {
        return refuse::bad_value("mode", &["readOnly", "ask", "auto", "dontAsk", "yolo"]);
    };
    // Go applies the live posture and persists the desktop default; the live
    // half has no setter in this build, and only the three postures the
    // desktop file can hold persist (settings.go:161-176 over edit.go:95-107).
    let storable = canonical != approval::mode::READ_ONLY && canonical != approval::mode::DONT_ASK;
    if storable {
        let (path, binding) = state.appearance.config_target();
        let _guard = state.appearance.write_lock();
        let mut config = Config::load_for_edit(path);
        config.desktop.default_tool_approval_mode = canonical.to_owned();
        if let Err(error) = config.save_to_in(binding, path) {
            return save_refusal(refuse::SETTINGS_SAVE_FAILED, &error);
        }
    }
    StatusCode::NO_CONTENT.into_response()
}

// ---------------------------------------------------------------------------
// /plan (Go plan.go:34-44)
// ---------------------------------------------------------------------------

/// Go bounds this body with nothing (`plan.go:38`); the cap is the family's
/// seam, and a body over it reads as Go's `badBody` arm.
#[derive(Default, Deserialize)]
#[serde(default)]
struct PlanBody {
    on: bool,
}

async fn save_plan_mode(State(state): State<RouterState>, request: Request) -> Response {
    let ctrl = match session_write_side(&request, &state) {
        Ok(ctrl) => ctrl,
        Err(response) => return response,
    };
    let body: PlanBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    // Go SetPlanMode (planlifecycle.go:60-67) moves the plan lifecycle on the
    // turn group only: no file, no rebuild, so the cache-stable prefix stays
    // byte-identical and only the next turn's tail carries the marker.
    ctrl.set_plan_mode(body.on);
    StatusCode::NO_CONTENT.into_response()
}

// ---------------------------------------------------------------------------
// /preset (Go settings.go:20-35)
// ---------------------------------------------------------------------------

/// The body Go decodes plainly: an absent preset decodes to the zero value
/// and fails `IsValid`, never reads as balanced.
#[derive(Default, Deserialize)]
#[serde(default)]
struct PresetBody {
    preset: String,
}

async fn save_preset(State(state): State<RouterState>, request: Request) -> Response {
    let ctrl = match session_write_side(&request, &state) {
        Ok(ctrl) => ctrl,
        Err(response) => return response,
    };
    let body: PresetBody = match read_lenient_bounded(request, PANE_BODY_LIMIT).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if !agentpreset::is_valid(&body.preset) {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(refuse::SETTINGS_UNKNOWN_PRESET, "no such preset"),
        );
    }
    // Session posture on the turn group, never config (Go SetAgentPreset):
    // the write is the set, no rebuild follows, and the next turn's tail
    // carries the new role block (Go openUserTurn's execution-policy).
    ctrl.set_agent_preset(&body.preset);
    StatusCode::NO_CONTENT.into_response()
}

// ---------------------------------------------------------------------------
// /effort (Go settings.go:178-195 + effort_switch.go)
// ---------------------------------------------------------------------------

#[derive(Default, Deserialize)]
#[serde(default)]
struct EffortBody {
    effort: String,
}

/// Go folds an unreadable body and an empty field into the same
/// missingField arm (settings.go:184-188), so this body reads itself instead
/// of going through the shared badBody seam.
async fn read_effort_body(request: Request) -> Option<EffortBody> {
    let raw = axum::body::to_bytes(request.into_body(), PANE_BODY_LIMIT)
        .await
        .ok()?;
    let mut de = serde_json::Deserializer::from_slice(&raw);
    serde_ignored::deserialize(&mut de, |_| {}).ok()
}

async fn save_effort(State(state): State<RouterState>, request: Request) -> Response {
    let ctrl = match session_write_side(&request, &state) {
        Ok(ctrl) => ctrl,
        Err(response) => return response,
    };
    let body: EffortBody = match read_effort_body(request).await {
        Some(body) => body,
        None => return refuse::missing_field("effort"),
    };
    let level = body.effort.trim();
    if level.is_empty() {
        return refuse::missing_field("effort");
    }
    apply_effort_level(&ctrl, &state.appearance, level)
}

/// The one effort write `POST /effort` makes and the submit path's
/// `/effort <level>` intercept makes: Go's `switchEffort`
/// (`effort_switch.go:17`) is the single seam both its callers reach.
pub(crate) fn apply_effort_level(
    ctrl: &TurnController,
    appearance: &crate::appearance::AppearanceRuntime,
    level: &str,
) -> Response {
    let reference = ctrl.model_ref();
    let (path, binding) = appearance.config_target();
    // Resolution reads the file the write below persists to: the entry the
    // session runs on is the one this pane can edit (effort_switch.go
    // resolves the runtime config; this build's pane seam owns the file).
    let entry = Config::load_for_edit(path).resolve_model(&reference);
    let Some(entry) = entry else {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                refuse::EFFORT_NO_PROVIDER,
                format!("cannot resolve current provider {reference:?}"),
            ),
        );
    };
    let capability = effort_capability_for_entry(&entry);
    if !capability.supported {
        return refuse_response(
            StatusCode::BAD_REQUEST,
            &Reason::new(
                refuse::EFFORT_NOT_CONFIGURABLE,
                format!(
                    "{} declares no reasoning-effort levels; give it one with reasoning_protocol or supported_efforts in the provider's config block",
                    entry.name
                ),
            )
            .with_param("provider", entry.name.as_str()),
        );
    }
    let effort = match normalize_effort(&entry, level) {
        Ok(effort) => effort,
        Err(error) => {
            return refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(refuse::EFFORT_UNSUPPORTED_LEVEL, error.to_string())
                    .with_param("provider", entry.name.as_str())
                    .with_param("level", level)
                    .with_param("levels", capability.levels.join(" | ")),
            );
        }
    };
    // Go applies a depth the provider takes per request in place, so a busy
    // session is no reason against it; only "auto" (which needs a rebuild no
    // machine here performs, and Go's BackgroundJobs count has no kernel
    // reader) still refuses active work.
    let in_place = !effort.is_empty();
    if !in_place && (ctrl.running() || ctrl.pending_prompt()) {
        return refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(
                refuse::CHANGE_EFFORT,
                "cannot change effort while active work or background jobs are running",
            ),
        );
    }
    let _guard = appearance.write_lock();
    let mut config = Config::load_for_edit(path);
    // applyEffortEdit: a provider the user config has no block for is
    // upserted from the resolved entry, then the effort lands on it.
    let name = entry.name.clone();
    if config.provider(&name).is_none()
        && let Err(error) = config.upsert_provider(entry)
    {
        return refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(refuse::INTERNAL_FAILED, error.to_string()),
        );
    }
    if let Err(error) = config.set_provider_effort(&name, &effort) {
        return refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new(refuse::INTERNAL_FAILED, error.to_string()),
        );
    }
    match config.save_to_in(binding, path) {
        Ok(()) => {
            if in_place {
                // Go SetEffortInPlace: the level rides the next model call on
                // this runtime, not only the next open's config read.
                ctrl.set_request_effort(&effort);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => save_refusal(refuse::SETTINGS_SAVE_FAILED, &error),
    }
}

// ---------------------------------------------------------------------------
// shared refusal projection
// ---------------------------------------------------------------------------

/// Go splits each pane's save into the range arm (400, the family's own code —
/// the user's value was refused) and the disk arm (500, the family's save code);
/// the Rust mutator's typed errors carry the same split, so it is projected
/// here once instead of re-derived at every pane.
fn pane_refusal(error: &MutatorError, out_of_range: &'static str, save: &'static str) -> Response {
    let (status, code) = match error {
        MutatorError::AskTimeoutOutOfRange { .. }
        | MutatorError::SessionRefTokensOutOfRange { .. }
        | MutatorError::ProgressWatchRoundsOutOfRange { .. }
        | MutatorError::ProgressWatchMultipleOutOfRange { .. } => {
            (StatusCode::BAD_REQUEST, out_of_range)
        }
        _ => (StatusCode::INTERNAL_SERVER_ERROR, save),
    };
    refuse_response(
        status,
        &Reason::new(code, error.to_string()).with_param("detail", error.to_string()),
    )
}
