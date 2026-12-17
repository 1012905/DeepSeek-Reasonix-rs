//! `POST /skills/{name}/update/plan` and `POST /skills/{name}/update/apply`
//! through the production router, over a skill the install path really recorded.
//!
//! The pair is the window's own act, so what is tested here is that each refusal
//! carries the identity the pane branches on (`ui/SkillUpdate.vue:9` reads
//! `skills.update_plan_stale` out of the envelope) and that a refused update moves
//! no byte. The updater machine itself — digests, the swap, the record retry — is
//! `reasonix-ext`'s `skillupdate` suite; these tests own the wire in front of it.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use reasonix_config::RootEnv;
use reasonix_config::paths::DirEnv;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::GRANT_ROUTES;
use reasonix_serve::reach::{host_only_route, mark_device_reach, window_route};
use reasonix_serve::refuse::{
    BAD_BODY, DEVICE_HOST_ONLY, METHOD_NOT_ALLOWED, SKILLS_UPDATE_BAD_NAME,
    SKILLS_UPDATE_NEEDS_CONFIRM, SKILLS_UPDATE_NOT_LOCAL, SKILLS_UPDATE_NOT_RECORDED,
    SKILLS_UPDATE_PLAN_REQUIRED, SKILLS_UPDATE_PLAN_STALE, SKILLS_UPDATE_SOURCE_MISSING,
    SKILLS_UPDATE_TOO_LARGE,
};
use reasonix_serve::router::{RouterConfig, build_router_with_token_mode};
use reasonix_session::fanout::BroadcasterHandle;
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::{OpenRuntimeRequest, RuntimeId};
use tempfile::TempDir;
use tower::ServiceExt as _;

use reasonix_agent::sink::Sink;
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct Kit {
    bc: Arc<Broadcaster>,
}

impl RuntimeKitFactory for Kit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: self.bc.clone() as Arc<dyn BroadcasterHandle>,
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create skill-update test temp dir")
}

/// A profile whose home is the temp dir, so the record the updater reads is the
/// one this file wrote and the copy it swaps is under this dir.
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
    home: PathBuf,
    /// Where a source folder lives that is not the installed copy.
    src: PathBuf,
    _scratch: TempDir,
}

impl Surface {
    /// The installed copy: the global skills dir under the Reasonix home, which is
    /// the one folder the updater and the record both address.
    fn installed(&self, name: &str) -> PathBuf {
        self.home.join("skills").join(name)
    }

    fn write_src(&self, rel: &str, body: &str) {
        let path = self.src.join(rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create source folder");
        std::fs::write(&path, body).expect("write source");
    }
}

/// The surface under `reasonix serve --auth token` (`serve_host.rs:64`), which is
/// the boot where the launch-token claim on these routes can be shown.
fn surface(name: &str) -> Surface {
    let tmp = scratch(name);
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let src = tmp.path().join("src");
    std::fs::create_dir_all(&src).expect("create source");
    let root = workspace.to_string_lossy().into_owned();
    let binding = binding(&home);
    let bc = Arc::new(Broadcaster::new());
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: tmp.path().join("state"),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: String::new(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: root.clone(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(Kit { bc: bc.clone() }),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root: root.clone(),
        ..OpenRuntimeRequest::default()
    })
    .expect("runtime opens");
    hub.turn_controller(RuntimeId("r1".to_owned()))
        .expect("turn controller");
    hub.runtimes()
        .into_iter()
        .find(|row| row.id == "r1")
        .expect("the opened runtime is listed");
    let home_dir = binding.dir(reasonix_config::RootId::Home);
    std::fs::create_dir_all(&home_dir).expect("create the reasonix home the route reads");
    Surface {
        app: build_router_with_token_mode(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(binding),
                config_path: Some(home.join("reasonix.toml")),
                ..RouterConfig::default()
            },
            true,
        ),
        home: home_dir,
        src,
        _scratch: tmp,
    }
}

/// Installs `name` from `<scratch>/src` through the writer that gave the record
/// its first production call site, so the route under test reads a lock the
/// kernel actually wrote rather than one this file typed out.
fn install(surface: &Surface, name: &str) {
    surface.write_src("SKILL.md", &skill_md("v1"));
    let _plan = reasonix_ext::skill::install::install(
        &surface.home,
        &reasonix_ext::skill::install::Request {
            name: name.to_owned(),
            source: surface.src.clone(),
            mode: reasonix_ext::skill::install::Mode::Copy,
            expect_digest: None,
        },
    )
    .expect("the local install lands");
}

fn skill_md(body: &str) -> String {
    format!("---\ndescription: Reads a PDF\n---\n{body}\n")
}

fn plan_path(name: &str) -> String {
    format!("/rt/r1/skills/{name}/update/plan")
}

fn apply_path(name: &str) -> String {
    format!("/rt/r1/skills/{name}/update/apply")
}

async fn read_envelope(response: Response) -> (StatusCode, Vec<u8>, serde_json::Value) {
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    (
        status,
        bytes.to_vec(),
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
    device: bool,
) -> (StatusCode, Vec<u8>, serde_json::Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(raw.to_owned()))
        .expect("static request");
    if device {
        mark_device_reach(&mut request, "d1", 1);
    }
    let response = app.clone().oneshot(request).await.expect("router call");
    read_envelope(response).await
}

/// The shell's own call: no body beyond `{}` (`port/sse_ext.ts:37`).
async fn plan(app: &Router, name: &str) -> (StatusCode, serde_json::Value) {
    let (status, _, json) = send(app, Method::POST, &plan_path(name), "{}", false).await;
    (status, json)
}

async fn apply(app: &Router, name: &str, raw: &str) -> (StatusCode, serde_json::Value) {
    let (status, _, json) = send(app, Method::POST, &apply_path(name), raw, false).await;
    (status, json)
}

fn keys(body: &serde_json::Value) -> BTreeSet<String> {
    body.as_object()
        .expect("an object body")
        .keys()
        .cloned()
        .collect()
}

/// The plan the pane draws, over the wire the shell declared
/// (`port/skill.ts:37-53`): every field by its JSON name, and a `changes` list
/// even when there is nothing to change.
#[tokio::test]
async fn a_recorded_skill_answers_the_plan_the_window_reads() {
    let surface = surface("skill-update-plan");
    install(&surface, "pdf");
    surface.write_src("SKILL.md", &skill_md("v2"));
    surface.write_src("assets/reference.txt", "new\n");
    let copy = surface.installed("pdf");
    let before = std::fs::read(copy.join("SKILL.md")).expect("installed copy");

    let (status, json) = plan(&surface.app, "pdf").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        keys(&json),
        [
            "name",
            "source",
            "state",
            "changes",
            "overwritesLocal",
            "planId"
        ]
        .iter()
        .map(|k| (*k).to_owned())
        .collect::<BTreeSet<String>>(),
        "the shell's declared shape, no extra row"
    );
    assert_eq!(json["name"], "pdf", "{json}");
    assert_eq!(json["source"], &*surface.src.to_string_lossy(), "{json}");
    assert_eq!(json["state"], "source_changed", "{json}");
    assert_eq!(json["overwritesLocal"], false, "{json}");
    let changes = json["changes"].as_array().expect("a list");
    let listed: BTreeMap<String, String> = changes
        .iter()
        .map(|row| {
            (
                row["path"].as_str().expect("path").to_owned(),
                row["kind"].as_str().expect("kind").to_owned(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            ("SKILL.md".to_owned(), "changed".to_owned()),
            ("assets/reference.txt".to_owned(), "added".to_owned()),
        ]
        .into_iter()
        .collect::<BTreeMap<String, String>>(),
        "a plan lists the files it touches, not the folders holding them"
    );
    assert_eq!(json["changes"][0]["code"], false, "{json}");
    assert!(
        json["changes"][0]["diff"]
            .as_str()
            .is_some_and(|diff| diff.contains("v2")),
        "a Markdown change carries the diff the pane shows: {json}"
    );
    assert!(!json["planId"].as_str().unwrap_or("").is_empty());
    assert_eq!(
        std::fs::read(copy.join("SKILL.md")).expect("copy after"),
        before,
        "planning read both trees and wrote neither"
    );
}

/// The name the pane was shown but the record does not hold: 404 under the
/// family's own code, not the generic `request.not_found` the removal lane uses,
/// because there is a record to look in and it answered nothing.
#[tokio::test]
async fn a_skill_with_no_record_answers_the_not_recorded_code() {
    let surface = surface("skill-update-unrecorded");
    let (status, json) = plan(&surface.app, "ghost").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_NOT_RECORDED, "{json}");
    assert_eq!(
        keys(&json),
        ["code", "error"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<String>>(),
        "Go sends the sentinel's text with no params (skill_update.go:71)"
    );
    let (status, json) = apply(&surface.app, "ghost", r#"{"planId":"deadbeef"}"#).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_NOT_RECORDED, "{json}");
    assert!(
        !surface.installed("ghost").exists(),
        "the refusal created no skill folder"
    );
}

/// A name that could never be a skill is the update family's own 400, and it is
/// answered before the record is opened: the two are different things to fix.
#[tokio::test]
async fn a_name_the_skills_folder_cannot_hold_is_the_bad_name_arm() {
    let surface = surface("skill-update-bad-name");
    for spelled in ["two%20words", "%21bogus"] {
        let (status, json) = plan(&surface.app, spelled).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{spelled} -> {json}");
        assert_eq!(json["code"], SKILLS_UPDATE_BAD_NAME, "{spelled} -> {json}");
    }
    let (status, json) = apply(&surface.app, "two%20words", r#"{"planId":"x"}"#).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_BAD_NAME, "{json}");
}

/// The body arm Go answers before the updater runs: an apply carries the plan it
/// answers, so a body that named none is no request at all, and a body that did
/// not read is the shared bad-body identity.
#[tokio::test]
async fn an_apply_without_a_plan_id_is_refused_before_the_updater_runs() {
    let surface = surface("skill-update-plan-required");
    install(&surface, "pdf");
    surface.write_src("SKILL.md", &skill_md("v2"));
    for raw in ["{}", r#"{"planId":"   "}"#, r#"{"plan":"x"}"#] {
        let (status, json) = apply(&surface.app, "pdf", raw).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{raw} -> {json}");
        assert_eq!(json["code"], SKILLS_UPDATE_PLAN_REQUIRED, "{raw} -> {json}");
        assert_eq!(
            keys(&json),
            ["code", "error"]
                .iter()
                .map(|k| (*k).to_owned())
                .collect::<BTreeSet<String>>(),
            "{raw} -> {json}"
        );
    }
    for raw in ["not json at all", ""] {
        let (status, json) = apply(&surface.app, "pdf", raw).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{raw} -> {json}");
        assert_eq!(json["code"], BAD_BODY, "{raw} -> {json}");
    }
    assert_eq!(
        std::fs::read(surface.installed("pdf").join("SKILL.md")).expect("copy"),
        skill_md("v1").into_bytes(),
        "no refused apply moved the copy"
    );
}

/// Anything that moved after the plan was shown makes the apply stale rather than
// carrying out something nobody reviewed; the re-plan is the way forward.
#[tokio::test]
async fn an_apply_of_a_plan_that_no_longer_describes_the_disk_is_stale() {
    let surface = surface("skill-update-stale");
    install(&surface, "pdf");
    surface.write_src("SKILL.md", &skill_md("v2"));
    let (status, shown) = plan(&surface.app, "pdf").await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let shown_id = shown["planId"].as_str().expect("a plan id").to_owned();

    // The source moves again between the showing and the apply.
    surface.write_src("SKILL.md", &skill_md("v3"));
    let (status, json) = apply(
        &surface.app,
        "pdf",
        &format!(r#"{{"planId":"{shown_id}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_PLAN_STALE, "{json}");
    assert_eq!(
        std::fs::read(surface.installed("pdf").join("SKILL.md")).expect("copy"),
        skill_md("v1").into_bytes(),
        "a stale apply touched nothing"
    );

    let (status, fresh) = plan(&surface.app, "pdf").await;
    assert_eq!(status, StatusCode::OK, "{fresh}");
    assert_ne!(
        fresh["planId"].as_str().expect("id"),
        shown_id.as_str(),
        "the id describes what it shows, so a moved source moves it"
    );
    let fresh_id = fresh["planId"].as_str().expect("id").to_owned();
    let (status, json) = apply(
        &surface.app,
        "pdf",
        &format!(r#"{{"planId":"{fresh_id}"}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["updated"], true, "{json}");
    assert_eq!(
        std::fs::read(surface.installed("pdf").join("SKILL.md")).expect("copy after"),
        skill_md("v3").into_bytes(),
        "the plan re-shown over the same disk applies"
    );
}

/// An edited installed copy is the arm with a confirmation in front of it: the
/// plan says so, the bare apply refuses, and the confirmed one replaces the edit
/// and rewrites the record so the copy reads as in sync afterwards.
#[tokio::test]
async fn replacing_an_edited_copy_needs_the_confirmation_the_plan_announced() {
    let surface = surface("skill-update-confirm");
    install(&surface, "pdf");
    surface.write_src("SKILL.md", &skill_md("v2"));
    let copy = surface.installed("pdf");
    std::fs::write(copy.join("SKILL.md"), skill_md("my own edit")).expect("edit the copy");

    let (status, shown) = plan(&surface.app, "pdf").await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["state"], "diverged", "{shown}");
    assert_eq!(shown["overwritesLocal"], true, "{shown}");
    let id = shown["planId"].as_str().expect("id").to_owned();

    let (status, json) = apply(&surface.app, "pdf", &format!(r#"{{"planId":"{id}"}}"#)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_NEEDS_CONFIRM, "{json}");
    assert_eq!(
        std::fs::read(copy.join("SKILL.md")).expect("edit after refusal"),
        skill_md("my own edit").into_bytes(),
        "the refused apply left the edit in place"
    );

    let (status, json) = apply(
        &surface.app,
        "pdf",
        &format!(r#"{{"planId":"{id}","overwriteLocal":true}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["name"], "pdf", "{json}");
    assert_eq!(json["updated"], true, "{json}");
    assert_eq!(
        std::fs::read(copy.join("SKILL.md")).expect("copy after apply"),
        skill_md("v2").into_bytes(),
        "the confirmed apply carried the source in"
    );
    let (status, again) = plan(&surface.app, "pdf").await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["state"], "synced", "{again}");
    assert_eq!(
        again["changes"].as_array().expect("list").len(),
        0,
        "{again}"
    );
    let recorded = reasonix_ext::skilllock::find(&surface.home, "pdf", "global")
        .expect("the record reads")
        .expect("the apply re-entered it");
    assert_eq!(
        recorded.digest,
        reasonix_ext::skilllock::digest(&surface.src).expect("source digest"),
        "the record now names the material that is installed, which is what lets \
         the next update be a copy rather than a guess"
    );
}

/// A recorded source folder that is gone, and a copy that was never a folder, are
/// the two conflicts a pane has to phrase differently: one asks the person to
/// reinstall, the other says this skill was not ours to update.
#[tokio::test]
async fn a_gone_source_and_an_unlocal_copy_are_their_own_two_answers() {
    let surface = surface("skill-update-source-gone");
    install(&surface, "pdf");
    std::fs::remove_dir_all(&surface.src).expect("remove the source");
    let (status, json) = plan(&surface.app, "pdf").await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_SOURCE_MISSING, "{json}");

    // The record holds, the installed copy is a flat file the swap could not
    // replace by renaming a folder.
    std::fs::create_dir_all(surface.src.join("keep")).expect("recreate source");
    std::fs::write(surface.src.join("keep/SKILL.md"), skill_md("v1")).expect("source file");
    std::fs::remove_dir_all(surface.installed("pdf")).expect("remove the copy");
    std::fs::write(surface.installed("pdf"), "not a folder").expect("write a file");
    let (status, json) = plan(&surface.app, "pdf").await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_NOT_LOCAL, "{json}");
    assert!(
        surface.installed("pdf").is_file(),
        "a refusal leaves the oddity for the person to read"
    );
}

/// The record of a link install says the copy is the source, so there is nothing
/// to copy: the updater answers its own code rather than the not-recorded one, and
/// no lock row is rewritten on the way.
#[tokio::test]
async fn a_linked_skill_is_not_the_update_case_the_pane_offers() {
    let surface = surface("skill-update-linked");
    std::fs::write(surface.src.join("SKILL.md"), skill_md("v1")).expect("source file");
    std::fs::create_dir_all(surface.home.join("skills")).expect("skills dir");
    std::fs::create_dir_all(surface.installed("pdf")).expect("installed folder");
    let recorded = reasonix_ext::skilllock::Entry {
        name: "pdf".to_owned(),
        scope: "global".to_owned(),
        source: surface.src.to_string_lossy().into_owned(),
        mode: "link".to_owned(),
        digest: reasonix_ext::skilllock::digest(&surface.src).expect("digest"),
        installed_at: chrono::Utc::now().fixed_offset(),
    };
    reasonix_ext::skilllock::record(&surface.home, recorded).expect("record the link");

    let (status, json) = plan(&surface.app, "pdf").await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_NOT_LOCAL, "{json}");
    assert_eq!(
        reasonix_ext::skilllock::find(&surface.home, "pdf", "global")
            .expect("lock reads")
            .expect("row holds")
            .mode,
        "link",
        "planning rewrote no mode"
    );
}

/// The two arms no seeded disk reaches cheaply, pinned at the mapper: an oversized
/// skill is 413 rather than a truncated plan, and an unclassifiable failure is the
/// family's own code carrying the producer's sentence as `params.detail`.
#[tokio::test]
async fn the_oversized_and_unclassifiable_arms_carry_their_own_codes() {
    let response =
        reasonix_serve::refuse::skill_update(&reasonix_ext::skillupdate::Error::TooLarge);
    let (status, _, json) = read_envelope(response).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_TOO_LARGE, "{json}");
    assert!(json["params"].is_null(), "no params on this arm: {json}");

    let failed = reasonix_ext::skillupdate::Error::Failed {
        cause: ": rename staging back over pdf failed".to_owned(),
    };
    let (status, _, json) = read_envelope(reasonix_serve::refuse::skill_update(&failed)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
    assert_eq!(
        json["code"],
        reasonix_serve::refuse::SKILLS_UPDATE_FAILED,
        "{json}"
    );
    assert!(
        json["params"]["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("rename staging")),
        "the producer's sentence is the detail: {json}"
    );
}

/// Only `POST` is registered, on either verb, and the refusal is the typed one
/// rather than a bare status line.
#[tokio::test]
async fn the_pair_refuses_a_method_the_shell_never_drives() {
    let surface = surface("skill-update-method");
    install(&surface, "pdf");
    for path in [plan_path("pdf"), apply_path("pdf")] {
        for method in [Method::GET, Method::DELETE, Method::PUT] {
            let (status, raw, json) = send(&surface.app, method.clone(), &path, "{}", false).await;
            assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
            assert_eq!(
                json["code"], METHOD_NOT_ALLOWED,
                "{method} {path} -> {json}"
            );
            assert!(!raw.is_empty(), "the 405 names its code: {method} {path}");
        }
    }
}

/// The token gate is the only host-side claim these routes carry, so a request
/// that never authenticates learns no source path and no plan. The guard is
/// router-wide (`router.rs:388`), which is why this pins the pair rather than the
/// handler.
#[tokio::test]
async fn an_untyped_request_gets_the_generic_deny_and_no_plan() {
    let surface = surface("skill-update-untyped");
    install(&surface, "pdf");
    surface.write_src("SKILL.md", &skill_md("v2"));
    for path in [plan_path("pdf"), apply_path("pdf")] {
        let request = Request::builder()
            .method(Method::POST)
            .uri(&path)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .expect("static request");
        let response = surface
            .app
            .clone()
            .oneshot(request)
            .await
            .expect("router call");
        let (status, bytes, _) = read_envelope(response).await;
        let raw = String::from_utf8_lossy(&bytes).into_owned();
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path} -> {raw}");
        assert_eq!(raw, "Unauthorized\n", "{path} -> {raw}");
        assert!(!raw.contains("skills"), "{raw}");
    }
}

/// A paired device may drive the pair: Go mounts both on the plain mux
/// (`routes.go:103`) and neither handler calls `hostReach`, unlike the removal
/// beside them. The pin is against a future gate the reference does not have —
/// adding a reach row here would refuse a window route Go answers.
#[tokio::test]
async fn a_paired_device_plans_because_go_gates_neither_of_these() {
    let surface = surface("skill-update-device");
    install(&surface, "pdf");
    surface.write_src("SKILL.md", &skill_md("v2"));
    let (status, _, json) = send(&surface.app, Method::POST, &plan_path("pdf"), "{}", true).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["state"], "source_changed", "{json}");

    for method in [Method::GET, Method::POST, Method::DELETE] {
        for path in [
            "/skills/{name}/update/plan",
            "/skills/{name}/update/apply",
            "/skills/pdf/update/plan",
            "/skills/pdf/update/apply",
        ] {
            assert!(!host_only_route(&method, path), "{method} {path}");
            assert!(!window_route(&method, path), "{method} {path}");
        }
    }
    let paths: Vec<&str> = GRANT_ROUTES.iter().map(|row| row.path).collect();
    assert!(
        !paths.iter().any(|p| p.contains("/update/")),
        "a gate invented here would refuse the update the reference answers: {paths:?}"
    );
    let (status, json) = apply(
        &surface.app,
        "pdf",
        r#"{"planId":"whatever-the-pane-was-not-shown"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILLS_UPDATE_PLAN_STALE, "{json}");
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        &apply_path("pdf"),
        r#"{"planId":"x"}"#,
        true,
    )
    .await;
    assert_ne!(status, StatusCode::NOT_FOUND, "{json}");
    assert_ne!(json["code"], DEVICE_HOST_ONLY, "no host-only arm: {json}");
}
