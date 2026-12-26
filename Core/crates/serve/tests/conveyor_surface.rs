//! Nine mounted verbs against the production router (Go
//! `serve/boundary.go:16-19`, `serve/roles.go:47-52`, `serve/jobs.go:8-11`,
//! `serve/routes.go:88`).
//!
//! Two things are pinned per path beyond "it answers": the field names the Studio
//! port driver reads, and which writes ride the provider-edit grant. A mount that
//! answers JSON under different keys than `port/**` asks for is a red pane, and a
//! write that saves without its grant is a hole in the boundary it edits.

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
use reasonix_config::paths::DirEnv;
use reasonix_config::project_grants::ProjectGrantStore;
use reasonix_config::{RootEnv, RootId};
use reasonix_contract::eventwire::event::Event;
use reasonix_contract::memory_recall::MemoryRecallAudit;
use reasonix_serve::census_mounts;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::HostGrants;
use reasonix_serve::plugin_store::{ExtensionsReload, ExtensionsReloadError};
use reasonix_serve::refuse::{
    BUSY_RELOAD_EXTENSIONS, METHOD_NOT_ALLOWED, PERMISSIONS_EDITING_DISABLED,
    PERMISSIONS_RULE_REQUIRED, ROLES_EDITING_DISABLED,
};
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::fanout::{BroadcasterHandle, Subscription, SubscriptionMode};
use reasonix_session::hub::{
    Hub, HubOptions, HubPaths, ProviderPosture, RuntimeKit, RuntimeKitFactory, RuntimeSpec,
};
use reasonix_session::model::OpenRuntimeRequest;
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
        .expect("create conveyor temp dir")
}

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
    /// The home the router resolved, which is where the grant record lives.
    home: PathBuf,
    /// The workspace root the fixture's runtime opened.
    root: PathBuf,
    _scratch: TempDir,
}

struct NullBroadcaster;

impl BroadcasterHandle for NullBroadcaster {
    fn subscribe(&self, _mode: SubscriptionMode) -> Subscription {
        let (_tx, rx) = tokio::sync::mpsc::channel(1);
        Subscription::new(Box::new(rx), Box::new(|| {}))
    }
    fn watermark(&self) -> i64 {
        0
    }
    fn replay(&self, _after: i64) -> (Vec<bytes::Bytes>, bool) {
        (Vec::new(), true)
    }
}

struct NullSink;

impl Sink for NullSink {
    fn emit(&self, _event: Event) {}
    fn record_memory_recall(&self, _audit: MemoryRecallAudit) {}
}

struct TestKit;

impl RuntimeKitFactory for TestKit {
    fn kit(&self) -> RuntimeKit {
        RuntimeKit {
            broadcaster: Arc::new(NullBroadcaster),
            sink: Arc::new(NullSink),
            approval: None,
        }
    }
}

/// A launch that opened the provider-edit surface and bound no reload seam.
fn surface(name: &str, seed: &str, grants: HostGrants) -> Surface {
    build_surface(name, seed, grants, None)
}

/// The same launch with an extension-reload seam bound, which is what the
/// production host does and what `POST /extensions/reload` answers on.
fn surface_with_reload(
    name: &str,
    grants: HostGrants,
    reload: Option<Arc<dyn ExtensionsReload>>,
) -> Surface {
    build_surface(name, "", grants, reload)
}

/// Every path here is runtime-scoped, so the fixture opens one: a hub with no
/// runtime answers `hub.no_runtime_open` before any handler runs, and a hub with
/// no kit cannot open one at all.
fn build_surface(
    name: &str,
    seed: &str,
    grants: HostGrants,
    extensions_reload: Option<Arc<dyn ExtensionsReload>>,
) -> Surface {
    let scratch = scratch(name);
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let root = std::path::absolute(scratch.path().join("ws")).expect("absolute workspace");
    std::fs::create_dir_all(&root).expect("create workspace");
    let binding = binding(&home);
    let config = binding.user_config_load_path();
    std::fs::create_dir_all(config.parent().unwrap()).expect("create config dir");
    std::fs::write(
        &config,
        format!(
            "default_model = \"vendor/m\"\n[[providers]]\nname = \"vendor\"\n\
             kind = \"openai\"\nbase_url = \"https://api.vendor.test/v1\"\nmodel = \"m\"\n{seed}"
        ),
    )
    .expect("seed the config");
    let hub = Arc::new(Hub::with_options(
        HubPaths {
            state_root: scratch.path().join("state"),
        },
        HubOptions {
            spec: RuntimeSpec {
                model: "vendor/m".to_owned(),
                provider_posture: ProviderPosture::Unconfigured,
                workspace_root: root.to_string_lossy().into_owned(),
                ..RuntimeSpec::default()
            },
            kit: Arc::new(TestKit),
            extension_surfaces: None,
            legacy_migration: None,
            legacy_listings: None,
        },
    ));
    hub.open_runtime(OpenRuntimeRequest {
        root: root.to_string_lossy().into_owned(),
        ..OpenRuntimeRequest::default()
    })
    .expect("open the fixture runtime");
    let resolved_home = binding.dir(RootId::Home);
    let app = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            config_binding: Some(binding),
            config_path: Some(config.clone()),
            grants,
            extensions_reload,
            ..RouterConfig::default()
        },
    );
    Surface {
        app,
        config,
        home: resolved_home,
        root,
        _scratch: scratch,
    }
}

async fn call(app: &Router, method: Method, path: &str, body: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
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
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// The nine registrations are in the census the `ports` gate reads, and each
/// carries exactly the verbs Go registers — no verb this build answers alone.
#[test]
fn the_census_carries_every_path_with_gos_method_arms() {
    assert!(census_mounts("GET", "/permissions"));
    assert!(census_mounts("POST", "/permissions"));
    assert!(census_mounts("POST", "/permissions/revoke"));
    assert!(!census_mounts("GET", "/permissions/revoke"));
    assert!(census_mounts("POST", "/permissions/remembered/revoke"));
    assert!(!census_mounts("GET", "/permissions/remembered/revoke"));
    assert!(census_mounts("GET", "/roles"));
    assert!(census_mounts("POST", "/roles"));
    assert!(census_mounts("GET", "/roles/overrides"));
    assert!(!census_mounts("POST", "/roles/overrides"));
    assert!(census_mounts("POST", "/roles/overrides/clear"));
    assert!(census_mounts("POST", "/jobs/{job}/cancel"));
    assert!(!census_mounts("GET", "/jobs/{job}/cancel"));
    assert!(census_mounts("GET", "/jobs/{job}/output"));
    assert!(!census_mounts("POST", "/jobs/{job}/output"));
    assert!(census_mounts("POST", "/extensions/reload"));
    assert!(!census_mounts("GET", "/extensions/reload"));
}

/// The remembered revoke (Go `boundary.go:97-130`) on the mounted verb: the
/// workspace record loses exactly the named rule, and the answer is the read
/// arm's own shape, so a pane cannot disagree with the file it just wrote.
#[tokio::test]
async fn remembered_revoke_drops_the_rule_and_answers_the_read_shape() {
    let host = surface(
        "perm-rem-revoke",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let store = ProjectGrantStore::new(&host.home);
    let root = host.root.to_string_lossy().into_owned();
    store
        .update(&root, |mut grant| {
            grant.allow = vec!["Edit".to_owned(), "Bash(go test:*)".to_owned()];
            grant
        })
        .expect("the record seeds");
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/permissions/remembered/revoke",
        r#"{"rule":"Edit"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["remembered"],
        Value::Array(vec!["Bash(go test:*)".into()]),
        "{json}"
    );
    assert_eq!(json["rememberedPath"], store.path().display().to_string());
    assert_eq!(
        store.grant(&root).expect("record").allow,
        vec!["Bash(go test:*)".to_owned()],
        "the other remembered rule survives"
    );
}

/// The two arms this build states: a blank rule is the caller's fix (400, typed),
/// and a wrong method is the family's 405. A refusal writes nothing.
#[tokio::test]
async fn remembered_revoke_refuses_an_unnamed_rule_by_identity() {
    let host = surface(
        "perm-rem-refuse",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let store = ProjectGrantStore::new(&host.home);
    let root = host.root.to_string_lossy().into_owned();
    store
        .update(&root, |mut grant| {
            grant.allow = vec!["Edit".to_owned()];
            grant
        })
        .expect("the record seeds");
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/permissions/remembered/revoke",
        r#"{"rule":"   "}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], PERMISSIONS_RULE_REQUIRED, "{json}");
    assert_eq!(
        store.grant(&root).expect("record").allow,
        vec!["Edit".to_owned()],
        "the refused revoke left the record alone"
    );
    let (status, json) = call(&host.app, Method::GET, "/permissions/remembered/revoke", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{json}");
}

/// Go `permissions` (boundary.go:38-56) answers `control.PermissionRules`, which/// `port/boundary.ts:26-38` reads as the lists plus `path`. `shadowedBy` and
/// `effective` are the two this build states it cannot compute, so they are
/// absent rather than empty: an editor that renders a blank layer outranking the
/// file would read it as a real one.
#[tokio::test]
async fn permissions_read_answers_the_port_drivers_field_set() {
    let host = surface("perm-read", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(&host.app, Method::GET, "/permissions", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    for field in ["mode", "allow", "ask", "deny", "path"] {
        assert!(json.get(field).is_some(), "{field} missing: {json}");
    }
    assert_eq!(json["path"], host.config.to_string_lossy().as_ref());
    // Go's empty lists are `[]`, never a dropped key, and the same holds here.
    assert_eq!(json["allow"], Value::Array(Vec::new()));
    assert_eq!(json["ask"], Value::Array(Vec::new()));
    assert_eq!(json["deny"], Value::Array(Vec::new()));
    assert!(json.get("shadowedBy").is_none());
    assert!(json.get("effective").is_none());

    let (status, json) = call(&host.app, Method::DELETE, "/permissions", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED);
}

/// `savePermissions` rides `grants.providerEdit` (boundary.go:54). Without it the
/// write refuses and the file it would have widened is byte-identical.
#[tokio::test]
async fn permissions_save_needs_the_provider_edit_grant_and_leaves_the_file_alone_otherwise() {
    let host = surface("perm-grant-off", "", HostGrants::default());
    let before = std::fs::read_to_string(&host.config).expect("config reads");
    let body = r#"{"mode":"ask","allow":["Bash(git status:*)"],"ask":[],"deny":[]}"#;
    let (status, json) = call(&host.app, Method::POST, "/permissions", body).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], PERMISSIONS_EDITING_DISABLED);
    assert_eq!(
        std::fs::read_to_string(&host.config).expect("config reads"),
        before,
        "a refused save moved the boundary file"
    );
}

/// With the grant the save is the file: the answer is read back through the same
/// route, and the rule is on disk where the next load will find it.
#[tokio::test]
async fn permissions_save_writes_and_answers_the_same_lists() {
    let host = surface("perm-save", "", HostGrants::NONE.allow_provider_edit());
    let body =
        r#"{"mode":"allow","allow":["Bash(cargo check:*)"],"ask":[],"deny":["Bash(git push:*)"]}"#;
    let (status, json) = call(&host.app, Method::POST, "/permissions", body).await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(json["mode"], "allow");
    assert_eq!(
        json["allow"],
        Value::Array(vec!["Bash(cargo check:*)".into()])
    );
    assert_eq!(json["deny"], Value::Array(vec!["Bash(git push:*)".into()]));

    let written = std::fs::read_to_string(&host.config).expect("config reads");
    assert!(written.contains("Bash(cargo check:*)"), "{written}");
    assert!(written.contains("allow"), "{written}");

    let (reread, again) = call(&host.app, Method::GET, "/permissions", "").await;
    assert_eq!(reread, StatusCode::OK, "{again}");
    assert_eq!(
        again["allow"], json["allow"],
        "the answer and the file differ"
    );
    assert_eq!(again["deny"], json["deny"]);
    assert_eq!(again["mode"], json["mode"]);
}

/// A rule naming no registered tool is refused before anything is written
/// (boundary.go:66-70), carrying the three params the pane cites.
#[tokio::test]
async fn permissions_save_refuses_a_rule_that_names_no_registered_tool() {
    let host = surface("perm-unknown", "", HostGrants::NONE.allow_provider_edit());
    let before = std::fs::read_to_string(&host.config).expect("config reads");
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/permissions",
        r#"{"mode":"allow","allow":[],"ask":[],"deny":["NoSuchTool(x)"]}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "permissions.rule_unknown_tool");
    assert_eq!(json["params"]["list"], "deny");
    assert_eq!(json["params"]["tool"], "NoSuchTool");
    assert_eq!(
        std::fs::read_to_string(&host.config).expect("config reads"),
        before,
        "a refused rule moved the file"
    );
}

/// Taking a grant back is not editing the file (boundary.go:81-83: "taking
/// permission away is always the reader's to do"), so the revoke answers with the
/// grant closed — and still cannot reach a session this build bound no table to.
#[tokio::test]
async fn permissions_revoke_is_not_behind_the_edit_grant() {
    let host = surface("perm-revoke", "", HostGrants::default());
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/permissions/revoke",
        r#"{"rule":"Bash(git status:*)"}"#,
    )
    .await;
    assert_ne!(json["code"], PERMISSIONS_EDITING_DISABLED, "{json}");
    assert_ne!(status, StatusCode::FORBIDDEN, "{json}");

    let (status, json) = call(&host.app, Method::GET, "/permissions/revoke", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED);

    // The grant table matches a row's path exactly, so the remembered revoke is
    // ungated the same way — whatever the handler then says about its runtime.
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/permissions/remembered/revoke",
        r#"{"rule":"Edit"}"#,
    )
    .await;
    assert_ne!(json["code"], PERMISSIONS_EDITING_DISABLED, "{json}");
    assert_ne!(status, StatusCode::FORBIDDEN, "{json}");
}

/// Go `roles` (roles.go:20-27) is `rolesResponse`, and `port/model.ts:107-114`
/// reads it by those exact snake_case keys. Every role is a row and an unset one
/// reads empty, so the pane never sees a hole where a switch should be.
#[tokio::test]
async fn roles_read_answers_gos_field_set_with_one_row_per_role() {
    let host = surface("roles-read", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(&host.app, Method::GET, "/roles", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    for field in ["roles", "efforts", "web_search"] {
        assert!(json.get(field).is_some(), "{field} missing: {json}");
    }
    let mut names: Vec<&str> = json["roles"]
        .as_object()
        .expect("roles is an object")
        .keys()
        .map(String::as_str)
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec![
            "decision", "guardian", "planner", "subagent", "title", "vision"
        ],
        "the role table is not the one config::roles owns: {json}"
    );
    assert_eq!(json["roles"]["planner"], "");

    let (status, json) = call(&host.app, Method::PUT, "/roles", "{}").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED);
}

/// `setRole` rides the same grant (roles.go:164), and so does the clear
/// (roles.go:87). Both refuse before touching a byte of the user file.
#[tokio::test]
async fn role_writes_need_the_provider_edit_grant() {
    let host = surface("roles-grant-off", "", HostGrants::default());
    let before = std::fs::read_to_string(&host.config).expect("config reads");
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/roles",
        r#"{"role":"planner","ref":""}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], ROLES_EDITING_DISABLED);

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/roles/overrides/clear",
        r#"{"role":"subagent","key":"x"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{json}");
    assert_eq!(json["code"], ROLES_EDITING_DISABLED);
    assert_eq!(
        std::fs::read_to_string(&host.config).expect("config reads"),
        before,
        "a refused role write moved the user config"
    );
}

/// With the grant, the assignment is the one field Go writes and nothing else:
/// the read that follows shows the reference and the untouched rows stay put.
#[tokio::test]
async fn role_assignment_writes_the_one_field_it_decides() {
    let host = surface("roles-write", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/roles",
        r#"{"role":"planner","ref":"vendor/m","effort":null}"#,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    let written = std::fs::read_to_string(&host.config).expect("config reads");
    assert!(
        written.contains("planner_model = \"vendor/m\""),
        "the assignment did not reach the file: {written}"
    );

    let (status, again) = call(&host.app, Method::GET, "/roles", "").await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["roles"]["planner"], "vendor/m", "{again}");

    // A name that is not a role is `roles.unknown` (roles.go:99, :196), not a
    // silent no-op: a pane that saw 204 would report an assignment that never was.
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/roles",
        r#"{"role":"nope","ref":"","effort":null}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "roles.unknown");
    assert_eq!(json["params"]["role"], "nope");

    let (status, json) = call(
        &host.app,
        Method::POST,
        "/roles",
        r#"{"role":"planner","ref":"no-such-model","effort":null}"#,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], "roles.model_unknown");
}

/// Go `roleOverrides` (roles.go:65-81) answers a map keyed by the one role that
/// can hold an override, and an empty list — never a missing key — when none does,
/// because the pane counts rows to decide whether to draw a clear button.
#[tokio::test]
async fn role_overrides_answer_a_list_even_when_empty() {
    let host = surface(
        "roles-overrides",
        "",
        HostGrants::NONE.allow_provider_edit(),
    );
    let (status, json) = call(&host.app, Method::GET, "/roles/overrides", "").await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(
        json["subagent"],
        Value::Array(Vec::new()),
        "the empty arm must still be a list: {json}"
    );

    let (status, json) = call(&host.app, Method::POST, "/roles/overrides", "{}").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED);
}

/// Clearing a profile the user file does not hold is a conflict the shell can say
/// (roles.go:87-129), not a 204 that leaves the pane showing a stale row.
#[tokio::test]
async fn role_override_clear_names_the_entry_it_could_not_find() {
    let host = surface("roles-clear", "", HostGrants::NONE.allow_provider_edit());
    let (status, json) = call(
        &host.app,
        Method::POST,
        "/roles/overrides/clear",
        r#"{"role":"subagent","key":"absent-profile"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], "roles.override_not_in_user_config");
    assert_eq!(json["params"]["key"], "absent-profile");
}

/// Both job verbs are mounted on the runtime mux (jobs.go:8-11) and reach the
/// handler: with no table bound they answer the runtime-state refusal rather than
/// a 404, which is what proves the route exists to the shell's call.
#[tokio::test]
async fn job_routes_answer_instead_of_falling_through_to_the_shell() {
    let host = surface("jobs-unbound", "", HostGrants::default());
    let (status, json) = call(&host.app, Method::POST, "/jobs/7/cancel", "").await;
    assert_ne!(status, StatusCode::NOT_FOUND, "{json}");
    assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");

    let (status, json) = call(&host.app, Method::GET, "/jobs/7/output", "").await;
    assert_ne!(status, StatusCode::NOT_FOUND, "{json}");
    assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");

    // Go reads `?max` with `strconv.Atoi` and ignores what it cannot parse, so a
    // junk limit and a real one reach the same arm — and both reach the handler,
    // which is the named-target extraction the hub's `{*rest}` dispatch needs.
    let (junk, junk_json) = call(&host.app, Method::GET, "/jobs/7/output?max=abc", "").await;
    let (real, real_json) = call(&host.app, Method::GET, "/jobs/7/output?max=64", "").await;
    assert_eq!(junk, real, "{junk_json} vs {real_json}");

    let (status, json) = call(&host.app, Method::DELETE, "/jobs/7/cancel", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED);
}

/// The reload verb (Go `serve.go:354-360`) at its final boundary: a launch whose
/// reloader lands answers 204 with nothing to read back, and a wrong method keeps
/// the family's 405.
#[tokio::test]
async fn extensions_reload_answers_no_content_when_the_seam_lands() {
    let host = surface_with_reload(
        "ext-reload-landed",
        HostGrants::NONE,
        Some(Arc::new(|| Ok(()))),
    );
    let (status, json) = call(&host.app, Method::POST, "/extensions/reload", "").await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");

    let (status, json) = call(&host.app, Method::GET, "/extensions/reload", "").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{json}");
    assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{json}");
}

/// A busy runtime is the caller's retry and carries its identity: 409 with the
/// code `kernel.ts` words, never a sentence a pane would have to read.
#[tokio::test]
async fn extensions_reload_refuses_a_busy_runtime_by_identity() {
    let host = surface_with_reload(
        "ext-reload-busy",
        HostGrants::NONE,
        Some(Arc::new(|| Err(ExtensionsReloadError::Busy))),
    );
    let (status, json) = call(&host.app, Method::POST, "/extensions/reload", "").await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], BUSY_RELOAD_EXTENSIONS, "{json}");
}

/// The arm no production launch reaches — `assembly::host` binds a reloader for
/// every boot — kept honest: a host that wired none names a server fault rather
/// than the 404 a shell would read as an unmounted verb.
#[tokio::test]
async fn an_unwired_reload_names_itself_a_server_fault() {
    let host = surface("ext-reload-unwired", "", HostGrants::NONE);
    let (status, json) = call(&host.app, Method::POST, "/extensions/reload", "").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{json}");
    assert_ne!(json["code"], BUSY_RELOAD_EXTENSIONS, "{json}");
}
