//! The two `[tools]` boundary panes against the production router (Go
//! `serve/boundary.go:25-26`, `present_files_settings.go`): one switch each in the
//! user file, the browser one also answering the workspace merge, and a grant on
//! the write a paired device does not hold.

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
use reasonix_serve::reach::mark_device_reach;
use reasonix_serve::refuse::{
    BAD_BODY, BROWSER_TOOLS_EDITING_DISABLED, BROWSER_TOOLS_NO_ENABLED, METHOD_NOT_ALLOWED,
    PRESENT_FILES_EDITING_DISABLED, PRESENT_FILES_NO_ENABLED,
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
        .expect("create tool-switch test temp dir")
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

/// `runtime` opens one local runtime rooted at a workspace holding `project`, so a
/// test can say whether the merge or the user file answered.
fn surface(name: &str, seed: &str, project: Option<&str>, grants: HostGrants) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(&config, seed).expect("seed the config");

    let root = scratch.path().join("proj");
    let mut spec = RuntimeSpec {
        model: String::new(),
        provider_posture: ProviderPosture::Unconfigured,
        ..RuntimeSpec::default()
    };
    let mut opens = None;
    if let Some(project) = project {
        std::fs::create_dir_all(&root).expect("create workspace");
        std::fs::write(root.join("reasonix.toml"), project).expect("seed the project file");
        let root = root.to_string_lossy().into_owned();
        spec.workspace_root = root.clone();
        opens = Some(root);
    }
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().join("state"),
        },
        HubOptions {
            spec,
            kit: Arc::new(QuietKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    if let Some(root) = opens {
        hub.open_runtime(OpenRuntimeRequest {
            root,
            ..OpenRuntimeRequest::default()
        })
        .expect("runtime opens");
    }
    Surface {
        app: build_router(
            hub,
            RouterConfig {
                token: TOKEN.to_owned(),
                config_binding: Some(binding),
                config_path: Some(config.clone()),
                grants,
                ..RouterConfig::default()
            },
        ),
        config,
        _scratch: scratch,
    }
}

struct QuietSink;

impl Sink for QuietSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct QuietKit;

impl RuntimeKitFactory for QuietKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(Broadcaster::new()) as Arc<dyn BroadcasterHandle>,
            sink: Arc::new(QuietSink),
            approval: None,
        }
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
) -> (StatusCode, serde_json::Value) {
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
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// Go `browserToolsSettings` (boundary.go:25, :166-173) answers three keys: the
/// switch — an absent `[tools] browser_tools` is on (`browser.go:60-62`) — the
/// merge in force, and the file the switch writes.
#[tokio::test]
async fn the_browser_pane_answers_the_switch_and_the_merge_it_resolves_to() {
    let off = surface(
        "tool-browser-off",
        "[tools]\nbrowser_tools = false\n",
        None,
        HostGrants::NONE,
    );
    let (status, json) = call(&off.app, Method::GET, "/browser-tools", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false);
    assert_eq!(json["effective"], false);
    assert_eq!(json["path"], off.config.to_string_lossy().as_ref());

    let unset = surface("tool-browser-unset", "", None, HostGrants::NONE);
    let (_, json) = call(&unset.app, Method::GET, "/browser-tools", "", false).await;
    assert_eq!(
        json["enabled"], true,
        "a file that never named the switch is on: {json}"
    );
    // With no runtime there is no merge to resolve, so the switch answers both keys
    // rather than the pane inventing a value the machine never read.
    assert_eq!(json["effective"], true, "{json}");
}

/// Go `browser_settings.go:22-26`: a project override moves `effective` and leaves
/// the user switch where the file has it — the two keys answer different questions.
#[tokio::test]
async fn the_workspace_merge_moves_effective_and_leaves_the_user_switch() {
    let host = surface(
        "tool-browser-merge",
        "[tools]\nbrowser_tools = true\n",
        Some("[tools]\nbrowser_tools = false\n"),
        HostGrants::NONE,
    );
    let (status, json) = call(&host.app, Method::GET, "/browser-tools", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], true, "{json}");
    assert_eq!(
        json["effective"], false,
        "the workspace override is the merge in force: {json}"
    );
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
}

/// The granted write stores an explicit value (`browser_settings.go:31-38`) and the
/// answer is the file read back. Go rebuilds the runtime after this save; this
/// build has no in-place rebuild, so what lands is the file and nothing else.
#[tokio::test]
async fn a_granted_browser_write_lands_in_the_user_file_and_reads_back() {
    let host = surface(
        "tool-browser-write",
        "",
        None,
        HostGrants::NONE.allow_provider_edit(),
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/browser-tools",
        r#"{"enabled":false}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false);
    assert_eq!(json["effective"], false);
    assert!(
        written(&host.config).contains("browser_tools = false"),
        "the write did not reach the file: {}",
        written(&host.config)
    );
    assert_eq!(
        Config::load_for_edit(&host.config).tools.browser_tools,
        Some(false),
        "the saved file does not decode back"
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/browser-tools",
        r#"{"enabled":true}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], true);
    assert!(
        written(&host.config).contains("browser_tools = true"),
        "the second write did not replace the first: {}",
        written(&host.config)
    );
}

/// Go boundary.go:181-189: an absent `enabled` is refused rather than read as off,
/// and a body that will not decode answers the shared bad-body code.
#[tokio::test]
async fn the_browser_pane_refuses_a_body_that_named_nothing() {
    let host = surface(
        "tool-browser-nochoice",
        "[tools]\nbrowser_tools = true\n",
        None,
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);

    let (status, json) = call(&host.app, Method::POST, "/browser-tools", "{}", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BROWSER_TOOLS_NO_ENABLED);

    let (status, json) = call(&host.app, Method::POST, "/browser-tools", "no", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY);
    assert_eq!(written(&host.config), before, "a refusal wrote");
}

/// Go `presentFilesSettings` (present_files_settings.go:5-13) answers two keys:
/// `[tools] present_files` is user-file-only, so no merge can disagree with it.
#[tokio::test]
async fn the_delivery_pane_answers_the_switch_and_the_file_alone() {
    let host = surface(
        "tool-delivery-read",
        "[tools]\npresent_files = false\n",
        None,
        HostGrants::NONE,
    );
    let (status, json) = call(&host.app, Method::GET, "/present-files", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false);
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
    assert!(
        json.get("effective").is_none(),
        "the delivery pane has no merge key: {json}"
    );

    let defaults = surface("tool-delivery-default", "", None, HostGrants::NONE);
    let (_, json) = call(&defaults.app, Method::GET, "/present-files", "", false).await;
    assert_eq!(
        json["enabled"], true,
        "an absent key is the built-in on: {json}"
    );
}

/// The write lands and the answer is the read-back (present_files_settings.go:28-32);
/// Go does not rebuild here either, so the live tool list is no part of the claim.
#[tokio::test]
async fn a_granted_delivery_write_lands_and_survives_a_reload() {
    let host = surface(
        "tool-delivery-write",
        "",
        None,
        HostGrants::NONE.allow_provider_edit(),
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/present-files",
        r#"{"enabled":false}"#,
        false,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false);
    assert!(
        written(&host.config).contains("present_files = false"),
        "the write did not reach the file: {}",
        written(&host.config)
    );
    assert!(
        !Config::load_for_edit(&host.config).tools.present_files,
        "the saved file does not decode back"
    );

    let (status, json) = call(&host.app, Method::GET, "/present-files", "", false).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["enabled"], false, "the read disagrees with the file");
}

/// Go present_files_settings.go:23-27: the same absent-field refusal, spelled by
/// this family.
#[tokio::test]
async fn the_delivery_pane_refuses_a_body_that_named_nothing() {
    let host = surface(
        "tool-delivery-nochoice",
        "[tools]\npresent_files = true\n",
        None,
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);
    let (status, json) = call(&host.app, Method::POST, "/present-files", "{}", false).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], PRESENT_FILES_NO_ENABLED);
    assert_eq!(written(&host.config), before, "a refusal wrote");
}

/// Both reads stay open to a paired device — Go gates the save handlers only — and
/// both writes are refused before the body is read (boundary.go:176-179,
/// present_files_settings.go:13-16), leaving the file alone.
#[tokio::test]
async fn a_paired_device_reads_both_tool_panes_and_writes_neither() {
    let host = surface(
        "tool-device",
        "",
        None,
        HostGrants::NONE.allow_provider_edit(),
    );
    let before = written(&host.config);

    for path in ["/browser-tools", "/present-files"] {
        let (status, json) = call(&host.app, Method::GET, path, "", true).await;
        assert_eq!(status, StatusCode::OK, "{path}: {json}");
    }

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/browser-tools",
        r#"{"enabled":false}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], BROWSER_TOOLS_EDITING_DISABLED);
    assert!(
        json.get("params").is_none(),
        "Go sends no params at a grant site: {json}"
    );

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/present-files",
        r#"{"enabled":false}"#,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], PRESENT_FILES_EDITING_DISABLED);
    assert_eq!(written(&host.config), before, "the refused save wrote");
}

/// Each pane answers a verb Go never registered with the typed 405.
#[tokio::test]
async fn the_tool_panes_answer_a_stray_verb_with_the_typed_refusal() {
    let host = surface(
        "tool-method",
        "",
        None,
        HostGrants::NONE.allow_provider_edit(),
    );
    for path in ["/browser-tools", "/present-files"] {
        let (status, json) = call(&host.app, Method::DELETE, path, "", false).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{path}: {json}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED);
    }
}
