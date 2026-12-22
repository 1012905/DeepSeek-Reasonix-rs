//! The six window/desktop config panes against the production router: the
//! tray and notification switches the hub host mux carries, the trace-export,
//! mods and surface-slot panes the runtime mux carries, and the web-access
//! pane the machine-settings mux carries. Each pane's write is pinned by what
//! lands on disk — the config bytes — and each family's reachability is
//! pinned by the faces the mux topology hands it. Each test names the Go line
//! it ports.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_agent::sink::Sink;
use reasonix_config::Config;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::refuse::{
    BAD_BODY, LOCAL_RUNTIME_REQUIRED, METHOD_NOT_ALLOWED, MISSING_FIELD, MODS_EDITING_DISABLED,
    MODS_INVALID_BUDGET, MODS_WITHHELD, OBSERVABILITY_EDITING_DISABLED,
    OBSERVABILITY_ENDPOINT_CREDENTIALS, OBSERVABILITY_ENDPOINT_INVALID,
    OBSERVABILITY_HEADER_ENV_INVALID, OBSERVABILITY_HEADER_INVALID, SURFACE_TOO_MANY_SLOTS,
    WEB_ACCESS_BAD_SEARXNG_URL, WEB_ACCESS_EDITING_DISABLED, WEB_ACCESS_UNKNOWN_BACKEND,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::OpenRuntimeRequest;
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "tkn";

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create window-pane test temp dir")
}

/// A profile whose roots are the temp dir, so a write lands where the test can
/// read it back instead of in the developer's real user config.
fn binding(home: &Path) -> RootEnv {
    let mut vars = BTreeMap::new();
    #[cfg(windows)]
    {
        vars.insert(
            "USERPROFILE".to_owned(),
            home.to_string_lossy().into_owned(),
        );
        vars.insert(
            "APPDATA".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "LOCALAPPDATA".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    #[cfg(not(windows))]
    {
        vars.insert("HOME".to_owned(), home.to_string_lossy().into_owned());
        vars.insert(
            "XDG_CONFIG_HOME".to_owned(),
            home.join("config").to_string_lossy().into_owned(),
        );
        vars.insert(
            "XDG_CACHE_HOME".to_owned(),
            home.join("cache").to_string_lossy().into_owned(),
        );
    }
    RootEnv {
        env: DirEnv::with_vars(vars, home.to_path_buf()),
        stated_home: PathBuf::new(),
        configured: Vec::new(),
    }
}

struct Surface {
    app: Router,
    config: PathBuf,
    _scratch: TempDir,
}

/// `seed` is the file's bytes before the route touches it; an empty seed leaves
/// no section, which is the default every pane reads.
fn surface(name: &str, seed: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(&config, seed).expect("seed the config");
    let app = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: scratch.path().join("state"),
        })),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config.clone()),
            grants,
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        config,
        _scratch: scratch,
    }
}

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct RuntimePaneKit;

impl RuntimeKitFactory for RuntimePaneKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(Broadcaster::new()) as Arc<dyn BroadcasterHandle>,
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

/// The runtime-mux panes answer only while a runtime is open — Go's per-Server
/// mux is the state `publish` froze, so a face test opens the real one.
fn runtime_surface(name: &str, seed: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(&config, seed).expect("seed the config");
    let workspace = scratch.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().to_path_buf(),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: root.clone(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(RuntimePaneKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root,
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opens");
    let app = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config.clone()),
            grants,
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        config,
        _scratch: scratch,
    }
}

fn written(path: &Path) -> String {
    std::fs::read_to_string(path).expect("config reads")
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

// ---------------------------------------------------------------------------
// /tray/prefs (Go tray.go:100-176, hub.go:573)
// ---------------------------------------------------------------------------

/// Go `trayPrefs`/`applyTrayPrefs`: the read answers the file's icon word with
/// `live` false — this build owns no tray host — and the write lands the
/// coercion `icon && close` in the file the next launch reads.
#[tokio::test]
async fn the_tray_pane_round_trips_the_icon_and_the_backgrounding() {
    let host = surface("tray-roundtrip", "", HostGrants::NONE);
    let (status, json) = call(&host.app, Method::GET, "/tray/prefs", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    // The file's default asks for an icon (`tray.go:104` reads TrayIcon) and
    // the close verb defaults to backgrounding; `live` is the half only a
    // running shell can state.
    assert_eq!(json["icon"], true);
    assert_eq!(json["live"], false);
    assert_eq!(json["closeToTray"], true);

    let (status, json) = call(
        &host.app,
        Method::PUT,
        "/tray/prefs",
        r#"{"icon":true,"closeToTray":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["icon"], true);
    assert_eq!(json["closeToTray"], true);
    let reloaded = Config::load_for_edit(&host.config);
    assert_eq!(reloaded.desktop_tray(), "auto");
    assert_eq!(reloaded.desktop_close_behavior(), "background");
    assert!(
        written(&host.config).contains("close_behavior = \"background\""),
        "the tray write did not reach the file: {}",
        written(&host.config)
    );

    // No icon, no backgrounding (tray.go:131-134): the request's half does not
    // survive the icon it rides on.
    let (status, json) = call(
        &host.app,
        Method::PUT,
        "/tray/prefs",
        r#"{"icon":false,"closeToTray":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["icon"], false);
    assert_eq!(json["closeToTray"], false);
    let reloaded = Config::load_for_edit(&host.config);
    assert_eq!(reloaded.desktop_tray(), "off");
    assert_eq!(reloaded.desktop_close_behavior(), "quit");
}

/// Go registers the pair on the hub host mux only (hub.go:573-574): a networked
/// kernel never fires notifications on its own machine, and the machine mux
/// carries no twin — its cold-start fallback answers instead.
#[tokio::test]
async fn the_tray_and_notification_switches_answer_the_hub_face_only() {
    let host = surface("tray-faces", "", HostGrants::NONE);
    for path in ["/tray/prefs", "/notifications"] {
        let (status, json) = call(&host.app, Method::GET, path, "").await;
        assert_eq!(status, StatusCode::OK, "{path} is mounted: {json}");
    }
    for path in ["/host/settings/tray/prefs", "/host/settings/notifications"] {
        let (status, json) = call(&host.app, Method::GET, path, "").await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{path} is no machine-settings family: {json}"
        );
        assert_eq!(json["code"], LOCAL_RUNTIME_REQUIRED, "{path}");
    }
}

/// The route answers a verb Go never registered with the typed 405.
#[tokio::test]
async fn the_tray_pane_refuses_a_verb_it_never_mounted() {
    let host = surface("tray-method", "", HostGrants::NONE);
    for verb in [Method::DELETE, Method::POST] {
        let (status, json) = call(&host.app, verb, "/tray/prefs", "").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED);
    }
}

// ---------------------------------------------------------------------------
// /notifications (Go notifications.go:46-118, hub.go:574)
// ---------------------------------------------------------------------------

/// Go `saveNotifyPrefs`: the body is the whole section, and a page written
/// before phone notifications existed keeps the file's phone table
/// (`notifications.go:96-111`) — an omitted phone is not a read as all-off.
#[tokio::test]
async fn the_notifications_pane_replaces_the_section_and_keeps_the_phone() {
    let host = surface(
        "notify-roundtrip",
        "[notifications.phone]\nenabled = true\ninput = true\n",
        HostGrants::NONE,
    );
    let (status, json) = call(&host.app, Method::GET, "/notifications", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["phone"]["enabled"], true);
    assert_eq!(json["phone"]["input"], true);

    let (status, json) = call(
        &host.app,
        Method::PUT,
        "/notifications",
        r#"{"enabled":true,"turnDone":false,"phone":{"enabled":true,"approval":true}}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], true);
    assert_eq!(json["turnDone"], false);
    assert_eq!(json["phone"]["approval"], true);
    let reloaded = Config::load_for_edit(&host.config);
    assert!(reloaded.notifications.enabled);
    assert!(!reloaded.notifications.turn_done);
    assert!(reloaded.notifications.phone.enabled);
    assert!(reloaded.notifications.phone.approval);

    // The next save names no phone: the file's table stands.
    let (status, json) = call(
        &host.app,
        Method::PUT,
        "/notifications",
        r#"{"enabled":false,"turnDone":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["phone"]["approval"], true,
        "the phone table stands: {json}"
    );
    let file = written(&host.config);
    assert!(file.contains("[notifications.phone]"), "{file}");
    let reloaded = Config::load_for_edit(&host.config);
    assert!(!reloaded.notifications.enabled);
    assert!(reloaded.notifications.phone.approval);
}

/// Go's `missingField(w, "enabled")` (notifications.go:104): a body that does
/// not decode is a missing field, not a bad-body sentence.
#[tokio::test]
async fn a_notifications_body_that_does_not_decode_answers_the_missing_field() {
    let host = surface("notify-decode", "", HostGrants::NONE);
    let (status, json) = call(&host.app, Method::PUT, "/notifications", "not json").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], MISSING_FIELD);
    assert_eq!(json["params"]["field"], "enabled");
}

// ---------------------------------------------------------------------------
// /observability (Go observability.go, routes.go:61)
// ---------------------------------------------------------------------------

/// Go `observabilitySettings`/`saveObservabilitySettings`: the read answers the
/// file's table and the file; the write is a patch, and each accepted field
/// lands in `[observability.otlp]`.
#[tokio::test]
async fn the_observability_pane_round_trips_the_otlp_table() {
    let host = runtime_surface("otlp-roundtrip", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(&host.app, Method::GET, "/rt/r1/observability", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false);
    assert_eq!(json["endpoint"], "");
    assert_eq!(json["headerEnvSet"], false);
    assert_eq!(json["applies"], "next_session");
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/rt/r1/observability",
        r#"{"enabled":true,"endpoint":"https://collector.example","headerName":"x-auth","headerEnv":"OTEL_EXPORT_KEY","serviceName":"reasonix"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], true);
    assert_eq!(json["endpoint"], "https://collector.example");
    let reloaded = Config::load_for_edit(&host.config);
    let otlp = &reloaded.observability.otlp;
    assert!(otlp.enabled);
    assert_eq!(otlp.endpoint, "https://collector.example");
    assert_eq!(otlp.header_name, "x-auth");
    assert_eq!(otlp.header_env, "OTEL_EXPORT_KEY");
    assert_eq!(otlp.service_name, "reasonix");
    let file = written(&host.config);
    assert!(file.contains("[observability.otlp]"), "{file}");
    assert!(
        file.contains("endpoint = \"https://collector.example\""),
        "{file}"
    );

    // The patch: an absent field stays as the file has it.
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/rt/r1/observability",
        r#"{"serviceName":"other"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["endpoint"], "https://collector.example");
    assert_eq!(json["serviceName"], "other");
}

/// `headerEnvSet` is the process variable the file names
/// (`observability.go` reads `ResolveCredentialForRoot`): presence, never the
/// value, and an unset name reads false.
#[tokio::test]
async fn the_header_env_set_answers_the_process_variable_presence() {
    const SLOT: &str = "REASONIX_OTEL_WINDOW_PANES_TEST_KEY";
    let host = runtime_surface("otlp-header-env", "", HostGrants::NONE);
    let (status, json) = call(&host.app, Method::GET, "/rt/r1/observability", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["headerEnvSet"], false);

    // SAFETY: a uniquely named variable no other test in this process reads.
    unsafe { std::env::set_var(SLOT, "value") };
    let host = runtime_surface(
        "otlp-header-env-set",
        &format!("[observability.otlp]\nheader_env = \"{SLOT}\"\n"),
        HostGrants::NONE,
    );
    let (status, json) = call(&host.app, Method::GET, "/rt/r1/observability", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["headerEnvSet"], true);
}

/// `UpdateUserOTLP` judges the patch against a scratch copy first
/// (`observability_edit.go:9-14`): a value the export could not use saves
/// nothing and answers the file's table with the typed code
/// (`observability.go:44-55`).
#[tokio::test]
async fn an_observability_save_that_cannot_be_judged_writes_nothing() {
    let host = runtime_surface("otlp-refusals", "", HostGrants::NONE.allow_provider_edit());
    let before = written(&host.config);
    let cases = [
        (
            r#"{"endpoint":"ftp://collector.example"}"#,
            OBSERVABILITY_ENDPOINT_INVALID,
        ),
        (
            r#"{"endpoint":"https://user@collector.example"}"#,
            OBSERVABILITY_ENDPOINT_CREDENTIALS,
        ),
        (r#"{"headerName":"bad name"}"#, OBSERVABILITY_HEADER_INVALID),
        (r#"{"headerEnv":"HOME"}"#, OBSERVABILITY_HEADER_ENV_INVALID),
    ];
    for (body, code) in cases {
        let (status, json) = call(&host.app, Method::POST, "/observability", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], code, "{body}: {json}");
        assert_eq!(written(&host.config), before, "{body} wrote the file");
    }
}

/// The panes the runtime mux owns answer the three faces that mux serves
/// (routes.go:61, :96): the `/rt/{id}` prefix, the bare face routeDefault
/// serves (hub.go:635-667), and `/host/settings` through the machine mux's
/// runtime-routes merge (hub_settings.go:55-70).
#[tokio::test]
async fn the_observability_and_mods_panes_answer_the_three_runtime_faces() {
    let host = runtime_surface("pane-faces", "", HostGrants::NONE);
    for path in [
        "/rt/r1/observability",
        "/observability",
        "/host/settings/observability",
        "/rt/r1/mods/settings",
        "/mods/settings",
        "/host/settings/mods/settings",
    ] {
        let (status, json) = call(&host.app, Method::GET, path, "").await;
        assert_eq!(status, StatusCode::OK, "{path} answers: {json}");
    }
}

/// A client the host granted nothing holds none of the window's grant
/// (observability.go:26, mods.go:38, web_access_settings.go:26), on every face
/// the grant middleware strips to.
#[tokio::test]
async fn a_client_without_the_grant_cannot_save_the_three_post_panes() {
    let host = surface("pane-grants", "", HostGrants::NONE);
    let before = written(&host.config);
    let cases = [
        ("/observability", OBSERVABILITY_EDITING_DISABLED),
        ("/rt/r1/observability", OBSERVABILITY_EDITING_DISABLED),
        (
            "/host/settings/observability",
            OBSERVABILITY_EDITING_DISABLED,
        ),
        ("/mods/settings", MODS_EDITING_DISABLED),
        ("/host/settings/mods/settings", MODS_EDITING_DISABLED),
        ("/web-access-settings", WEB_ACCESS_EDITING_DISABLED),
        (
            "/host/settings/web-access-settings",
            WEB_ACCESS_EDITING_DISABLED,
        ),
    ];
    for (path, code) in cases {
        let (status, json) = call(&host.app, Method::POST, path, r#"{"enabled":true}"#).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {json}");
        assert_eq!(json["code"], code, "{path}: {json}");
        assert_eq!(written(&host.config), before, "{path} wrote the file");
    }
}

// ---------------------------------------------------------------------------
// /mods/settings (Go mods.go + control/mods.go:99-131, routes.go:96)
// ---------------------------------------------------------------------------

/// The switch this build withholds: no mods runner exists, so `available` is
/// false, a request to turn it on is refused (`mods.go:70-73`), and the budget
/// still lands — the ceiling is judged on save (`mods.go:64-67`).
#[tokio::test]
async fn the_mods_pane_reports_a_switch_that_cannot_be_turned_on_yet() {
    let host = runtime_surface("mods-withheld", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(&host.app, Method::GET, "/rt/r1/mods/settings", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["available"], false);
    assert_eq!(json["applies"], "next_session");
    assert_eq!(json["hook_budget_ms"], 0);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/mods/settings",
        r#"{"enabled":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], MODS_WITHHELD);
    assert_eq!(written(&host.config), "", "the refused save wrote the file");

    for body in [r#"{"hook_budget_ms":-1}"#, r#"{"hook_budget_ms":55001}"#] {
        let (status, json) = call(&host.app, Method::POST, "/mods/settings", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], MODS_INVALID_BUDGET, "{body}: {json}");
    }

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/mods/settings",
        r#"{"enabled":false,"hook_budget_ms":2500}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false);
    assert_eq!(json["hook_budget_ms"], 2500);
    let reloaded = Config::load_for_edit(&host.config);
    assert!(!reloaded.mods.enabled);
    assert_eq!(reloaded.mods.hook_budget_ms, 2500);
    assert!(written(&host.config).contains("hook_budget_ms = 2500"));
}

/// A hand-edited negative reads as the default (`mods.go:88`), and an empty
/// patch names no field, which is Go's 400 (`mods.go:57-59`).
#[tokio::test]
async fn a_negative_budget_reads_as_the_default_and_an_empty_patch_is_a_bad_body() {
    let host = runtime_surface(
        "mods-negative",
        "[mods]\nhook_budget_ms = -4\n",
        HostGrants::NONE,
    );
    let (status, json) = call(&host.app, Method::GET, "/rt/r1/mods/settings", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["hook_budget_ms"], 0);

    let editor = runtime_surface(
        "mods-empty-patch",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&editor.app, Method::POST, "/mods/settings", "{}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);
}

// ---------------------------------------------------------------------------
// /web-access-settings (Go web_access_settings.go, hub_settings.go:17)
// ---------------------------------------------------------------------------

/// Go `webAccessSettings`/`saveWebAccessSettings`: the lists are normalized
/// whole (trimmed, deduped, unknown refused) before anything is written, and
/// the answer renders what the file now holds.
#[tokio::test]
async fn the_web_access_pane_round_trips_the_lists_and_the_address() {
    let host = surface(
        "web-access-roundtrip",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &host.app,
        Method::GET,
        "/host/settings/web-access-settings",
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["search_backends"], serde_json::json!([]));
    assert_eq!(
        json["known_search_backends"],
        serde_json::json!(["searxng", "deepseek_api"])
    );
    assert_eq!(
        json["known_fetch_backends"],
        serde_json::json!(["local", "deepseek_api"])
    );
    assert_eq!(json["paid_backends"], serde_json::json!(["deepseek_api"]));
    assert_eq!(json["deepseek_api_ready"], false);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/host/settings/web-access-settings",
        r#"{"search_backends":[" searxng ","searxng","deepseek_api"],"search_paid_allowed":["deepseek_api"],"fetch_backends":["local"],"fetch_paid_allowed":[],"video_url_passthrough":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["search_backends"],
        serde_json::json!(["searxng", "deepseek_api"])
    );
    assert_eq!(json["fetch_paid_allowed"], serde_json::json!([]));
    assert_eq!(json["video_url_passthrough"], true);
    let reloaded = Config::load_for_edit(&host.config);
    assert_eq!(
        reloaded.tools.web_search_backends,
        vec!["searxng", "deepseek_api"]
    );
    assert!(reloaded.tools.video_url_passthrough);

    // The address rides the same patch; an empty list is a value, not a nil.
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/host/settings/web-access-settings",
        r#"{"searxng_url":"https://searx.example/search"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["searxng_url"], "https://searx.example/search");
    let reloaded = Config::load_for_edit(&host.config);
    assert_eq!(reloaded.tools.searxng_url, "https://searx.example/search");
    assert!(
        reloaded.tools.video_url_passthrough,
        "an absent field stands"
    );
    assert!(
        written(&host.config).contains("searxng_url = \"https://searx.example/search\""),
        "{}",
        written(&host.config)
    );
}

/// `saveWebAccessSettings` normalizes the four lists first, then the address
/// (`web_access_settings.go:66-72`): the first failure wins and the file stands.
#[tokio::test]
async fn a_web_access_save_that_names_a_backend_nobody_knows_writes_nothing() {
    let host = surface(
        "web-access-refusals",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);
    let cases = [
        (
            r#"{"search_backends":["nope"]}"#,
            WEB_ACCESS_UNKNOWN_BACKEND,
            "nope",
        ),
        (
            r#"{"search_paid_allowed":["searxng"]}"#,
            WEB_ACCESS_UNKNOWN_BACKEND,
            "searxng",
        ),
        (
            r#"{"fetch_backends":["searxng"]}"#,
            WEB_ACCESS_UNKNOWN_BACKEND,
            "searxng",
        ),
        (
            r#"{"searxng_url":"http://user@host"}"#,
            WEB_ACCESS_BAD_SEARXNG_URL,
            "",
        ),
    ];
    for (body, code, backend) in cases {
        let (status, json) = call(
            &host.app,
            Method::POST,
            "/host/settings/web-access-settings",
            body,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], code, "{body}: {json}");
        if !backend.is_empty() {
            assert_eq!(json["params"]["backend"], backend, "{body}: {json}");
        }
        assert_eq!(written(&host.config), before, "{body} wrote the file");
    }

    let (status, json) = call(&host.app, Method::POST, "/web-access-settings", "{}").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);
}

/// The pane rides the machine-settings mux (hub_settings.go:17), whose
/// no-session families answer on a cold start — the fallback never covers a
/// mounted route.
#[tokio::test]
async fn the_web_access_pane_answers_the_machine_face_on_a_cold_start() {
    let host = surface(
        "web-access-cold",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &host.app,
        Method::GET,
        "/host/settings/web-access-settings",
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
    let (status, _) = call(
        &host.app,
        Method::POST,
        "/host/settings/web-access-settings",
        "{}",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

// ---------------------------------------------------------------------------
// the reach rows
// ---------------------------------------------------------------------------

/// Go names the tray and notification switches in neither reach table's
/// window-only list — they are host-block families, so no row exists for them.
#[test]
fn the_tray_and_notification_reads_are_in_no_reach_table() {
    for (method, path) in [
        (Method::GET, "/tray/prefs"),
        (Method::PUT, "/tray/prefs"),
        (Method::GET, "/notifications"),
        (Method::PUT, "/notifications"),
    ] {
        assert!(
            !reasonix_serve::reach::host_only_route(&method, path),
            "{method} {path} is not a host-only family"
        );
    }
}

// ---------------------------------------------------------------------------
// /surfaces (Go surfaces.go:21-78, the runtime mux)
// ---------------------------------------------------------------------------

/// Go `surfaceSlots`/`assignSurfaceSlot`: placements are keyed by surface, an
/// empty slot is a take-back rather than a missing one, and the same file
/// answers through the runtime prefix and unprefixed alike.
#[tokio::test]
async fn the_surface_slots_pane_round_trips_placements_and_removals() {
    let host = runtime_surface("surfaces-roundtrip", "", HostGrants::NONE);
    let (status, json) = call(&host.app, Method::GET, "/rt/r1/surfaces", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["slots"], serde_json::json!({}));

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/surfaces",
        r#"{"surface":"opengo:quota","slot":"composer-trailing"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(
        written(&host.config).contains("composer-trailing"),
        "{}",
        written(&host.config)
    );

    let (status, json) = call(&host.app, Method::GET, "/rt/r1/surfaces", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["slots"]["opengo:quota"], "composer-trailing");

    // An empty slot removes the entry so the extension's own suggestion
    // applies again (`surfaces.go:56-59`).
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/rt/r1/surfaces",
        r#"{"surface":"opengo:quota","slot":"  "}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(
        Config::load_for_edit(&host.config)
            .desktop
            .surface_slots
            .is_empty()
    );
}

/// Go `assignSurfaceSlot` refuses before touching the file: a body that is not
/// JSON is the bad-body shape, a name that is blank, absent, or over the cap
/// names `surface`, and the pair is POST-only.
#[tokio::test]
async fn the_surface_slot_pane_refuses_a_nameless_write_and_leaves_the_file() {
    let host = runtime_surface("surfaces-refusals", "", HostGrants::NONE);
    let before = written(&host.config);
    let long_surface = "s".repeat(129);
    let long_slot = "x".repeat(65);
    let bodies = [
        r#"{"slot":"x"}"#.to_owned(),
        r#"{"surface":"   ","slot":"x"}"#.to_owned(),
        format!(r#"{{"surface":"{long_surface}","slot":"x"}}"#),
        format!(r#"{{"surface":"a:b","slot":"{long_slot}"}}"#),
    ];
    for body in &bodies {
        let (status, json) = call(&host.app, Method::POST, "/rt/r1/surfaces", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {json}");
        assert_eq!(json["code"], MISSING_FIELD, "{body}: {json}");
        assert_eq!(json["params"]["field"], "surface", "{body}: {json}");
    }
    let (status, json) = call(&host.app, Method::POST, "/rt/r1/surfaces", "not json").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);
    let (status, json) = call(&host.app, Method::DELETE, "/rt/r1/surfaces", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED);
    assert_eq!(
        written(&host.config),
        before,
        "a refused write touched the file"
    );
}

/// Go `maxSurfaceSlots` (`surfaces.go:24,60-64`): the ceiling binds new
/// surfaces only — re-assigning a recorded one never fails on size.
#[tokio::test]
async fn new_placements_stop_at_the_ceiling_while_recorded_ones_carry_on() {
    let mut seed = String::from("[desktop.surface_slots]\n");
    for i in 0..64 {
        seed.push_str(&format!("k{i} = \"slot{i}\"\n"));
    }
    let host = runtime_surface("surfaces-ceiling", &seed, HostGrants::NONE);
    let (status, json) = call(&host.app, Method::GET, "/rt/r1/surfaces", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["slots"].as_object().expect("slots map").len(), 64);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/rt/r1/surfaces",
        r#"{"surface":"new:one","slot":"x"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{json}");
    assert_eq!(json["code"], SURFACE_TOO_MANY_SLOTS);
    assert_eq!(json["params"]["limit"], 64);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/rt/r1/surfaces",
        r#"{"surface":"k0","slot":"other-place"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    let reloaded = Config::load_for_edit(&host.config);
    assert_eq!(
        reloaded.desktop.surface_slots.get("k0").map(String::as_str),
        Some("other-place")
    );
}
