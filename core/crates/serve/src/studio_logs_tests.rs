//! The logs route over the real router: the folders it names, the crash files
//! it lists, the bound that truncates them, and the refusal a kernel answers
//! when no shell stated a folder. The wire is what the window sees, so the key
//! set is asserted as JSON — the window reads camelCase and no gate compares
//! this pair (it is not declared READY in the wire-parity table).

use crate::router::{RouterConfig, build_router};
use crate::test_support::tempdir;
use axum::body::Body;
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use reasonix_config::RootEnv;
use reasonix_platform::fatallog::list_fatal_logs;
use reasonix_session::hub::{Hub, HubPaths};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tower::ServiceExt as _;

fn router(studio_crash_dir: Option<PathBuf>) -> axum::Router {
    let home = tempdir();
    let state_root = home.path().join("hub");
    fs::create_dir_all(&state_root).unwrap();
    build_router(
        Arc::new(Hub::new(HubPaths {
            state_root: state_root.clone(),
        })),
        RouterConfig {
            studio_crash_dir,
            config_binding: Some(RootEnv::for_home(&home.path().to_string_lossy())),
            ..RouterConfig::default()
        },
    )
}

fn get(path: &str) -> Request<Body> {
    Request::builder().uri(path).body(Body::empty()).unwrap()
}

async fn call(router: axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = router.oneshot(request).await.expect("router call");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

/// One crash file, as a launch that recorded a cause would leave it.
fn crash(crash_dir: &Path, name: &str, body: &[u8]) {
    fs::create_dir_all(crash_dir).unwrap();
    fs::write(crash_dir.join(name), body).unwrap();
}

fn names(body: &Value) -> Vec<String> {
    body["crashes"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|c| c["name"].as_str().expect("a name").to_owned())
        .collect()
}

#[tokio::test]
async fn the_answer_names_both_folders_and_the_file_waiting_in_one() {
    let home = tempdir();
    let logs = home.path().join("logs");
    let crash_dir = logs.join("crash");
    let body_bytes = b"fatal error: out of memory";
    crash(
        &crash_dir,
        "host-20261010T070806Z-2.31.0-100.log",
        body_bytes,
    );
    let (status, body) = call(router(Some(crash_dir.clone())), get("/studio/logs")).await;
    assert_eq!(status, StatusCode::OK, "answer: {body}");
    assert_eq!(body["dir"], logs.to_string_lossy().as_ref());
    assert_eq!(body["crashDir"], crash_dir.to_string_lossy().as_ref());
    assert_eq!(body["truncated"], false);
    assert_eq!(names(&body), ["host-20261010T070806Z-2.31.0-100.log"]);
    assert_eq!(body["crashes"][0]["bytes"], body_bytes.len() as u64);
    // RFC 3339 UTC: `2026-10-10T07:08:06Z` — no offset, no fraction.
    let at = body["crashes"][0]["at"].as_str().expect("a stamp");
    assert_eq!(at.len(), 20, "stamp: {at}");
    assert!(
        at.as_bytes()[4] == b'-' && at.as_bytes()[10] == b'T' && at.as_bytes()[19] == b'Z',
        "stamp: {at}"
    );
}

#[tokio::test]
async fn the_listing_keeps_the_newest_crash_first_and_drops_a_zero_length_one() {
    let home = tempdir();
    let crash_dir = home.path().join("logs").join("crash");
    crash(&crash_dir, "host-elder.log", b"the first cause");
    crash(&crash_dir, "host-younger.log", b"the second cause, longer");
    crash(&crash_dir, "host-empty.log", b"");
    crash(&crash_dir, "shell.log", b"not a crash file");
    let (_, body) = call(router(Some(crash_dir.clone())), get("/studio/logs")).await;
    let listed = names(&body);
    assert_eq!(listed.len(), 2, "answer: {body}");
    assert!(!listed.contains(&"host-empty.log".to_owned()));
    assert!(!listed.contains(&"shell.log".to_owned()));
    let (expected, _) = list_fatal_logs(&crash_dir);
    assert_eq!(
        listed,
        expected
            .iter()
            .map(|log| log.name.clone())
            .collect::<Vec<_>>(),
        "the route reordered what the platform listed newest-first"
    );
    let stamps: Vec<&str> = body["crashes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["at"].as_str().unwrap())
        .collect();
    assert!(
        stamps.windows(2).all(|pair| pair[0] >= pair[1]),
        "stamps not newest first: {stamps:?}"
    );
}

#[tokio::test]
async fn the_answer_reads_the_folder_the_shell_stated_and_not_a_name_of_its_own() {
    let home = tempdir();
    let crash_dir = home.path().join("StudioState").join("HostCrashes");
    crash(&crash_dir, "host-one.log", b"cause");
    let (_, body) = call(router(Some(crash_dir.clone())), get("/studio/logs")).await;
    assert_eq!(body["crashDir"], crash_dir.to_string_lossy().as_ref());
    assert_eq!(
        body["dir"],
        home.path().join("StudioState").to_string_lossy().as_ref()
    );
    assert_eq!(names(&body), ["host-one.log"]);
}

#[tokio::test]
async fn the_wire_carries_the_keys_the_window_reads() {
    let home = tempdir();
    let crash_dir = home.path().join("logs").join("crash");
    crash(&crash_dir, "host-one.log", b"cause");
    let (_, body) = call(router(Some(crash_dir)), get("/studio/logs")).await;
    let mut keys: Vec<String> = body
        .as_object()
        .expect("an object")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    assert_eq!(keys, ["crashDir", "crashes", "dir", "truncated"]);
    let mut crash_keys: Vec<String> = body["crashes"][0]
        .as_object()
        .expect("a crash")
        .keys()
        .cloned()
        .collect();
    crash_keys.sort();
    assert_eq!(crash_keys, ["at", "bytes", "name"]);
}

#[tokio::test]
async fn a_folder_that_was_never_written_lists_nothing_and_is_no_failure() {
    let home = tempdir();
    let crash_dir = home.path().join("logs").join("crash");
    let (status, body) = call(router(Some(crash_dir)), get("/studio/logs")).await;
    assert_eq!(status, StatusCode::OK, "answer: {body}");
    assert_eq!(body["truncated"], false);
    assert!(body["crashes"].is_array(), "answer: {body}");
    assert!(body["crashes"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_kernel_without_a_stated_folder_refuses_by_name() {
    let (status, body) = call(router(None), get("/studio/logs")).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "answer: {body}");
    assert_eq!(body["code"], "studio.no_logs");
}

#[tokio::test]
async fn the_listing_bound_reaches_the_window_saying_more_sits_outside_it() {
    let home = tempdir();
    let crash_dir = home.path().join("logs").join("crash");
    for index in 0..57 {
        crash(
            &crash_dir,
            &format!("host-{index:03}.log"),
            b"a cause worth reading",
        );
    }
    let (_, body) = call(router(Some(crash_dir)), get("/studio/logs")).await;
    assert_eq!(names(&body).len(), 50);
    assert_eq!(body["truncated"], true);
}

#[tokio::test]
async fn a_paired_device_never_reads_the_logs_answer() {
    let home = tempdir();
    let crash_dir = home.path().join("logs").join("crash");
    crash(&crash_dir, "host-one.log", b"cause");
    let mut request = Request::builder()
        .method(Method::GET)
        .uri("/studio/logs")
        .body(Body::empty())
        .unwrap();
    crate::reach::mark_device_reach(&mut request, "d1", 1);
    let (status, body) = call(router(Some(crash_dir)), request).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "answer: {body}");
    assert_eq!(body["code"], crate::refuse::DEVICE_HOST_ONLY);
}
