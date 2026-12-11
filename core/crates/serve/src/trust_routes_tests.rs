use super::*;

use std::path::Path;
use std::sync::Arc;

use axum::body::Body;
use axum::http::Method;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use tower::ServiceExt as _;

use reasonix_config::RootEnv;
use reasonix_session::controller::Controller;
use reasonix_session::hub::{Hub, HubPaths};
use reasonix_session::model::RuntimeId;

use crate::refuse::{MISSING_FIELD, NO_RUNTIME_OPEN};
use crate::router::{RouterConfig, build_router};
use crate::test_support::tempdir;

/// One runtime with a fixed workspace: the trust route reads the controller's
/// root exactly as a published runtime does.
struct FixedRuntime {
    root: String,
}

impl Controller for FixedRuntime {
    fn session_path(&self) -> String {
        String::new()
    }

    fn session_dir(&self) -> String {
        String::new()
    }

    fn workspace_root(&self) -> String {
        self.root.clone()
    }
}

/// A stated home and workspace on disk, so a write in one test can never reach
/// the live `project-grants.json`.
struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    workspace: PathBuf,
    state: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempdir();
        let home = tmp.path().join("home");
        let workspace = tmp.path().join("workspace");
        let state = tmp.path().join("state");
        for dir in [&home, &workspace, &state] {
            std::fs::create_dir_all(dir).expect("fixture directory");
        }
        Self {
            _tmp: tmp,
            home,
            workspace,
            state,
        }
    }

    fn home_text(&self) -> String {
        self.home.to_string_lossy().into_owned()
    }

    fn workspace_text(&self) -> String {
        self.workspace.to_string_lossy().into_owned()
    }

    /// The hub router with the grant home stated (never the process one) and
    /// the runtimes adopted in order.
    fn app(&self, roots: &[&Path]) -> (Router, Arc<Hub>) {
        let hub = Arc::new(Hub::new(HubPaths {
            state_root: self.state.clone(),
        }));
        for (index, root) in roots.iter().enumerate() {
            hub.adopt(
                RuntimeId(format!("r{}", index + 1)),
                Arc::new(FixedRuntime {
                    root: root.to_string_lossy().into_owned(),
                }),
                None,
            );
        }
        let app = build_router(
            hub.clone(),
            RouterConfig {
                token: "tkn".to_owned(),
                config_binding: Some(RootEnv::for_home(&self.home_text())),
                ..RouterConfig::default()
            },
        );
        (app, hub)
    }
}

fn token_cookie() -> String {
    format!("{}=tkn", crate::gate::TOKEN_COOKIE)
}

fn post(path: &str, body: &str) -> Request<Body> {
    axum::extract::Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(CONTENT_TYPE, "application/json")
        .header(COOKIE, token_cookie())
        .body(Body::from(body.to_owned()))
        .expect("request")
}

fn get(path: &str) -> Request<Body> {
    axum::extract::Request::builder()
        .uri(path)
        .header(COOKIE, token_cookie())
        .body(Body::empty())
        .expect("request")
}

async fn answer(app: Router, request: Request<Body>) -> (StatusCode, serde_json::Value) {
    let response = app.oneshot(request).await.expect("router call");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let json = serde_json::from_slice(&body)
        .unwrap_or_else(|err| panic!("non-JSON body for {status}: {err}; body {body:?}"));
    (status, json)
}

#[tokio::test]
async fn a_trusted_answer_is_written_under_the_runtime_root() {
    let fixture = Fixture::new();
    let (app, _hub) = fixture.app(&[fixture.workspace.as_path()]);
    let (status, json) = answer(app, post("/workspace-trust", r#"{"trust":"trusted"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!({ "trust": "trusted" }));

    let store = ProjectGrantStore::new(&fixture.home);
    assert!(
        store.path().exists(),
        "the record is written under the stated home"
    );
    assert_eq!(
        store.workspace_trust(&fixture.workspace_text()),
        WorkspaceTrust::Trusted
    );
}

#[tokio::test]
async fn a_declined_answer_replaces_the_recorded_trust() {
    let fixture = Fixture::new();
    let (app, _hub) = fixture.app(&[fixture.workspace.as_path()]);
    ProjectGrantStore::new(&fixture.home)
        .set_trust(&fixture.workspace_text(), WorkspaceTrust::Trusted)
        .expect("seed the record");

    let (status, json) = answer(app, post("/workspace-trust", r#"{"trust":"declined"}"#)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["trust"], "declined");
    assert_eq!(
        ProjectGrantStore::new(&fixture.home).workspace_trust(&fixture.workspace_text()),
        WorkspaceTrust::Declined
    );
}

#[tokio::test]
async fn an_unrecorded_answer_is_a_typed_400_and_writes_nothing() {
    let fixture = Fixture::new();
    let (app, _hub) = fixture.app(&[fixture.workspace.as_path()]);

    let (status, json) = answer(
        app.clone(),
        post("/workspace-trust", r#"{"trust":"maybe"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], BAD_VALUE);
    assert_eq!(json["error"], TRUST_INVALID);
    assert_eq!(json["params"]["field"], "trust");
    assert_eq!(
        json["params"]["allowed"],
        serde_json::json!(["trusted", "declined"])
    );

    let (status, json) = answer(app, post("/workspace-trust", "{}")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(json["code"], MISSING_FIELD);
    assert_eq!(json["params"]["field"], "trust");

    let store = ProjectGrantStore::new(&fixture.home);
    assert_eq!(
        store.workspace_trust(&fixture.workspace_text()),
        WorkspaceTrust::Undecided
    );
    assert!(!store.path().exists(), "a refused answer writes nothing");
}

#[tokio::test]
async fn a_decision_with_no_runtime_open_is_the_hubs_503() {
    let fixture = Fixture::new();
    let (app, _hub) = fixture.app(&[]);
    let (status, json) = answer(app, post("/workspace-trust", r#"{"trust":"trusted"}"#)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json["code"], NO_RUNTIME_OPEN);
    assert!(!ProjectGrantStore::new(&fixture.home).path().exists());
}

#[tokio::test]
async fn the_read_side_names_the_recorded_answer() {
    let fixture = Fixture::new();
    let (app, _hub) = fixture.app(&[fixture.workspace.as_path()]);

    let (status, json) = answer(app.clone(), get("/workspace-trust")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["trust"], TRUST_UNDECIDED);

    let (status, _) = answer(
        app.clone(),
        post("/workspace-trust", r#"{"trust":"trusted"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // The pane prefix reads the same record through its own runtime mount.
    let (status, json) = answer(app, get("/rt/r1/workspace-trust")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json, serde_json::json!({ "trust": "trusted" }));
}

#[tokio::test]
async fn a_pane_prefix_decides_its_own_folder_not_the_first_runtime() {
    let fixture = Fixture::new();
    let other = fixture.home.join("other-workspace");
    std::fs::create_dir_all(&other).expect("other workspace");
    let (app, _hub) = fixture.app(&[fixture.workspace.as_path(), other.as_path()]);

    let (status, json) = answer(
        app,
        post("/rt/r2/workspace-trust", r#"{"trust":"declined"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(json["trust"], "declined");

    let store = ProjectGrantStore::new(&fixture.home);
    assert_eq!(
        store.workspace_trust(other.to_string_lossy().as_ref()),
        WorkspaceTrust::Declined
    );
    assert_eq!(
        store.workspace_trust(&fixture.workspace_text()),
        WorkspaceTrust::Undecided,
        "the first runtime's folder was not decided"
    );
}

#[tokio::test]
async fn an_unwritable_record_is_a_typed_500() {
    let fixture = Fixture::new();
    let blocker = fixture.home.join("blocked-home");
    std::fs::write(&blocker, b"not a directory").expect("blocker file");
    let stated = blocker.join("nested");

    let state = tempdir();
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: state.path().to_path_buf(),
    }));
    hub.adopt(
        RuntimeId("r1".to_owned()),
        Arc::new(FixedRuntime {
            root: fixture.workspace_text(),
        }),
        None,
    );
    let app = build_router(
        hub,
        RouterConfig {
            token: "tkn".to_owned(),
            config_binding: Some(RootEnv::for_home(&stated.to_string_lossy())),
            ..RouterConfig::default()
        },
    );

    let (status, json) = answer(app, post("/workspace-trust", r#"{"trust":"trusted"}"#)).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(json["code"], WORKSPACE_TRUST_UNAVAILABLE);
    assert_eq!(json["error"], TRUST_UNAVAILABLE);
}

#[tokio::test]
async fn another_method_is_the_typed_405() {
    let fixture = Fixture::new();
    let app = trust_routes(fixture.home.clone(), fixture.workspace_text());
    let request = axum::extract::Request::builder()
        .method(Method::DELETE)
        .uri("/workspace-trust")
        .body(Body::empty())
        .expect("request");
    let (status, json) = answer(app, request).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(json["code"], crate::refuse::METHOD_NOT_ALLOWED);
}
