//! The hub router (Go `hub.go` `Handler` + the read-side handlers of this
//! slice): the middleware stack, the hub-level routes, and the routeDefault
//! fallback. Per-runtime routes (`/events`, `/events/replay`) live in
//! `eventstream::session_routes` and are mounted by the host under a runtime
//! prefix — the hub router never registers them, so with zero runtimes those
//! paths fall to routeDefault's 503 exactly as they do in Go.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use reasonix_session::controller::{BroadcasterHandle, Controller as _};
use reasonix_session::hub::Hub;
use reasonix_session::model::{HubRefusal, OpenRuntimeRequest};
use reasonix_session::turns::TurnController;
use serde::Serialize;
use tower::{Layer, Service};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use sha2::Digest as _;

use crate::auth::{
    AuthGate, HostGated, csrf_guard_middleware, host_guard_middleware, mutation_gate_middleware,
};
use crate::gate::{GateDecision, LoopbackGate};
use crate::refuse::{
    MISSING_FIELD, NO_RUNTIME_OPEN, Reason, RefuseError, SESSION_IN_USE, SESSION_OPEN_FAILED,
    WORKSPACE_FOLDER_MISSING, WORKSPACE_NONE, not_found, not_found_reason, refuse_response,
    write_err,
};
use crate::terminals::PaneTerminals;
use crate::workspace_list::WorkspaceListContext;

/// What the host decides once for the whole hub (docs/contract.md S3: the
/// host wires `build_router(hub, cfg)`; the loopback gate mounts when an
/// origin is named).
#[derive(Clone, Default)]
pub struct RouterConfig {
    /// The launch credential (auth none mode). Empty mints one.
    pub token: String,
    /// The loopback origin (`http://127.0.0.1:<port>`); empty disables the
    /// loopback gate — the serve-CLI shape, not the desktop one.
    pub origin: String,
    /// The built page; `None` serves the kernel alone.
    pub page_dir: Option<PathBuf>,
    /// What a tree write triggers after a 2xx (Go `Hub.treeChanged`). The
    /// tree-change watcher is a later wave; this is where it lands.
    pub on_tree_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Test override for the workspace-list context; production resolves it
    /// from the process environment (`WorkspaceListContext::from_process`).
    pub workspaces: Option<WorkspaceListContext>,
    /// The desktop updater. `None` leaves the `/studio/versions` and
    /// `/update/*` routes unmounted, as the serve-CLI shape has no install.
    pub updater: Option<Arc<crate::updater::Updater>>,
    /// The live kernel language handle. The host passes the one it resolved at
    /// boot; `None` derives one from the user config and the environment.
    pub language: Option<Arc<crate::appearance::KernelLanguage>>,
    /// Where the appearance route reads and writes the user config. `None`
    /// resolves it from `config_binding` (production: the process roots).
    pub config_path: Option<PathBuf>,
    /// The root binding a stated config path belongs to. The appearance route
    /// saves through this binding so a temp/embedded home never writes the
    /// live one. `None` means the process roots.
    pub config_binding: Option<reasonix_config::RootEnv>,
    /// The extension reload a plugin-package mutation triggers — the same seam
    /// `POST /extensions/reload` will call. `None` leaves a mutation honest:
    /// it reports that the running session was not rebuilt.
    pub extensions_reload: Option<Arc<dyn crate::plugin_store::ExtensionsReload>>,
    /// The MCP live seam. `None` leaves the MCP family mounted with runtime
    /// fields `null` and every state-dependent verb refused; the composition
    /// root passes the host's store.
    pub mcp: Option<Arc<dyn crate::mcp_routes::McpRuntime>>,
    /// The spool this launch opened its session's message cards on (Go
    /// `Controller.peers`). `None` is a launch with no state root: the peers
    /// pane reports its switches inert.
    pub peers: Option<Arc<reasonix_session::peers::PeerHost>>,
    /// The crash folder the shell stated at launch, where the fatal logs the
    /// logs route lists land. `None` is the serve-CLI shape: no window around
    /// the kernel, so the route refuses by name rather than naming a folder.
    pub studio_crash_dir: Option<PathBuf>,
    /// The handle the usage family reads. `None` resolves the stats root and the
    /// rollup cache from `config_binding`, so a test's temp home is the one
    /// `/usage` answers from.
    pub usage: Option<Arc<crate::usage::UsageSource>>,
    /// What this launch opened for its own window (Go `Server.grants`).
    /// `Default` grants nothing: only a host that asks gets an editor, and a
    /// paired device holds none of it either way.
    pub grants: crate::host_grants::HostGrants,
    /// The launcher behind the pane's shells. `None` builds the real seam; a
    /// test stands a fake in so no console opens — the terminal suite proves
    /// the HTTP face, never a live ConPTY.
    pub terminals_launcher: Option<Arc<dyn reasonix_platform::terminal::PtyLauncher>>,
    /// The title machine behind `/tree/sessions/auto-name` and the rename
    /// resume. `None` builds one over `config_path` and `config_binding` —
    /// production needs no wiring for it, a test stands a fake model in.
    pub title: Option<Arc<crate::title_machine::TitleMachine>>,
    /// The report client the feedback family answers through. `None` is Go's
    /// retired channel (`boot/feedback.go:11`): the family stays mounted and
    /// every service-backed arm refuses `feedback.disabled`.
    pub feedback: crate::feedback::FeedbackOptions,
    /// The window's phone door. `None` leaves the whole `/share` family
    /// unmounted, as Go's `registerShareRoutes` returned on a nil share.
    pub share: Option<Arc<crate::device_share::DeviceShare>>,
    /// The community-registry browse read. `None` leaves the pair mounted and
    /// answering `market.unreachable`: only the composition root may join the
    /// config's proxy decision to the transport, so no frontend builds one.
    pub market: Option<Arc<dyn crate::market::MarketBrowse>>,
    /// The operation-scoped question registry (Go `HubOptions.Asks`). `None`
    /// leaves the `/asks` pair unmounted, as Go's `registerAskRoutes` returned
    /// on a nil broker.
    pub asks: Option<Arc<crate::asks::RemoteAskBroker>>,
}

impl std::fmt::Debug for RouterConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The token never prints.
        f.debug_struct("RouterConfig")
            .field("token", &"***")
            .field("origin", &self.origin)
            .field("page_dir", &self.page_dir)
            .field("on_tree_changed", &self.on_tree_changed.is_some())
            .field("extensions_reload", &self.extensions_reload.is_some())
            .field("share", &self.share.is_some())
            .field("asks", &self.asks.is_some())
            .finish()
    }
}

/// Shared across the middleware stack (axum state).
#[derive(Clone)]
pub(crate) struct RouterState {
    pub(crate) hub: Arc<Hub>,
    pub(crate) auth: Arc<AuthGate>,
    pub(crate) page: Option<PathBuf>,
    pub(crate) on_tree_changed: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(crate) wire_logs: Arc<WireLogs>,
    pub(crate) workspaces: WorkspaceListContext,
    pub(crate) updater: Option<Arc<crate::updater::Updater>>,
    /// The user config and credential store the setup endpoint reads and writes.
    pub(crate) config_path: PathBuf,
    pub(crate) credentials_path: PathBuf,
    /// The Reasonix home the hooks editor and the workspace-trust record read
    /// and write. One field: a stated home (tests, an embedded install) never
    /// touches the live one.
    pub(crate) home_dir: PathBuf,
    /// The appearance route and the kernel language it switches.
    pub(crate) appearance: Arc<crate::appearance::AppearanceRuntime>,
    /// The installed plugin-package registry and the reload a mutation calls.
    pub(crate) plugins: Arc<crate::plugin_store::PluginRuntime>,
    /// The binding every config read/write in a request family uses. Kept on
    /// the state so a test's temp home is the one the MCP family writes.
    pub(crate) config_binding: reasonix_config::RootEnv,
    /// The MCP live seam, shared by every runtime mux.
    pub(crate) mcp: Option<Arc<dyn crate::mcp_routes::McpRuntime>>,
    /// The spool this launch opened, which the peers pane reads its two live
    /// judgements from.
    pub(crate) peers: Option<Arc<reasonix_session::peers::PeerHost>>,
    /// The crash folder the shell stated at launch; `None` means the logs route
    /// has no folder to answer.
    pub(crate) studio_crash_dir: Option<PathBuf>,
    /// The stats root and its rollup projection, which the usage family reads.
    pub(crate) usage: Arc<crate::usage::UsageSource>,
    /// The surfaces this launch opened for its own window; a paired device
    /// reads none of them through `HostGrants::at`.
    pub(crate) grants: crate::host_grants::HostGrants,
    /// The pane terminals: one manager per local runtime, torn down with the
    /// pane (Go `Server.terminals`).
    pub(crate) terminals: Arc<PaneTerminals>,
    /// The pane worktree state: the bind lock a switch and a preparation
    /// serialize on, and the operations that pane started, retired with the pane
    /// (Go `Server.bindMu` plus `Server.preparations`).
    pub(crate) worktrees: Arc<crate::workspace_prepare::Worktrees>,
    /// The hub's own changes fan-out (Go `Hub.changes`): the stream `/tree/
    /// events` subscribes to, and the sink every tree write's notice lands in.
    pub(crate) tree_changes: Arc<crate::broadcaster::Broadcaster>,
    /// The session title machine (Go `Server.fill` plus the hub's title
    /// provider): the auto-name route generates through it and a cleared
    /// rename resumes through it.
    pub(crate) title: Arc<crate::title_machine::TitleMachine>,
    /// The one storage move this launch may run (Go `Server.moves`): the journal
    /// records a single operation, so a second move is refused, not queued.
    pub(crate) moves: Arc<crate::storage_routes::MoveTracker>,
    /// The report client and the surface a report names, which the feedback
    /// family answers through (Go `control.FeedbackOptions`).
    pub(crate) feedback: crate::feedback::FeedbackOptions,
    /// The `/share` family's machine. The share listener's gate and this state
    /// hold one `Arc<DeviceRegistry>`, so a pairing made over either door
    /// shows on the panel without a second store (Go `Hub.opts.Share`).
    pub(crate) share: Option<Arc<crate::device_share::DeviceShare>>,
    /// The community-registry browse read the `/market/packages` pair answers
    /// from (Go `s.marketBrowse()`), bound by the composition root.
    pub(crate) market: Option<Arc<dyn crate::market::MarketBrowse>>,
    /// The operation-scoped question registry the `/asks` pair serves (Go
    /// `Hub.opts.Asks`).
    pub(crate) asks: Option<Arc<crate::asks::RemoteAskBroker>>,
}

impl RouterState {
    /// The state one launch serves with. Every ambient input falls back to the
    /// process's own when the caller did not state one, which is what keeps a
    /// temp or embedded home from editing the live config.
    fn assemble(hub: Arc<Hub>, cfg: RouterConfig, auth: Arc<AuthGate>) -> Self {
        // Go `hubServe` records `ln.Addr()` on the shared allowlist before it
        // serves; the loopback origin is this build's listener address.
        if let Some(authority) = crate::auth::origin_authority(&cfg.origin) {
            auth.hosts().listen_on(&authority);
        }
        let workspaces = cfg
            .workspaces
            .clone()
            .unwrap_or_else(WorkspaceListContext::from_process);
        let binding = cfg
            .config_binding
            .clone()
            .unwrap_or_else(reasonix_config::RootEnv::process);
        let home = binding.dir(reasonix_config::RootId::Home);
        let config_path = cfg.config_path.clone().unwrap_or_else(|| {
            if cfg.config_binding.is_some() {
                binding.user_config_load_path()
            } else {
                // The production config path stays the primary path the setup
                // route already used; a stated binding names its own.
                reasonix_config::user_config_path()
            }
        });
        let language = cfg.language.clone().unwrap_or_else(|| {
            Arc::new(crate::appearance::KernelLanguage::from_config(
                &reasonix_config::Config::load_for_edit(&config_path),
            ))
        });
        // The hooks editor and the workspace-trust record read and write the same
        // home the process bound, so a temp/embedded home never edits the live one.
        let home_dir = home;
        let plugins = Arc::new(crate::plugin_store::PluginRuntime::new(
            home_dir.clone(),
            cfg.extensions_reload.clone(),
        ));
        let appearance = Arc::new(crate::appearance::AppearanceRuntime::new(
            config_path.clone(),
            binding.clone(),
            hub.paths().state_root.join("appearance"),
            language,
        ));
        let usage = cfg
            .usage
            .clone()
            .unwrap_or_else(|| Arc::new(crate::usage::UsageSource::from_binding(&binding)));
        // Go `Hub.changes` (hub.go:84, :222): the hub-level fan-out every tree
        // write publishes into and /tree/events streams from. The configured
        // observer rides along (Go's treeChanged is the only trigger; a test's
        // observer is an extra listener, never a replacement).
        let tree_changes = Arc::new(crate::broadcaster::Broadcaster::new());
        let tree_emit = tree_changes.clone();
        let user_observer = cfg.on_tree_changed.clone();
        let on_tree_changed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            tree_emit.emit(reasonix_contract::eventwire::event::Event {
                kind: "notice".to_owned(),
                code: reasonix_contract::eventwire::notice::code::SESSION_TREE_CHANGED.to_owned(),
                ..Default::default()
            });
            if let Some(observer) = &user_observer {
                observer();
            }
        });
        // Go builds the machine with the server (`newServer`), over the config the
        // rest of the frontend reads and the fan-out a stored title publishes on.
        let title = cfg.title.clone().unwrap_or_else(|| {
            Arc::new(crate::title_machine::TitleMachine::new(
                config_path.clone(),
                binding.clone(),
                Some(on_tree_changed.clone()),
            ))
        });
        Self {
            hub,
            auth,
            page: cfg.page_dir.clone(),
            on_tree_changed: Some(on_tree_changed),
            wire_logs: Arc::new(WireLogs::default()),
            workspaces,
            updater: cfg.updater.clone(),
            config_path,
            credentials_path: reasonix_config::user_credentials_path(),
            home_dir,
            appearance,
            plugins,
            config_binding: binding,
            mcp: cfg.mcp.clone(),
            peers: cfg.peers.clone(),
            studio_crash_dir: cfg.studio_crash_dir.clone(),
            usage,
            grants: cfg.grants,
            terminals: Arc::new(PaneTerminals::new(cfg.terminals_launcher.clone())),
            worktrees: Arc::new(crate::workspace_prepare::Worktrees::default()),
            tree_changes,
            title,
            moves: Arc::new(crate::storage_routes::MoveTracker::default()),
            feedback: cfg.feedback,
            share: cfg.share,
            market: cfg.market.clone(),
            asks: cfg.asks,
        }
    }
}

/// One wire log per open runtime (Go `Server.wire`): the writer remembers what
/// it has already witnessed refusing, and that memo belongs to the runtime
/// whose log it is, not to the request.
#[derive(Default)]
pub(crate) struct WireLogs {
    logs: Mutex<std::collections::HashMap<String, Arc<crate::wirelog::WireLog>>>,
}

impl WireLogs {
    pub(crate) fn for_runtime(&self, id: &str) -> Arc<crate::wirelog::WireLog> {
        let mut logs = self.logs.lock().unwrap_or_else(|e| e.into_inner());
        logs.entry(id.to_owned())
            .or_insert_with(|| Arc::new(crate::wirelog::WireLog::new()))
            .clone()
    }
}

/// Assembles the hub router with the Go middleware order, outermost first:
/// loopback gate -> log -> auth -> hostGuard -> withPage -> csrfGuard ->
/// mutationGate -> watchTreeWrites -> hostOnly(hostMux, mux) ->
/// refuseDeviceBeforeForwarding -> grantGate -> routes, with the panic catch
/// (OPT-003) wrapped around everything net/http would have recovered.
pub fn build_router(hub: Arc<Hub>, cfg: RouterConfig) -> Router {
    build_router_with_token_mode(hub, cfg, false)
}

/// The desktop host's `build_router`, or the serve CLI's token-authenticated
/// one. The loopback gate still mounts only when `cfg.origin` names one; a
/// CLI boot leaves it empty and lets the auth middleware own the boundary.
pub fn build_router_with_token_mode(hub: Arc<Hub>, cfg: RouterConfig, token_mode: bool) -> Router {
    let token = cfg.token.trim().to_owned();
    let auth = Arc::new(
        match if token_mode {
            AuthGate::token_mode(&token)
        } else {
            AuthGate::none(&token)
        } {
            Ok(gate) => gate,
            // A serve that cannot mint a credential refuses everything, like an
            // invalid auth mode: there is no usable boundary to lower.
            Err(err) => {
                tracing::error!("serve: token generation failed: {err}; refusing every request");
                AuthGate::invalid()
            }
        },
    );
    build_router_with_auth(hub, cfg, auth)
}

/// The same assembly over a caller-built gate — token mode is exercised this
/// way in tests; the desktop host runs auth none (HOST-018 zeroes the user's
/// serve auth), so `build_router` always mints the none-mode gate.
pub(crate) fn build_router_with_auth(
    hub: Arc<Hub>,
    cfg: RouterConfig,
    auth: Arc<AuthGate>,
) -> Router {
    let origin = cfg.origin.clone();
    let state = RouterState::assemble(hub, cfg, auth);

    let routes = Router::new()
        .route(
            "/runtimes",
            get(list_runtimes)
                .post(open_runtime)
                .fallback(method_not_allowed_response),
        )
        .route(
            "/runtimes/{id}/close",
            post(close_runtime).fallback(method_not_allowed_response),
        )
        .route("/tree", get(get_tree).fallback(method_not_allowed_response))
        .route(
            "/tree/workspaces",
            post(crate::workspace_list::add_workspace).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/workspaces/remove",
            post(crate::workspace_list::remove_workspace).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/workspaces/move",
            post(crate::workspace_list::move_or_place_workspace)
                .fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/pin",
            post(crate::session_flags::pin_session).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/viewed",
            post(crate::session_flags::mark_session_viewed).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/archive",
            post(crate::session_flags::archive_session).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/remove",
            post(crate::session_flags::remove_session).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/pins",
            post(crate::session_flags::sync_pins).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/move",
            post(crate::session_flags::move_session).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/move-to",
            post(crate::session_flags::move_session_to).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/rename",
            post(crate::session_flags::rename_session).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/auto-name",
            post(crate::session_flags::auto_name_session).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/export",
            post(crate::session_flags::export_session).fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/import-legacy",
            post(crate::session_import::import_legacy_sessions)
                .fallback(method_not_allowed_response),
        )
        .route(
            "/tree/sessions/import-native",
            post(crate::session_import::import_native_session)
                .fallback(method_not_allowed_response),
        )
        // Go's device routes are answered by the device gate; a request that
        // reached the kernel through the host's own boundary has no pairing to
        // report, which is what the page reads the 404 as (hub.go:549-550).
        .route(
            "/device",
            get(not_a_device_response).fallback(method_not_allowed_response),
        )
        .route(
            "/device/leave",
            post(not_a_device_response).fallback(method_not_allowed_response),
        )
        .route(
            "/guard",
            get(crate::guard::get_guard).fallback(method_not_allowed_response),
        )
        // Go's pattern "/rt/{id}/" matches the bare prefix and anything
        // under it. "/rt/{id}" without the slash falls to routeDefault,
        // as there. The id is read off the path because the two shapes
        // carry different parameter counts.
        .route("/rt/{id}/", any(route_runtime))
        .route("/rt/{id}/{*rest}", any(route_runtime))
        .fallback(route_default);

    let mut routes = hub_families(routes);

    if state.updater.is_some() {
        routes = routes.merge(crate::updater::routes::updater_routes());
    }

    // Go's `registerShareRoutes` returns on a nil `Share`: no door, no paths.
    if state.share.is_some() {
        routes = routes.merge(crate::device_share_routes::share_routes());
    }

    // Go's `registerAskRoutes` returns on a nil `Asks`: no broker, no questions.
    if state.asks.is_some() {
        routes = routes.merge(crate::asks::ask_routes());
    }

    let routes = routes
        // Go's grant check lives inside each handler, so this is the innermost
        // layer: a device the reach tables turn away still answers its 404.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::host_grants::grant_gate_middleware,
        ))
        // Go's handlers each open with `refuseDevice`, and the proxy in front
        // of a remote pane repeats it; this table guard is the one place every
        // mounted and future handler inherits the same judgement.
        .layer(middleware::from_fn(
            crate::reach::refuse_device_before_forwarding,
        ))
        // Go mounts the two muxes through `hostOnly(hostMux, mux)`, so a
        // paired device never reaches the window's own.
        .layer(middleware::from_fn(crate::reach::host_only_split))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            watch_tree_writes_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            mutation_gate_middleware,
        ))
        .layer(middleware::from_fn(csrf_guard_middleware))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::page::with_page_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            host_guard_middleware,
        ))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::auth::auth_middleware,
        ))
        .layer(middleware::from_fn(log_middleware));

    let app = if origin.is_empty() {
        routes
    } else {
        let gate = Arc::new(LoopbackGate::new(&origin, state.auth.token()));
        routes.layer(middleware::from_fn_with_state(
            gate,
            loopback_gate_middleware,
        ))
    };
    // Go's studio host attaches the finished handler to the share
    // (`main.go:423+`): a phone reaches the same stack the window drives, so
    // the machine holds a clone of the completed tower, not of `routes`.
    let app = app.layer(CatchPanicLayer).with_state(state.clone());
    if let Some(share) = &state.share {
        let served = app.clone();
        share.attach(Arc::new(move || served.clone()));
    }
    app
}

/// The families the hub's bare mux mounts, in the order the mux registers them.
/// None names a session or a runtime, so each is a whole `Router<RouterState>`;
/// the same list also answers behind `/host/settings` (`machine::machine_mux`).
fn hub_families(routes: Router<RouterState>) -> Router<RouterState> {
    routes
        .merge(crate::appearance::appearance_routes())
        // Go registers the transcript search between `/tree` and `/tree/events`
        // (hub_tree.go:30-31); it reads the hub's projection, not a runtime.
        .merge(crate::history::history_hub_routes())
        .merge(crate::eventstream::tree_events_routes())
        .merge(crate::themes::themes_routes())
        .merge(crate::plugin_routes::plugin_routes())
        // Go registers the market browse pair beside the extension families it
        // reads the same registry for (`routes.go:33`, `market.go:31-32`).
        .merge(crate::market::market_routes())
        .merge(crate::provider_setup::provider_setup_routes())
        .merge(crate::providers::providers_routes())
        .merge(crate::machine_settings::machine_settings_routes())
        .merge(crate::network::network_routes())
        .merge(crate::boundary::boundary_routes())
        .merge(crate::auto_archive::auto_archive_routes())
        .merge(crate::settings_panes::settings_pane_routes())
        .merge(crate::config_import::config_import_routes())
        // Go mounts tray + notifications on the hub's host mux (hub.go:573-574):
        // the window's own switches, which a paired device never reaches.
        .merge(crate::window_panes::host_window_routes())
        .merge(crate::machine::machine_routes())
        .merge(crate::studio_logs::studio_logs_routes())
        .merge(crate::usage::usage_routes())
        .merge(crate::storage_routes::storage_routes())
        // Go registers the feedback family right after storage on the machine
        // settings mux (`hub_settings.go:12-13`).
        .merge(crate::feedback::feedback_routes())
        // Go registers the backup-file read beside these (`hub_settings.go:18`).
        .merge(crate::backups::backup_file_routes())
        .merge(crate::remote::remote_routes())
        .merge(crate::agent_presets::agent_preset_routes())
}

/// The loopback gate as a layer (Go `NewLoopbackGate`): checks outermost
/// first, marks what passes, and answers each refusal with its own code so a
/// test can tell a rebinding defense that held from a credential check that
/// happened to answer first.
async fn loopback_gate_middleware(
    State(gate): State<Arc<LoopbackGate>>,
    request: Request,
    next: Next,
) -> Response {
    match gate.check_request(request.method(), request.headers()) {
        GateDecision::Allow => {
            let (mut parts, body) = request.into_parts();
            parts.extensions.insert(HostGated);
            next.run(Request::from_parts(parts, body)).await
        }
        GateDecision::Reject(code) => refuse_response(
            StatusCode::FORBIDDEN,
            &Reason::new(code.as_str(), code.message()),
        ),
    }
}

/// Per-request routine marker (Go `requestClass`, requestlog.go:18-25). A
/// timer/per-frame route wrapped in `routine()` sets this before its handler
/// runs; the log middleware downgrades a successful (`<400`) routine request
/// to Debug, while failures keep their INFO line.
#[derive(Clone, Default)]
pub(crate) struct RoutineFlag(Arc<AtomicBool>);

impl RoutineFlag {
    fn mark(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn is_routine(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Go `routine(h)`: a route layer that flags this request as a timer/per-frame
/// poll. The frames route it wraps in Go (`POST /browser-host/frames`,
/// browser_host.go:184) belongs to the unported browser-host slice; the seam
/// stays ready for it when that route lands.
pub(crate) async fn routine_middleware(request: Request, next: Next) -> Response {
    if let Some(flag) = request.extensions().get::<RoutineFlag>() {
        flag.mark();
    }
    next.run(request).await
}

/// Go `logMiddleware` (requestlog.go:27-45): one INFO line per request. A
/// `routine()`-wrapped route that answers `<400` logs at Debug instead; a
/// failed routine request keeps its INFO line.
async fn log_middleware(mut request: Request, next: Next) -> Response {
    let start = Instant::now();
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let flag = RoutineFlag::default();
    request.extensions_mut().insert(flag.clone());
    let response = next.run(request).await;
    let status = response.status().as_u16();
    let level = routine_level(flag.is_routine(), status);
    match level {
        tracing::Level::DEBUG => tracing::debug!(
            method = %method,
            path = %path,
            status,
            duration_ms = start.elapsed().as_millis() as u64,
            "serve: request"
        ),
        _ => tracing::info!(
            method = %method,
            path = %path,
            status,
            duration_ms = start.elapsed().as_millis() as u64,
            "serve: request"
        ),
    }
    response
}

/// The log level for one finished request (Go requestlog.go:34-37): a routine
/// success (`<400`) drops to Debug; every other case keeps INFO.
pub(crate) fn routine_level(routine: bool, status: u16) -> tracing::Level {
    if routine && status < 400 {
        tracing::Level::DEBUG
    } else {
        tracing::Level::INFO
    }
}

pub(crate) async fn method_not_allowed_response() -> Response {
    crate::refuse::method_not_allowed()
}

/// Go `notADevice` on the hub mux (hub.go:549-550): the device routes answered
/// for a client that reached the kernel through the host's own boundary.
async fn not_a_device_response() -> Response {
    crate::device::not_a_device()
}

/// Go `writeJSON`: `application/json` plus the encoder's trailing newline.
pub(crate) fn write_json<T: Serialize + ?Sized>(value: &T) -> Response {
    let mut body = match serde_json::to_vec(value) {
        Ok(body) => body,
        Err(err) => {
            tracing::warn!("serve: writeJSON encode failed: {err}");
            return refuse_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &Reason::new("internal.failed", "something went wrong on this side"),
            );
        }
    };
    body.push(b'\n');
    let mut response = Response::new(Body::from(bytes::Bytes::from(body)));
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response
}

/// Go `writeJSONCached` (`serve.go:567-585`): a strong ETag over the encoded body,
/// a bare `304` when the client's `If-None-Match` matches, and
/// `private, max-age=0, must-revalidate` so the value is revalidated and never
/// served stale. One path for every cached read model.
pub(crate) fn write_json_cached<T: Serialize + ?Sized>(headers: &HeaderMap, value: &T) -> Response {
    let Ok(body) = serde_json::to_vec(value) else {
        tracing::warn!("serve: writeJSONCached encode failed");
        return refuse_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &Reason::new("internal.failed", "something went wrong on this side"),
        );
    };
    let etag = format!("\"{:x}\"", sha2::Sha256::digest(&body));
    if headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some(etag.as_str()) {
        // The match answers bare: no ETag, no Cache-Control, no body.
        let mut response = Response::new(Body::empty());
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        return response;
    }
    let mut response = Response::new(Body::from(bytes::Bytes::from(body)));
    let head = response.headers_mut();
    head.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    head.insert(ETAG, HeaderValue::from_str(&etag).expect("hex etag"));
    head.insert(
        CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=0, must-revalidate"),
    );
    response
}

/// The one query key a GET reads, taken off the raw string so a malformed query
/// answers the handler's typed refusal rather than an extractor rejection.
pub(crate) fn query_value(raw: Option<&str>, key: &str) -> String {
    raw.unwrap_or_default()
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value.to_owned())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Hub routes (hub.go:542-553).
// ---------------------------------------------------------------------------

/// Go `listRuntimes`: the open runtimes in the order they were opened; the
/// empty hub answers an empty array.
async fn list_runtimes(State(state): State<RouterState>) -> Response {
    write_json(&state.hub.runtimes())
}

/// Map a typed hub refusal onto its own wire envelope. The variant is the
/// identity the caller branches on (docs/contract.md §4.1): collapsing every
/// refusal to a plain 500 prose string dropped that identity, so the window
/// could neither classify the failure nor translate it, and a refused open
/// left an empty shell with nothing actionable. `UnsupportedInThisBuild` and
/// `ProviderConfig` stay the 500 catch-all (`http.Error` shape), matching Go's
/// openRuntime catch-all; every variant that names a reachable cause carries
/// its parity code and status.
fn open_refusal(err: HubRefusal) -> RefuseError {
    let prose = err.to_string();
    match err {
        HubRefusal::UnsupportedInThisBuild | HubRefusal::ProviderConfig { .. } => {
            RefuseError::Plain(prose)
        }
        HubRefusal::MissingField { field } => RefuseError::Coded {
            status: StatusCode::BAD_REQUEST,
            reason: Reason::new(MISSING_FIELD, prose).with_param("field", (*field).to_owned()),
        },
        HubRefusal::WorkspaceMissing { ref path } => RefuseError::Coded {
            status: StatusCode::NOT_FOUND,
            reason: Reason::new(WORKSPACE_FOLDER_MISSING, prose).with_param("path", path.clone()),
        },
        HubRefusal::NoWorkspace => RefuseError::Coded {
            status: StatusCode::CONFLICT,
            reason: Reason::new(WORKSPACE_NONE, prose),
        },
        HubRefusal::AlreadyOpen { ref id } => RefuseError::Coded {
            status: StatusCode::CONFLICT,
            reason: Reason::with_detail(SESSION_IN_USE, prose.clone()).with_param("id", id.clone()),
        },
        HubRefusal::CompositionUnavailable { ref id } => RefuseError::Coded {
            status: StatusCode::CONFLICT,
            reason: Reason::new(reasonix_contract::agentcomposition::UNAVAILABLE_CODE, prose)
                .with_param("id", id.clone()),
        },
        HubRefusal::RuntimeNotFound { ref id } => RefuseError::Coded {
            status: StatusCode::NOT_FOUND,
            reason: not_found_reason("runtime", id).with_param("id", id.clone()),
        },
        HubRefusal::ResumeTranscript {
            ref path,
            ref message,
        } => RefuseError::Coded {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            reason: Reason::new(SESSION_OPEN_FAILED, prose)
                .with_param("path", path.clone())
                .with_param("detail", message.clone()),
        },
        HubRefusal::AnswersMismatch {
            ref model_ref,
            has,
            want,
        } => RefuseError::AnswersMismatch {
            has,
            want,
            model_ref: model_ref.clone(),
        },
        // The enum is non-exhaustive: a variant added in another crate keeps the
        // 500 catch-all rather than leaking an unmatched match here.
        _ => RefuseError::Plain(prose),
    }
}

/// Go `openRuntime`: the catch-all refusal (writeErr 500, http.Error shape)
/// is what a pane the kernel could not build deserves — 409 dressed a missing
/// transcript as a held one. The decode runs under the same 64KiB cap and
/// unknown-field rejection as every other body.
async fn open_runtime(State(state): State<RouterState>, request: Request) -> Response {
    let body = request.into_body();
    let req: OpenRuntimeRequest = match crate::refuse::decode_body(body).await {
        Ok(req) => req,
        Err(_) => return crate::refuse::bad_body(),
    };
    match state.hub.open_runtime(req) {
        Ok(summary) => {
            // Go `attachWireLog`: the mirror subscriber rides the once-per-runtime
            // open, so a running host's qualifying frames reach its wire log the
            // same way a connected SSE client sees them.
            let runtime_id = reasonix_session::model::RuntimeId(summary.id.clone());
            if let Some(bc) = state.hub.broadcaster(runtime_id.clone()) {
                let ctrl = state.hub.turn_controller(runtime_id).map(|controller| {
                    controller as Arc<dyn reasonix_session::controller::Controller>
                });
                let wire = state.wire_logs.for_runtime(&summary.id);
                crate::wirelog::attach_mirror(bc, ctrl, wire);
            }
            write_json(&summary)
        }
        Err(refusal) => write_err(StatusCode::INTERNAL_SERVER_ERROR, &open_refusal(refusal)),
    }
}

/// Go `closeRuntime`: the hub retires the runtime — the conversation is
/// persisted, the in-flight turn cancelled, the session released for another
/// window — and an id it does not hold is a 404 `request.not_found` naming the
/// kind. A local pane's shells die with it (Go `hub_close.go:29`); a remote
/// pane's live on the host that forwarded it (HOST-073).
async fn close_runtime(State(state): State<RouterState>, Path(id): Path<String>) -> Response {
    let local = state
        .hub
        .runtimes()
        .into_iter()
        .find(|rt| rt.id == id)
        .map(|rt| rt.host.trim().is_empty());
    match state.hub.close_runtime(&id) {
        Ok(()) => {
            if local.unwrap_or(false) {
                state.terminals.close_pane(&id);
                // Go `hub_close.go:28`: the pane's preparations are cancelled and
                // retired with it, because nothing can publish their outcome.
                state.worktrees.close_pane(&id);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(HubRefusal::RuntimeNotFound { .. }) => not_found("runtime", &id),
        Err(refusal) => write_err(StatusCode::INTERNAL_SERVER_ERROR, &open_refusal(refusal)),
    }
}

/// Go `h.tree`: the whole sidebar in one snapshot.
async fn get_tree(State(state): State<RouterState>) -> Response {
    let hub = state.hub;
    let tree = tokio::task::spawn_blocking(move || hub.tree())
        .await
        .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    write_json(&tree)
}

/// Go `s.sessions` (sessions_list.go, routes.go:91) as a per-runtime route
/// (mounted by `sessions_routes`, never by the hub mux): the runtime's own
/// workspace names the transcript directory, and a cold row feeds the title
/// machine — Go's `sessionTitleFrom` fill arm. An empty or unreadable
/// directory answers `[]`, never an error.
pub(crate) async fn runtime_sessions(
    State((hub, root, title)): State<(Arc<Hub>, String, Arc<crate::title_machine::TitleMachine>)>,
) -> Response {
    // The transcript walk is blocking file I/O (docs/kernel-rs/AGENTS.md
    // 10.3) — it does not belong on the async workers.
    let (rows, owed) = tokio::task::spawn_blocking(move || {
        let mut owed = Vec::new();
        let rows = hub.sessions(std::path::Path::new(&root), &mut |miss| {
            owed.push(miss.clone())
        });
        (rows, owed)
    })
    .await
    .unwrap_or_default();
    // schedule answers the lazy provider build and the queue lock; the rows
    // were rendered whether or not a title model exists.
    for miss in owed {
        title.schedule(miss.dir, miss.name, miss.source, miss.modified_nanos);
    }
    write_json(&rows)
}

/// Go `routeRuntime` (hub.go:622-629): an unknown id is a 404 naming the
/// kind; a known one is served by its own mux, frozen at publish the way
/// Go's `http.StripPrefix("/rt/"+ID, Server.routes())` freezes it — the
/// runtime routes stay unprefixed.
async fn route_runtime(State(state): State<RouterState>, request: Request) -> Response {
    // Go `refuseDeviceBeforeForwarding` sits in front of a pane's proxy, which
    // forwards with the host's own credential; this dispatch is that seam.
    if let Some(refusal) = crate::reach::device_refusal(&request) {
        return refusal;
    }
    let path = request.uri().path().trim_start_matches("/rt/");
    let id = path.split('/').next().unwrap_or("");
    let Some(runtime) = state.hub.runtimes().into_iter().find(|rt| rt.id == id) else {
        return not_found("runtime", id);
    };
    let router = runtime_routes(
        state.hub.clone(),
        &runtime,
        state.wire_logs.for_runtime(&runtime.id),
        state.home_dir.clone(),
        state.mcp.clone(),
        state.config_binding.clone(),
        state.config_path.clone(),
        state.credentials_path.clone(),
        state.appearance.clone(),
        state.plugins.clone(),
        state.terminals.clone(),
        state.worktrees.clone(),
        state.title.clone(),
        state.grants,
        state.workspaces.clone(),
    )
    // Go mounts the whole `Server.routes()` under `/rt/{id}`, so a pane's own
    // port reaches the model sources too; the window drives them through
    // whichever port it holds, and a 404 here is a settings page that cannot
    // add a source while a session is open.
    .merge(crate::providers::providers_routes().with_state(state.clone()))
    .merge(crate::settings_panes::settings_pane_routes().with_state(state.clone()))
    // Go registers observability + mods on the per-Server mux (routes.go:61,
    // :96): the trace export and the mods switch configure this runtime's
    // sessions, so they ride the pane beside them.
    .merge(crate::window_panes::runtime_window_routes().with_state(state.clone()));
    // Strip the runtime prefix (Go StripPrefix): "/rt/r1/events" reaches the
    // runtime mux as "/events". The bare "/rt/r1" never gets here — the
    // hub-level routes only match the trailing-slash shapes.
    // The rewrite preserves extensions, where axum keeps matched params, so a
    // runtime route names its segments instead of counting them: the map still
    // holds the dispatch's own `{id}`.
    let (mut parts, body) = request.into_parts();
    let consumed = "/rt/".len() + runtime.id.len();
    let mut rest = parts.uri.path().get(consumed..).unwrap_or("/").to_owned();
    if rest.is_empty() {
        rest.push('/');
    }
    let path_and_query = match parts.uri.query() {
        Some(query) => format!("{rest}?{query}"),
        None => rest,
    };
    parts.uri = axum::http::Uri::builder()
        .path_and_query(path_and_query)
        .build()
        .expect("a stripped path re-parses");
    // The session-state panes write this runtime's turn group, resolved the
    // same way runtime_routes resolved the mux's own (commands.rs carries it
    // as router state; the merged panes read it from the request).
    let write_side = match state
        .hub
        .turn_controller(reasonix_session::model::RuntimeId(runtime.id.clone()))
    {
        Some(ctrl) => crate::settings_panes::SessionWriteSide::Kernel(ctrl),
        None => crate::settings_panes::SessionWriteSide::Adopted,
    };
    parts.extensions.insert(write_side);
    serve_mounted(router, Request::from_parts(parts, body)).await
}

/// The approval boundary, the role table and the job panel (Go
/// `boundary.go:16-18`, `roles.go:47-51`, `jobs.go:8-11`): all three ride the
/// runtime's own mux, its config folder and its turn controller.
fn conveyor_routes(
    home: PathBuf,
    root: String,
    ctrl: Option<Arc<TurnController>>,
    appearance: Arc<crate::appearance::AppearanceRuntime>,
    credentials: PathBuf,
) -> Router {
    Router::new()
        // Each writes the user config under the machine settings' own edit lock,
        // and each reports the runtime it is mounted for: its registry decides a
        // rule, its folder the layers, its table the jobs a pane may stop.
        .merge(crate::permissions::permissions_routes(
            home,
            root.clone(),
            ctrl.clone(),
            appearance.clone(),
        ))
        .merge(crate::roles::roles_routes(root, appearance, credentials))
        .merge(crate::jobs::jobs_routes(ctrl))
}

/// The workspace file surface (Go `routes.go:111, 117-121`): the project list,
/// the explorer's read and save, its preview pair and its image route. All three
/// share one `FilesTarget` so they cannot disagree about which folder is theirs.
fn explorer_routes(target: crate::workspace_files::FilesTarget) -> Router {
    Router::new()
        .merge(crate::workspace_files::workspace_file_routes(
            target.clone(),
        ))
        .merge(crate::workspace_preview::preview_routes(target.clone()))
        .merge(crate::workspace_image::image_routes(target))
}

/// One runtime's own mux (Go `Server.routes()`' subset this build answers),
/// the handler `publish` freezes for `/rt/{id}/`: the event stream family,
/// the runtime's session list, the status snapshot, the workspace trust
/// decision, the pending queue, and the turn-command verbs. Built per dispatch
/// from the hub's runtime table — the table is the state publish froze; the
/// router is its view.
// The arguments are the live seams the pane serves; a struct would carry the
// same count one call site deeper.
#[allow(clippy::too_many_arguments)]
pub(crate) fn runtime_routes(
    hub: Arc<Hub>,
    runtime: &reasonix_session::model::RuntimeSummary,
    wire: Arc<crate::wirelog::WireLog>,
    home: PathBuf,
    mcp: Option<Arc<dyn crate::mcp_routes::McpRuntime>>,
    binding: reasonix_config::RootEnv,
    config_path: PathBuf,
    credentials: PathBuf,
    appearance: Arc<crate::appearance::AppearanceRuntime>,
    plugins: Arc<crate::plugin_store::PluginRuntime>,
    terminals: Arc<PaneTerminals>,
    worktrees: Arc<crate::workspace_prepare::Worktrees>,
    title: Arc<crate::title_machine::TitleMachine>,
    grants: crate::host_grants::HostGrants,
    workspaces: WorkspaceListContext,
) -> Router {
    let runtime_id = reasonix_session::model::RuntimeId(runtime.id.clone());
    let ctrl = hub.turn_controller(runtime_id.clone());
    let bc = hub.broadcaster(runtime_id);
    let memory = ctrl
        .as_ref()
        .and_then(|controller| controller.memory().cloned());
    // One target for the whole file surface: the same folder, the same grant
    // record, and the same list of remembered projects the pane's other routes
    // read, so the read, the save, the preview and the image cannot disagree
    // about which workspace is theirs.
    let files_target = crate::workspace_files::FilesTarget {
        home: home.clone(),
        binding: binding.clone(),
        root: runtime.root.clone(),
        ctrl: ctrl.clone(),
        grants,
        workspaces,
    };
    // The machine-facing pair rides the same folder, the same grant record and
    // the user config that names this machine's editor.
    let desktop_target = crate::workspace_desktop::DesktopTarget {
        files: files_target.clone(),
        config_path: config_path.clone(),
    };
    // The worktree surface rides the same pane state: this runtime's folder, its
    // turn group, and the lock its switch and preparations serialize on.
    let sources_target = crate::workspace_source::SourcesTarget {
        root: runtime.root.clone(),
        ctrl: ctrl.clone(),
        grants,
        binding: binding.clone(),
    };
    let switch_target = crate::workspace_switch::SwitchTarget {
        hub: hub.clone(),
        runtime: runtime.id.clone(),
        root: runtime.root.clone(),
        grants,
        binding: binding.clone(),
        workspaces: files_target.workspaces.clone(),
        worktrees: worktrees.clone(),
    };
    let prepare_target = crate::workspace_prepare::PrepareTarget {
        hub: hub.clone(),
        runtime: runtime.id.clone(),
        grants,
        binding: binding.clone(),
        workspaces: files_target.workspaces.clone(),
        worktrees: worktrees.clone(),
    };
    // The tail copy and the turn cut both write into this runtime's own folder,
    // so they serialize on the same pane lock the preparations take.
    let fork_target = crate::commands::ForkTarget {
        ctrl: ctrl.clone(),
        worktrees,
        runtime: runtime.id.clone(),
    };
    // The git surface rides the same controller as the file surface, so a `repo=`
    // name resolves against the one discovery this runtime's session made, and the
    // trust record a push reads lives under the home this runtime was bound to.
    let git_target = crate::workspace_git::GitTarget {
        root: runtime.root.clone(),
        home: home.clone(),
        ctrl: ctrl.clone(),
    };
    let mcp_target = crate::mcp_routes::McpRouteState::new(
        mcp,
        PathBuf::from(&runtime.root),
        binding.clone(),
        home.clone(),
        files_target.workspaces.clone(),
    );
    crate::eventstream::events_routes(bc.clone(), ctrl.clone())
        .merge(sessions_routes(
            hub.clone(),
            runtime.root.clone(),
            title,
            ctrl.clone(),
        ))
        .merge(crate::hook_routes::hook_routes(
            home.clone(),
            runtime.root.clone(),
        ))
        .merge(crate::trust_routes::trust_routes(
            home.clone(),
            runtime.root.clone(),
        ))
        .merge(crate::workspace_roots::roots_routes(
            home.clone(),
            runtime.root.clone(),
            ctrl.clone(),
        ))
        // The schedules board (Go schedules.go:13-24 on the runtime mux): the
        // store, the grants, and the user config are read fresh per request,
        // as Go's OpenUserStore does.
        .merge(crate::schedule_routes::schedule_routes(
            &hub,
            &runtime.root,
            home.clone(),
            config_path.clone(),
            binding.clone(),
            grants,
        ))
        // The approval boundary, the role table and the job panel: one conveyor
        // batch, all three runtime-scoped (`conveyor_routes` says which Go mux).
        .merge(conveyor_routes(
            home.clone(),
            runtime.root.clone(),
            ctrl.clone(),
            appearance.clone(),
            credentials,
        ))
        .merge(controller_routes(
            ctrl.clone(),
            bc.clone(),
            config_path.clone(),
            appearance,
            plugins,
        ))
        // The workspace file surface: each route reads this runtime's own folder,
        // so a pane's prefix never decides another runtime's files.
        .merge(explorer_routes(files_target))
        .merge(crate::memory::memory_routes(
            memory,
            config_path.clone(),
            ctrl.clone(),
        ))
        .merge(crate::commands::fork_routes(fork_target))
        .merge(crate::readmodels::readmodel_routes(
            ctrl.clone(),
            bc.clone(),
            // The binding and path resolved together by the hub: `save_to_in`
            // reads the write's scope from the binding, so a path from another
            // profile would silently switch the save to project-delta semantics.
            config_path,
            binding.clone(),
        ))
        .merge(crate::display_currency::display_currency_routes(
            ctrl.clone(),
            binding.clone(),
        ))
        .merge(crate::wirelog::trajectory_routes(
            wire.clone(),
            ctrl.clone(),
        ))
        .merge(crate::wirelog::surface_routes(wire, ctrl))
        .merge(crate::skill_routes::skill_routes(
            home.clone(),
            runtime.root.clone(),
            binding.clone(),
        ))
        .merge(crate::mcp_routes::mcp_routes(mcp_target))
        // The terminals family rides the pane mux (Go `routes.go:26
        // registerWorkbenchRoutes`), not the hub mux; its shells start in this
        // runtime's workspace folder.
        .merge(crate::terminals::terminals_routes(
            crate::terminals::TerminalPane::new(
                terminals,
                runtime.id.clone(),
                runtime.root.clone(),
            ),
        ))
        // The worktree surface (routes.go:112-115 plus commit.go:25): the branch
        // list isolation reads, the switch, and the preparation trio. All five
        // ride this runtime's own mux, so a pane repoints the folder it opened on.
        .merge(crate::workspace_source::sources_routes(sources_target))
        .merge(crate::workspace_switch::switch_routes(switch_target))
        .merge(crate::workspace_prepare::prepare_routes(prepare_target))
        // The workspace git surface (commit.go:15-30): the working tree's
        // difference, one path's diff, the branch list, the one-line identity, the
        // two commit-detail reads, and the seven write and listing routes bundle 1
        // mounts.
        .merge(crate::workspace_git::git_routes(git_target))
        // The editor and document opens (routes.go:122-123), both gated on the
        // window's own desktop surface by `GRANT_ROUTES`.
        .merge(crate::workspace_desktop::desktop_routes(desktop_target))
}

/// The pane families whose only input is this runtime's controller, one `.merge`
/// each: `runtime_routes` stays a table of the seams that need more state than the
/// controller, and a mount that needs only it lands here.
fn controller_routes(
    ctrl: Option<Arc<TurnController>>,
    bc: Option<Arc<dyn BroadcasterHandle>>,
    config_path: PathBuf,
    appearance: Arc<crate::appearance::AppearanceRuntime>,
    plugins: Arc<crate::plugin_store::PluginRuntime>,
) -> Router {
    // The panel's two spool verbs (Go peers.go:29-30), reading the directory
    // this runtime's open bound and started.
    crate::peers::peers_routes(ctrl.clone())
        .merge(crate::processes::running_work_routes(ctrl.clone()))
        .merge(crate::commands::command_routes(crate::commands::SubmitTarget {
            ctrl: ctrl.clone(),
            appearance,
            plugins,
        }))
        .merge(crate::tool_calls::tool_call_routes(ctrl.clone()))
        .merge(crate::history::history_routes(ctrl.clone()))
        .merge(crate::balance::balance_routes(ctrl.clone()))
        .merge(crate::inbox::inbox_routes(ctrl.clone()))
        .merge(crate::status::status_routes(ctrl.clone(), bc, config_path))
        // The browser family rides the same pane mux (Go `browser_close.go:34-37`);
        // its tabs are the runtime's, not a second browser per face.
        .merge(crate::browser::browser_routes(ctrl))
}

/// Go `s.sessions` (sessions_list.go): the runtime's own workspace names
/// the transcript directory, unlike the hub-level tree route.
fn sessions_routes(
    hub: Arc<Hub>,
    root: String,
    title: Arc<crate::title_machine::TitleMachine>,
    ctrl: Option<Arc<TurnController>>,
) -> Router {
    Router::new()
        .route(
            "/sessions",
            get(runtime_sessions).fallback(method_not_allowed_response),
        )
        .with_state((hub.clone(), root, title))
        .merge(session_viewed_routes(ctrl.clone()))
        // Go `deleteSession` (`routes.go:128`): the name is joined to this
        // runtime's own session directory, so it rides the controller beside the
        // listing it was taken from while the erase is the hub's `/tree` seam.
        .merge(crate::session_flags::delete_session_routes(
            crate::session_flags::DeleteTarget { hub, ctrl },
        ))
}

/// Go `registerSessionViewedRoutes` (`session_viewed.go:7`): the mark needs the
/// open controller alone, so it rides its own state rather than the listing's.
fn session_viewed_routes(ctrl: Option<Arc<TurnController>>) -> Router {
    Router::new()
        .route(
            "/sessions/viewed",
            post(runtime_session_viewed).fallback(method_not_allowed_response),
        )
        .with_state(ctrl)
}

/// Go `sessionViewed` (`session_viewed.go:12-19`): the mark is cleared on the
/// transcript this runtime has open — the controller names it, so no body is
/// read. A write failure keeps Go's plain-text 500; an empty path is the
/// seam's own no-op, answered 204 like every success.
async fn runtime_session_viewed(State(ctrl): State<Option<Arc<TurnController>>>) -> Response {
    let Some(ctrl) = ctrl else {
        return crate::refuse::http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "runtime state is not part of this build",
        );
    };
    let path = ctrl.session_path();
    // The sidecar read and rename are blocking file I/O (docs/kernel-rs
    // AGENTS.md 10.3).
    let outcome = tokio::task::spawn_blocking(move || {
        reasonix_state::sessionstore::session_unread::mark_session_viewed(
            std::path::Path::new(&path),
            reasonix_state::sessionstore::eventlog::record::CreatedAt::now(),
        )
    })
    .await
    .unwrap_or_else(|err| std::panic::resume_unwind(err.into_panic()));
    match outcome {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => {
            crate::refuse::http_error(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string())
        }
    }
}

/// Serves `request` through a runtime's mounted router (Go: rt.handler or
/// routeDefault's `local.Server.routes().ServeHTTP(w, r)`). The nested
/// router is bare — every hub-level middleware has already run — and its
/// error type is infallible.
pub(crate) async fn serve_mounted(router: Router, request: Request) -> Response {
    use tower::Service as _Service;
    let mut svc: Router = router;
    std::future::poll_fn(|cx| _Service::<Request>::poll_ready(&mut svc, cx))
        .await
        .unwrap_or_else(|e| match e {});
    match _Service::<Request>::call(&mut svc, request).await {
        Ok(response) => response,
        Err(e) => match e {},
    }
}

/// Go `routeDefault` (hub.go:635-667): serves the first local runtime
/// unprefixed for a browser opened straight at the port or an older
/// frontend. The page branch is only reachable with no runtime open: GET /
/// with a page while authenticated serves the shell — only past the gate,
/// since "/" is public in token mode so a bare shell can bootstrap.
async fn route_default(State(state): State<RouterState>, request: Request) -> Response {
    if let Some(runtime) = state.hub.runtimes().into_iter().next() {
        // Go's routeDefault serves `Server.routes()` (hub.go:635-667), whose
        // registrations include the trace-export and mods panes
        // (routes.go:61, :96) — a browser opened straight at the port
        // addresses them unprefixed like every pane of that mux.
        let router = runtime_routes(
            state.hub.clone(),
            &runtime,
            state.wire_logs.for_runtime(&runtime.id),
            state.home_dir.clone(),
            state.mcp.clone(),
            state.config_binding.clone(),
            state.config_path.clone(),
            state.credentials_path.clone(),
            state.appearance.clone(),
            state.plugins.clone(),
            state.terminals.clone(),
            state.worktrees.clone(),
            state.title.clone(),
            state.grants,
            state.workspaces.clone(),
        )
        .merge(crate::window_panes::runtime_window_routes().with_state(state.clone()));
        return serve_mounted(router, request).await;
    }
    let page = (request.method() == Method::GET
        && request.uri().path() == "/"
        && state.auth.authenticated(request.headers()))
    .then_some(())
    .and(state.page.clone());
    if let Some(page) = page {
        // Blocking read off the async workers (docs/kernel-rs/AGENTS.md 10.3).
        let bytes = tokio::task::spawn_blocking(move || std::fs::read(page.join("index.html")))
            .await
            .unwrap_or_else(|_| Err(std::io::Error::other("page read task ended")));
        return match bytes {
            Ok(bytes) => {
                let mut response = Response::new(Body::from(bytes::Bytes::from(bytes)));
                *response.status_mut() = StatusCode::OK;
                response.headers_mut().insert(
                    CONTENT_TYPE,
                    HeaderValue::from_static("text/html; charset=utf-8"),
                );
                response
            }
            Err(_) => crate::refuse::http_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
            ),
        };
    }
    no_runtime_open()
}

fn no_runtime_open() -> Response {
    refuse_response(
        StatusCode::SERVICE_UNAVAILABLE,
        &Reason::new(NO_RUNTIME_OPEN, "no runtime is open"),
    )
}

// ---------------------------------------------------------------------------
// watchTreeWrites (hub_sync.go).
// ---------------------------------------------------------------------------

/// Go `treeWrite` (hub_sync.go:71-90): whether a path mutates the workspace
/// tree. `/tree/...` except the export, the runtimes family, and the
/// session-path-changing routes of a runtime, prefixed or not.
pub fn tree_write(path: &str) -> bool {
    if path == "/tree/sessions/export" {
        return false;
    }
    if path.starts_with("/tree/") || path == "/runtimes" || path.starts_with("/runtimes/") {
        return true;
    }
    let path = match path.strip_prefix("/rt/") {
        Some(tail) => match tail.split_once('/') {
            Some((_id, rest)) => format!("/{rest}"),
            None => return false,
        },
        None => path.to_owned(),
    };
    matches!(
        path.as_str(),
        "/new" | "/resume" | "/fork" | "/rewind" | "/summarize" | "/delete-session" | "/workspace"
    )
}

/// Go `watchTreeWrites`: after a 2xx to a tree write, the hub's tree changed
/// and the list is read again.
async fn watch_tree_writes_middleware(
    State(state): State<RouterState>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    if method == Method::GET || method == Method::HEAD || !tree_write(&path) {
        return next.run(request).await;
    }
    let response = next.run(request).await;
    if response.status().is_success() {
        // Go counts a response that never wrote a header as 200; axum always
        // has a status, so the 2xx check alone matches.
        if let Some(on_tree_changed) = state.on_tree_changed.as_ref() {
            on_tree_changed();
        }
    }
    response
}

// ---------------------------------------------------------------------------
// OPT-003: the panic catch (net/http recovers handler panics per request;
// axum needs a layer for the same guarantee). ~The plan's ten lines grew a
// little because a panic mid-await must be caught at each poll.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct CatchPanicLayer;

impl<S> Layer<S> for CatchPanicLayer {
    type Service = CatchPanicService<S>;
    fn layer(&self, inner: S) -> Self::Service {
        CatchPanicService { inner }
    }
}

#[derive(Clone)]
struct CatchPanicService<S> {
    inner: S,
}

impl<S> Service<Request<Body>> for CatchPanicService<S>
where
    S: Service<Request<Body>, Response = Response, Error = std::convert::Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
{
    type Response = Response;
    type Error = std::convert::Infallible;
    type Future =
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<Response, Self::Error>> + Send>>;

    fn poll_ready(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Result<(), Self::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, request: Request<Body>) -> Self::Future {
        let fut = self.inner.call(request);
        Box::pin(async move {
            let mut fut = Box::pin(fut);
            std::future::poll_fn(|cx| {
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    fut.as_mut().poll(cx)
                })) {
                    Ok(poll) => poll,
                    Err(panic) => std::task::Poll::Ready(Ok(panic_response(panic))),
                }
            })
            .await
        })
    }
}

fn panic_response(panic: Box<dyn std::any::Any + Send>) -> Response {
    let message = panic
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".to_owned());
    tracing::error!(panic = %message, "serve: handler panicked");
    crate::refuse::http_error(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
}

#[cfg(test)]
#[path = "router_tests.rs"]
mod tests;
