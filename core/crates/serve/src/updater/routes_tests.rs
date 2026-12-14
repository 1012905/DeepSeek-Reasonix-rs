//! The pin route over the real router: the config it writes, the answer it
//! gives, and the identities it refuses with. The shell reads `pinned` back off
//! `/studio/versions`, so a hold that lands nowhere is the failure this file
//! watches for.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use serde_json::Value;
use tower::ServiceExt as _;

use reasonix_config::{Config, RootEnv};
use reasonix_session::hub::{Hub, HubPaths};

use crate::router::{RouterConfig, build_router};
use crate::test_support::tempdir;
use crate::updater::pin::held;
use crate::updater::store::FsStore;
use crate::updater::updater_tests::{
    Mirror, host_platform_manifest, index_doc, index_row, withdrawn_row,
};
use crate::updater::{Updater, UpdaterConfig};

const TOKEN: &str = "tkn";

/// A kernel that owns an install, a user config, and the route over both.
struct Kernel {
    router: axum::Router,
    config: PathBuf,
    _home: tempfile::TempDir,
}

/// `body` is the config on disk before the call, so a case states the hold it
/// starts from and can prove one survived a refusal.
fn kernel_at(home: tempfile::TempDir, config: PathBuf, body: &str) -> Kernel {
    if !config.as_os_str().is_empty() {
        fs::create_dir_all(config.parent().expect("a config lives in a home")).expect("temp home");
        fs::write(&config, body).expect("fixture config");
    }
    let binding = RootEnv::for_home(&home.path().to_string_lossy());
    let store = FsStore::new(home.path().join("updates"), "2.10.0".to_owned()).expect("layout");
    let updater =
        Updater::new(UpdaterConfig::production("2.10.0".to_owned()), store).expect("updater");
    let router = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: home.path().join("state"),
        })),
        RouterConfig {
            token: TOKEN.to_owned(),
            updater: Some(updater),
            config_path: Some(config.clone()),
            config_binding: Some(binding),
            ..RouterConfig::default()
        },
    );
    Kernel {
        router,
        config,
        _home: home,
    }
}

fn kernel(body: &str) -> Kernel {
    let home = tempdir();
    let config = RootEnv::for_home(&home.path().to_string_lossy()).user_config_path();
    kernel_at(home, config, body)
}

/// The same kernel over an updater reading a local mirror, for the routes whose
/// answer depends on what the rollback index published. The mirror comes back so
/// the case publishes its index rows by the mirror's own address; the install
/// state lives in the mirror's tree, which the returned pair keeps alive.
async fn mirrored_kernel(current: &str, channel: Option<Value>) -> (Kernel, Mirror) {
    let home = tempdir();
    let config = RootEnv::for_home(&home.path().to_string_lossy()).user_config_path();
    let mirror = Mirror::open(current, channel, None).await;
    let store = FsStore::new(mirror.dir.path().join("updates"), current.to_owned())
        .expect("install layout");
    let updater = Updater::new(mirror.config.clone(), store).expect("updater");
    fs::create_dir_all(config.parent().expect("a config lives in a home")).expect("mkdir");
    fs::write(&config, "[desktop]\n").expect("fixture config");
    let binding = RootEnv::for_home(&home.path().to_string_lossy());
    let router = build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: home.path().join("state"),
        })),
        RouterConfig {
            token: TOKEN.to_owned(),
            updater: Some(updater),
            config_path: Some(config.clone()),
            config_binding: Some(binding),
            ..RouterConfig::default()
        },
    );
    (
        Kernel {
            router,
            config,
            _home: home,
        },
        mirror,
    )
}

fn install(body: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/update/install")
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::from(body.to_owned()))
        .expect("an install request")
}

fn pin(body: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/studio/pin")
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::from(body.to_owned()))
        .expect("a pin request")
}

async fn call(router: axum::Router, request: Request<Body>) -> (StatusCode, Vec<u8>, Value) {
    let response = router.oneshot(request).await.expect("router call");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (
        status,
        body.to_vec(),
        serde_json::from_slice(&body).unwrap_or(Value::Null),
    )
}

/// The hold as the file carries it, read back through the config layer.
fn hold_on_disk(path: &Path) -> String {
    Config::load_for_edit(path).desktop.pinned_version.clone()
}

#[tokio::test]
async fn a_hold_writes_the_config_and_answers_no_content() {
    let kernel = kernel("[desktop]\n");
    let (status, body, _) = call(kernel.router.clone(), pin(r#"{"version":"2.9.0"}"#)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "body: {body:?}");
    assert!(body.is_empty(), "a 204 carries no body: {body:?}");
    assert_eq!(hold_on_disk(&kernel.config), "2.9.0");
    assert_eq!(held(&kernel.config), "2.9.0");
}

#[tokio::test]
async fn an_empty_version_is_a_value_that_releases_the_hold() {
    let kernel = kernel("[desktop]\npinned_version = \"2.9.0\"\n");
    assert_eq!(held(&kernel.config), "2.9.0");
    let (status, body, _) = call(kernel.router.clone(), pin(r#"{"version":""}"#)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "body: {body:?}");
    assert!(body.is_empty());
    assert_eq!(hold_on_disk(&kernel.config), "");
    assert_eq!(held(&kernel.config), "");
}

#[tokio::test]
async fn a_body_the_kernel_cannot_read_is_refused_as_a_rejected_pin() {
    let kernel = kernel("[desktop]\n");
    let (status, _, body) = call(kernel.router, pin("not json")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "answer: {body}");
    assert_eq!(body["code"], "studio.pin_rejected");
    assert_eq!(
        body.as_object()
            .expect("an object")
            .keys()
            .collect::<Vec<_>>(),
        ["code", "error"],
        "the envelope carries the identity and the account, nothing else"
    );
    assert_eq!(held(&kernel.config), "", "a refused body wrote nothing");
}

#[tokio::test]
async fn a_body_without_a_version_is_refused_as_a_rejected_pin() {
    let kernel = kernel("[desktop]\npinned_version = \"2.9.0\"\n");
    let (status, _, body) = call(kernel.router, pin("{}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "answer: {body}");
    assert_eq!(body["code"], "studio.pin_rejected");
    assert_eq!(
        held(&kernel.config),
        "2.9.0",
        "a missing field is not a release"
    );
}

/// A kernel with no writable user config is not the person's fix to make, so it
/// answers apart from a file that needs repairing — one code, three statuses.
#[tokio::test]
async fn a_hold_with_no_config_to_write_refuses_by_name() {
    let home = tempdir();
    let kernel = kernel_at(home, PathBuf::new(), "[desktop]\n");
    let (status, _, body) = call(kernel.router, pin(r#"{"version":"2.9.0"}"#)).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "answer: {body}");
    assert_eq!(body["code"], "studio.pin_rejected");
    assert!(
        body["error"].as_str().is_some_and(|text| !text.is_empty()),
        "the refusal names what refused: {body}"
    );
}

#[tokio::test]
async fn a_config_the_kernel_cannot_round_trip_is_left_alone() {
    let broken = "[desktop\npinned_version = \"2.4.0";
    let kernel = kernel(broken);
    let (status, _, body) = call(kernel.router, pin(r#"{"version":"2.9.0"}"#)).await;
    assert_eq!(status, StatusCode::CONFLICT, "answer: {body}");
    assert_eq!(body["code"], "studio.pin_rejected");
    assert!(
        body["error"].as_str().is_some_and(|text| !text.is_empty()),
        "the refusal says why the file was left alone: {body}"
    );
    assert_eq!(
        fs::read_to_string(&kernel.config).expect("config"),
        broken,
        "a file the kernel cannot read back is never rewritten"
    );
}

#[tokio::test]
async fn a_wrong_method_on_the_hold_is_refused_with_the_envelope() {
    let kernel = kernel("[desktop]\n");
    let request = Request::builder()
        .method(Method::GET)
        .uri("/studio/pin")
        .body(Body::empty())
        .expect("a read of a write route");
    let (status, _, body) = call(kernel.router, request).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "answer: {body}");
}

/// A paired device is not the person choosing which build to stay on, so the
/// window-only declaration is tested through the same router rather than read
/// off the table.
#[tokio::test]
async fn a_paired_device_never_writes_the_hold() {
    let kernel = kernel("[desktop]\n");
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/studio/pin")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"version":"2.9.0"}"#))
        .expect("a device write");
    crate::reach::mark_device_reach(&mut request, "d1", 1);
    let (status, _, body) = call(kernel.router, request).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "answer: {body}");
    assert_eq!(body["code"], crate::refuse::DEVICE_HOST_ONLY);
    assert_eq!(held(&kernel.config), "", "the refusal wrote nothing");
}

/// The answer a launch that declared no install gets: a code, not an empty hub.
/// "No build to change" and "a catalog that came back empty" are different
/// answers, and a panel that folds them together offers to update a server.
#[tokio::test]
async fn a_launch_with_no_install_refuses_the_hold_by_name() {
    let response = super::missing_updater();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    let json: Value = serde_json::from_slice(&body).expect("a JSON refusal");
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(json["code"], "studio.no_install");
}

/// The install route refuses a pulled release before a byte moves: the release is
/// real, so this is a conflict about this machine, not a malformed request.
#[tokio::test]
async fn a_pulled_release_is_refused_at_the_install_route() {
    let (kernel, mut mirror) = mirrored_kernel(
        "0.10.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
    )
    .await;
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![index_row(
                &mirror.base,
                "0.10.0",
                "2026-11-20T00:00:00Z",
                None,
            )],
            vec![withdrawn_row(
                index_row(&mirror.base, "0.10.1", "2026-12-05T00:00:00Z", None),
                "the bundle does not launch on Windows",
            )],
        ),
    );

    let (status, _, body) = call(kernel.router.clone(), install(r#"{"version":"0.10.1"}"#)).await;
    assert_eq!(status, StatusCode::CONFLICT, "answer: {body}");
    assert_eq!(body["code"], "update.withdrawn");
    assert!(
        body["error"]
            .as_str()
            .is_some_and(|text| text.contains("does not launch")),
        "the refusal carries the publisher's reason: {body}"
    );

    // Nothing started: the install slot is idle, so no phase owns the machine.
    let progress = Request::builder()
        .method(Method::GET)
        .uri("/update/install")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .expect("a progress read");
    let (status, _, body) = call(kernel.router, progress).await;
    assert_eq!(status, StatusCode::OK, "answer: {body}");
    assert_eq!(body["phase"], "idle", "the refusal moved no state");
}

/// The panel's history over the route the shell reads, so the dates it renders are
/// the published ones and a pulled release is stated apart from the list.
#[tokio::test]
async fn the_versions_route_lists_the_published_history() {
    let (kernel, mut mirror) = mirrored_kernel(
        "0.10.0",
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
    )
    .await;
    let pulled = index_row(&mirror.base, "0.9.0", "2026-10-01T00:00:00Z", None);
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![
                index_row(&mirror.base, "0.10.1", "2026-12-05T00:00:00Z", Some("n")),
                index_row(&mirror.base, "0.10.0", "2026-11-20T00:00:00Z", None),
                pulled.clone(),
            ],
            vec![withdrawn_row(pulled, "corrupted artifact")],
        ),
    );
    let request = Request::builder()
        .method(Method::GET)
        .uri("/studio/versions")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .expect("a hub read");

    let (status, _, body) = call(kernel.router, request).await;
    assert_eq!(status, StatusCode::OK, "answer: {body}");
    assert_eq!(
        body["versions"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|row| row["version"].as_str().expect("a version"))
            .collect::<Vec<_>>(),
        ["0.10.1", "0.10.0"],
        "newest first, with the pulled release left out"
    );
    assert_eq!(body["versions"][0]["publishedAt"], "2026-12-05T00:00:00Z");
    assert_eq!(body["versions"][0]["hasNotes"], true);
    assert_eq!(body["versions"][1]["current"], true);
    assert_eq!(
        body["withdrawn"],
        serde_json::Value::Null,
        "only the running build is reported withdrawn: {body}"
    );
    assert_eq!(body["latest"], "0.10.1");
    assert_eq!(body["newer"], true);
}
