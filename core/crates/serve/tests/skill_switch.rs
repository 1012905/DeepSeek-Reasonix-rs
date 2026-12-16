//! `POST /skills/enabled` through the production router: the hub opens a real
//! runtime, the switch lands in the runtime home's `capability-activation.json`,
//! and the body the Studio shell reads is camelCase with the deferral stated.
//!
//! Nothing here claims a live effect. No projection invalidates the running
//! session's catalogue, so `restartRequired` is a literal and these tests assert
//! the durable record plus the envelope — never that a turn changed.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::Method;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use reasonix_config::RootEnv;
use reasonix_config::capability_activation::{ActivationScope, ActivationStore};
use reasonix_config::paths::DirEnv;
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::GRANT_ROUTES;
use reasonix_serve::reach::{host_only_route, window_route};
use reasonix_serve::refuse::{METHOD_NOT_ALLOWED, MISSING_FIELD, NOT_FOUND, UNKNOWN_PROJECT};
use reasonix_serve::router::{RouterConfig, build_router};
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
        .expect("create skill-switch test temp dir")
}

/// A profile whose home is the temp dir, so the activation record the route
/// writes is the one this file reads back rather than the developer's live one.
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
    root: String,
    _scratch: TempDir,
}

impl Surface {
    /// The record the route owns, opened fresh: a second reader of the same
    /// bytes is the only proof the write was durable rather than remembered.
    fn store(&self) -> ActivationStore {
        ActivationStore::new(&self.home)
    }

    fn record(&self) -> PathBuf {
        self.home.join("capability-activation.json")
    }
}

fn surface(name: &str) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = scratch.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let root = workspace.to_string_lossy().into_owned();
    let binding = binding(&home);
    let bc = Arc::new(Broadcaster::new());
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().join("state"),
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
    // The hub files the runtime's root under its own clean path, and the
    // project half of an activation row is keyed from it, so the reader has to
    // ask the same question the route answered rather than reuse the ask.
    let opened = hub
        .runtimes()
        .into_iter()
        .find(|row| row.id == "r1")
        .expect("the opened runtime is listed");
    let home_dir = binding.dir(reasonix_config::RootId::Home);
    Surface {
        app: build_router(
            hub,
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(binding),
                config_path: Some(home.join("reasonix.toml")),
                ..RouterConfig::default()
            },
        ),
        home: home_dir,
        root: opened.root,
        _scratch: scratch,
    }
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
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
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

fn keys(body: &serde_json::Value) -> BTreeSet<String> {
    body.as_object()
        .expect("an object body")
        .keys()
        .cloned()
        .collect()
}

/// Go `catalog.go:228-234`: the set arm answers the value it was given, the
/// scope it filed under, and the deferral — and the row is in the file.
#[tokio::test]
async fn the_switch_write_lands_in_the_durable_record_and_reads_back() {
    let surface = surface("skills-enabled-set");
    let (status, body) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/skills/enabled",
        r#"{"name":"review-guide","enabled":true,"scope":"project"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["scope"], "project");
    assert_eq!(body["restartRequired"], false);
    assert_eq!(
        keys(&body),
        ["enabled", "scope", "restartRequired"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<String>>(),
        "the set arm's field set is camelCase and nothing else"
    );

    assert!(surface.record().is_file(), "the record is the state");
    let store = surface.store();
    let file = store.load().expect("the record reads");
    assert_eq!(
        file.overrides
            .iter()
            .filter(
                |row| row.kind == reasonix_config::capability_activation::CapabilityKind::Skill
                    && row.enabled
            )
            .count(),
        1,
        "one skill row was written: {file:?}"
    );
    assert_eq!(
        store.skill_enabled("review-guide", &surface.root, true),
        Ok(true)
    );
    assert_eq!(
        store.skill_enabled("review-guide", &surface.root, false),
        Ok(true),
        "the row overrides what the skill itself declares"
    );
}

/// Go `catalog.go:218-227`: the clear arm restores the inherited state and
/// reports the re-read value, not the value the body asked for.
#[tokio::test]
async fn clearing_leaves_the_skill_inheriting_and_reports_the_re_read() {
    let surface = surface("skills-enabled-clear");
    call(
        &surface.app,
        Method::POST,
        "/rt/r1/skills/enabled",
        r#"{"name":"review-guide","enabled":false,"scope":"project"}"#,
    )
    .await;
    let (status, body) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/skills/enabled",
        r#"{"name":"review-guide","clear":true,"scope":"project"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["cleared"], true);
    assert_eq!(
        body["enabled"], true,
        "the row is gone, so the declared default answers"
    );
    assert_eq!(body["restartRequired"], false);
    assert_eq!(
        keys(&body),
        ["cleared", "enabled", "restartRequired"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<String>>(),
        "the clear arm carries no scope"
    );
    let store = surface.store();
    assert_eq!(
        store.skill_override_scope("review-guide", &surface.root),
        Ok(None)
    );
    assert_eq!(
        store.skill_enabled("review-guide", &surface.root, false),
        Ok(false)
    );
}

/// Go `catalog.go:200-203`: a body that named nothing — or nothing parseable —
/// is one typed refusal, never a 200 that changed nothing.
#[tokio::test]
async fn an_unnamed_skill_is_the_typed_missing_field_refusal() {
    let surface = surface("skills-enabled-nameless");
    for body in [
        r#"{"name":"   ","enabled":true}"#,
        r#"{"enabled":true}"#,
        "not json at all",
    ] {
        let (status, json) = call(&surface.app, Method::POST, "/rt/r1/skills/enabled", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body} -> {json}");
        assert_eq!(json["code"], MISSING_FIELD, "{body} -> {json}");
        assert_eq!(json["params"]["field"], "name", "{body} -> {json}");
    }
    assert!(
        !surface.record().exists(),
        "a refused write left no record behind"
    );
}

/// The store keys a skill row through `skill_name_key`, so a name it rejects
/// would file nothing and still answer 200. Go refuses the same case through
/// `canonicalSkillName` (skill.go:326-333).
#[tokio::test]
async fn a_name_the_store_cannot_key_is_refused_and_writes_nothing() {
    let surface = surface("skills-enabled-bad-name");
    let (status, json) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/skills/enabled",
        r#"{"name":"not a name","enabled":true}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], NOT_FOUND, "{json}");
    assert_eq!(json["params"]["kind"], "skill", "{json}");
    assert!(
        !surface.record().exists(),
        "an unkeyable name wrote nothing"
    );
}

/// Go `activationScope` (catalog.go:240-245): only the word `global`, in any
/// case, asks for the layer above every project.
#[tokio::test]
async fn any_spelling_of_global_writes_the_global_layer() {
    let surface = surface("skills-enabled-global");
    let (status, body) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/skills/enabled",
        r#"{"name":"review-guide","enabled":false,"scope":"GLOBAL"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["scope"], "global",
        "the answer spells it the way it filed it"
    );
    let store = surface.store();
    assert_eq!(
        store.skill_override_scope("review-guide", &surface.root),
        Ok(Some(ActivationScope::Global))
    );
    assert_eq!(
        store.skill_enabled("review-guide", &surface.root, true),
        Ok(false),
        "the global row governs this project too"
    );
}

/// Go's other-root arm (`catalog.go:210-217`) moves the switch under a project
/// the capability-scope picker names. That registry is not ported, so a root
/// this build cannot place is refused rather than written under the open one.
#[tokio::test]
async fn a_root_this_build_cannot_place_is_refused() {
    let surface = surface("skills-enabled-other-root");
    let (status, json) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/skills/enabled",
        r#"{"name":"review-guide","enabled":true,"scope":"project","root":"C:/elsewhere/repo"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], UNKNOWN_PROJECT, "{json}");
    assert_eq!(json["params"]["root"], "C:/elsewhere/repo", "{json}");
    assert!(!surface.record().exists(), "the refused arm wrote no row");

    // The open root stated outright is still the same-root arm, as Go's
    // `asked == current` test makes it.
    let (status, body) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/skills/enabled",
        &format!(
            r#"{{"name":"review-guide","enabled":true,"scope":"project","root":"{}"}}"#,
            surface.root.replace('\\', "\\\\")
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["restartRequired"], false);
}

#[tokio::test]
async fn the_route_refuses_a_method_the_shell_never_drives() {
    let surface = surface("skills-enabled-method");
    for method in [Method::GET, Method::DELETE, Method::PUT] {
        let (status, json) =
            call(&surface.app, method.clone(), "/rt/r1/skills/enabled", "{}").await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} -> {json}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{method} -> {json}");
    }
    let (status, _) = call(&surface.app, Method::POST, "/skills/enabled", "{}").await;
    assert_ne!(
        status,
        StatusCode::OK,
        "the verb rides the runtime mux only"
    );
}

/// Go names `/skills/enabled` in neither reach table and reads no `hostGrants`
/// in the handler (catalog.go:192-235), so a paired device reaches it exactly as
/// the window does and no grant opens or closes it.
#[test]
fn the_switch_is_in_no_reach_or_grant_table() {
    for method in [Method::GET, Method::POST] {
        assert!(!host_only_route(&method, "/skills/enabled"));
        assert!(!window_route(&method, "/skills/enabled"));
    }
    let paths: Vec<&str> = GRANT_ROUTES.iter().map(|row| row.path).collect();
    assert!(
        !paths.contains(&"/skills/enabled"),
        "a gate invented here would refuse the switch the reference answers"
    );
}
