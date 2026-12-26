//! `/peers/settings` against the production router (Go `serve/peers.go:32-33`,
//! `:36-67`; the field set and both validation arms are
//! `session/control/peer_settings.go:41-56`, `:84-144`).
//!
//! The file is the state: every write here is pinned by reading the same key
//! back through the route, because a pane that renders what a save only claimed
//! is the bug class this family landed with.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::census_mounts;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::reach::mark_device_reach;
use reasonix_serve::refuse::{
    BAD_BODY, METHOD_NOT_ALLOWED, PEER_EDITING_DISABLED, PEER_INVALID_CEILING, PEER_INVALID_PROJECT,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_session::peers::{PeerHost, PeerSwitches};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "tkn";

/// The ten names Go's `control.PeersSettings` encodes (peer_settings.go:41-56).
const GO_FIELDS: [&str; 10] = [
    "enabled",
    "dispatch",
    "release_projects",
    "max_dispatch_depth",
    "max_dispatched_sessions",
    "open_nested",
    "path",
    "applies",
    "pending",
    "available",
];

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create peers settings temp dir")
}

/// A profile whose roots are the temp dir, so the write lands where the test can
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

fn surface(name: &str, seed: &str, grants: HostGrants) -> Surface {
    surface_with(name, seed, grants, None)
}

/// The same pane over the spool a launch opened (Go `Controller.peers`): `Some`
/// states the switches that launch bound, `None` a launch that resolved no spool.
fn surface_with(
    name: &str,
    seed: &str,
    grants: HostGrants,
    opened: Option<PeerSwitches>,
) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(&config, seed).expect("seed the config");
    let state = scratch.path().join("state");
    let peers = opened.map(|switches| {
        let root = reasonix_session::peers::PeerHub::root(&state);
        Arc::new(PeerHost::new(
            reasonix_session::peers::open_spool(&root).expect("a spool opens in a temp state root"),
            switches,
        ))
    });
    let app = build_router(
        Arc::new(Hub::new(HubPaths { state_root: state })),
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config.clone()),
            grants,
            peers,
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
    device: bool,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("static request");
    if device {
        mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// An absolute folder path on this machine, spelled with forward slashes so it
/// survives a TOML basic string without escaping.
fn absolute(dir: &Path, name: &str) -> String {
    dir.join(name)
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned()
}

/// Go `peersSettings` (peers.go:36-38) answers `control.PeersSettings`, whose
/// field set is the ten names above — six switches plus the four that say where
/// the value lives and when it takes effect.
#[tokio::test]
async fn the_read_answers_gos_field_set_and_the_files_values() {
    let host = surface("peers-read", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let object = json.as_object().expect("the read is an object");
    let mut names: Vec<&str> = object.keys().map(String::as_str).collect();
    names.sort_unstable();
    let mut want = GO_FIELDS.to_vec();
    want.sort_unstable();
    assert_eq!(
        names, want,
        "the read carries a different field set: {json}"
    );
    // An untouched install is the built-in default (peers_config.go:36-38).
    assert_eq!(json["enabled"], true);
    assert_eq!(json["dispatch"], true);
    assert_eq!(json["release_projects"], Value::Array(Vec::new()));
    assert_eq!(json["max_dispatch_depth"], 1);
    assert_eq!(json["max_dispatched_sessions"], 8);
    assert_eq!(json["open_nested"], false);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
    assert_eq!(json["applies"], "next_turn");
}

/// Go `peersSettingsFrom` (peer_settings.go:84-99): `dispatch` is the effective
/// answer — off whenever messaging is off — ceilings floor at zero, and each
/// released project carries the name the pane shows beside its path.
#[tokio::test]
async fn the_read_folds_the_switches_and_floors_the_ceilings() {
    let seed = "[peers]\nenabled = false\ndispatch = true\nrelease_projects = [\"/srv\"]\n\
                max_dispatch_depth = -1\nmax_dispatched_sessions = 0\nopen_nested = true\n";
    let host = surface("peers-read-folded", seed, HostGrants::NONE);
    let (status, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false);
    assert_eq!(json["dispatch"], false, "dispatch off with messaging off");
    assert_eq!(json["max_dispatch_depth"], 0, "a ceiling floors at zero");
    assert_eq!(json["max_dispatched_sessions"], 0);
    assert_eq!(json["open_nested"], true);
    let rows = json["release_projects"].as_array().expect("a list");
    assert_eq!(rows.len(), 1, "{json}");
    assert_eq!(rows[0]["path"], "/srv");
    assert_eq!(rows[0]["name"], "srv");
    // No spool was opened for this launch, so the switches are inert: Go's
    // `available` is exactly "there is a spool", and `pending` is only ever
    // computed when it is (peer_settings.go:94-97).
    assert_eq!(json["available"], false);
    assert_eq!(json["pending"], false);
}

/// Go `peersSettingsFrom` (:88, :94): `available` is the spool this launch opened,
/// not a constant the pane could invent — a machine with a state root answers that
/// the switches are live, which is what un-greys the shell's controls.
#[tokio::test]
async fn an_opened_spool_answers_available() {
    let host = surface_with(
        "peers-spool-bound",
        "[peers]\nenabled = true\ndispatch = false\n",
        HostGrants::NONE,
        Some(PeerSwitches {
            enabled: true,
            dispatch: false,
            ..PeerSwitches::default()
        }),
    );
    let (status, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["available"], true, "{json}");
    assert_eq!(json["dispatch"], false, "messaging off folds dispatch");
    assert_eq!(
        json["pending"], false,
        "the spool runs what the file says: {json}"
    );
}

/// `pending` is Go's `p.state()` against `config.UserPeers()` (:94-97): only the
/// two switches this session runs count, so a released-project edit — which lands
/// with the next runtime, not as a live state — is not a pending change.
#[tokio::test]
async fn a_spool_running_other_switches_than_the_file_is_pending() {
    let file = "[peers]\nenabled = false\ndispatch = true\nrelease_projects = [\"/srv\"]\n";
    let off = surface_with(
        "peers-pending-enabled",
        file,
        HostGrants::NONE,
        Some(PeerSwitches {
            enabled: true,
            dispatch: true,
            ..PeerSwitches::default()
        }),
    );
    let (status, json) = call(&off.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["available"], true);
    assert_eq!(
        json["pending"], true,
        "the spool still runs messaging on: {json}"
    );

    let silent = surface_with(
        "peers-pending-dispatch",
        file,
        HostGrants::NONE,
        Some(PeerSwitches {
            enabled: false,
            dispatch: false,
            ..PeerSwitches::default()
        }),
    );
    let (_, json) = call(&silent.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(json["pending"], true, "the spool will not dispatch: {json}");

    // The same spool with only the release list moved: `available` yes, `pending`
    // no, because Go's `state()` returns the two switches and nothing else.
    let list = surface_with(
        "peers-pending-projects",
        file,
        HostGrants::NONE,
        Some(PeerSwitches {
            enabled: false,
            dispatch: true,
            release_projects: vec!["/other".to_owned()],
            ..PeerSwitches::default()
        }),
    );
    let (_, json) = call(&list.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(json["available"], true);
    assert_eq!(
        json["pending"], false,
        "a project list is not live state: {json}"
    );
    let rows = json["release_projects"].as_array().expect("a list");
    assert_eq!(
        rows[0]["path"], "/srv",
        "the row is the file's, never the spool's: {rows:?}"
    );
}

/// A host that resolved no state root has no spool to compare against: the pane
/// says so instead of panicking or reporting a change it cannot know about.
#[tokio::test]
async fn an_absent_spool_leaves_the_pane_inert() {
    let host = surface_with(
        "peers-no-spool",
        "[peers]\nenabled = false\ndispatch = true\n",
        HostGrants::NONE,
        None,
    );
    let (status, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["available"], false);
    assert_eq!(
        json["pending"], false,
        "nothing is running to differ: {json}"
    );
}

/// The save answers the same row it just wrote (Go `SavePeersSettings` returns
/// `peersSettingsFrom` of the new file, :135-141), so a live spool shows the
/// switch as pending right up to the turn that applies it.
#[tokio::test]
async fn a_saved_switch_reads_pending_against_the_live_spool() {
    let host = surface_with(
        "peers-save-pending",
        "[peers]\nenabled = true\ndispatch = true\n",
        HostGrants::NONE.allow_provider_edit(),
        Some(PeerSwitches::default()),
    );
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/peers/settings",
        r#"{"enabled":false}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["available"], true, "{json}");
    assert_eq!(
        json["pending"], true,
        "the spool still runs the old switch: {json}"
    );
    let (status, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["pending"], true,
        "the read agrees with the save: {json}"
    );
}

/// Go gates the save inside `savePeersSettings` (peers.go:44) and never the read
/// (`peersSettings` takes no request), so the pane can show the state to a client
/// it will not let write it.
#[tokio::test]
async fn an_ungranted_host_still_answers_the_read() {
    let host = surface(
        "peers-read-ungated",
        "[peers]\nopen_nested = true\n",
        HostGrants::default(),
    );
    let (status, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["open_nested"], true);
}

/// The grant row: Go's 403 (peers.go:45) on a host that opened nothing, and the
/// same refusal for a paired device on a host that opened everything
/// (`hostGrants.at`, reach.go:54-58).
#[tokio::test]
async fn a_window_without_the_grant_refuses_the_write() {
    let host = surface("peers-write-unganted", "", HostGrants::default());
    let before = written(&host.config);
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/peers/settings",
        r#"{"open_nested":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], PEER_EDITING_DISABLED);
    assert_eq!(
        written(&host.config),
        before,
        "a refused write moved the file"
    );

    let granted = surface(
        "peers-write-device",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &granted.app,
        Method::POST,
        "/peers/settings",
        r#"{"open_nested":true}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], PEER_EDITING_DISABLED);
    assert_eq!(
        written(&granted.config),
        "",
        "the device's refused write moved the file"
    );
}

/// The reachability this mount owes: a switch that leaves the default is written
/// to the file, and the next read agrees with it. `[peers]` is the table Go's
/// render emits (peers_config.go:97-118); a render that skipped it would answer
/// a saved `false` as the built-in `true`.
#[tokio::test]
async fn a_saved_opt_out_lands_in_the_file_and_reads_back() {
    let host = surface(
        "peers-write-off",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/peers/settings",
        r#"{"enabled":false}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false);
    let body = written(&host.config);
    assert!(
        body.contains("[peers]"),
        "the section never rendered: {body}"
    );
    assert!(
        body.contains("enabled = false"),
        "the switch never rendered: {body}"
    );

    let (status, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false, "the read contradicts the save");
    assert_eq!(json["dispatch"], false);
}

/// A released project is the one list the pane edits whole (Go's non-nil
/// `ReleaseProjects` replaces it, peer_settings.go:58-59), and the file the next
/// read returns carries the same paths.
#[tokio::test]
async fn a_released_project_list_replaces_the_file_and_reads_back() {
    let host = surface(
        "peers-write-projects",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let first = absolute(&host._scratch.path().join("projects"), "svc-a");
    let second = absolute(&host._scratch.path().join("projects"), "svc-b");
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/peers/settings",
        &format!(r#"{{"release_projects":["{first}","{second}"]}}"#),
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(
        written(&host.config).contains("release_projects = ["),
        "the list never rendered: {}",
        written(&host.config)
    );

    let (status, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let rows = json["release_projects"].as_array().expect("a list");
    let paths: Vec<&str> = rows
        .iter()
        .map(|row| row["path"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(paths, vec![first.as_str(), second.as_str()], "{json}");
    assert_eq!(rows[0]["name"], "svc-a");
    assert_eq!(rows[1]["name"], "svc-b");

    // An empty list is a choice, not an absent key: the pane took every release
    // back, and the read says so.
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/peers/settings",
        r#"{"release_projects":[]}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let (status, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["release_projects"], Value::Array(Vec::new()));
}

/// Going back to the built-in default leaves no section behind (Go's render skips
/// an all-default table), and the read still agrees with the file.
#[tokio::test]
async fn returning_to_the_default_leaves_the_key_out_and_still_agrees() {
    let host = surface(
        "peers-write-default",
        "[peers]\nenabled = false\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/peers/settings",
        r#"{"enabled":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], true);
    assert!(
        !written(&host.config).contains("[peers]"),
        "the default still renders a section: {}",
        written(&host.config)
    );
    let (_, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(json["enabled"], true);
}

/// Go's mutator refuses a released project that is not an absolute folder path
/// (peer_settings.go:106-110) and `refusePeer` gives it 400 with
/// `peer.invalid_project` (peers.go:155-156). Nothing is written.
#[tokio::test]
async fn a_released_project_must_be_an_absolute_path() {
    let host = surface(
        "peers-bad-project",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/peers/settings",
        r#"{"release_projects":["svc-a"]}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], PEER_INVALID_PROJECT);
    assert_eq!(
        written(&host.config),
        "",
        "a refused project list reached the file"
    );
}

/// Both ceilings share the one identity: a count below zero is refused with
/// `peer.invalid_ceiling` (peer_settings.go:119-123, peers.go:157-158), while
/// zero — the way a ceiling is removed — is accepted.
#[tokio::test]
async fn a_dispatch_ceiling_is_a_count_of_zero_or_more() {
    let host = surface(
        "peers-bad-ceiling",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    for body in [
        r#"{"max_dispatch_depth":-1}"#,
        r#"{"max_dispatched_sessions":-2}"#,
    ] {
        let (status, json) = call(&host.app, Method::POST, "/peers/settings", body, false).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {json}");
        assert_eq!(json["code"], PEER_INVALID_CEILING, "{body} -> {json}");
    }
    assert_eq!(
        written(&host.config),
        "",
        "a refused ceiling reached the file"
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/peers/settings",
        r#"{"max_dispatch_depth":0}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["max_dispatch_depth"], 0);
    let (_, json) = call(&host.app, Method::GET, "/peers/settings", "", false).await;
    assert_eq!(json["max_dispatch_depth"], 0);
}

/// Go validates the project list before the ceilings (peer_settings.go:105-123),
/// so a body that breaks both answers the project code — and the identity is a
/// code, never a sentence the caller has to read.
#[tokio::test]
async fn an_absolute_path_is_judged_before_a_ceiling() {
    let host = surface(
        "peers-arm-order",
        "[peers]\nopen_nested = true\n",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/peers/settings",
        r#"{"release_projects":["relative"],"max_dispatch_depth":-1}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], PEER_INVALID_PROJECT);
    assert_eq!(
        written(&host.config),
        "[peers]\nopen_nested = true\n",
        "the refused body reached the file"
    );
}

/// Go's decode arm and its all-nil guard share `badBody` (peers.go:56-60): a body
/// that names none of the six switches is a client mistake, not an instruction to
/// write nothing.
#[tokio::test]
async fn a_body_that_names_nothing_is_a_bad_body() {
    let host = surface(
        "peers-empty-body",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    for body in ["{}", "not json"] {
        let (status, json) = call(&host.app, Method::POST, "/peers/settings", body, false).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {json}");
        assert_eq!(json["code"], BAD_BODY, "{body} -> {json}");
    }
    assert_eq!(
        written(&host.config),
        "",
        "the refused body reached the file"
    );
}

/// The mounted pair answers its own 405 envelope and leaves the unmounted
/// siblings of the family out of the census: this mount ports
/// `GET`/`POST /peers/settings` (peers.go:32-33) only, not the list, the send or
/// the held card (`/peers`, `/peers/send`, `/peers/held/{id}`).
#[tokio::test]
async fn the_mount_covers_the_settings_pair_and_no_sibling() {
    assert!(census_mounts("GET", "/peers/settings"));
    assert!(census_mounts("POST", "/peers/settings"));
    assert!(!census_mounts("GET", "/peers"));
    assert!(!census_mounts("POST", "/peers/send"));

    let host = surface("peers-method", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(&host.app, Method::PUT, "/peers/settings", "{}", false).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED);
}
