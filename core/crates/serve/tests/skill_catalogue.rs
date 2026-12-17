//! `GET /skills` through the production router: the catalogue the Studio shell
//! already drives (`port/sse_ext.ts`), answered over a real skills tree, a real
//! activation record, and a real `skills.lock`.
//!
//! The property a management pane needs is the one under test: the listing is the
//! writable set plus what writing each row would do. A config-hidden skill is
//! still a row, `removes` is the target the removal writer would delete, and
//! `source` is stated only where the install record can support it. Absence is
//! asserted on the bytes, because a field the serializer skipped cannot be
//! distinguished from one that decoded back to nothing any other way.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{Method, StatusCode};
use reasonix_config::RootEnv;
use reasonix_config::capability_activation::{ActivationScope, ActivationStore};
use reasonix_config::paths::DirEnv;
use reasonix_core::filepath;
use reasonix_ext::skilllock::{self, Entry};
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::GRANT_ROUTES;
use reasonix_serve::reach::{host_only_route, window_route};
use reasonix_serve::refuse::{METHOD_NOT_ALLOWED, UNKNOWN_PROJECT};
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
        .expect("create skill-catalogue test temp dir")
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
    home: PathBuf,
    /// Where the layered loader actually reads the user config: the config root,
    /// not the Reasonix home, which is a different directory.
    user_config: PathBuf,
    root: String,
    /// An installed skill's origin: outside every discovery root, so a row that
    /// names it can only have read the install record.
    origin: TempDir,
    _scratch: TempDir,
}

impl Surface {
    /// The project skills directory the route walks first (`ConventionDirs`'
    /// `.reasonix`, so a skill here is scope `project`).
    fn project_skills(&self) -> PathBuf {
        Path::new(&self.root).join(".reasonix").join("skills")
    }

    /// The Reasonix home's skills dir — the one root the install record speaks
    /// for (Go `skilllock.Entries(config.ReasonixHomeDir())`).
    fn global_skills(&self) -> PathBuf {
        self.home.join("skills")
    }

    fn write_user_config(&self, body: &str) {
        std::fs::create_dir_all(self.user_config.parent().expect("config dir"))
            .expect("make config dir");
        std::fs::write(&self.user_config, body).expect("write user config");
    }

    /// Records one install of `name` into `installed`, from a folder holding the
    /// same bytes: the state a pane reads for a copy nobody has touched.
    fn record_install(&self, name: &str, installed: &Path) {
        assert!(installed.exists(), "a record names a copy that is there");
        // A real installer records an absolute, cleaned folder; a scratch path
        // spelled through `..` is the same directory under another name.
        let src = PathBuf::from(cleaned(&self.origin.path().join(name)));
        seed(&src, "SKILL.md", INSTALLED);
        let digest = skilllock::digest(&src).expect("digest the origin");
        skilllock::record(
            &self.home,
            Entry {
                name: name.to_owned(),
                scope: "global".to_owned(),
                source: src.to_string_lossy().into_owned(),
                mode: "copy".to_owned(),
                digest,
                installed_at: chrono::Utc::now().fixed_offset(),
            },
        )
        .expect("record the install");
    }
}

fn surface(name: &str) -> Surface {
    let tmp = scratch(name);
    let home = tmp.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let workspace = tmp.path().join("proj");
    std::fs::create_dir_all(&workspace).expect("create workspace");
    let origin = scratch(&format!("{name}-origin"));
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
    // The hub files the runtime's root under its own clean path and the route
    // composes its roots from that, so the seed has to be written where the
    // route will look rather than where this file asked.
    let opened = hub
        .runtimes()
        .into_iter()
        .find(|row| row.id == "r1")
        .expect("the opened runtime is listed");
    let home_dir = binding.dir(reasonix_config::RootId::Home);
    std::fs::create_dir_all(&home_dir).expect("create the reasonix home the route reads");
    let user_config = binding.user_config_load_path();
    Surface {
        // Token mode puts the auth middleware in front of the family, which is
        // what `reasonix serve --auth token` boots (`serve_host.rs:64`); the
        // Studio boot states an origin instead and mounts the loopback gate.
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
        user_config,
        root: opened.root,
        origin,
        _scratch: tmp,
    }
}

/// One skill file, written where the route will look for it.
fn seed(dir: &Path, rel: &str, body: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create skill folder");
    std::fs::write(&path, body).expect("write skill");
    path
}

const PDF: &str = "---\nname: pdf\ndescription: Reads a PDF\n---\nBody\n";
const FLAT: &str = "---\nname: solo\ndescription: A flat skill\n---\nBody\n";
const HIDDEN: &str = "---\ndescription: Never typed\nuser-invocable: false\n---\nBody\n";
const TYPED: &str = "---\nname: open\ndescription: Typed normally\n---\nBody\n";
const FLAG: &str = "---\ndescription: Undeclared\n---\nBody\n";
const MODEL_OFF: &str = "---\ndescription: Flagged\ndisable-model-invocation: true\n---\nBody\n";
const WORD: &str = "---\ndescription: Said manual\ninvocation:   MANUAL   \n---\nBody\n";
const AUTO: &str = "---\ndescription: Said auto\ninvocation: auto\n---\nBody\n";
const INSTALLED: &str = "---\ndescription: Installed\n---\nv1\n";

/// A path spelled the way the route spells it: `removal_target` cleans first, and
/// `tempdir_in` leaves `..` segments in a scratch path an expectation needs.
fn cleaned(path: &Path) -> String {
    filepath::clean(&path.to_string_lossy())
}

async fn get(app: &Router, query: &str) -> (StatusCode, String, serde_json::Value) {
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/rt/r1/skills{query}"))
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .body(Body::empty())
        .expect("static request");
    let response = app.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    let text = String::from_utf8(bytes.to_vec()).expect("a UTF-8 JSON body");
    (
        status,
        text.clone(),
        serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
    )
}

async fn post(app: &Router, path: &str, raw: &str) -> (StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(raw.to_owned()))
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

/// One listing row, by the name the pane keys it under.
fn row(json: &serde_json::Value, name: &str) -> serde_json::Value {
    json["skills"]
        .as_array()
        .expect("a skill list")
        .iter()
        .find(|entry| entry["name"] == name)
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

fn keys(body: &serde_json::Value) -> BTreeSet<String> {
    body.as_object()
        .expect("an object body")
        .keys()
        .cloned()
        .collect()
}

/// Go `serve.skills` answers exactly `{implicit, skills}` plus `scope`, whose
/// producer is unported. A config-hidden skill stays a row (Go
/// `catalog.go:102-105,117`): the pane that lists only what may run cannot
/// re-enable what the config hid, and the row still says it is off.
#[tokio::test]
async fn a_disabled_skill_is_listed_and_still_says_it_is_off() {
    let surface = surface("skills-hidden");
    surface.write_user_config("[skills]\ndisabled_skills = [\"pdf\"]\n");
    seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    seed(&surface.project_skills(), "solo.md", FLAT);
    let (status, raw, json) = get(&surface.app, "").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(
        keys(&json),
        ["implicit", "skills"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<String>>(),
        "`scope` has no producer yet, so it is absent rather than invented"
    );
    let hidden = row(&json, "pdf");
    assert_eq!(hidden["enabled"], false, "the config still decides: {raw}");
    assert_eq!(hidden["scope"], "project");
    assert_eq!(hidden["description"], "Reads a PDF");
    assert!(
        hidden.get("switchScope").is_none(),
        "no override row exists, so no layer is named: {raw}"
    );
    assert_eq!(row(&json, "solo")["enabled"], true);
}

/// `removes` is what the removal writer would delete, by the folder-vs-file rule
/// EXT-051 landed: the whole folder of a directory-layout skill, one file of a
/// flat one, and no `removesFolder` claim beside a file.
#[tokio::test]
async fn removes_names_the_target_the_writer_would_delete() {
    let surface = surface("skills-removes");
    let folder = seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let file = seed(&surface.project_skills(), "solo.md", FLAT);
    let (status, raw, json) = get(&surface.app, "").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(
        row(&json, "pdf")["removes"],
        filepath::dir(&cleaned(&folder)),
        "{raw}"
    );
    assert_eq!(row(&json, "pdf")["removesFolder"], true);
    assert_eq!(row(&json, "solo")["removes"], cleaned(&file));
    assert!(
        row(&json, "solo").get("removesFolder").is_none(),
        "Go omits the false flag, so a flat row says nothing about a folder"
    );
}

/// Go clears the typed name when the author refused it (`catalog.go:126-129`)
/// while the row survives: what is withheld is the slash, never the skill.
#[tokio::test]
async fn a_skill_hidden_from_typing_loses_its_slash_name_and_keeps_its_row() {
    let surface = surface("skills-slashname");
    seed(&surface.project_skills(), "hidden/SKILL.md", HIDDEN);
    seed(&surface.project_skills(), "open/SKILL.md", TYPED);
    let (status, raw, json) = get(&surface.app, "").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(row(&json, "hidden")["name"], "hidden");
    assert!(
        row(&json, "hidden").get("slashName").is_none(),
        "the refusal did not reach the row: {raw}"
    );
    assert!(
        !raw.contains("\"slashName\":\"hidden\""),
        "the typed name survived in the bytes: {raw}"
    );
    assert_eq!(row(&json, "open")["slashName"], "open");
}

/// `manual` is either declaration (Go `catalog.go:147`): the flag, or the word
/// `manual` in any casing with the surrounding space stripped.
#[tokio::test]
async fn manual_comes_from_either_declaration_and_from_the_plain_word() {
    let surface = surface("skills-manual");
    seed(&surface.project_skills(), "byflag/SKILL.md", MODEL_OFF);
    seed(&surface.project_skills(), "byword/SKILL.md", WORD);
    seed(&surface.project_skills(), "byauto/SKILL.md", AUTO);
    seed(&surface.project_skills(), "undecided/SKILL.md", FLAG);
    let (status, raw, json) = get(&surface.app, "").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(row(&json, "byflag")["manual"], true, "{raw}");
    assert_eq!(
        row(&json, "byword")["manual"],
        true,
        "the word means the flag: {raw}"
    );
    assert!(row(&json, "byauto").get("manual").is_none(), "{raw}");
    assert!(
        row(&json, "undecided").get("manual").is_none(),
        "an undeclared skill is not claimed manual: {raw}"
    );
}

/// The durable switch overrides what the config hides, and `switchScope` names
/// the layer the decision lives in (Go `catalog.go:122-125`).
#[tokio::test]
async fn a_switch_override_moves_enabled_and_names_the_layer() {
    let surface = surface("skills-switch");
    surface.write_user_config("[skills]\ndisabled_skills = [\"pdf\"]\n");
    seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let (status, json) = post(
        &surface.app,
        "/rt/r1/skills/enabled",
        r#"{"name":"pdf","enabled":true,"scope":"global"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    let (_, raw, json) = get(&surface.app, "").await;
    assert_eq!(row(&json, "pdf")["enabled"], true, "{raw}");
    assert_eq!(
        row(&json, "pdf")["switchScope"],
        "global",
        "the row says which layer decided: {raw}"
    );
    assert!(
        surface.home.join("capability-activation.json").is_file(),
        "the answer came from the durable record"
    );
}

/// A record written through the store rather than the route reads back the same
/// way: the row reflects the record, not an echo of some request body.
#[tokio::test]
async fn a_record_written_through_the_store_moves_the_row() {
    let surface = surface("skills-record");
    seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    ActivationStore::new(&surface.home)
        .set_skill_enabled("pdf", &surface.root, ActivationScope::Project, false)
        .expect("write the override");
    let (_, raw, json) = get(&surface.app, "").await;
    assert_eq!(row(&json, "pdf")["enabled"], false, "{raw}");
    assert_eq!(row(&json, "pdf")["switchScope"], "project", "{raw}");
}

/// The install record is cited only for a global skill in the canonical
/// `<name>/SKILL.md` layout: the same folder under a project root and a flat
/// global file were never an install, so neither has a state to report.
#[tokio::test]
async fn source_is_answered_only_for_a_recorded_global_folder_copy() {
    let surface = surface("skills-source");
    seed(&surface.global_skills(), "mine/SKILL.md", INSTALLED);
    seed(&surface.project_skills(), "mine2/SKILL.md", INSTALLED);
    seed(&surface.global_skills(), "flat.md", FLAG);
    surface.record_install("mine", &surface.global_skills().join("mine"));
    surface.record_install("mine2", &surface.project_skills().join("mine2"));
    surface.record_install("flat", &surface.global_skills().join("flat.md"));
    let (status, raw, json) = get(&surface.app, "").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let source = row(&json, "mine")["source"].clone();
    assert_eq!(source["mode"], "copy", "{raw}");
    assert_eq!(source["state"], "synced", "{raw}");
    assert_eq!(
        source["path"],
        cleaned(&surface.origin.path().join("mine")),
        "the row names the recorded folder: {raw}"
    );
    assert!(
        row(&json, "mine2").get("source").is_none(),
        "a project copy is not the installed one: {raw}"
    );
    assert!(
        row(&json, "flat").get("source").is_none(),
        "a flat file has no folder of its own: {raw}"
    );
}

/// A lock that does not parse yields no source rows at all — not a guessed
/// `unknown` beside the ones it can still read (Go `skill_source.go:22-34`).
#[tokio::test]
async fn a_damaged_install_record_yields_no_source_rows() {
    let surface = surface("skills-source-damaged");
    seed(&surface.global_skills(), "mine/SKILL.md", INSTALLED);
    seed(&surface.global_skills(), "other/SKILL.md", INSTALLED);
    surface.record_install("mine", &surface.global_skills().join("mine"));
    let (_, raw, json) = get(&surface.app, "").await;
    assert!(!row(&json, "mine")["source"].is_null(), "{raw}");
    std::fs::write(skilllock::path(&surface.home), "{damaged").expect("damage the lock");
    let (status, raw, json) = get(&surface.app, "").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(
        json["skills"].as_array().expect("still listed").len(),
        2,
        "an unreadable lock is not a missing skill set: {raw}"
    );
    assert!(
        !raw.contains("\"source\":{"),
        "a record that could not be read claimed a state anyway: {raw}"
    );
}

/// `implicit` is the discovery switch, not a constant: a project that hid
/// discovery reads false, and the built-in default reads true.
#[tokio::test]
async fn implicit_answers_the_discovery_switch() {
    let plain = surface("skills-implicit-on");
    seed(&plain.project_skills(), "pdf/SKILL.md", PDF);
    let (status, raw, json) = get(&plain.app, "").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(json["implicit"], true, "{raw}");

    let off = surface("skills-implicit-off");
    off.write_user_config("[skills]\ndisable_implicit_invocation = true\n");
    seed(&off.project_skills(), "pdf/SKILL.md", PDF);
    let (status, raw, json) = get(&off.app, "").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(json["implicit"], false, "{raw}");
    assert!(raw.contains("\"implicit\":false"), "{raw}");
}

/// HOST-066's root lane, now on the read: the capability-scope picker that would
/// list a second open project is unported, so a stated root this runtime is not
/// opened on is refused, and the runtime's own root answers like an unstated one.
#[tokio::test]
async fn a_root_this_runtime_is_not_opened_on_is_refused() {
    let surface = surface("skills-other-root");
    seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let (status, raw, json) = get(&surface.app, "?root=C:%2Felsewhere%2Frepo").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert_eq!(json["code"], UNKNOWN_PROJECT, "{raw}");
    assert_eq!(json["params"]["root"], "C:/elsewhere/repo", "{raw}");
    assert!(
        !raw.contains("\"skills\":["),
        "the refusal carries no listing"
    );

    let own = format!("?root={}", urlencode(&surface.root));
    let (status, raw, json) = get(&surface.app, &own).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(row(&json, "pdf")["scope"], "project", "{raw}");
}

/// Only `GET` Go registers is mounted: a second verb is the typed 405 carrying its
/// code, not the 200 a handler registered on every method would answer.
#[tokio::test]
async fn the_route_answers_only_get() {
    let surface = surface("skills-method");
    seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    for method in [Method::POST, Method::DELETE, Method::PUT] {
        let request = Request::builder()
            .method(method.clone())
            .uri("/rt/r1/skills")
            .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .expect("static request");
        let response = surface
            .app
            .clone()
            .oneshot(request)
            .await
            .expect("router call");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .expect("body reads");
        let raw = String::from_utf8_lossy(&bytes).into_owned();
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} -> {raw}");
        assert!(raw.contains(METHOD_NOT_ALLOWED), "{method} -> {raw}");
    }
}

/// Go registers `GET /skills` plainly at routes.go:100: the handler reads no
/// `hostReach`, and the path appears in neither reach table nor `hostGrants`, so
/// a gate added here would refuse a catalogue the reference answers.
#[test]
fn the_catalogue_is_in_no_reach_or_grant_table() {
    for method in [Method::GET, Method::POST, Method::DELETE] {
        assert!(!host_only_route(&method, "/skills"));
        assert!(!window_route(&method, "/skills"));
    }
    let paths: Vec<&str> = GRANT_ROUTES.iter().map(|row| row.path).collect();
    assert!(
        !paths.contains(&"/skills"),
        "a grant row here would refuse the read the reference answers"
    );
}

/// The catalogue escapes to no caller the token gate turns away: the deny is the
/// generic one, so a request that never authenticates learns no name, path, or
/// uninstall target. The guard is the router-wide layer (`router.rs:388`), not a
/// line in this handler, so this pins the family rather than this route — it
/// still passes with `/skills` unregistered. The Studio boot states an origin and
/// answers the same question at the loopback gate (`router.rs:393-399`).
#[tokio::test]
async fn an_untyped_request_gets_the_generic_deny_and_no_row() {
    let surface = surface("skills-untyped");
    seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let request = Request::builder()
        .method(Method::GET)
        .uri("/rt/r1/skills")
        .body(Body::empty())
        .expect("static request");
    let response = surface
        .app
        .clone()
        .oneshot(request)
        .await
        .expect("router call");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{raw}");
    assert_eq!(raw, "Unauthorized\n", "{raw}");
    assert!(!raw.contains("pdf"), "{raw}");
}

/// The query spelling the shell sends: `rootQuery` percent-encodes the root.
fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char)
            }
            b'/' => out.push_str("%2F"),
            b':' => out.push_str("%3A"),
            b'\\' => out.push_str("%5C"),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}
