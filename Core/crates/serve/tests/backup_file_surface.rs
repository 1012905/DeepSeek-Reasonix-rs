//! `GET /backups/file` against the production router (Go
//! `internal/frontend/serve/backup_file.go`: `registerBackupFileRoutes` mounts
//! the read, `backupFileCatalog` answers `{categories, minPassphrase}`, and
//! `hostOnlyBackupFile` is the reason a paired device gets the shared
//! `device.host_only` 404 rather than the catalog).
//!
//! The route is the boundary this family is measured at: every assertion reads
//! the bytes the router serialises, which is what the shell's `BackupFileCatalog`
//! mirror parses, and none calls the config producer on the side.

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_config::backup::{Category, CategoryInfo, MIN_PASSPHRASE_RUNES, categories};
use reasonix_serve::census_mounts;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::{GRANT_ROUTES, HostGrants};
use reasonix_serve::reach::mark_device_reach;
use reasonix_serve::refuse::{DEVICE_HOST_ONLY, METHOD_NOT_ALLOWED};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt as _;

const TOKEN: &str = "tkn";

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create backup catalog temp dir")
}

/// The production tower, so the reach guard and the grant gate are the ones a
/// window actually crosses rather than a copy of them.
fn app(name: &str) -> (Router, TempDir) {
    let scratch = scratch(name);
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: scratch.path().join("state"),
    }));
    let router = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            ..RouterConfig::default()
        },
    );
    (router, scratch)
}

async fn call(app: &Router, method: Method, path: &str, device: bool) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::empty())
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

/// The five boxes in Go's display order, with the flags Go sets: only automation
/// asks consent, only secrets starts unticked.
fn expected_catalog() -> Vec<CategoryInfo> {
    [
        (Category::SETTINGS, true, false),
        (Category::EXTENSIONS, true, false),
        (Category::MEMORY, true, false),
        (Category::AUTOMATION, true, true),
        (Category::SECRETS, false, false),
    ]
    .into_iter()
    .map(|(id, default_on, consent)| CategoryInfo {
        id,
        default_on,
        consent,
    })
    .collect()
}

#[tokio::test]
async fn the_host_reads_the_catalog_the_mirror_parses() {
    let (app, _scratch) = app("bk-catalog");
    let (status, body) = call(&app, Method::GET, "/backups/file", false).await;
    assert_eq!(status, StatusCode::OK);
    let entries = body["categories"]
        .as_array()
        .unwrap_or_else(|| panic!("no categories array in {body}"));
    assert_eq!(
        serde_json::to_value(entries).expect("re-encode the routed array"),
        serde_json::to_value(expected_catalog()).expect("encode the expected catalog"),
        "the routed bytes drifted from the category list Go answers"
    );
    // The mirror's names, camelCase, and nothing the shell cannot read.
    for entry in entries {
        let box_fields = entry.as_object().expect("a category box is an object");
        let mut keys: Vec<&str> = box_fields.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec!["consent", "defaultOn", "id"],
            "a category box carries a field the mirror does not declare"
        );
    }
    assert_eq!(
        body["minPassphrase"].as_u64(),
        Some(MIN_PASSPHRASE_RUNES as u64)
    );
    let mut top: Vec<&str> = body
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    top.sort_unstable();
    assert_eq!(
        top,
        vec!["categories", "minPassphrase"],
        "the catalog body carries a field the shell never reads: {body}"
    );
}

/// The effect the mount is for: the route answers from the live producer, so a
/// category that changes in `reasonix-config` reaches the window with no change
/// on the serve side.
#[tokio::test]
async fn the_routed_catalog_is_the_producers_own() {
    let (app, _scratch) = app("bk-producer");
    let (_status, body) = call(&app, Method::GET, "/backups/file", false).await;
    assert_eq!(
        body["categories"],
        serde_json::to_value(categories()).expect("encode the producer's catalog"),
        "the mounted read projects its own category list instead of the producer's"
    );
}

/// The refusal arm, not only the happy path: the device gets the shared
/// host-only envelope, and no part of the catalog rides with it.
#[tokio::test]
async fn a_paired_device_gets_the_host_only_refusal() {
    let (app, _scratch) = app("bk-device");
    let (status, body) = call(&app, Method::GET, "/backups/file", true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], DEVICE_HOST_ONLY);
    assert!(
        body.get("categories").is_none(),
        "a device read leaked the catalog: {body}"
    );
}

/// The gate this family is *not* behind: Go reaches `backupFileCatalog` from the
/// host test without a grant row, so a launch that holds no grants at all — the
/// CLI's shape — still reads its own catalog, while a paired device still gets
/// the refusal. Reach is the whole gate; a grant row would be an extra one Go
/// never had.
#[tokio::test]
async fn the_read_needs_no_grant_and_the_device_still_refuses() {
    let scratch = scratch("bk-grants");
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: scratch.path().join("state"),
    }));
    let app = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            grants: HostGrants::NONE,
            ..RouterConfig::default()
        },
    );
    let (status, body) = call(&app, Method::GET, "/backups/file", false).await;
    assert_eq!(status, StatusCode::OK, "no grants answered {body}");
    assert!(body["categories"].as_array().is_some());
    let (status, body) = call(&app, Method::GET, "/backups/file", true).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], DEVICE_HOST_ONLY);
}

/// A wrong method on the mounted path answers the typed 405 rather than a
/// handler-only verb, and a device asking the unmounted verb is not silently
/// served: the reach table names the read alone, so the write arms of this
/// family never resolve.
#[tokio::test]
async fn the_wrong_method_arm_keeps_the_two_gates_in_order() {
    let (app, _scratch) = app("bk-method");
    for device in [false, true] {
        let (status, body) = call(&app, Method::POST, "/backups/file", device).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(body["code"], METHOD_NOT_ALLOWED);
    }
    for path in ["/backups/file/export", "/backups/file/preview"] {
        let (status, _body) = call(&app, Method::POST, path, false).await;
        assert_ne!(
            status,
            StatusCode::OK,
            "{path} answers without a producer behind it"
        );
    }
}

/// The census row is the registration, and only the mounted verb is in it.
#[test]
fn the_census_carries_the_read_alone() {
    assert!(census_mounts("GET", "/backups/file"));
    assert!(!census_mounts("POST", "/backups/file"));
    for path in [
        "/backups/file/export",
        "/backups/file/preview",
        "/backups/file/apply",
    ] {
        assert!(!census_mounts("GET", path), "{path} is not mounted");
        assert!(!census_mounts("POST", path), "{path} has no producer");
    }
}

/// Go gates this family on reach only, never on a grant, so the mount earns no
/// row: a window with every switch off still reads its own catalog.
#[test]
fn no_grant_row_gates_the_family() {
    for row in GRANT_ROUTES {
        assert!(
            !row.path.starts_with("/backups"),
            "grant row {} {} gates a read Go leaves ungated",
            row.method,
            row.path
        );
    }
}
