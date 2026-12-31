//! The MCP surface a running session answers (Go `internal/frontend/serve/mcp.go`
//! and the `ext` settings family).
//!
//! Eleven routes share one shape: a body described by `port/mcp.ts` and a
//! refusal that names what this build can actually do. The directory, the
//! parse grammar, the source-routed removal, the enable/load/follow writes and
//! the install closure are real. The verbs whose machine is not in this tree —
//! a launcher, the OAuth browser flow, a scope upgrade — answer a typed 501
//! instead of pretending a server came up.
//!
//! The live half is a seam ([`McpRuntime`]). `reasonix-serve` owns the wire
//! and the config moves; the composition root owns the host and passes an
//! implementation in through [`crate::router::RouterConfig::mcp`]. With no
//! implementation the state-dependent fields are `null` — never a made-up
//! `ready`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::extract::{Query, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use reasonix_config::capability_activation::{
    ActivationError, ActivationScope, ActivationStore, declared_default_on, mcp_enabled_from,
};
use reasonix_config::mcp::{InstallPluginError, validate_plugin};
use reasonix_config::plugin::{PluginEntry, PluginSource, normalize_plugin_command_line};
use reasonix_config::root_load::LoadForRootOptions;
use reasonix_config::{FlagOverrides, RootEnv};

use reasonix_ext::mcp::cache::load_cached_schema_for_spec;
use reasonix_ext::mcp::lifecycle::Spec;
use reasonix_ext::mcp::naming::normalize_name;
use reasonix_ext::mcp::oauth::{ConsentAnswer, ConsentRefusal, SignInConsentGate};
use reasonix_ext::mcp::projection::literal_secret_risks;
use reasonix_ext::mcp::toolpin::{HeldTool, tool_pins_follow, tool_pins_path};

use reasonix_session::capability_scope::{
    CapabilityScope, controller_scope, describe_scopes, identity_at, scope_listing,
};

use crate::refuse::{self, Reason, refuse_response};
use crate::router::write_json;
use crate::workspace_list::{WorkspaceListContext, workspaces};

// ---------------------------------------------------------------------------
// The live seam.
// ---------------------------------------------------------------------------

/// What the running host can say about one configured server.
#[derive(Debug, Clone, Default)]
pub struct McpLive {
    /// `ready` | `configured` | `disabled` | `failed` — the capability
    /// vocabulary, not an invented one.
    pub state: String,
    /// Model-visible tools this server contributes right now. `None` when the
    /// host cannot count them.
    pub tools: Option<usize>,
    /// The tool list came from the last handshake cache; nothing is connected.
    pub remembered: bool,
    /// Definitions withheld until the user approves the digest.
    pub held: Vec<HeldTool>,
    pub error: String,
}

impl McpLive {
    pub fn state(state: &str) -> Self {
        Self {
            state: state.to_owned(),
            ..Self::default()
        }
    }

    pub fn held_digest(&self) -> String {
        reasonix_ext::mcp::toolpin::held_digest(&self.held)
    }
}

/// Why a live verb could not run. Each variant is one wire identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpRuntimeError {
    /// No runtime store is bound at all.
    NoRuntime,
    /// The server is not in the effective declaration.
    UnknownServer(String),
    /// This build has no process/HTTP dialer, so it cannot start a server.
    NoLauncher,
    /// The server's transport or credentials make native OAuth inapplicable
    /// (Go `ErrMCPSignInIneligible`).
    SignInIneligible,
    /// The browser callback never came back inside the sign-in bound (Go
    /// answers `DeadlineExceeded`).
    SignInTimedOut,
    /// The authorization host has not been agreed to yet; the payload names it
    /// (Go asks through a blocking consent card).
    SignInConsentRequired(String),
    /// The user refused to be sent to the authorization host (Go
    /// `ErrMCPSignInDeclined`).
    SignInDeclined,
    /// The host holds no withheld definitions for this server.
    NoHeldTools,
    /// The digest the user saw is not the digest the host holds.
    DigestMismatch,
    /// The host refused for its own reason; the text is the diagnosis.
    Failed(String),
}

impl McpRuntimeError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoRuntime => refuse::MCP_RUNTIME_UNAVAILABLE,
            Self::UnknownServer(_) => refuse::NOT_FOUND,
            Self::NoLauncher => refuse::MCP_LAUNCHER_UNAVAILABLE,
            Self::SignInIneligible => refuse::MCP_SIGNIN_INELIGIBLE,
            Self::SignInTimedOut => refuse::MCP_SIGNIN_TIMED_OUT,
            Self::SignInConsentRequired(_) => refuse::MCP_SIGNIN_CONSENT_REQUIRED,
            Self::SignInDeclined => refuse::MCP_SIGNIN_DECLINED,
            Self::NoHeldTools => refuse::MCP_NO_HELD_TOOLS,
            Self::DigestMismatch => refuse::MCP_DIGEST_MISMATCH,
            Self::Failed(_) => refuse::MCP_RUNTIME_FAILED,
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            Self::UnknownServer(_) => StatusCode::NOT_FOUND,
            Self::DigestMismatch => StatusCode::CONFLICT,
            Self::SignInIneligible => StatusCode::BAD_REQUEST,
            Self::SignInTimedOut => StatusCode::GATEWAY_TIMEOUT,
            Self::SignInConsentRequired(_) | Self::SignInDeclined => StatusCode::CONFLICT,
            Self::NoLauncher | Self::NoRuntime => StatusCode::NOT_IMPLEMENTED,
            Self::NoHeldTools | Self::Failed(_) => StatusCode::BAD_GATEWAY,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NoRuntime => "this build has no MCP runtime store".to_owned(),
            Self::UnknownServer(name) => format!("no MCP server named {name:?}"),
            Self::NoLauncher => {
                "this build cannot start an MCP server: no process or HTTP launcher is wired"
                    .to_owned()
            }
            Self::SignInIneligible => "this MCP server does not use OAuth sign-in".to_owned(),
            Self::SignInTimedOut => "sign-in was not completed in time".to_owned(),
            Self::SignInConsentRequired(host) => {
                format!("the authorization host {host} has not been agreed to for sign-in")
            }
            Self::SignInDeclined => "sign-in was declined".to_owned(),
            Self::NoHeldTools => {
                "this server holds no withheld tool definitions to approve".to_owned()
            }
            Self::DigestMismatch => {
                "the held tool definitions changed since they were shown".to_owned()
            }
            Self::Failed(message) => message.clone(),
        }
    }
}

impl std::fmt::Display for McpRuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for McpRuntimeError {}

/// The runtime the composition root binds. Every method is synchronous: the
/// host owns its own locks and this layer must not spawn a second executor
/// inside one.
pub trait McpRuntime: Send + Sync {
    /// What the host knows about one server, or `None` when it has no row.
    fn live(&self, name: &str) -> Option<McpLive>;

    /// Registers an installed/enabled declaration. `force_enable` is the
    /// install path's "the user just asked for this one".
    fn activate(
        &self,
        entry: &PluginEntry,
        force_enable: bool,
        root: &Path,
    ) -> Result<McpLive, McpRuntimeError>;

    /// Drops the live registration; true when one was held.
    fn disconnect(&self, name: &str) -> bool;

    /// Re-dials. No launcher means a typed refusal, never a fake `ready`.
    fn reconnect(&self, entry: &PluginEntry, root: &Path) -> Result<McpLive, McpRuntimeError>;

    /// Runs the account sign-in machine. `consent` is the ask's answer side:
    /// the machine consults it only for a host the consent store does not
    /// already remember, and the browser opens only after an answer.
    fn signin(
        &self,
        entry: &PluginEntry,
        root: &Path,
        consent: &dyn SignInConsentGate,
    ) -> Result<McpLive, McpRuntimeError>;

    /// Approves the held definitions bound to `digest`; returns their raw names.
    fn trust(&self, name: &str, digest: &str) -> Result<Vec<String>, McpRuntimeError>;

    /// Sets the standing "take this server's changes" flag.
    fn follow(&self, name: &str, follow: bool) -> Result<(), McpRuntimeError>;
}

/// The one mapping from a `PluginEntry` to the ext spec both the host and the
/// schema cache read. Keeping it here means the directory's cache count and
/// the host's registration cannot drift.
pub fn spec_from_entry(entry: &PluginEntry, root: &Path, state_dir: &Path) -> Spec {
    let (entry, _) = normalize_plugin_command_line(entry);
    let mut spec = Spec::new(entry.name.trim());
    spec.transport = entry.transport();
    spec.command = entry.command.trim().to_owned();
    spec.args = entry.args.clone();
    spec.env = entry.env.clone();
    spec.url = entry.url.trim().to_owned();
    spec.headers = entry.headers.clone();
    spec.disabled_tools = entry.disabled_tools.clone();
    spec.default_startup_timeout_ms = 0;
    spec.startup_timeout_ms = seconds_to_ms(entry.startup_timeout_seconds);
    spec.default_call_timeout_ms = 0;
    spec.call_timeout_ms = seconds_to_ms(entry.call_timeout_seconds);
    spec.tool_timeouts_ms = entry
        .tool_timeout_seconds
        .iter()
        .map(|(tool, seconds)| (tool.clone(), seconds_to_ms(*seconds)))
        .collect();
    spec.dir = String::new();
    spec.workspace_root = root.to_string_lossy().into_owned();
    spec.config_source = entry.source.as_str().to_owned();
    // A project file is somebody else's declaration: its tools are held until
    // the user approves them. The user's own files are authorized by writing.
    spec.authorized = entry.source.is_user_owned();
    spec.require_launch_approval = !entry.source.is_user_owned();
    spec.process_mode = reasonix_ext::mcp::lifecycle::McpProcessMode::Host;
    spec.state_dir = state_dir.to_string_lossy().into_owned();
    spec.process_state_dir = spec.state_dir.clone();
    spec.oauth_allow_missing_pkce_metadata = entry.oauth_allow_missing_pkce_metadata;
    spec.low_priority = entry.load.trim() == "deferred";
    spec
}

fn seconds_to_ms(seconds: i64) -> u64 {
    if seconds > 0 {
        (seconds as u64).saturating_mul(1000)
    } else {
        0
    }
}

/// The per-runtime state the family reads. The root is the open workspace;
/// the binding is the same one the appearance route writes through.
#[derive(Clone)]
pub(crate) struct McpRouteState {
    pub(crate) runtime: Option<Arc<dyn McpRuntime>>,
    pub(crate) root: PathBuf,
    pub(crate) binding: RootEnv,
    pub(crate) state_dir: PathBuf,
    /// Where the activation store that counts a project's own overrides lives.
    pub(crate) home: PathBuf,
    /// The remembered folders, so `?all` answers the same picker the tree lists.
    pub(crate) workspaces: WorkspaceListContext,
}

impl McpRouteState {
    /// Binds the family to one runtime: the open folder, the binding its catalog
    /// is written under, and the home plus remembered list the scope bar reads.
    pub(crate) fn new(
        runtime: Option<Arc<dyn McpRuntime>>,
        root: PathBuf,
        binding: RootEnv,
        home: PathBuf,
        workspaces: WorkspaceListContext,
    ) -> Self {
        Self {
            runtime,
            root,
            binding,
            state_dir: reasonix_config::reasonix_state_dir(),
            home,
            workspaces,
        }
    }
}

/// Mounts the family under one runtime. The caller merges it into the
/// runtime's own mux, so the hub middleware (loopback, auth, CSRF, mutation,
/// device split) has already judged the request.
pub(crate) fn mcp_routes(state: McpRouteState) -> Router {
    Router::new()
        .route("/mcp", get(catalog).fallback(wrong_method))
        .route("/mcp/parse", post(parse).fallback(wrong_method))
        .route("/mcp/install", post(install).fallback(wrong_method))
        .route("/mcp/remove", post(remove).fallback(wrong_method))
        .route("/mcp/reconnect", post(reconnect).fallback(wrong_method))
        .route("/mcp/signin", post(signin).fallback(wrong_method))
        .route("/mcp/upgrade", post(upgrade).fallback(wrong_method))
        .route("/mcp/trust", post(trust).fallback(wrong_method))
        .route("/mcp/enabled", post(enabled).fallback(wrong_method))
        .route("/mcp/load", post(load).fallback(wrong_method))
        .route("/mcp/follow", post(follow).fallback(wrong_method))
        .route(
            "/capability-scope",
            get(capability_scope).fallback(wrong_method),
        )
        .with_state(state)
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

fn internal_error(message: &str) -> Response {
    tracing::error!("serve: mcp: {message}");
    refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::new(
            refuse::MCP_RUNTIME_FAILED,
            "the MCP surface could not be read",
        ),
    )
}

fn coded(status: StatusCode, code: &'static str, message: impl Into<String>) -> Response {
    refuse_response(status, &Reason::new(code, message))
}

// ---------------------------------------------------------------------------
// Wire shapes (port/mcp.ts).
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct CatalogQuery {
    root: Option<String>,
}

#[derive(Debug, Serialize)]
struct CatalogView {
    servers: Vec<EntryView>,
    /// This catalog's project (Go `catalog.go:405`'s `scopeView(ctl)`).
    scope: Option<Value>,
    live: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct EntryView {
    name: String,
    /// `None` when no runtime store is bound — the field is runtime state and
    /// this build will not invent it.
    state: Option<String>,
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    transport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    tools: Option<usize>,
    #[serde(default, skip_serializing_if = "is_false")]
    remembered: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    held: Vec<HeldView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    held_digest: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    always_load: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    in_schema: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    follows_changes: bool,
    trust: TrustView,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct HeldView {
    name: String,
    class: String,
}

#[derive(Debug, Serialize)]
struct TrustView {
    /// How many tool definitions the approval record carries.
    approved: usize,
    /// How many are withheld right now.
    held: usize,
    /// Empty when nothing is withheld.
    #[serde(skip_serializing_if = "String::is_empty")]
    digest: String,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Deserialize)]
struct ParseRequest {
    input: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
struct DraftServer {
    name: String,
    transport: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    headers: BTreeMap<String, String>,
    #[serde(rename = "displayUrl", skip_serializing_if = "Option::is_none")]
    display_url: Option<String>,
    #[serde(
        rename = "displayEnv",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    display_env: BTreeMap<String, String>,
    #[serde(
        rename = "displayHeaders",
        default,
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    display_headers: BTreeMap<String, String>,
    #[serde(rename = "displayCommand", skip_serializing_if = "Option::is_none")]
    display_command: Option<String>,
    #[serde(rename = "displayArgs", default, skip_serializing_if = "Vec::is_empty")]
    display_args: Vec<String>,
}

#[derive(Debug, Serialize)]
struct DraftView {
    servers: Vec<DraftServer>,
    risks: Vec<RiskView>,
}

#[derive(Debug, Serialize)]
struct RiskView {
    server: String,
    kind: String,
    field: String,
    detail: String,
}

#[derive(Debug, Deserialize)]
struct InstallRequest {
    server: DraftServer,
    scope: String,
}

#[derive(Debug, Serialize)]
struct InstallView {
    name: String,
    state: String,
    #[serde(rename = "toolCount")]
    tool_count: usize,
    action: String,
    message: String,
}

#[derive(Debug, Deserialize)]
struct NameRequest {
    name: String,
    /// The host the user agreed to be sent to; absent until the ask is
    /// answered (Go's card rides a blocking approval instead).
    #[serde(default, rename = "consentHost")]
    consent_host: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TrustRequest {
    name: String,
    digest: String,
}

#[derive(Debug, Deserialize)]
struct EnabledRequest {
    name: String,
    enabled: Option<bool>,
    clear: Option<bool>,
    scope: String,
    root: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LoadRequest {
    name: String,
    load: String,
}

#[derive(Debug, Deserialize)]
struct FollowRequest {
    name: String,
    follow: bool,
}

#[derive(Debug, Serialize)]
struct EnabledView {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    clear: Option<bool>,
    scope: String,
    root: String,
}

// ---------------------------------------------------------------------------
// GET /mcp
// ---------------------------------------------------------------------------

/// What this project decided for itself (Go `DescribeScope`'s activation leg).
/// A store that will not read counts none, which is what Go's ignored error
/// leaves on the wire.
fn overrides_at(state: &McpRouteState, root: &str) -> usize {
    reasonix_config::capability_activation::ActivationStore::new(&state.home)
        .project_overrides(root)
        .map(|rows| rows.len())
        .unwrap_or(0)
}

/// This runtime's own project, marked current (Go `scopeView(ctl)`, whose
/// `Controller.CapabilityScope` sets the flag the picker reads).
fn current_scope(state: &McpRouteState) -> CapabilityScope {
    let current = state.root.to_string_lossy().into_owned();
    controller_scope(&current, |root| {
        identity_at(root, overrides_at(state, root))
    })
}

/// Go's `capabilityScopeHandler`: `?all` answers the whole picker, the bare verb
/// answers the project this runtime is pointed at.
#[derive(Debug, Deserialize)]
struct ScopeQuery {
    /// Go tests the key's presence (`Query().Has("all")`), so a valueless `?all`
    /// is the list, not a malformed one.
    all: Option<String>,
}

async fn capability_scope(
    State(state): State<McpRouteState>,
    Query(query): Query<ScopeQuery>,
) -> Response {
    let current = state.root.to_string_lossy().into_owned();
    let resolve = |root: &str| identity_at(root, overrides_at(&state, root));
    if query.all.is_some() {
        let scopes = describe_scopes(&workspaces(&state.workspaces), &current, resolve);
        return write_json(&scope_listing(&scopes));
    }
    write_json(&current_scope(&state).view())
}

#[allow(clippy::result_large_err)]
async fn catalog(
    State(state): State<McpRouteState>,
    Query(query): Query<CatalogQuery>,
) -> Response {
    let root = query
        .root
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    match tokio::task::spawn_blocking(move || catalog_blocking(&state, root.as_deref())).await {
        Ok(Ok(view)) => write_json(&view),
        Ok(Err(response)) => response,
        Err(err) => internal_error(&format!("directory task ended: {err}")),
    }
}

#[allow(clippy::result_large_err)]
fn catalog_blocking(
    state: &McpRouteState,
    requested_root: Option<&Path>,
) -> Result<CatalogView, Response> {
    let root = requested_root.unwrap_or(&state.root);
    if !root.is_dir() {
        return Err(coded(
            StatusCode::BAD_REQUEST,
            refuse::UNKNOWN_PROJECT,
            format!("project {} is not an open folder", root.display()),
        ));
    }
    let config = load_effective(&state.binding, root);
    // One activation read answers the whole list (Go `ConfiguredMCPServers`);
    // an unread record falls back to what each declaration declares.
    let activation = ActivationStore::new(&state.home).load();
    let root_key = root.to_string_lossy().into_owned();
    let mut servers = Vec::with_capacity(config.plugins.len());
    for entry in &config.plugins {
        let live = state.runtime.as_ref().and_then(|rt| rt.live(&entry.name));
        let enabled = match &activation {
            Ok(file) => mcp_enabled_from(file, entry, &root_key),
            Err(_) => declared_default_on(entry),
        };
        let remembered = live.as_ref().is_some_and(|live| live.remembered);
        let tools = match &live {
            Some(live) => live.tools,
            None => cached_tool_count(entry, root, &state.state_dir),
        };
        let state_label = match &live {
            Some(live) => Some(live.state.clone()),
            None if state.runtime.is_some() => {
                Some(if enabled { "configured" } else { "disabled" }.to_owned())
            }
            None => None,
        };
        let (held, held_digest, held_count) = match &live {
            Some(live) if !live.held.is_empty() => (
                live.held
                    .iter()
                    .map(|tool| HeldView {
                        name: tool.visible_name.clone(),
                        class: tool.class.as_str().to_owned(),
                    })
                    .collect(),
                Some(live.held_digest()),
                live.held.len(),
            ),
            _ => (Vec::new(), None, 0),
        };
        let approved = pins_path(state, entry, &entry.name)
            .map(|path| read_pins(&path).len())
            .unwrap_or(0);
        let trust_digest = live
            .as_ref()
            .filter(|live| !live.held.is_empty())
            .map(McpLive::held_digest)
            .unwrap_or_default();
        let error = live
            .as_ref()
            .and_then(|live| (!live.error.is_empty()).then(|| live.error.clone()));
        servers.push(EntryView {
            name: entry.name.clone(),
            state: state_label,
            enabled,
            transport: Some(entry.transport()),
            source: (!entry.source.as_str().is_empty()).then(|| entry.source.as_str().to_owned()),
            tools,
            remembered,
            held,
            held_digest,
            always_load: entry.load.trim() == "always",
            in_schema: entry.load.trim() == "always",
            follows_changes: pins_path(state, entry, &entry.name)
                .map(|path| tool_pins_follow(&path))
                .unwrap_or(false),
            trust: TrustView {
                approved,
                held: held_count,
                digest: trust_digest,
            },
            error,
        });
    }
    servers.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(CatalogView {
        servers,
        scope: Some(json!(current_scope(state).view())),
        live: state.runtime.is_some(),
    })
}

fn cached_tool_count(entry: &PluginEntry, root: &Path, state_dir: &Path) -> Option<usize> {
    let spec = spec_from_entry(entry, root, state_dir);
    load_cached_schema_for_spec(state_dir, &spec).map(|schema| schema.tools.len())
}

fn pins_path(state: &McpRouteState, entry: &PluginEntry, name: &str) -> Option<PathBuf> {
    tool_pins_path(
        &state.state_dir.to_string_lossy(),
        name,
        entry.source.is_user_owned(),
    )
}

fn read_pins(path: &Path) -> BTreeMap<String, String> {
    let Ok(raw) = std::fs::read(path) else {
        return BTreeMap::new();
    };
    serde_json::from_slice::<reasonix_ext::mcp::toolpin::ToolPins>(&raw)
        .map(|pins| pins.tools)
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// POST /mcp/parse
// ---------------------------------------------------------------------------

#[allow(clippy::result_large_err)]
async fn parse(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: ParseRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    let input = body.input.trim().to_owned();
    if input.is_empty() {
        return coded(
            StatusCode::BAD_REQUEST,
            refuse::MCP_PARSE_FAILED,
            "the paste is empty",
        );
    }
    match tokio::task::spawn_blocking(move || parse_blocking(&state, &input)).await {
        Ok(Ok(view)) => write_json(&view),
        Ok(Err(response)) => response,
        Err(err) => internal_error(&format!("parse task ended: {err}")),
    }
}

#[allow(clippy::result_large_err)]
fn parse_blocking(state: &McpRouteState, input: &str) -> Result<DraftView, Response> {
    let mut drafts: Vec<DraftServer> = Vec::new();
    if input.starts_with('{') || input.starts_with('[') {
        let entries = reasonix_config::mcp::parse_mcp_servers_json(input).map_err(|err| {
            coded(
                StatusCode::BAD_REQUEST,
                refuse::MCP_PARSE_FAILED,
                err.to_string(),
            )
        })?;
        for entry in entries {
            drafts.push(draft_from_entry(&entry));
        }
    } else if input.starts_with("http://") || input.starts_with("https://") {
        drafts.push(draft_from_url(input));
    } else {
        drafts.push(draft_from_command(input)?);
    }
    if drafts.is_empty() {
        return Err(coded(
            StatusCode::BAD_REQUEST,
            refuse::MCP_PARSE_FAILED,
            "no MCP server found in this input",
        ));
    }
    let mut risks = Vec::new();
    for draft in &drafts {
        let entry = entry_from_draft(draft, PluginSource::Unknown);
        let spec = spec_from_entry(&entry, &state.root, &state.state_dir);
        risks.extend(risks_for(draft, &spec));
    }
    drafts.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(DraftView {
        servers: drafts,
        risks,
    })
}

fn draft_from_entry(entry: &PluginEntry) -> DraftServer {
    let transport = entry.transport();
    let command = (!entry.command.trim().is_empty()).then(|| entry.command.clone());
    let url = (!entry.url.trim().is_empty()).then(|| entry.url.clone());
    DraftServer {
        name: entry.name.clone(),
        transport,
        command: command.clone(),
        args: entry.args.clone(),
        url: url.clone(),
        env: entry.env.clone(),
        headers: entry.headers.clone(),
        display_url: url.as_deref().map(display_url),
        display_env: redact_map(&entry.env),
        display_headers: redact_map(&entry.headers),
        display_command: command,
        display_args: entry.args.clone(),
    }
}

fn draft_from_url(input: &str) -> DraftServer {
    let host = reasonix_contract::provider::url_host(input).unwrap_or_else(|| "remote".to_owned());
    let label = host.split('.').next().unwrap_or("remote");
    let name = fallback_name(label);
    DraftServer {
        name,
        transport: "http".to_owned(),
        command: None,
        args: Vec::new(),
        url: Some(input.to_owned()),
        env: BTreeMap::new(),
        headers: BTreeMap::new(),
        display_url: Some(display_url(input)),
        display_env: BTreeMap::new(),
        display_headers: BTreeMap::new(),
        display_command: None,
        display_args: Vec::new(),
    }
}

#[allow(clippy::result_large_err)]
fn draft_from_command(input: &str) -> Result<DraftServer, Response> {
    let (argv, message) = reasonix_core::shellparse::static_fields(input);
    if !message.is_empty() || argv.is_empty() {
        return Err(coded(
            StatusCode::BAD_REQUEST,
            refuse::MCP_PARSE_FAILED,
            if message.is_empty() {
                "the command line is empty".to_owned()
            } else {
                format!("the command line is not one static command: {message}")
            },
        ));
    }
    let command = argv[0].clone();
    let args = argv[1..].to_vec();
    let package = command_package(&command, &args);
    let name = fallback_name(&package);
    Ok(DraftServer {
        name,
        transport: "stdio".to_owned(),
        command: Some(command.clone()),
        args: args.clone(),
        url: None,
        env: BTreeMap::new(),
        headers: BTreeMap::new(),
        display_url: None,
        display_env: BTreeMap::new(),
        display_headers: BTreeMap::new(),
        display_command: Some(command),
        display_args: args,
    })
}

/// The package a launcher will actually run: `npx -y @scope/pkg` is `pkg`.
fn command_package(command: &str, args: &[String]) -> String {
    const LAUNCHERS: [&str; 8] = ["npx", "uvx", "bunx", "pnpx", "npm", "pnpm", "yarn", "deno"];
    let base = command
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(command)
        .trim_end_matches(".exe")
        .trim_end_matches(".cmd");
    let base = base.trim_end_matches(".bat");
    if !LAUNCHERS.contains(&base.to_ascii_lowercase().as_str()) {
        return base.to_owned();
    }
    let package = args
        .iter()
        .map(String::as_str)
        .filter(|arg| !arg.starts_with('-'))
        .find(|arg| !matches!(*arg, "run" | "exec" | "dlx"))
        .unwrap_or(base);
    package
        .rsplit('/')
        .next()
        .unwrap_or(package)
        .trim_end_matches(".js")
        .to_owned()
}

fn fallback_name(raw: &str) -> String {
    let name = normalize_name(raw);
    if name.is_empty() {
        "server".to_owned()
    } else {
        name
    }
}

fn redact_map(map: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    map.iter()
        .map(|(key, value)| {
            let value = value.trim();
            let shown = if value.is_empty() || value.starts_with('$') {
                value.to_owned()
            } else {
                "••••".to_owned()
            };
            (key.clone(), shown)
        })
        .collect()
}

fn display_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let split = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(split);
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let path = tail.split(['?', '#']).next().unwrap_or("");
    format!("{scheme}://{authority}{path}")
}

fn risks_for(draft: &DraftServer, spec: &Spec) -> Vec<RiskView> {
    let mut risks = Vec::new();
    if draft.transport == "stdio" {
        let line = std::iter::once(draft.command.clone().unwrap_or_default())
            .chain(draft.args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ");
        risks.push(RiskView {
            server: draft.name.clone(),
            kind: "shell".to_owned(),
            field: "command".to_owned(),
            detail: line,
        });
    } else if let Some(url) = &draft.url
        && let Some(host) = reasonix_contract::provider::url_host(url)
        && !is_loopback(&host)
    {
        risks.push(RiskView {
            server: draft.name.clone(),
            kind: "unknown-host".to_owned(),
            field: "url".to_owned(),
            detail: format!("{}://{host}", url.split("://").next().unwrap_or("https")),
        });
    }
    for secret in literal_secret_risks(spec) {
        risks.push(RiskView {
            server: draft.name.clone(),
            kind: "secret".to_owned(),
            field: match secret.field {
                reasonix_ext::mcp::projection::SecretField::Env => format!("env.{}", secret.key),
                reasonix_ext::mcp::projection::SecretField::Headers => {
                    format!("headers.{}", secret.key)
                }
            },
            detail: "a literal credential is written out in full".to_owned(),
        });
    }
    risks
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]") || host.starts_with("127.")
}

fn entry_from_draft(draft: &DraftServer, source: PluginSource) -> PluginEntry {
    let mut entry = PluginEntry {
        name: draft.name.trim().to_owned(),
        kind: draft.transport.trim().to_owned(),
        command: draft.command.clone().unwrap_or_default(),
        args: draft.args.clone(),
        env: draft.env.clone(),
        url: draft.url.clone().unwrap_or_default(),
        headers: draft.headers.clone(),
        source,
        ..PluginEntry::default()
    };
    let (normalized, _) = normalize_plugin_command_line(&entry);
    entry = normalized;
    entry
}

// ---------------------------------------------------------------------------
// POST /mcp/install
// ---------------------------------------------------------------------------

#[allow(clippy::result_large_err)]
async fn install(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: InstallRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    match tokio::task::spawn_blocking(move || install_blocking(&state, body)).await {
        Ok(Ok(view)) => write_json(&view),
        Ok(Err(response)) => response,
        Err(err) => internal_error(&format!("install task ended: {err}")),
    }
}

#[allow(clippy::result_large_err)]
fn install_blocking(state: &McpRouteState, body: InstallRequest) -> Result<InstallView, Response> {
    let scope = body.scope.trim();
    if !matches!(scope, "user" | "local" | "project") {
        return Err(refuse::bad_value("scope", &["user", "local", "project"]));
    }
    let source = if scope == "project" {
        PluginSource::ProjectConfig
    } else {
        PluginSource::UserConfig
    };
    let mut entry = entry_from_draft(&body.server, source);
    entry.auto_start = Some(true);
    validate_plugin(&entry).map_err(|err| {
        coded(
            StatusCode::BAD_REQUEST,
            refuse::MCP_PARSE_FAILED,
            err.to_string(),
        )
    })?;
    let runtime = state.runtime.clone();
    let root = state.root.clone();
    let outcome: Arc<std::sync::Mutex<Option<McpLive>>> = Arc::new(std::sync::Mutex::new(None));
    let outcome_in = outcome.clone();
    let activation = move |entry: &PluginEntry, force_enable: bool| {
        let Some(runtime) = runtime.as_ref() else {
            return Err(McpRuntimeError::NoRuntime);
        };
        match runtime.activate(entry, force_enable, &root) {
            Ok(live) => {
                *outcome_in.lock().unwrap_or_else(|e| e.into_inner()) = Some(live);
                Ok(())
            }
            Err(err) => Err(err),
        }
    };

    if scope == "project" {
        install_project(state, entry.clone(), activation)?;
    } else {
        let config = load_effective(&state.binding, &state.root);
        reasonix_config::mcp::install_user_plugin_for_root(
            &state.binding,
            &state.root,
            &config.plugins,
            entry.clone(),
            true,
            activation,
        )
        .map_err(map_install_error)?;
    }

    // The record the install promised: enabled, or for `local` declared
    // globally but running only here (Go `persistMCPServer` +
    // `confineMCPToThisProject`). A record that fails rolls the declaration
    // back: a server present in config but missing from the record resolves by
    // auto_start, not by the choice just made.
    let store = ActivationStore::new(&state.home);
    let root_key = state.root.to_string_lossy().into_owned();
    let recorded = if scope == "local" {
        store
            .set_mcp_enabled(&entry, &root_key, ActivationScope::Global, false)
            .and_then(|()| store.set_mcp_enabled(&entry, &root_key, ActivationScope::Project, true))
    } else {
        store.set_mcp_enabled(&entry, &root_key, ActivationScope::Global, true)
    };
    if let Err(err) = recorded {
        let rollback = reasonix_config::mcp::remove_plugin_from_effective_source_for_root(
            &state.binding,
            &state.root,
            std::slice::from_ref(&entry),
            &entry.name,
        )
        .err();
        let mut message = err.to_string();
        if let Some(rollback) = rollback {
            message.push_str(&format!(
                "; rolling the declaration back failed: {rollback}"
            ));
        }
        return Err(match err {
            ActivationError::Unparsed { path, line } => {
                let reason = refuse::Reason::unparsed_config(&path, &message)
                    .with_param("line", Value::from(line));
                refuse_response(StatusCode::CONFLICT, &reason)
            }
            _ => coded(
                StatusCode::INTERNAL_SERVER_ERROR,
                refuse::ACTIVATION_UNAVAILABLE,
                message,
            ),
        });
    }

    let live = outcome
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default();
    let connected = live.state == "ready";
    Ok(InstallView {
        name: entry.name,
        state: if connected { "ready" } else { "issue" }.to_owned(),
        tool_count: live.tools.unwrap_or(0),
        action: if connected { "" } else { "retry" }.to_owned(),
        message: if connected {
            String::new()
        } else {
            "The server is installed and enabled, but this build has no MCP launcher, so it is not connected yet."
                .to_owned()
        },
    })
}

#[allow(clippy::result_large_err)]
fn install_project(
    state: &McpRouteState,
    entry: PluginEntry,
    activate: impl FnOnce(&PluginEntry, bool) -> Result<(), McpRuntimeError>,
) -> Result<(), Response> {
    let config = load_effective(&state.binding, &state.root);
    let previous = config
        .plugins
        .iter()
        .find(|plugin| plugin.name == entry.name)
        .cloned();
    reasonix_config::mcp::upsert_plugin_in_source_for_root(
        &state.binding,
        &state.root,
        entry.clone(),
    )
    .map_err(map_source_error)?;
    if let Err(err) = activate(&entry, true) {
        let restore = match previous {
            Some(previous) => reasonix_config::mcp::upsert_plugin_in_source_for_root(
                &state.binding,
                &state.root,
                previous,
            )
            .err(),
            None => reasonix_config::mcp::remove_plugin_from_effective_source_for_root(
                &state.binding,
                &state.root,
                std::slice::from_ref(&entry),
                &entry.name,
            )
            .err(),
        };
        let mut reason = err.message();
        if let Some(restore) = restore {
            reason.push_str(&format!(
                "; restoring the previous declaration failed: {restore}"
            ));
        }
        return Err(coded(
            StatusCode::BAD_GATEWAY,
            refuse::MCP_ACTIVATION_FAILED,
            reason,
        ));
    }
    Ok(())
}

fn map_install_error(err: InstallPluginError<McpRuntimeError>) -> Response {
    match err {
        InstallPluginError::Source(source) => map_source_error(source),
        InstallPluginError::Activation {
            activation,
            restore,
        } => {
            let mut message = activation.message();
            if let Some(restore) = restore {
                message.push_str(&format!(
                    "; restoring the previous declaration failed: {restore}"
                ));
            }
            coded(
                StatusCode::BAD_GATEWAY,
                refuse::MCP_ACTIVATION_FAILED,
                message,
            )
        }
        other => coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            refuse::MCP_WRITE_FAILED,
            other.to_string(),
        ),
    }
}

fn map_source_error(err: reasonix_config::mcp::McpSourceError) -> Response {
    use reasonix_config::mcp::McpSourceError;
    match &err {
        McpSourceError::ManagedByPackage { name } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(refuse::MCP_MANAGED_BY_PACKAGE, err.to_string())
                .with_param("name", name.clone()),
        ),
        McpSourceError::AlreadyConfigured {
            name,
            configured_source,
        } if configured_source == "plugin_package" => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(refuse::MCP_MANAGED_BY_PACKAGE, err.to_string())
                .with_param("name", name.clone()),
        ),
        McpSourceError::AlreadyConfigured { name, .. } => refuse_response(
            StatusCode::CONFLICT,
            &Reason::new(refuse::MCP_ALREADY_CONFIGURED, err.to_string())
                .with_param("name", name.clone()),
        ),
        _ => coded(
            StatusCode::INTERNAL_SERVER_ERROR,
            refuse::MCP_WRITE_FAILED,
            err.to_string(),
        ),
    }
}

// ---------------------------------------------------------------------------
// POST /mcp/remove
// ---------------------------------------------------------------------------

async fn remove(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: NameRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return refuse::missing_field("name");
    }
    match tokio::task::spawn_blocking(move || remove_blocking(&state, &name)).await {
        Ok(result) => result,
        Err(err) => internal_error(&format!("remove task ended: {err}")),
    }
}

fn remove_blocking(state: &McpRouteState, name: &str) -> Response {
    let config = load_effective(&state.binding, &state.root);
    if !config.plugins.iter().any(|plugin| plugin.name == name) {
        return refuse::not_found("MCP server", name);
    }
    if let Err(err) = reasonix_config::mcp::remove_plugin_from_effective_source_for_root(
        &state.binding,
        &state.root,
        &config.plugins,
        name,
    ) {
        return map_source_error(err);
    }
    let disconnected = state
        .runtime
        .as_ref()
        .map(|runtime| runtime.disconnect(name))
        .unwrap_or(false);
    let still_configured = load_effective(&state.binding, &state.root)
        .plugins
        .iter()
        .any(|plugin| plugin.name == name);
    write_json(&json!({
        "disconnected": disconnected,
        "stillConfigured": still_configured,
    }))
}

// ---------------------------------------------------------------------------
// POST /mcp/reconnect and /mcp/signin
// ---------------------------------------------------------------------------

async fn reconnect(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: NameRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return refuse::missing_field("name");
    }
    match tokio::task::spawn_blocking(move || reconnect_blocking(&state, &name)).await {
        Ok(result) => result,
        Err(err) => internal_error(&format!("reconnect task ended: {err}")),
    }
}

fn reconnect_blocking(state: &McpRouteState, name: &str) -> Response {
    let config = load_effective(&state.binding, &state.root);
    let Some(entry) = config.plugins.iter().find(|plugin| plugin.name == name) else {
        return refuse::not_found("MCP server", name);
    };
    let Some(runtime) = state.runtime.as_ref() else {
        return runtime_refusal(McpRuntimeError::NoLauncher);
    };
    match runtime.reconnect(entry, &state.root) {
        Ok(live) => write_json(&json!({
            "state": live.state,
            "tools": live.tools,
        })),
        Err(err) => runtime_refusal(err),
    }
}

async fn signin(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: NameRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return refuse::missing_field("name");
    }
    match tokio::task::spawn_blocking(move || signin_blocking(&state, &name, body.consent_host))
        .await
    {
        Ok(result) => result,
        Err(err) => internal_error(&format!("signin task ended: {err}")),
    }
}

/// The consent answer the request carries — the two-phase shape of Go's
/// blocking card: the frontend asks its user, then re-posts with the host the
/// user agreed to. A request without an answer, or with one naming a host the
/// flow did not discover, is the ask itself.
struct RequestSignInConsent {
    agreed: Option<String>,
}

impl SignInConsentGate for RequestSignInConsent {
    fn consent(&self, host: &str) -> Result<ConsentAnswer, ConsentRefusal> {
        match self
            .agreed
            .as_deref()
            .map(str::trim)
            .filter(|agreed| agreed.eq_ignore_ascii_case(host))
        {
            Some(_) => Ok(ConsentAnswer::AllowAndRemember),
            None => Err(ConsentRefusal::NotAsked),
        }
    }
}

fn signin_blocking(state: &McpRouteState, name: &str, consent_host: Option<String>) -> Response {
    let config = load_effective(&state.binding, &state.root);
    let Some(entry) = config.plugins.iter().find(|plugin| plugin.name == name) else {
        return refuse::not_found("MCP server", name);
    };
    let Some(runtime) = state.runtime.as_ref() else {
        return runtime_refusal(McpRuntimeError::NoRuntime);
    };
    let consent = RequestSignInConsent {
        agreed: consent_host,
    };
    match runtime.signin(entry, &state.root, &consent) {
        Ok(live) => write_json(&json!({
            "name": name,
            "state": live.state,
            "tools": live.tools,
            "host": reasonix_contract::provider::url_host(&entry.url),
        })),
        Err(err) => runtime_refusal(err),
    }
}

async fn upgrade(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: NameRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return refuse::missing_field("name");
    }
    let config = load_effective(&state.binding, &state.root);
    if !config.plugins.iter().any(|plugin| plugin.name == name) {
        return refuse::not_found("MCP server", &name);
    }
    // A scope upgrade is the OAuth machine's second half; no driver, no verb.
    coded(
        StatusCode::NOT_IMPLEMENTED,
        refuse::MCP_UPGRADE_UNWIRED,
        "this build cannot ask for more OAuth scope: no sign-in driver is wired",
    )
}

fn runtime_refusal(err: McpRuntimeError) -> Response {
    // The ask has to name the host machine-readably: the frontend renders the
    // consent card from it and re-posts it as consentHost.
    if let McpRuntimeError::SignInConsentRequired(host) = &err {
        return refuse::refuse_response(
            err.status(),
            &refuse::Reason::new(err.code(), err.message()).with_param("host", host.clone()),
        );
    }
    coded(err.status(), err.code(), err.message())
}

// ---------------------------------------------------------------------------
// POST /mcp/trust
// ---------------------------------------------------------------------------

async fn trust(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: TrustRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return refuse::missing_field("name");
    }
    let digest = body.digest.trim().to_owned();
    match tokio::task::spawn_blocking(move || trust_blocking(&state, &name, &digest)).await {
        Ok(result) => result,
        Err(err) => internal_error(&format!("trust task ended: {err}")),
    }
}

fn trust_blocking(state: &McpRouteState, name: &str, digest: &str) -> Response {
    let config = load_effective(&state.binding, &state.root);
    if !config.plugins.iter().any(|plugin| plugin.name == name) {
        return refuse::not_found("MCP server", name);
    }
    let Some(runtime) = state.runtime.as_ref() else {
        return runtime_refusal(McpRuntimeError::NoHeldTools);
    };
    match runtime.trust(name, digest) {
        Ok(names) => {
            let state = runtime
                .live(name)
                .map(|live| live.state)
                .unwrap_or_else(|| "configured".to_owned());
            write_json(&json!({
                "name": name,
                "state": state,
                "tools": names.len(),
            }))
        }
        Err(err) => runtime_refusal(err),
    }
}

// ---------------------------------------------------------------------------
// POST /mcp/enabled
// ---------------------------------------------------------------------------

async fn enabled(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: EnabledRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    match tokio::task::spawn_blocking(move || enabled_blocking(&state, body)).await {
        Ok(result) => result,
        Err(err) => internal_error(&format!("enabled task ended: {err}")),
    }
}

fn enabled_blocking(state: &McpRouteState, body: EnabledRequest) -> Response {
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return refuse::missing_field("name");
    }
    if !matches!(body.scope.trim(), "project" | "global") {
        return refuse::bad_value("scope", &["project", "global"]);
    }
    let scope = body.scope.trim().to_owned();
    let root = body
        .root
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| state.root.clone());
    let config = load_effective(&state.binding, &root);
    let Some(current) = config
        .plugins
        .iter()
        .find(|plugin| plugin.name == name)
        .cloned()
    else {
        return refuse::not_found("MCP server", &name);
    };

    if body.clear.unwrap_or(false) {
        return clear_override(state, &root, &name, &current, &scope);
    }
    let Some(enabled) = body.enabled else {
        return refuse::missing_field("enabled");
    };

    let scope = ActivationScope::parse(&scope);
    let store = ActivationStore::new(&state.home);
    let root_key = root.to_string_lossy().into_owned();
    // Read the row the switch replaces before writing it: the undo a failed
    // start triggers must put back exactly what was there (Go reads prev first).
    let prev = match store.mcp_stored_row(&current, &root_key, scope) {
        Ok(prev) => prev,
        Err(err) => return refuse::activation_refusal(&err),
    };
    if let Err(err) = store.set_mcp_enabled(&current, &root_key, scope, enabled) {
        return refuse::activation_refusal(&err);
    }
    if !enabled {
        if let Some(runtime) = state.runtime.as_ref() {
            runtime.disconnect(&name);
        }
        return write_json(&EnabledView {
            name,
            enabled: Some(false),
            clear: None,
            scope: scope.as_str().to_owned(),
            root: root.to_string_lossy().into_owned(),
        });
    }
    let applied = match state.runtime.as_ref() {
        Some(runtime) => runtime.activate(&current, true, &root),
        None => Err(McpRuntimeError::NoRuntime),
    };
    if let Err(err) = applied {
        let undo = match prev {
            Some(prior) => store.set_override(prior).err(),
            None => store.clear_mcp(&current, &root_key, scope).err(),
        };
        let unavailable = format!("the server would not start: {}", err.message());
        return match undo {
            Some(undo) => coded(
                StatusCode::CONFLICT,
                refuse::MCP_SWITCH_NOT_UNDONE,
                format!("{unavailable}; the durable switch could not be put back: {undo}"),
            ),
            None => coded(StatusCode::CONFLICT, refuse::MCP_UNAVAILABLE, unavailable),
        };
    }
    write_json(&EnabledView {
        name,
        enabled: Some(true),
        clear: None,
        scope: scope.as_str().to_owned(),
        root: root.to_string_lossy().into_owned(),
    })
}

fn clear_override(
    state: &McpRouteState,
    root: &Path,
    name: &str,
    current: &PluginEntry,
    scope: &str,
) -> Response {
    if scope != "project" {
        return refuse::bad_value("scope", &["project"]);
    }
    // Dropping the project's exception returns the server to whatever the
    // global layer and its own declaration say; the declaration itself stays.
    let store = ActivationStore::new(&state.home);
    if let Err(err) = store.clear_mcp(current, &root.to_string_lossy(), ActivationScope::Project) {
        return refuse::activation_refusal(&err);
    }
    let enabled = match store.mcp_enabled(current, &root.to_string_lossy()) {
        Ok(enabled) => enabled,
        Err(err) => return refuse::activation_refusal(&err),
    };
    if !enabled {
        if let Some(runtime) = state.runtime.as_ref() {
            runtime.disconnect(name);
        }
    } else if let Err(err) = state
        .runtime
        .as_ref()
        .map(|runtime| runtime.activate(current, true, root))
        .unwrap_or_else(|| Err(McpRuntimeError::NoRuntime))
    {
        return coded(
            StatusCode::CONFLICT,
            refuse::MCP_UNAVAILABLE,
            format!("the server would not start: {}", err.message()),
        );
    }
    write_json(&EnabledView {
        name: name.to_owned(),
        enabled: Some(enabled),
        clear: Some(true),
        scope: scope.to_owned(),
        root: root.to_string_lossy().into_owned(),
    })
}

// ---------------------------------------------------------------------------
// POST /mcp/load
// ---------------------------------------------------------------------------

async fn load(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: LoadRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    match tokio::task::spawn_blocking(move || load_blocking(&state, body)).await {
        Ok(result) => result,
        Err(err) => internal_error(&format!("load task ended: {err}")),
    }
}

fn load_blocking(state: &McpRouteState, body: LoadRequest) -> Response {
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return refuse::missing_field("name");
    }
    let load = body.load.trim().to_owned();
    if !matches!(load.as_str(), "" | "always" | "deferred") {
        return refuse::bad_value("load", &["", "always", "deferred"]);
    }
    let config = load_effective(&state.binding, &state.root);
    let Some(current) = config.plugins.iter().find(|plugin| plugin.name == name) else {
        return refuse::not_found("MCP server", &name);
    };
    let mut next = current.clone();
    next.load = load.clone();
    if let Err(err) =
        reasonix_config::mcp::upsert_plugin_in_source_for_root(&state.binding, &state.root, next)
    {
        return map_source_error(err);
    }
    write_json(&json!({ "name": name, "load": load }))
}

// ---------------------------------------------------------------------------
// POST /mcp/follow
// ---------------------------------------------------------------------------

async fn follow(State(state): State<McpRouteState>, request: Request) -> Response {
    let body: FollowRequest = match refuse::decode_body(request.into_body()).await {
        Ok(body) => body,
        Err(err) => return refuse::write_err(StatusCode::BAD_REQUEST, &err),
    };
    match tokio::task::spawn_blocking(move || follow_blocking(&state, body)).await {
        Ok(result) => result,
        Err(err) => internal_error(&format!("follow task ended: {err}")),
    }
}

fn follow_blocking(state: &McpRouteState, body: FollowRequest) -> Response {
    let name = body.name.trim().to_owned();
    if name.is_empty() {
        return refuse::missing_field("name");
    }
    let config = load_effective(&state.binding, &state.root);
    let Some(entry) = config.plugins.iter().find(|plugin| plugin.name == name) else {
        return refuse::not_found("MCP server", &name);
    };
    let Some(path) = pins_path(state, entry, &entry.name) else {
        return internal_error("the MCP approval record has no state directory");
    };
    if let Err(err) = reasonix_ext::mcp::toolpin::set_tool_pins_follow(&path, body.follow) {
        return coded(StatusCode::BAD_GATEWAY, refuse::MCP_WRITE_FAILED, err);
    }
    let tools = match state.runtime.as_ref() {
        Some(runtime) => match runtime.follow(&name, body.follow) {
            Ok(()) => runtime.live(&name).and_then(|live| live.tools),
            Err(err) => return runtime_refusal(err),
        },
        None => cached_tool_count(entry, &state.root, &state.state_dir),
    };
    write_json(&json!({
        "name": name,
        "follow": body.follow,
        "tools": tools,
    }))
}

// ---------------------------------------------------------------------------
// Shared reads.
// ---------------------------------------------------------------------------

fn load_effective(binding: &RootEnv, root: &Path) -> reasonix_config::Config {
    let mut config = reasonix_config::root_load::load_for_root_with_flags(
        binding,
        root,
        LoadForRootOptions::default(),
        &FlagOverrides::default(),
    );
    // Installed packages contribute servers too; the HTTP surface must see the
    // same effective set the host boot overlays, or a package-owned name looks
    // installable here and refuses only after the write.
    let _ = reasonix_config::plugin_install::overlay_installed_packages_for_root(
        &mut config,
        binding,
        &root.to_string_lossy(),
    );
    config
}

#[cfg(test)]
#[path = "mcp_routes_tests.rs"]
mod tests;
