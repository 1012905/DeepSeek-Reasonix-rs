//! The pin and update-mode routes over the real router: the config they write,
//! the answer they give, the identities they refuse with, and the hold a version
//! move carries with it. The shell reads `pinned` back off `/studio/versions` and
//! `mode` off `/studio/update-mode`, so a value that lands nowhere — or survives
//! the move or the refusal that rejected it — is what this file watches for.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use serde_json::Value;
use tower::ServiceExt as _;

use reasonix_config::{Config, RootEnv};
use reasonix_session::hub::{Hub, HubOptions, HubPaths, ProviderPosture, RuntimeSpec};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};

use crate::appearance::{AppearanceRuntime, KernelLanguage};
use crate::router::{RouterConfig, build_router};
use crate::test_support::tempdir;
use crate::updater::pin::{self, VersionHold, held};
use crate::updater::store::{FsStore, InstallSystem, StoreError};
use crate::updater::updater_tests::{
    Mirror, host_platform_manifest, index_doc, index_row, publish_bundle, withdrawn_row,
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
    let store = FsStore::new(home.path().join("updates"), "2.10.0".to_owned()).expect("layout");
    let updater =
        Updater::new(UpdaterConfig::production("2.10.0".to_owned()), store).expect("updater");
    kernel_with(home, config, body, updater)
}

/// The router over a stated config body and an updater the case built itself.
fn kernel_with(
    home: tempfile::TempDir,
    config: PathBuf,
    body: &str,
    updater: Arc<Updater>,
) -> Kernel {
    if !config.as_os_str().is_empty() {
        fs::create_dir_all(config.parent().expect("a config lives in a home")).expect("temp home");
        fs::write(&config, body).expect("fixture config");
    }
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
    (kernel_with(home, config, "[desktop]\n", updater), mirror)
}

/// The config body a case starts a move from, holding `prior`.
fn pin_config(prior: &str) -> String {
    format!("[desktop]\npinned_version = \"{prior}\"\n")
}

/// A kernel whose updater installs a published bundle from a mirror, over the
/// config body the case states. This is the seam the hold sits behind: the pin
/// route and the move both write the one file, and `at_swap` carries what that
/// file held the moment the install applied — the Go case watched the same thing
/// from inside its apply closure.
struct Move {
    kernel: Kernel,
    mirror: Mirror,
    at_swap: Arc<Mutex<String>>,
}

impl Move {
    /// The hold the config carried when the swap ran, before any restore.
    fn held_at_swap(&self) -> String {
        self.at_swap.lock().expect("witness lock").clone()
    }
}

/// A kernel over a mirror that publishes both a newer and an older release, with
/// the swap applying through the real install layout.
async fn move_kernel(current: &str, body: &str) -> Move {
    move_kernel_at(current, body, None).await
}

/// The same, over an install seam that refuses the swap with `swap_refuses` as its
/// reason, so a case can watch what a move that did not land leaves behind.
async fn move_kernel_at(current: &str, body: &str, swap_refuses: Option<&str>) -> Move {
    let home = tempdir();
    let config = RootEnv::for_home(&home.path().to_string_lossy()).user_config_path();
    let mut mirror = Mirror::open(
        current,
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    publish_bundle(
        &mut mirror,
        "0.9.0",
        b"Reasonix Studio (Rust) 0.9.0 rollback bundle bytes",
    );
    publish_bundle(
        &mut mirror,
        "0.10.1",
        b"Reasonix Studio (Rust) 0.10.1 channel bundle bytes",
    );
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![
                index_row(&mirror.base, "0.10.1", "2026-12-05T00:00:00Z", None),
                index_row(&mirror.base, current, "2026-11-20T00:00:00Z", None),
                index_row(&mirror.base, "0.9.0", "2026-10-01T00:00:00Z", None),
            ],
            Vec::new(),
        ),
    );
    let store = FsStore::new(mirror.dir.path().join("updates"), current.to_owned())
        .expect("install layout");
    let at_swap = Arc::new(Mutex::new(String::new()));
    let install = Arc::new(WitnessedSwap {
        inner: store,
        config: config.clone(),
        at_swap: Arc::clone(&at_swap),
        refuse: swap_refuses.map(str::to_owned),
    });
    let updater = Updater::new(mirror.config.clone(), install).expect("updater");
    Move {
        kernel: kernel_with(home, config, body, updater),
        mirror,
        at_swap,
    }
}

/// The install seam the moves apply through: it records the hold the config
/// carries at the commit, and refuses the swap when the case asks it to.
struct WitnessedSwap {
    inner: Arc<FsStore>,
    config: PathBuf,
    at_swap: Arc<Mutex<String>>,
    refuse: Option<String>,
}

impl InstallSystem for WitnessedSwap {
    fn current_version(&self) -> String {
        self.inner.current_version()
    }

    fn staging_dir(&self) -> PathBuf {
        self.inner.staging_dir()
    }

    fn clean_staging(&self) -> Result<(), StoreError> {
        self.inner.clean_staging()
    }

    fn swap_in(&self, staged: &Path, new_version: &str) -> Result<(), StoreError> {
        *self.at_swap.lock().expect("witness lock") = pin::held(&self.config);
        match &self.refuse {
            Some(reason) => Err(StoreError::InstallerFailed(reason.clone())),
            None => self.inner.swap_in(staged, new_version),
        }
    }

    fn rollback(&self) -> Result<(), StoreError> {
        self.inner.rollback()
    }

    fn relaunch(&self) -> Result<(), StoreError> {
        self.inner.relaunch()
    }
}

/// The install route's answer for `body`, once the move settles: the pipeline runs
/// as a spawned task, so the case reads progress the way the shell polls it rather
/// than reaching into the updater.
async fn move_to(kernel: &Kernel, body: &str) -> Value {
    let (status, _, json) = call(kernel.router.clone(), install(body)).await;
    assert_eq!(status, StatusCode::ACCEPTED, "start refused: {json}");
    for _ in 0..250 {
        let request = Request::builder()
            .method(Method::GET)
            .uri("/update/install")
            .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .expect("a progress read");
        let (status, _, progress) = call(kernel.router.clone(), request).await;
        assert_eq!(status, StatusCode::OK, "progress read: {progress}");
        if matches!(
            progress["phase"].as_str(),
            Some("ready") | Some("error") | Some("cancelled")
        ) {
            return progress;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the move never settled: {body}");
}

/// Where a landed bundle sits: the active slot of the install the host stated.
fn active(mirror: &Mirror, version: &str) -> PathBuf {
    mirror
        .dir
        .path()
        .join("updates")
        .join("current")
        .join(format!("{version}.artifact"))
}

/// Reads the panel the way the shell does, so a case can show the hold the move
/// wrote is the hold the window is handed.
async fn panel(kernel: &Kernel) -> Value {
    let request = Request::builder()
        .method(Method::GET)
        .uri("/studio/versions")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .expect("a hub read");
    let (status, _, hub) = call(kernel.router.clone(), request).await;
    assert_eq!(status, StatusCode::OK, "answer: {hub}");
    hub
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

fn mode_post(body: &str) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri("/studio/update-mode")
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::from(body.to_owned()))
        .expect("a mode write")
}

fn mode_get() -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri("/studio/update-mode")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .expect("a mode read")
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

/// The mode as the file carries it, before this build decides what it means.
fn mode_on_disk(path: &Path) -> String {
    Config::load_for_edit(path).desktop.update_mode.clone()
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
        ["code", "error", "params"],
        "the envelope carries the identity, the account, and the detail the shell says"
    );
    assert_eq!(
        body["params"]["detail"].as_str(),
        body["error"].as_str(),
        "the interpolated detail is the account the kernel gave"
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
    assert_eq!(
        body["params"]["detail"].as_str(),
        Some("no writable user config resolved for this kernel"),
        "the shell sentence ends in the refusal a writer cannot act on: {body}"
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
    assert!(
        body["params"]["detail"].as_str().is_some_and(|text| text
            == body["error"].as_str().expect("an account")
            && !text.is_empty()),
        "the detail the shell interpolates is the file's own parse account: {body}"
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

/// The mode reads from the user's file alone, so a kernel with nothing stored
/// answers the default rather than refusing: the window asks this on every watch
/// tick, and an error there goes dark instead of asking again. No catalog stub is
/// wired because a read that reached the network could not answer at all here.
#[tokio::test]
async fn the_update_mode_reads_notify_when_nobody_chose() {
    let stored = kernel("[desktop]\n");
    let (status, _, body) = call(stored.router, mode_get()).await;
    assert_eq!(status, StatusCode::OK, "answer: {body}");
    assert_eq!(body["mode"], "notify");

    let absent = kernel("[desktop]\n");
    fs::remove_file(&absent.config).expect("a fixture to remove");
    let (status, _, body) = call(absent.router, mode_get()).await;
    assert_eq!(status, StatusCode::OK, "answer: {body}");
    assert_eq!(body["mode"], "notify", "no file is nobody's choice either");
}

/// A file the kernel cannot parse answers the safe mode rather than a refusal: a
/// panel showing "unknown" forever over one comma helps nobody, and the repair
/// lives behind another route. Go answers `notify` there, from recovered defaults.
#[tokio::test]
async fn an_unreadable_config_reads_as_manual() {
    let kernel = kernel("[desktop\nupdate_mode = \"download");
    let (status, _, body) = call(kernel.router, mode_get()).await;
    assert_eq!(status, StatusCode::OK, "answer: {body}");
    assert_eq!(
        body["mode"], "manual",
        "a kernel that cannot read the choice asks for nothing"
    );
}

/// Every mode the kernel offers is a value the file can hold, and a write answers
/// what the file reads now rather than echoing the body it was handed.
#[tokio::test]
async fn a_stored_mode_reads_back_unchanged() {
    let kernel = kernel("[desktop]\n");
    for chosen in ["manual", "notify", "download"] {
        let (status, _, body) = call(
            kernel.router.clone(),
            mode_post(&format!(r#"{{"mode":"{chosen}"}}"#)),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{chosen}: answer: {body}");
        assert_eq!(body["mode"], chosen, "{chosen}: the write answers the file");
        assert_eq!(mode_on_disk(&kernel.config), chosen);
        let (_, _, read) = call(kernel.router.clone(), mode_get()).await;
        assert_eq!(
            read["mode"], chosen,
            "{chosen}: the tick reads what the write stored"
        );
    }
}

/// A mode outside the three is not a choice anybody made: the write refuses it, so
/// the only way one gets into the file is by hand, and a hand-edited word reads as
/// the default rather than as itself.
#[tokio::test]
async fn a_stored_mode_nobody_can_have_chosen_reads_as_notify() {
    let prior = "[desktop]\nupdate_mode = \"sideways\"\n";
    let kernel = kernel(prior);
    let (status, _, body) = call(kernel.router.clone(), mode_get()).await;
    assert_eq!(status, StatusCode::OK, "answer: {body}");
    assert_eq!(body["mode"], "notify", "an unreadable word is no word");
    assert_eq!(
        fs::read_to_string(&kernel.config).expect("config"),
        prior,
        "a read writes nothing, not even a correction"
    );
}

/// The refused mode is the caller's to fix, so it carries no detail: the shell's
/// sentence for this code (`kernel.that_update_mode_is_not`) has no placeholder for
/// one, and the file the person has must stay exactly as it is.
#[tokio::test]
async fn an_unknown_mode_is_refused_and_writes_nothing() {
    let prior = "[desktop]\nupdate_mode = \"notify\"\n";
    let kernel = kernel(prior);
    let (status, _, body) = call(kernel.router, mode_post(r#"{"mode":"sideways"}"#)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "answer: {body}");
    assert_eq!(body["code"], "studio.update_mode_invalid");
    assert_eq!(
        body.as_object()
            .expect("an object")
            .keys()
            .collect::<Vec<_>>(),
        ["code", "error"],
        "the envelope carries the identity and the account, and nothing the shell cannot show"
    );
    assert!(
        body.get("params").is_none(),
        "an unknown mode has no detail to interpolate: {body}"
    );
    assert_eq!(
        fs::read_to_string(&kernel.config).expect("config"),
        prior,
        "a mode that was refused wrote nothing"
    );
}

/// A body that named no mode is the empty mode, which is no mode: Go's decoder
/// leaves the zero field and `SetMode` refuses it, so the choice a window makes by
/// sending nothing is never read as a change to the safe setting.
#[tokio::test]
async fn a_body_that_names_no_mode_is_refused_as_an_invalid_mode() {
    let kernel = kernel("[desktop]\nupdate_mode = \"download\"\n");
    let (status, _, body) = call(kernel.router, mode_post("{}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "answer: {body}");
    assert_eq!(body["code"], "studio.update_mode_invalid");
    assert_eq!(
        mode_on_disk(&kernel.config),
        "download",
        "a missing field is not a mode"
    );
}

/// A write the machine cannot make says so with the refusing writer's own account:
/// a launch that resolved no writable user config is not a person who picked a bad
/// mode, and the shell's sentence for this code ends in the detail.
#[tokio::test]
async fn a_mode_the_kernel_cannot_save_refuses_with_the_cause() {
    let home = tempdir();
    let kernel = kernel_at(home, PathBuf::new(), "[desktop]\n");
    let (status, _, body) = call(kernel.router, mode_post(r#"{"mode":"notify"}"#)).await;
    assert_eq!(
        status,
        StatusCode::NOT_IMPLEMENTED,
        "an unresolved target is not the caller's fault and not a disk that refused: {body}"
    );
    assert_eq!(body["code"], "studio.update_mode_save_failed");
    assert!(
        body["params"]["detail"].as_str().is_some_and(|text| text
            == body["error"].as_str().expect("an account")
            && !text.is_empty()),
        "the interpolated detail is the account the kernel gave: {body}"
    );
}

/// A file that needs repairing is the one condition with the one code wherever a
/// settings write meets it, and the path is what the shell's sentence asks for. The
/// hold's route says the same condition under its own code; this one carries the
/// file so the person can get to it.
#[tokio::test]
async fn a_config_that_needs_repair_is_never_overwritten_by_a_mode() {
    let broken = "[desktop\nupdate_mode = \"notify";
    let kernel = kernel(broken);
    let (status, _, body) = call(kernel.router, mode_post(r#"{"mode":"download"}"#)).await;
    assert_eq!(status, StatusCode::CONFLICT, "answer: {body}");
    assert_eq!(body["code"], "config.unparsed");
    assert_eq!(
        body["params"]["path"],
        kernel.config.to_string_lossy().as_ref(),
        "the refusal says which file to fix: {body}"
    );
    assert_eq!(
        fs::read_to_string(&kernel.config).expect("config"),
        broken,
        "a file the kernel cannot read back is never rewritten"
    );
}

#[tokio::test]
async fn an_undecodable_body_is_refused_without_touching_the_file() {
    let prior = "[desktop]\nupdate_mode = \"notify\"\n";
    let kernel = kernel(prior);
    let (status, _, body) = call(kernel.router, mode_post("not json")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "answer: {body}");
    assert_eq!(body["code"], crate::refuse::BAD_BODY);
    assert_eq!(
        fs::read_to_string(&kernel.config).expect("config"),
        prior,
        "a body the kernel could not read wrote nothing"
    );
}

#[tokio::test]
async fn a_wrong_method_on_the_mode_is_refused_with_the_envelope() {
    let kernel = kernel("[desktop]\n");
    let request = Request::builder()
        .method(Method::DELETE)
        .uri("/studio/update-mode")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .expect("a delete on a read/write route");
    let (status, _, body) = call(kernel.router, request).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "answer: {body}");
    assert_eq!(body["code"], crate::refuse::METHOD_NOT_ALLOWED);
}

/// The update mode decides what this machine does in the background, so it is the
/// person's on the host: a paired device is refused by the window-only table, and
/// the refusal lands before the handler rather than as a saved value.
#[tokio::test]
async fn a_paired_device_never_writes_the_update_mode() {
    let kernel = kernel("[desktop]\n");
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/studio/update-mode")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"mode":"download"}"#))
        .expect("a device write");
    crate::reach::mark_device_reach(&mut request, "d1", 1);
    let (status, _, body) = call(kernel.router, request).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "answer: {body}");
    assert_eq!(body["code"], crate::refuse::DEVICE_HOST_ONLY);
    assert_eq!(
        mode_on_disk(&kernel.config),
        "",
        "the refusal wrote no mode"
    );
}

/// Both methods sit behind the same guard as the hold's route: a launch that
/// declared no install has nothing to decide about, and the family is not even
/// mounted for it — `the_update_family_answers_only_for_a_host_that_owns_an_install`
/// is what a real router then says.
#[tokio::test]
async fn a_launch_with_no_install_refuses_the_mode_by_name() {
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

/// A start the updater refuses for a reason only it knows carries that reason into
/// the envelope the shell interpolates, under the status the identity decided.
#[tokio::test]
async fn a_refused_install_start_says_why_in_the_detail() {
    let response = super::install_refusal(crate::updater::InstallStartError::Rejected(
        "0.9.0 is older than the running 0.10.0".to_owned(),
    ));
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    let json: Value = serde_json::from_slice(&body).expect("a JSON refusal");
    assert_eq!(json["code"], "update.install_rejected");
    assert_eq!(
        json["params"]["detail"].as_str(),
        json["error"].as_str(),
        "the detail is the account, never a restatement of the code"
    );
    assert!(
        json["params"]["detail"]
            .as_str()
            .is_some_and(|text| text.contains("older than the running")),
        "the refusal carries the producer's own reason: {json}"
    );
}

/// The mapping's other identities keep their shape: a machine already busy is
/// refused apart, and its sentence asks for no detail this kernel never had.
#[tokio::test]
async fn a_busy_install_start_is_refused_without_an_invented_detail() {
    let response = super::install_refusal(crate::updater::InstallStartError::Running);
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body");
    let json: Value = serde_json::from_slice(&body).expect("a JSON refusal");
    assert_eq!(json["code"], "update.install_running");
    assert!(
        json.get("params").is_none(),
        "nothing to interpolate: {json}"
    );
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

/// Going back holds the machine on the release it chose: the window set one, the
/// move replaced it, and the panel reads the same file back. The write is at the
/// commit, which is where the swap found it already naming the new release.
#[tokio::test]
async fn a_rollback_move_holds_the_machine_on_the_release_it_landed() {
    let case = move_kernel("0.10.0", "[desktop]\n").await;
    let (status, _, body) = call(case.kernel.router.clone(), pin(r#"{"version":"0.10.0"}"#)).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "hold: {body}");
    assert_eq!(hold_on_disk(&case.kernel.config), "0.10.0");

    let progress = move_to(&case.kernel, r#"{"version":"0.9.0","rollback":true}"#).await;
    assert_eq!(progress["phase"], "ready", "move: {progress}");
    assert_eq!(
        case.held_at_swap(),
        "0.9.0",
        "the hold moved with the machine, not after it"
    );
    assert_eq!(
        hold_on_disk(&case.kernel.config),
        "0.9.0",
        "a rollback leaves the machine holding what it moved to"
    );
    assert_eq!(held(&case.kernel.config), "0.9.0");
    assert!(
        active(&case.mirror, "0.9.0").exists(),
        "the hold names a bundle that landed"
    );
    assert_eq!(panel(&case.kernel).await["pinned"], "0.9.0");
}

/// Going forward is the channel's decision rather than a held one, so the hold
/// naming the build the machine left is released by the move that replaces it.
#[tokio::test]
async fn a_forward_move_leaves_the_machine_no_hold() {
    let case = move_kernel("0.10.0", &pin_config("0.10.0")).await;
    let progress = move_to(&case.kernel, r#"{"version":"0.10.1"}"#).await;
    assert_eq!(progress["phase"], "ready", "move: {progress}");
    assert_eq!(
        case.held_at_swap(),
        "",
        "the hold was already gone when the build moved"
    );
    assert_eq!(
        hold_on_disk(&case.kernel.config),
        "",
        "a machine that moved forward follows the channel from there"
    );
    assert_eq!(held(&case.kernel.config), "");
    assert!(
        active(&case.mirror, "0.10.1").exists(),
        "the forward move landed before the hold was released"
    );
}

/// A move that changes no value writes no config at all. This file cannot be
/// round-tripped, so any save attempt would have ended the move in failure: the
/// ready phase is what proves nothing was written.
#[tokio::test]
async fn a_move_that_holds_nothing_new_writes_no_config() {
    let broken = "[desktop\npinned_version = \"2.4.0";
    let case = move_kernel("0.10.0", broken).await;
    let progress = move_to(&case.kernel, r#"{"version":"0.10.1"}"#).await;
    assert_eq!(progress["phase"], "ready", "move: {progress}");
    assert_eq!(
        fs::read_to_string(&case.kernel.config).expect("config"),
        broken,
        "an unchanged hold is never rewritten, let alone over a file needing repair"
    );
    assert!(active(&case.mirror, "0.10.1").exists());
}

/// A swap that refuses puts the prior hold back: the machine is still running what
/// it was running, so the hold it had is still the hold it means to boot.
#[tokio::test]
async fn a_swap_that_refuses_puts_the_prior_hold_back() {
    let case = move_kernel_at("0.10.0", &pin_config("0.10.0"), Some("the swap refused")).await;
    let progress = move_to(&case.kernel, r#"{"version":"0.9.0","rollback":true}"#).await;
    assert_eq!(progress["phase"], "error", "move: {progress}");
    assert_eq!(progress["code"], "update.installer_failed");
    assert_eq!(
        case.held_at_swap(),
        "0.9.0",
        "the hold was written before the swap, which is what the restore has to undo"
    );
    assert_eq!(
        hold_on_disk(&case.kernel.config),
        "0.10.0",
        "a move that did not land holds nothing it did not move onto"
    );
    assert!(!active(&case.mirror, "0.9.0").exists(), "the swap refused");
}

/// The same failure from a machine that held nothing leaves nothing behind, rather
/// than the hold a half-finished rollback would otherwise have invented.
#[tokio::test]
async fn a_failed_move_leaves_no_hold_behind() {
    let case = move_kernel_at("0.10.0", &pin_config(""), Some("the swap refused")).await;
    let progress = move_to(&case.kernel, r#"{"version":"0.9.0","rollback":true}"#).await;
    assert_eq!(progress["phase"], "error", "move: {progress}");
    assert_eq!(
        case.held_at_swap(),
        "0.9.0",
        "the write landed at the commit"
    );
    assert_eq!(
        hold_on_disk(&case.kernel.config),
        "",
        "the restore wrote back the absence the move overwrote"
    );
}

/// A config that refuses the hold stops the move instead of landing a build no hold
/// describes: the two change together or neither of them does.
#[tokio::test]
async fn a_hold_the_config_refuses_stops_the_move_before_the_swap() {
    let broken = "[desktop\npinned_version = \"2.4.0";
    let case = move_kernel("0.10.0", broken).await;
    let progress = move_to(&case.kernel, r#"{"version":"0.9.0","rollback":true}"#).await;
    assert_eq!(progress["phase"], "error", "move: {progress}");
    assert_eq!(progress["code"], "update.hold_refused");
    assert!(
        progress["err"]
            .as_str()
            .is_some_and(|account| !account.is_empty()),
        "the config layer's own account rides along: {progress}"
    );
    assert_eq!(
        case.held_at_swap(),
        "",
        "the swap was never reached, so nothing was witnessed at it"
    );
    assert_eq!(
        fs::read_to_string(&case.kernel.config).expect("config"),
        broken,
        "the refusal wrote nothing"
    );
    assert!(
        !active(&case.mirror, "0.9.0").exists(),
        "a move that could not carry its hold never touched the install"
    );
}

/// The move writes the hold through the config's own lock rather than a lock of the
/// updater's, so an install cannot step on a pin the window is saving or lose one
/// to it.
#[test]
fn the_move_writes_the_hold_under_the_configs_own_lock() {
    let home = tempdir();
    let binding = RootEnv::for_home(&home.path().to_string_lossy());
    let config = binding.user_config_path();
    fs::create_dir_all(config.parent().expect("a config lives in a home")).expect("mkdir");
    fs::write(&config, pin_config("0.10.0")).expect("fixture config");
    let appearance = Arc::new(AppearanceRuntime::new(
        config.clone(),
        binding,
        home.path().join("appearance"),
        Arc::new(KernelLanguage::new(
            "",
            Arc::new(|preference: &str| preference.to_owned()),
        )),
    ));

    let guard = appearance.write_lock();
    let landed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let writer = Arc::clone(&appearance);
    let watched = Arc::clone(&landed);
    let move_thread = std::thread::spawn(move || {
        writer.set_held("0.9.0").expect("the hold lands");
        watched.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !landed.load(std::sync::atomic::Ordering::Relaxed),
        "the move wrote the hold past the config lock"
    );
    assert_eq!(
        held(&config),
        "0.10.0",
        "a held lock is not written through"
    );

    drop(guard);
    move_thread
        .join()
        .expect("the writer lands once the lock frees");
    assert_eq!(held(&config), "0.9.0");
}

// The restart guard: `/update/restart` must ask before it ends running work.

struct NullSink;

impl reasonix_agent::sink::Sink for NullSink {
    fn emit(&self, _event: reasonix_contract::eventwire::event::Event) {}
    fn record_memory_recall(&self, _audit: reasonix_contract::memory_recall::MemoryRecallAudit) {}
}

struct NullBroadcaster;

impl reasonix_session::fanout::BroadcasterHandle for NullBroadcaster {
    fn subscribe(
        &self,
        _mode: reasonix_session::fanout::SubscriptionMode,
    ) -> reasonix_session::fanout::Subscription {
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        reasonix_session::fanout::Subscription::new(Box::new(rx), Box::new(|| {}))
    }
    fn watermark(&self) -> i64 {
        0
    }
    fn replay(&self, _after: i64) -> (Vec<bytes::Bytes>, bool) {
        (Vec::new(), true)
    }
}

struct TestKit;

impl reasonix_session::hub::RuntimeKitFactory for TestKit {
    fn kit(&self) -> reasonix_session::hub::RuntimeKit {
        reasonix_session::hub::RuntimeKit {
            broadcaster: Arc::new(NullBroadcaster),
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

/// The install seam that can fail the relaunch, for the arm that proves the
/// commit's own error identities survived the guard.
struct FailingRelaunch {
    inner: Arc<FsStore>,
    detail: String,
}

impl InstallSystem for FailingRelaunch {
    fn current_version(&self) -> String {
        self.inner.current_version()
    }

    fn staging_dir(&self) -> PathBuf {
        self.inner.staging_dir()
    }

    fn clean_staging(&self) -> Result<(), StoreError> {
        self.inner.clean_staging()
    }

    fn swap_in(&self, staged: &Path, new_version: &str) -> Result<(), StoreError> {
        self.inner.swap_in(staged, new_version)
    }

    fn rollback(&self) -> Result<(), StoreError> {
        self.inner.rollback()
    }

    fn relaunch(&self) -> Result<(), StoreError> {
        Err(StoreError::InstallerFailed(self.detail.clone()))
    }
}

/// A launch with both halves the restart reads: an updater that lands a real
/// bundle, and a hub holding one local runtime the case can put work on. The
/// census is the hub's because the restart is a process verb — it ends every
/// pane, not only the one that asked for it.
struct Machine {
    router: axum::Router,
    hub: Arc<Hub>,
    ctrl: Arc<reasonix_session::turns::TurnController>,
    _mirror: Mirror,
    home: tempfile::TempDir,
}

/// A machine over a stated install seam; `relaunch_fails` names the detail the
/// commit answers with, `None` leaving the build's own `NotSupported`.
async fn machine(current: &str, relaunch_fails: Option<&str>) -> Machine {
    let home = tempdir();
    let config = RootEnv::for_home(&home.path().to_string_lossy()).user_config_path();
    fs::create_dir_all(config.parent().expect("a config lives in a home")).expect("temp home");
    fs::write(&config, "[desktop]\n").expect("fixture config");
    let mut mirror = Mirror::open(
        current,
        Some(host_platform_manifest(
            "http://127.0.0.1:1",
            "app.bin",
            "a".repeat(64),
            1,
        )),
        None,
    )
    .await;
    publish_bundle(
        &mut mirror,
        "0.10.1",
        b"Reasonix Studio (Rust) 0.10.1 channel bundle bytes",
    );
    mirror.json(
        "/studio-versions.json",
        &index_doc(
            vec![
                index_row(&mirror.base, "0.10.1", "2026-12-05T00:00:00Z", None),
                index_row(&mirror.base, current, "2026-11-20T00:00:00Z", None),
            ],
            Vec::new(),
        ),
    );
    let store = FsStore::new(mirror.dir.path().join("updates"), current.to_owned())
        .expect("install layout");
    let updater = match relaunch_fails {
        Some(detail) => Updater::new(
            mirror.config.clone(),
            Arc::new(FailingRelaunch {
                inner: store,
                detail: detail.to_owned(),
            }),
        )
        .expect("updater"),
        None => Updater::new(mirror.config.clone(), store).expect("updater"),
    };
    let workspace = home.path().join("ws");
    fs::create_dir_all(&workspace).expect("runtime workspace");
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: home.path().join("state"),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: workspace.to_string_lossy().into_owned(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(TestKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    let opened = hub
        .open_runtime(OpenRuntimeRequest {
            root: workspace.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the local runtime opens");
    let ctrl = hub
        .turn_controller(RuntimeId(opened.id.clone()))
        .expect("the open runtime answers");
    let router = build_router(
        hub.clone(),
        RouterConfig {
            token: TOKEN.to_owned(),
            updater: Some(updater),
            config_path: Some(config),
            config_binding: Some(RootEnv::for_home(&home.path().to_string_lossy())),
            ..RouterConfig::default()
        },
    );
    Machine {
        router,
        hub,
        ctrl,
        _mirror: mirror,
        home,
    }
}

/// Drives a real bundle to the state the restart is built for, reading progress
/// the way the shell polls it rather than reaching into the updater.
async fn land(machine: &Machine, version: &str) {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/update/install")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(format!(r#"{{"version":"{version}"}}"#)))
        .expect("an install start");
    let (status, _, json) = call(machine.router.clone(), request).await;
    assert_eq!(status, StatusCode::ACCEPTED, "start refused: {json}");
    for _ in 0..250 {
        let progress = Request::builder()
            .method(Method::GET)
            .uri("/update/install")
            .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .expect("a progress read");
        let (status, _, body) = call(machine.router.clone(), progress).await;
        assert_eq!(status, StatusCode::OK, "progress read: {body}");
        if matches!(
            body["phase"].as_str(),
            Some("ready") | Some("error") | Some("cancelled")
        ) {
            assert_eq!(body["phase"], "ready", "the move did not land: {body}");
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the move never settled");
}

async fn restart_at(machine: &Machine, body: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/update/restart")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .expect("a restart");
    let (status, _, json) = call(machine.router.clone(), request).await;
    (status, json)
}

/// Work running and no `force` is the case the shell was written for: the
/// restart is refused with the count it asks the person to confirm.
#[tokio::test]
async fn a_restart_while_work_runs_asks_first_with_the_count() {
    let machine = machine("0.10.0", None).await;
    land(&machine, "0.10.1").await;
    assert!(machine.ctrl.try_admit(), "the turn is admitted");

    let (status, body) = restart_at(&machine, r#"{"version":"0.10.1"}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "answer: {body}");
    assert_eq!(body["code"], "update.restart_busy");
    assert_eq!(body["params"]["n"], 1, "the shell reads params.n: {body}");

    // A second running pane raises the count rather than the identity: the
    // restart is a process verb, so the census is the hub's whole set.
    let root2 = machine.home.path().join("ws2");
    fs::create_dir_all(&root2).expect("second workspace");
    let second = machine
        .hub
        .open_runtime(OpenRuntimeRequest {
            root: root2.to_string_lossy().into_owned(),
            ..OpenRuntimeRequest::default()
        })
        .expect("the second runtime opens");
    let second_ctrl = machine
        .hub
        .turn_controller(RuntimeId(second.id))
        .expect("the second runtime answers");
    assert!(second_ctrl.try_admit(), "the second turn is admitted");
    let (status, body) = restart_at(&machine, r#"{"version":"0.10.1"}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "answer: {body}");
    assert_eq!(body["params"]["n"], 2, "the census is process-wide: {body}");

    // The refusal committed nothing: the verified release is still waiting.
    let progress = Request::builder()
        .method(Method::GET)
        .uri("/update/install")
        .header(AUTHORIZATION, format!("Bearer {TOKEN}"))
        .body(Body::empty())
        .expect("a progress read");
    let (_, _, body) = call(machine.router.clone(), progress).await;
    assert_eq!(body["phase"], "ready", "the refusal moved state: {body}");
}

/// `force` is the person saying they have seen it: the guard steps aside and the
/// commit answers as it does when nothing runs.
#[tokio::test]
async fn a_forced_restart_passes_the_guard() {
    let machine = machine("0.10.0", None).await;
    land(&machine, "0.10.1").await;
    assert!(machine.ctrl.try_admit(), "the turn is admitted");

    let (status, body) = restart_at(&machine, r#"{"version":"0.10.1","force":true}"#).await;
    assert_eq!(status, StatusCode::ACCEPTED, "answer: {body}");
    assert_ne!(body["code"], "update.restart_busy");
}

/// The regression arm: an idle kernel answers exactly as it did before the guard.
#[tokio::test]
async fn an_idle_restart_is_unchanged() {
    let machine = machine("0.10.0", None).await;
    land(&machine, "0.10.1").await;

    let (status, body) = restart_at(&machine, r#"{"version":"0.10.1"}"#).await;
    assert_eq!(status, StatusCode::ACCEPTED, "answer: {body}");
}

/// The commit's own identities keep their status and code beside the new guard.
#[tokio::test]
async fn the_restart_commit_keeps_its_other_refusal_identities() {
    // Nothing was ever downloaded: the wait has no release in it.
    let idle = machine("0.10.0", None).await;
    let (status, body) = restart_at(&idle, r#"{"version":"0.10.1"}"#).await;
    assert_eq!(status, StatusCode::CONFLICT, "answer: {body}");
    assert_eq!(body["code"], "update.nothing_ready");

    // A relaunch boundary that fails is the updater's own error, not a busy word.
    let failing = machine("0.10.0", Some("no successor process")).await;
    land(&failing, "0.10.1").await;
    let (status, body) = restart_at(&failing, r#"{"version":"0.10.1"}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "answer: {body}");
    assert_eq!(body["code"], "update.installer_failed");
}
