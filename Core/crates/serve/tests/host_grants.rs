//! The host-grant guard through the production router: what the window opened
//! for itself, and what a paired device never holds. Go models this with
//! `hostGrants` (providers.go:28-34) read through `at` (reach.go:54-58), so a
//! device reaching the same kernel answers 403 whatever the host was granted.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::{GRANT_ROUTES, GrantField, HostGrants};
use reasonix_serve::refuse::{
    CONFIG_EDITING_DISABLED, MCP_EDITING_DISABLED, PROVIDER_EDITING_DISABLED,
    TOOLS_EDITING_DISABLED, WORKSPACE_ROOTS_EDITING_DISABLED,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use tempfile::TempDir;
use tower::ServiceExt as _;

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create grant test temp dir")
}

struct Surface {
    app: Router,
    config: PathBuf,
    _scratch: TempDir,
}

/// A hub whose config file the provider routes write through, seeded with bytes
/// a refusal must leave alone.
fn surface(name: &str, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let config = scratch.path().join("config.toml");
    std::fs::write(&config, "# seeded\n").expect("seed the config");
    let app = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: scratch.path().to_path_buf(),
        })),
        RouterConfig {
            token: "tkn".to_owned(),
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

async fn post(app: &Router, path: &str, body: &str, device: bool) -> (u16, serde_json::Value) {
    let mut request = axum::extract::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    if device {
        reasonix_serve::reach::mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    body: &str,
    device: bool,
) -> (u16, serde_json::Value) {
    let mut request = axum::extract::Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    if device {
        reasonix_serve::reach::mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

fn config_bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).expect("config reads")
}

const DRAFT: &str = r#"{"name":"deepseek","kind":"openai","baseUrl":"https://api.deepseek.com","models":["flash"],"default":"flash"}"#;

/// The hole this lane closes: `POST /providers` answered any caller that passed
/// the loopback gate, where Go refuses a paired device with 403.
#[tokio::test]
async fn a_paired_device_holds_none_of_the_windows_provider_grant() {
    let host = surface("grants-device", HostGrants::NONE.allow_provider_edit());
    let before = config_bytes(&host.config);

    let (status, json) = post(&host.app, "/providers", DRAFT, true).await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(json["code"], PROVIDER_EDITING_DISABLED);
    // The pane port dispatches into the same handler, so it carries the check.
    let (prefixed, _) = post(&host.app, "/rt/r1/providers", DRAFT, true).await;
    assert_eq!(prefixed, 403, "the runtime-prefixed twin answered anyway");
    assert!(
        json.get("params").is_none(),
        "Go sends no params at a grant site (fail.go:18-30): {json}"
    );
    assert_eq!(
        config_bytes(&host.config),
        before,
        "a refused save wrote the source it was naming"
    );
}

/// The same request from the window, on the same granted host, is the answer
/// the shell already reads: the source is saved and the config carries it.
#[tokio::test]
async fn the_window_that_was_granted_provider_edit_still_saves() {
    let host = surface("grants-window", HostGrants::NONE.allow_provider_edit());

    let (status, json) = post(&host.app, "/providers", DRAFT, false).await;
    assert_eq!(status, 200, "{json}");
    assert_eq!(json["name"], "deepseek");
    assert!(
        String::from_utf8_lossy(&config_bytes(&host.config)).contains("deepseek"),
        "the granted save wrote nothing"
    );
}

/// Fail-closed is not device-only: a host that granted nothing refuses its own
/// window too, so an unwired boot never becomes an open editor.
#[tokio::test]
async fn an_ungranted_host_refuses_its_own_window() {
    let host = surface("grants-default", HostGrants::default());
    let (status, json) = post(&host.app, "/providers", DRAFT, false).await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(json["code"], PROVIDER_EDITING_DISABLED);
    assert_eq!(
        config_bytes(&host.config),
        b"# seeded\n",
        "a refused save wrote the source it was naming"
    );
}

/// One row per code beyond `/providers`: the provider code on a route Go gates
/// with `providerEdit` but spells at its own site (context_window.go:52), and
/// the MCP code on the sign-in family (mcp_follow.go:17).
#[tokio::test]
async fn each_family_code_refuses_the_window_it_was_not_opened_for() {
    let host = surface("grants-codes", HostGrants::default());
    let (status, json) = post(&host.app, "/context/window", r#"{"window":1000}"#, false).await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(json["code"], PROVIDER_EDITING_DISABLED);

    let (status, json) = post(&host.app, "/mcp/follow", r#"{"name":"x"}"#, false).await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(json["code"], MCP_EDITING_DISABLED);
}

/// The row count this port opens today; `EXPECTED_FIELD_ROWS` must sum to it.
const GRANT_ROUTE_TOTAL: usize = 41;

/// The surface each row is expected to ride, named per row. A blanket expectation
/// makes the table able to hold one field only, so a mount gated on another
/// surface would widen the blanket instead of stating its own grant.
const EXPECTED_ROWS: &[(&str, &str, GrantField)] = &[
    ("POST", "/providers", GrantField::ProviderEdit),
    ("POST", "/providers/probe", GrantField::ProviderEdit),
    ("POST", "/providers/remove", GrantField::ProviderEdit),
    ("POST", "/providers/edit", GrantField::ProviderEdit),
    ("POST", "/providers/display-name", GrantField::ProviderEdit),
    (
        "POST",
        "/providers/presets/install",
        GrantField::ProviderEdit,
    ),
    ("POST", "/providers/check", GrantField::ProviderEdit),
    ("POST", "/providers/check/model", GrantField::ProviderEdit),
    ("POST", "/providers/health", GrantField::ProviderEdit),
    (
        "POST",
        "/providers/health/settings",
        GrantField::ProviderEdit,
    ),
    ("POST", "/context/window", GrantField::ProviderEdit),
    ("POST", "/mcp/follow", GrantField::ProviderEdit),
    ("POST", "/mcp/signin", GrantField::ProviderEdit),
    ("POST", "/mcp/upgrade", GrantField::ProviderEdit),
    ("POST", "/plan-approval", GrantField::ProviderEdit),
    ("POST", "/default-mode", GrantField::ProviderEdit),
    ("POST", "/browser-tools", GrantField::ProviderEdit),
    ("POST", "/present-files", GrantField::ProviderEdit),
    ("POST", "/subagent-claims", GrantField::ProviderEdit),
    ("POST", "/write-lease", GrantField::ProviderEdit),
    ("POST", "/tools/disabled", GrantField::ProviderEdit),
    ("GET", "/config/problem", GrantField::ProviderEdit),
    ("POST", "/config/repair", GrantField::ProviderEdit),
    ("POST", "/agent-presets/default", GrantField::ProviderEdit),
    ("POST", "/observability", GrantField::ProviderEdit),
    ("POST", "/mods/settings", GrantField::ProviderEdit),
    ("POST", "/web-access-settings", GrantField::ProviderEdit),
    (
        "POST",
        "/web-access-settings/probe",
        GrantField::ProviderEdit,
    ),
    ("POST", "/workspace/roots", GrantField::ProviderEdit),
    ("POST", "/sandbox", GrantField::ProviderEdit),
    ("POST", "/schedules", GrantField::ProviderEdit),
    ("POST", "/schedules/resume-all", GrantField::ProviderEdit),
    ("POST", "/storage/move", GrantField::ProviderEdit),
    ("POST", "/shell", GrantField::ProviderEdit),
    ("POST", "/peers/settings", GrantField::ProviderEdit),
    ("POST", "/peers/send", GrantField::ProviderEdit),
    ("POST", "/workspace/editor", GrantField::LocalDesktop),
    ("POST", "/workspace/open-document", GrantField::LocalDesktop),
    ("POST", "/permissions", GrantField::ProviderEdit),
    ("POST", "/roles", GrantField::ProviderEdit),
    ("POST", "/roles/overrides/clear", GrantField::ProviderEdit),
];

/// Rows per surface, whose sum is `GRANT_ROUTE_TOTAL`. A new row must raise its
/// own field's count and name itself above, so the ratchet is "be declared", not
/// "be ProviderEdit" — the three zero rows are the headroom a mount wave needs.
const EXPECTED_FIELD_ROWS: &[(GrantField, usize)] = &[
    (GrantField::WorkspaceSwitch, 0),
    (GrantField::AccountAuth, 0),
    (GrantField::ProviderEdit, 39),
    (GrantField::LocalDesktop, 2),
    (GrantField::InstallReport, 0),
];

/// Every surface the host can open. A sixth variant has to join this list and
/// `EXPECTED_FIELD_ROWS`; the exhaustive match below will not compile without it.
const ALL_FIELDS: [GrantField; 5] = [
    GrantField::WorkspaceSwitch,
    GrantField::AccountAuth,
    GrantField::ProviderEdit,
    GrantField::LocalDesktop,
    GrantField::InstallReport,
];

fn expected_grant(method: &str, path: &str) -> Option<GrantField> {
    for &(m, p, grant) in EXPECTED_ROWS {
        if m == method && p == path {
            return Some(grant);
        }
    }
    None
}

fn rows_on(field: GrantField) -> usize {
    GRANT_ROUTES.iter().filter(|row| row.grant == field).count()
}

/// A declared table is only a gate while its rows are live: every row names a
/// method/path this build actually mounts, and every row carries the grant its
/// own declaration states.
#[test]
fn every_grant_row_names_a_mounted_route() {
    assert_eq!(GRANT_ROUTES.len(), GRANT_ROUTE_TOTAL);
    assert_eq!(
        EXPECTED_ROWS.len(),
        GRANT_ROUTE_TOTAL,
        "each row needs its own declared grant expectation"
    );
    let declared: usize = EXPECTED_FIELD_ROWS.iter().map(|entry| entry.1).sum();
    assert_eq!(
        declared, GRANT_ROUTE_TOTAL,
        "the per-field counts must account for every row exactly once"
    );

    for &(method, path, grant) in EXPECTED_ROWS {
        assert_eq!(
            expected_grant(method, path),
            Some(grant),
            "{method} {path} is declared twice or not at all"
        );
    }

    for field in ALL_FIELDS {
        let count = EXPECTED_FIELD_ROWS
            .iter()
            .find(|entry| entry.0 == field)
            .unwrap_or_else(|| panic!("{field:?} has no declared row count"))
            .1;
        assert_eq!(
            rows_on(field),
            count,
            "{field:?} gates a different number of rows than this port opened"
        );
    }

    for row in GRANT_ROUTES {
        assert!(
            reasonix_serve::census_mounts(row.method, row.path),
            "grant row {} {} is not in the route census",
            row.method,
            row.path
        );
        assert_eq!(
            expected_grant(row.method, row.path),
            Some(row.grant),
            "{} {} carries a grant no declaration names",
            row.method,
            row.path
        );
    }
}

/// The four surfaces beyond ProviderEdit are declarable only while the decision
/// reads them: one grant opens exactly its own field and no other, so a table row
/// on any of them refuses and allows on its own term rather than another's.
#[test]
fn each_surface_is_granted_and_read_on_its_own() {
    assert_eq!(HostGrants::default(), HostGrants::NONE);
    for field in ALL_FIELDS {
        assert!(
            !HostGrants::NONE.allows(field),
            "{field:?} is open on a host that stated nothing"
        );
        let opened = match field {
            GrantField::WorkspaceSwitch => HostGrants::NONE.allow_workspace_switch(),
            GrantField::AccountAuth => HostGrants::NONE.allow_account_auth(),
            GrantField::ProviderEdit => HostGrants::NONE.allow_provider_edit(),
            GrantField::LocalDesktop => HostGrants::NONE.allow_local_desktop(),
            GrantField::InstallReport => HostGrants::NONE.allow_market_install_report(),
        };
        for other in ALL_FIELDS {
            assert_eq!(
                opened.allows(other),
                other == field,
                "opening {field:?} also moved {other:?}"
            );
        }
    }
}

/// `at` is the table's only read path and it zeroes the whole struct off-host, so
/// a row on any of the five fields inherits the device denial unchanged.
#[test]
fn a_paired_device_holds_none_of_the_five_surfaces() {
    let opened = HostGrants::NONE
        .allow_workspace_switch()
        .allow_account_auth()
        .allow_provider_edit()
        .allow_local_desktop()
        .allow_market_install_report();
    let window = axum::extract::Request::new(Body::empty());
    assert_eq!(
        opened.at(&window),
        opened,
        "the host's own request lost a surface it opened"
    );

    let mut device = axum::extract::Request::new(Body::empty());
    reasonix_serve::reach::mark_device_reach(&mut device, "d1", 1);
    for field in ALL_FIELDS {
        assert!(
            !opened.at(&device).allows(field),
            "a paired device holds {field:?}"
        );
    }
}

/// Which arms still have no route to gate, so each is a bound the mount wave has
/// to move rather than a silent hole: Go gates these paths at its own handler and
/// none is in `CENSUS`. WorkspaceSwitch gates in `workspace_switch.rs:91`, live.
#[test]
fn an_unexercised_surface_has_no_route_to_gate() {
    for (method, path) in [
        ("GET", "/account"),
        ("POST", "/account/login"),
        ("POST", "/account/poll"),
        ("POST", "/account/logout"),
        ("GET", "/workspace/locate"),
        ("POST", "/market/install"),
    ] {
        assert!(
            !reasonix_serve::census_mounts(method, path),
            "{method} {path} is mounted: its surface now needs a live arm that is \
             refused without the grant and allowed with it"
        );
    }

    for field in [
        GrantField::WorkspaceSwitch,
        GrantField::AccountAuth,
        GrantField::InstallReport,
    ] {
        assert_eq!(
            rows_on(field),
            0,
            "{field:?} gates a table row, so it needs a refusal test of its own"
        );
    }
    // Its gate is the handler's, so a table row here would judge the route twice.
    assert!(!GRANT_ROUTES.iter().any(|row| row.path == "/workspace"));
}

/// The guard keys on the method as well as the path, and it never widens: a
/// read the grant table does not name stays open on an ungranted host.
#[tokio::test]
async fn the_guard_never_widens_past_the_table() {
    let host = surface("grants-untouched", HostGrants::default());

    let builder = axum::extract::Request::builder()
        .method(Method::GET)
        .uri("/providers")
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"));
    let response = host
        .app
        .clone()
        .oneshot(builder.body(Body::empty()).expect("static request"))
        .await
        .expect("router call");
    assert_eq!(response.status(), 200);

    // A wrong verb on a table path is still the router's own 405, not a 403.
    let (status, json) = post(&host.app, "/providers/protocols", "{}", false).await;
    assert_eq!(status, 405, "{json}");
}

/// The tool-boundary rows: the two writes and the config-problem read answer
/// their own codes on an ungranted window, the read is judged as the GET a
/// HEAD stands for, and the machine-settings prefix is stripped before the
/// table is judged — Go dispatches `/host/settings/*` into the same handlers
/// (machine.go `machineMux`), so the guard cannot answer the spelled path.
#[tokio::test]
async fn the_tool_and_config_rows_refuse_the_window_and_the_settings_prefix() {
    let host = surface("grants-panes", HostGrants::default());
    let before = config_bytes(&host.config);

    let (status, json) = send(
        &host.app,
        Method::POST,
        "/tools/disabled",
        r#"{"name":"read_file","disabled":true}"#,
        false,
    )
    .await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(json["code"], TOOLS_EDITING_DISABLED);

    let (status, json) = send(&host.app, Method::GET, "/config/problem", "", false).await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(json["code"], CONFIG_EDITING_DISABLED);

    // HEAD stands for the GET it would have been (reach.rs table_matches); its
    // answer carries no body, so the status is the only evidence.
    let (status, _json) = send(&host.app, Method::HEAD, "/config/problem", "", false).await;
    assert_eq!(status, 403, "a HEAD is judged as the GET it stands for");

    let (status, json) = send(&host.app, Method::POST, "/config/repair", "", false).await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(json["code"], CONFIG_EDITING_DISABLED);

    let (status, json) = send(
        &host.app,
        Method::POST,
        "/host/settings/tools/disabled",
        r#"{"name":"read_file","disabled":true}"#,
        false,
    )
    .await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(
        json["code"], TOOLS_EDITING_DISABLED,
        "the machine prefix rides"
    );

    let (status, json) = send(
        &host.app,
        Method::GET,
        "/host/settings/config/problem",
        "",
        false,
    )
    .await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(json["code"], CONFIG_EDITING_DISABLED);

    assert_eq!(
        config_bytes(&host.config),
        before,
        "a refused pane wrote the file it was naming"
    );
}

/// The workspace-roots row (workspace_roots.go:70): the widening POST rides
/// providerEdit — a folder beside the workspace is a standing write grant on
/// this machine — while the remove narrows and the read never touches the
/// grant gate at all.
#[tokio::test]
async fn the_roots_widen_refuses_the_window_and_the_remove_stays_open() {
    let host = surface("grants-roots", HostGrants::default());

    let (status, json) = post(&host.app, "/workspace/roots", r#"{"path":"x"}"#, false).await;
    assert_eq!(status, 403, "{json}");
    assert_eq!(json["code"], WORKSPACE_ROOTS_EDITING_DISABLED);

    // The remove is a different path and carries no row: on this surface with
    // no runtime mounted the gate lets it pass and the router answers its own
    // miss — the point is that the 403 never fires.
    let (status, json) = post(
        &host.app,
        "/workspace/roots/remove",
        r#"{"path":"x"}"#,
        false,
    )
    .await;
    assert_ne!(status, 403, "{json}");
    assert_ne!(json["code"], WORKSPACE_ROOTS_EDITING_DISABLED);

    let (status, json) = send(&host.app, Method::GET, "/workspace/roots", "", false).await;
    assert_ne!(status, 403, "{json}");
    assert_ne!(json["code"], WORKSPACE_ROOTS_EDITING_DISABLED);
}

/// The granted window gets past the gate and reaches the handler's own
/// answers: with no runtime mounted this surface answers the router's miss,
/// not the family 403.
#[tokio::test]
async fn the_roots_widen_on_a_granted_window_reaches_the_handler() {
    let host = surface(
        "grants-roots-open",
        HostGrants::default().allow_provider_edit(),
    );
    let (status, json) = post(&host.app, "/workspace/roots", r#"{"path":"x"}"#, false).await;
    assert_ne!(status, 403, "{json}");
    assert_ne!(json["code"], WORKSPACE_ROOTS_EDITING_DISABLED);
}
