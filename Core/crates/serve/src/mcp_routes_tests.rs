//! Wire tests for the MCP family: the bodies the desktop sends, the files the
//! verbs write, and the refusals the machines this build lacks answer with.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::http::{Method, StatusCode, header};
use serde_json::{Value, json};
use tower::ServiceExt as _;

use reasonix_config::RootEnv;
use reasonix_config::capability_activation::{
    ActivationOverride, ActivationScope, ActivationStore, CapabilityKind, project_key,
};
use reasonix_config::plugin::{PluginEntry, PluginSource};

use crate::mcp_routes::{McpLive, McpRouteState, McpRuntime, McpRuntimeError, mcp_routes};
use crate::workspace_list::WorkspaceListContext;
use reasonix_ext::mcp::oauth::SignInConsentGate;

static NEXT: AtomicU64 = AtomicU64::new(1);

/// One temp tree, with the root that owns it so the last handle can remove it.
struct TempTree {
    root: PathBuf,
    home: PathBuf,
    workspace: PathBuf,
    state: PathBuf,
}

impl Drop for TempTree {
    fn drop(&mut self) {
        // Runs while a failing test unwinds, so nothing here may panic; a tree
        // that will not go is reported rather than raised.
        if let Err(err) = std::fs::remove_dir_all(&self.root)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("temp tree {} survived: {err}", self.root.display());
        }
    }
}

fn temp_tree(name: &str) -> TempTree {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "reasonix-mcp-routes-{name}-{}-{id}",
        std::process::id()
    ));
    let home = root.join("home");
    let workspace = root.join("workspace");
    let state = home.join("state");
    for path in [&home, &workspace, &state] {
        std::fs::create_dir_all(path).unwrap();
    }
    TempTree {
        root,
        home,
        workspace,
        state,
    }
}

/// Records one enabled installed package that contributes an MCP server, in
/// the same shape `plugin_install` reads at boot.
fn install_package(home: &Path, package: &str, server: &str) {
    let root = home.join("plugins").join(package);
    std::fs::create_dir_all(&root).unwrap();
    let manifest = json!({
        "apiVersion": "reasonix.io/plugin/v2",
        "name": package,
        "version": "0.1.0",
        "contributes": {
            "mcpServers": {
                server: { "type": "stdio", "command": "package-server" }
            }
        }
    });
    std::fs::write(
        root.join("reasonix-plugin.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let state = json!({
        "version": 1,
        "plugins": [{
            "name": package,
            "root": root.to_string_lossy(),
            "version": "0.1.0",
            "enabled": true
        }]
    });
    std::fs::write(
        reasonix_config::plugin_install::installed_state_path(home),
        serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
}

#[derive(Default)]
struct FakeRuntime {
    live: Mutex<BTreeMap<String, McpLive>>,
    activations: Mutex<Vec<(String, bool)>>,
    disconnects: Mutex<Vec<String>>,
    fail_activation: Mutex<bool>,
    held: Mutex<Vec<reasonix_ext::mcp::toolpin::HeldTool>>,
    trusted: Mutex<Vec<String>>,
    signin_error: Mutex<Option<McpRuntimeError>>,
    consent_seen: Mutex<Vec<String>>,
}

impl FakeRuntime {
    fn with_live(name: &str, live: McpLive) -> Arc<Self> {
        let runtime = Arc::new(Self::default());
        runtime.live.lock().unwrap().insert(name.to_owned(), live);
        runtime
    }

    fn activations(&self) -> Vec<(String, bool)> {
        self.activations.lock().unwrap().clone()
    }

    fn disconnects(&self) -> Vec<String> {
        self.disconnects.lock().unwrap().clone()
    }

    fn consent_seen(&self) -> Vec<String> {
        self.consent_seen.lock().unwrap().clone()
    }
}

impl McpRuntime for FakeRuntime {
    fn live(&self, name: &str) -> Option<McpLive> {
        self.live.lock().unwrap().get(name).cloned()
    }

    fn activate(
        &self,
        entry: &PluginEntry,
        force_enable: bool,
        _root: &Path,
    ) -> Result<McpLive, McpRuntimeError> {
        if *self.fail_activation.lock().unwrap() {
            return Err(McpRuntimeError::Failed("the store refused".to_owned()));
        }
        self.activations
            .lock()
            .unwrap()
            .push((entry.name.clone(), force_enable));
        let live = McpLive {
            state: if force_enable {
                "configured"
            } else {
                "disabled"
            }
            .to_owned(),
            tools: Some(2),
            remembered: true,
            ..McpLive::default()
        };
        self.live
            .lock()
            .unwrap()
            .insert(entry.name.clone(), live.clone());
        Ok(live)
    }

    fn disconnect(&self, name: &str) -> bool {
        self.disconnects.lock().unwrap().push(name.to_owned());
        self.live.lock().unwrap().remove(name).is_some()
    }

    fn reconnect(&self, _entry: &PluginEntry, _root: &Path) -> Result<McpLive, McpRuntimeError> {
        Err(McpRuntimeError::NoLauncher)
    }

    fn signin(
        &self,
        _entry: &PluginEntry,
        _root: &Path,
        consent: &dyn SignInConsentGate,
    ) -> Result<McpLive, McpRuntimeError> {
        // The pinned host stands in for the one the real flow discovers; what
        // the route's gate answered is the observable under test.
        match consent.consent("auth.example.test") {
            Ok(answer) => self
                .consent_seen
                .lock()
                .unwrap()
                .push(format!("{answer:?}")),
            Err(refusal) => self
                .consent_seen
                .lock()
                .unwrap()
                .push(format!("{refusal:?}")),
        }
        Err(self
            .signin_error
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(McpRuntimeError::SignInIneligible))
    }

    fn trust(&self, _name: &str, digest: &str) -> Result<Vec<String>, McpRuntimeError> {
        let held = self.held.lock().unwrap().clone();
        if held.is_empty() {
            return Err(McpRuntimeError::NoHeldTools);
        }
        if reasonix_ext::mcp::toolpin::held_digest(&held) != digest {
            return Err(McpRuntimeError::DigestMismatch);
        }
        let names: Vec<String> = held.iter().map(|tool| tool.visible_name.clone()).collect();
        self.trusted.lock().unwrap().extend(names.clone());
        Ok(names)
    }

    fn follow(&self, _name: &str, _follow: bool) -> Result<(), McpRuntimeError> {
        Ok(())
    }
}

struct Harness {
    router: Router,
    workspace: PathBuf,
    state: PathBuf,
    runtime: Option<Arc<FakeRuntime>>,
    binding: RootEnv,
    home: PathBuf,
    _tree: TempTree,
}

fn harness(name: &str) -> Harness {
    harness_with(name, None)
}

fn harness_with(name: &str, runtime: Option<Arc<FakeRuntime>>) -> Harness {
    let tree = temp_tree(name);
    let workspace = tree.workspace.clone();
    let state = tree.state.clone();
    let binding = RootEnv::for_home(&tree.home.to_string_lossy());
    let route_state = McpRouteState {
        runtime: runtime
            .as_ref()
            .map(|runtime| Arc::clone(runtime) as Arc<dyn McpRuntime>),
        root: workspace.clone(),
        binding: binding.clone(),
        state_dir: state.clone(),
        home: tree.home.clone(),
        workspaces: WorkspaceListContext {
            state_root: state.clone(),
            auto_workspace: tree.root.join("auto"),
            managed_root: tree.root.join("worktrees"),
            limit: 0,
        },
    };
    Harness {
        router: mcp_routes(route_state),
        workspace,
        state,
        runtime,
        binding,
        home: tree.home.clone(),
        _tree: tree,
    }
}

impl Harness {
    fn runtime(&self) -> &Arc<FakeRuntime> {
        self.runtime.as_ref().expect("a runtime was bound")
    }

    fn user_config(&self) -> PathBuf {
        self.binding.user_config_path()
    }

    fn write_user(&self, entry: PluginEntry) {
        reasonix_config::mcp::upsert_plugin_in_source_for_root(
            &self.binding,
            &self.workspace,
            entry,
        )
        .expect("write user config");
    }

    fn effective(&self) -> Vec<PluginEntry> {
        super::load_effective(&self.binding, &self.workspace).plugins
    }
}

async fn send(
    router: Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = axum::extract::Request::builder().method(method).uri(path);
    let request = match body {
        Some(body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let response = router.oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

fn draft(name: &str, command: &str) -> Value {
    json!({
        "name": name,
        "transport": "stdio",
        "command": command,
        "args": [],
    })
}

// ---------------------------------------------------------------------------
// Parse
// ---------------------------------------------------------------------------

#[tokio::test]
async fn parse_reads_json_a_url_and_a_command_line() {
    let h = harness("parse");

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/parse",
        Some(json!({
            "input": "{\"mcpServers\":{\"linear\":{\"type\":\"http\",\"url\":\"https://mcp.linear.app/mcp\"}}}"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["servers"][0]["name"], "linear");
    assert_eq!(body["servers"][0]["transport"], "http");
    assert!(
        body["risks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|risk| risk["kind"] == "unknown-host")
    );

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/parse",
        Some(json!({"input": "npx -y @modelcontextprotocol/server-github"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["servers"][0]["name"], "server-github");
    assert_eq!(body["servers"][0]["command"], "npx");
    assert_eq!(body["servers"][0]["args"][0], "-y");
    assert!(
        body["risks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|risk| risk["kind"] == "shell")
    );

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/parse",
        Some(json!({"input": "https://linear.app/sse"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["servers"][0]["name"], "linear");
    assert_eq!(body["servers"][0]["transport"], "http");
}

#[tokio::test]
async fn parse_failure_is_a_typed_400() {
    let h = harness("parse-fail");
    for input in ["{", "", "npx \"unterminated"] {
        let (status, body) = send(
            h.router.clone(),
            Method::POST,
            "/mcp/parse",
            Some(json!({ "input": input })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{input}");
        assert_eq!(body["code"], "mcp.parse_failed");
    }
}

// ---------------------------------------------------------------------------
// Directory
// ---------------------------------------------------------------------------

#[tokio::test]
async fn the_directory_nulls_runtime_fields_without_a_store() {
    let h = harness("catalog-null");
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });

    let (status, body) = send(h.router.clone(), Method::GET, "/mcp", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["live"], false);
    let server = &body["servers"][0];
    assert_eq!(server["name"], "demo");
    assert_eq!(server["source"], "user_config");
    assert_eq!(server["transport"], "stdio");
    assert_eq!(server["enabled"], true);
    assert!(server["state"].is_null(), "{server}");
    assert!(server["tools"].is_null(), "{server}");
    assert_eq!(server["trust"]["approved"], 0);
}

#[tokio::test]
async fn the_directory_reports_the_runtime_row_when_one_is_bound() {
    let runtime = FakeRuntime::with_live(
        "demo",
        McpLive {
            state: "configured".to_owned(),
            tools: Some(3),
            remembered: true,
            ..McpLive::default()
        },
    );
    let h = harness_with("catalog-live", Some(runtime));
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });

    let (status, body) = send(h.router.clone(), Method::GET, "/mcp", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["live"], true);
    assert_eq!(body["servers"][0]["state"], "configured");
    assert_eq!(body["servers"][0]["tools"], 3);
    assert_eq!(body["servers"][0]["remembered"], true);
}

// ---------------------------------------------------------------------------
// Install and rollback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn install_writes_the_user_file_and_activates() {
    let runtime = Arc::new(FakeRuntime::default());
    let h = harness_with("install", Some(runtime));
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/install",
        Some(json!({ "server": draft("demo", "demo"), "scope": "user" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "demo");
    assert_eq!(body["toolCount"], 2);

    let written = std::fs::read_to_string(h.user_config()).expect("user config");
    assert!(written.contains("demo"), "{written}");
    let effective = h.effective();
    assert_eq!(effective.len(), 1);
    assert_eq!(effective[0].source, PluginSource::UserConfig);
    assert_eq!(effective[0].auto_start, Some(true));
    assert_eq!(h.runtime().activations(), vec![("demo".to_owned(), true)]);
    let entry = effective[0].clone();
    let row = ActivationStore::new(&h.home)
        .mcp_stored_row(
            &entry,
            &h.workspace.to_string_lossy(),
            ActivationScope::Global,
        )
        .expect("store")
        .expect("an install records the enable it promised");
    assert!(row.enabled);
}

#[tokio::test]
async fn a_failed_activation_rolls_the_user_config_back() {
    let runtime = Arc::new(FakeRuntime::default());
    *runtime.fail_activation.lock().unwrap() = true;
    let h = harness_with("install-rollback", Some(runtime));
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/install",
        Some(json!({ "server": draft("ghost", "ghost"), "scope": "user" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body["code"], "mcp.activation_failed");
    assert!(h.effective().is_empty(), "the entry must be gone");
}

/// Local once answered a typed 501 because this build had no per-project
/// activation store to hold the confinement it promises; the store exists now,
/// so the install writes its two rows and the declaration goes to user config.
#[tokio::test]
async fn a_local_install_declares_globally_and_runs_only_here() {
    let runtime = Arc::new(FakeRuntime::default());
    let h = harness_with("install-local", Some(runtime));
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/install",
        Some(json!({ "server": draft("demo", "demo"), "scope": "local" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "demo");

    let effective = h.effective();
    assert_eq!(effective.len(), 1);
    assert_eq!(effective[0].source, PluginSource::UserConfig);
    assert_eq!(effective[0].auto_start, Some(true));
    let store = ActivationStore::new(&h.home);
    let root = h.workspace.to_string_lossy().into_owned();
    let global = store
        .mcp_stored_row(&effective[0], &root, ActivationScope::Global)
        .expect("store")
        .expect("the global row holds the off");
    assert!(!global.enabled);
    let project = store
        .mcp_stored_row(&effective[0], &root, ActivationScope::Project)
        .expect("store")
        .expect("the project row holds the on");
    assert!(project.enabled);
    assert!(store.mcp_enabled(&effective[0], &root).expect("resolved"));
}

#[tokio::test]
async fn a_package_owned_server_cannot_be_installed_over() {
    let h = harness("install-package");
    let home = h.state.parent().expect("the state lives under the home");
    install_package(home, "demo-pack", "pkg_server");
    let effective = h.effective();
    assert_eq!(effective.len(), 1, "{effective:?}");
    assert_eq!(effective[0].source, PluginSource::PluginPackage);

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/install",
        Some(json!({ "server": draft("pkg_server", "mine"), "scope": "user" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "mcp.managed_by_package");
}

#[tokio::test]
async fn project_install_rolls_the_project_file_back() {
    let runtime = Arc::new(FakeRuntime::default());
    *runtime.fail_activation.lock().unwrap() = true;
    let h = harness_with("install-project-rollback", Some(runtime));
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/install",
        Some(json!({ "server": draft("proj", "proj"), "scope": "project" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    let project_file = h.workspace.join("reasonix.toml");
    if project_file.exists() {
        let text = std::fs::read_to_string(&project_file).unwrap();
        assert!(!text.contains("proj"), "{text}");
    }
    assert!(h.effective().is_empty());
}

// ---------------------------------------------------------------------------
// Remove across sources
// ---------------------------------------------------------------------------

#[tokio::test]
async fn remove_takes_a_user_declaration_out_of_the_user_file() {
    let runtime = Arc::new(FakeRuntime::default());
    let h = harness_with("remove-user", Some(runtime));
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/remove",
        Some(json!({ "name": "demo" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["stillConfigured"], false);
    assert!(!h.effective().iter().any(|entry| entry.name == "demo"));
    assert_eq!(h.runtime().disconnects(), vec!["demo".to_owned()]);
}

#[tokio::test]
async fn remove_takes_a_project_mcp_json_declaration_out_of_that_file() {
    let runtime = Arc::new(FakeRuntime::default());
    let h = harness_with("remove-project", Some(runtime));
    h.write_user(PluginEntry {
        name: "keep".to_owned(),
        kind: "stdio".to_owned(),
        command: "keep".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });
    std::fs::write(
        h.workspace.join(".mcp.json"),
        br#"{"mcpServers":{"proj":{"command":"proj"}}}"#,
    )
    .unwrap();

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/remove",
        Some(json!({ "name": "proj" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["stillConfigured"], false);
    let raw = std::fs::read_to_string(h.workspace.join(".mcp.json")).unwrap();
    assert!(!raw.contains("\"proj\""), "{raw}");
    let effective = h.effective();
    assert_eq!(effective.len(), 1, "{effective:?}");
    assert_eq!(effective[0].name, "keep");
}

// ---------------------------------------------------------------------------
// Enabled / load / follow
// ---------------------------------------------------------------------------

#[tokio::test]
async fn enabled_load_and_follow_write_the_declaring_file() {
    let runtime = Arc::new(FakeRuntime::default());
    let h = harness_with("settings", Some(runtime));
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/enabled",
        Some(json!({ "name": "demo", "enabled": false, "scope": "global" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["enabled"], false);
    assert_eq!(
        h.effective()[0].auto_start,
        None,
        "the switch lives in the activation record, not the declaration"
    );
    let entry = h.effective()[0].clone();
    let row = ActivationStore::new(&h.home)
        .mcp_stored_row(
            &entry,
            &h.workspace.to_string_lossy(),
            ActivationScope::Global,
        )
        .expect("store")
        .expect("the switch was recorded");
    assert!(!row.enabled);
    assert_eq!(row.scope, ActivationScope::Global);
    assert_eq!(h.runtime().disconnects(), vec!["demo".to_owned()]);

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/load",
        Some(json!({ "name": "demo", "load": "always" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.effective()[0].load, "always");

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/follow",
        Some(json!({ "name": "demo", "follow": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["follow"], true);
    let pins = reasonix_ext::mcp::toolpin::tool_pins_path(&h.state.to_string_lossy(), "demo", true)
        .expect("pins path");
    assert!(reasonix_ext::mcp::toolpin::tool_pins_follow(&pins));
}

#[tokio::test]
async fn enabled_validates_the_scope() {
    let h = harness("enabled-scope");
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/enabled",
        Some(json!({ "name": "demo", "enabled": true, "scope": "everywhere" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "request.bad_value");
}

/// A registry failure rolls the persisted switch back: a switch that survives a
/// restart but changed nothing now is a lie (Go `SetMCPServerEnabled`'s undo).
#[tokio::test]
async fn a_failed_start_puts_the_prior_switch_back() {
    let runtime = Arc::new(FakeRuntime::default());
    let h = harness_with("undo", Some(runtime.clone()));
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });
    let entry = PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    };
    let root = h.workspace.to_string_lossy().into_owned();
    let row_at = |h: &Harness| {
        ActivationStore::new(&h.home)
            .mcp_stored_row(&entry, &root, ActivationScope::Global)
            .expect("store")
    };

    *runtime.fail_activation.lock().unwrap() = true;
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/enabled",
        Some(json!({ "name": "demo", "enabled": true, "scope": "global" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "mcp.unavailable");
    assert!(body["error"].as_str().unwrap().contains("would not start"));
    assert!(
        row_at(&h).is_none(),
        "an enable that failed to start leaves no row"
    );

    // With a prior row the undo puts that row back instead of clearing it.
    *runtime.fail_activation.lock().unwrap() = false;
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/enabled",
        Some(json!({ "name": "demo", "enabled": false, "scope": "global" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!row_at(&h).expect("a row").enabled, "disabled first");

    *runtime.fail_activation.lock().unwrap() = true;
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/enabled",
        Some(json!({ "name": "demo", "enabled": true, "scope": "global" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "mcp.unavailable");
    assert!(
        !row_at(&h).expect("the prior row").enabled,
        "the undo restores the disable, not the absence"
    );
}

/// Dropping a project exception returns the server to what the global layer and
/// its declaration say; the declaration file itself is not touched (Go
/// `ClearMCPServerOverride` clears the store row only).
#[tokio::test]
async fn clearing_the_project_exception_keeps_the_declaration() {
    let runtime = Arc::new(FakeRuntime::default());
    let h = harness_with("clear-row", Some(runtime));
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });
    let entry = PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    };
    let root = h.workspace.to_string_lossy().into_owned();
    let store = ActivationStore::new(&h.home);

    store
        .set_mcp_enabled(&entry, &root, ActivationScope::Global, false)
        .expect("global off");
    store
        .set_mcp_enabled(&entry, &root, ActivationScope::Project, true)
        .expect("project exception");
    assert!(store.mcp_enabled(&entry, &root).expect("on here"));

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/enabled",
        Some(json!({ "name": "demo", "clear": true, "scope": "project" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["clear"], true);
    assert_eq!(
        body["enabled"], false,
        "without the exception the global disable governs again"
    );
    assert!(
        store
            .mcp_stored_row(&entry, &root, ActivationScope::Project)
            .expect("store")
            .is_none(),
        "the project row is gone"
    );
    assert!(!store.mcp_enabled(&entry, &root).expect("read"));
    assert_eq!(h.effective().len(), 1, "the declaration survives a clear");
    assert_eq!(
        h.runtime().disconnects(),
        vec!["demo".to_owned()],
        "the resolved-off server leaves the session"
    );
}

// ---------------------------------------------------------------------------
// Refusals
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reconnect_and_signin_name_the_missing_machine() {
    let h = harness("reconnect");
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/reconnect",
        Some(json!({ "name": "demo" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], "mcp.launcher_unavailable");

    // A store that answers is what turns a stdio entry into the eligibility
    // refusal (Go ErrMCPSignInIneligible); without one the route has no
    // machine to name at all.
    let runtime = Arc::new(FakeRuntime::default());
    let h = harness_with("reconnect-signin", Some(runtime.clone()));
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/signin",
        Some(json!({ "name": "demo" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "mcp.signin_ineligible");
    assert_eq!(runtime.consent_seen(), vec!["NotAsked"]);

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/upgrade",
        Some(json!({ "name": "demo" })),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], "mcp.upgrade_unwired");
}

#[tokio::test]
async fn signin_projects_the_runtime_error_it_is_given() {
    let runtime = FakeRuntime::with_live("demo", McpLive::state("ready"));
    let h = harness_with("signin-projection", Some(runtime.clone()));
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });

    runtime
        .signin_error
        .lock()
        .unwrap()
        .replace(McpRuntimeError::SignInTimedOut);
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/signin",
        Some(json!({ "name": "demo" })),
    )
    .await;
    assert_eq!(status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(body["code"], "mcp.signin_timed_out");

    runtime
        .signin_error
        .lock()
        .unwrap()
        .replace(McpRuntimeError::Failed(
            "the authorization server said no".to_owned(),
        ));
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/signin",
        Some(json!({ "name": "demo" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["code"], "mcp.runtime_failed");
    assert_eq!(body["error"], "the authorization server said no");

    runtime
        .signin_error
        .lock()
        .unwrap()
        .replace(McpRuntimeError::SignInConsentRequired(
            "auth.example.test".to_owned(),
        ));
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/signin",
        Some(json!({ "name": "demo" })),
    )
    .await;
    // The ask names the host the flow discovered so the re-post can answer it
    // (Go consentMCPSignIn's card carries the same host).
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "mcp.signin_consent_required");
    assert_eq!(body["params"]["host"], "auth.example.test");

    runtime
        .signin_error
        .lock()
        .unwrap()
        .replace(McpRuntimeError::SignInDeclined);
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/signin",
        Some(json!({ "name": "demo" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "mcp.signin_declined");
}

#[tokio::test]
async fn signin_consensus_gate_answers_carry_through_the_route() {
    let runtime = FakeRuntime::with_live("demo", McpLive::state("ready"));
    let h = harness_with("signin-consent", Some(runtime.clone()));
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });

    // Phase 1 is the ask itself: the route's gate sees no answer.
    runtime
        .signin_error
        .lock()
        .unwrap()
        .replace(McpRuntimeError::SignInConsentRequired(
            "auth.example.test".to_owned(),
        ));
    let (status, _) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/signin",
        Some(json!({ "name": "demo" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(runtime.consent_seen(), vec!["NotAsked"]);

    // The re-post carrying the host the ask named answers it, case-blind.
    let (status, _) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/signin",
        Some(json!({ "name": "demo", "consentHost": "Auth.Example.Test" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(runtime.consent_seen(), vec!["NotAsked", "AllowAndRemember"]);

    // A host the flow never named asks again rather than trusting the body.
    let (status, _) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/signin",
        Some(json!({ "name": "demo", "consentHost": "other.example.test" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        runtime.consent_seen(),
        vec!["NotAsked", "AllowAndRemember", "NotAsked"]
    );
}

#[tokio::test]
async fn trust_reports_no_held_definitions_and_a_digest_mismatch() {
    let runtime = Arc::new(FakeRuntime::default());
    let h = harness_with("trust", Some(runtime));
    h.write_user(PluginEntry {
        name: "demo".to_owned(),
        kind: "stdio".to_owned(),
        command: "demo".to_owned(),
        source: PluginSource::UserConfig,
        ..PluginEntry::default()
    });

    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/trust",
        Some(json!({ "name": "demo", "digest": "sha" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["code"], "mcp.no_held_tools");

    h.runtime()
        .held
        .lock()
        .unwrap()
        .push(reasonix_ext::mcp::toolpin::HeldTool {
            raw_name: "ping".to_owned(),
            visible_name: "ping".to_owned(),
            class: reasonix_ext::mcp::toolpin::HeldClass::Added,
            digest: "a".to_owned(),
            approved: String::new(),
        });
    let (status, body) = send(
        h.router.clone(),
        Method::POST,
        "/mcp/trust",
        Some(json!({ "name": "demo", "digest": "sha" })),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "mcp.digest_mismatch");
}

#[tokio::test]
async fn a_wrong_method_answers_the_envelope() {
    let h = harness("method");
    let (status, body) = send(h.router.clone(), Method::GET, "/mcp/parse", None).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["code"], "request.method_not_allowed");
}

#[tokio::test]
async fn a_paired_device_stays_frozen_out_of_the_write_surface() {
    let h = harness("device");
    let app = h.router.clone().layer(axum::middleware::from_fn(
        crate::reach::refuse_device_before_forwarding,
    ));
    for path in [
        "/mcp/install",
        "/mcp/trust",
        "/mcp/enabled",
        "/mcp/load",
        "/mcp/follow",
        "/mcp/upgrade",
        "/rt/r1/mcp/install",
    ] {
        let mut request = axum::extract::Request::builder()
            .method(Method::POST)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        crate::reach::mark_device_reach(&mut request, "d1", 1);
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["code"], crate::refuse::DEVICE_HOST_ONLY, "{path}");
    }

    // A read-only route in the same family stays reachable to the device, the
    // scope bar included: it answers which folder a listing speaks for.
    for path in ["/mcp", "/capability-scope"] {
        let mut request = axum::extract::Request::builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        crate::reach::mark_device_reach(&mut request, "d1", 1);
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
}

#[test]
fn a_dropped_harness_removes_its_temp_tree() {
    let h = harness("drop-probe");
    assert!(h.workspace.exists(), "the harness builds its tree");
    let root = h
        .workspace
        .parent()
        .expect("workspace lives under the root")
        .to_path_buf();
    drop(h);
    assert!(
        !root.exists(),
        "the temp tree survived the harness: {}",
        root.display()
    );
}

/// `GET /capability-scope` answers the runtime's own project, current and keyed
/// (Go `capability_scope.go:48`, `scopeView(ctl)`).
#[tokio::test]
async fn the_scope_verb_answers_the_project_it_rides() {
    let h = harness("scope-current");
    let (status, body) = send(h.router.clone(), Method::GET, "/capability-scope", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["root"],
        h.workspace.to_string_lossy().as_ref(),
        "the scope names the folder this runtime rides"
    );
    assert_eq!(body["current"], true, "{body}");
    assert_ne!(body["key"], Value::Null, "{body}");
    assert_ne!(body["name"], Value::Null, "{body}");
    assert_eq!(body["overrides"], 0, "a fresh home holds no project rows");
    // Go's `omitempty` half of the pair: a flag nothing read leaves the body.
    assert!(body.get("label").is_none(), "{body}");
}

/// The override tally is the leg only this crate may read: a project row counts,
/// a global one reaches every project and so belongs to none.
#[tokio::test]
async fn the_scope_counts_this_projects_overrides_only() {
    let h = harness("scope-overrides");
    let root = h.workspace.to_string_lossy().into_owned();
    let store = reasonix_config::capability_activation::ActivationStore::new(&h.home);
    let row = |scope, key: &str| ActivationOverride {
        kind: CapabilityKind::Skill,
        scope,
        key: key.to_owned(),
        source: "p".into(),
        owner: "o".into(),
        name: "n".into(),
        enabled: false,
        identity: "i".into(),
        identities: vec![],
    };
    store
        .set_override(row(ActivationScope::Project, &project_key(&root)))
        .expect("write project row");
    store
        .set_override(row(ActivationScope::Global, ""))
        .expect("write global row");

    let (_, body) = send(h.router.clone(), Method::GET, "/capability-scope", None).await;
    assert_eq!(body["overrides"], 1, "{body}");

    // A second project folder is a second tally, not the first one's.
    let (status, listed) = send(h.router, Method::GET, "/capability-scope?all", None).await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed["scopes"].as_array().expect("an array").len(),
        1,
        "the picker holds this project alone: {listed}"
    );
    assert_eq!(listed["scopes"][0]["current"], true, "{listed}");
}

/// The catalog carries the same scope the standalone verb answers, so a pane
/// cannot draw one project under another's heading (Go `catalog.go:405`).
#[tokio::test]
async fn the_catalog_names_the_project_it_lists() {
    let h = harness("catalog-scope");
    let (status, body) = send(h.router, Method::GET, "/mcp", None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ne!(body["scope"], Value::Null, "the catalog answers no project");
    assert_eq!(
        body["scope"]["root"],
        h.workspace.to_string_lossy().as_ref(),
        "{body}"
    );
    assert_eq!(body["scope"]["current"], true, "{body}");
}

#[tokio::test]
async fn the_scope_verb_refuses_a_method_the_shell_never_drives() {
    let h = harness("scope-method");
    let (status, body) = send(h.router, Method::POST, "/capability-scope", Some(json!({}))).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{body}");
    assert_eq!(
        body["code"],
        crate::refuse::METHOD_NOT_ALLOWED,
        "the refusal carries its identity"
    );
}
