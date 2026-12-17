//! `POST /skills/remove` through the production router: the hub opens a real
//! runtime on a bound temp home, the skills directory is a real tree under that
//! runtime's own root, and the removal is the file (or folder) leaving the disk.
//!
//! The property under test is the one the writer exists for: the request names
//! the listing it was shown, never the thing to delete. Every refusal therefore
//! has to leave a file behind, so each one is answered with a byte check rather
//! than a parse — a target the handler only *read* still proves nothing about
//! what it would have unlinked.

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
use reasonix_config::capability_activation::{ActivationScope, ActivationStore};
use reasonix_config::paths::DirEnv;
use reasonix_ext::skill::{
    Activation, Activations, SkillRoot, SkillScope, SkillStore, SkillStoreOptions, static_disabled,
};
use reasonix_serve::broadcaster::Broadcaster;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::host_grants::GRANT_ROUTES;
use reasonix_serve::reach::{host_only_route, mark_device_reach, window_route};
use reasonix_serve::refuse::{
    BAD_BODY, BAD_CONTENT_TYPE, DEVICE_HOST_ONLY, METHOD_NOT_ALLOWED, MISSING_FIELD, NOT_FOUND,
    SKILL_CHANGED, SKILL_NOT_REMOVABLE, UNKNOWN_PROJECT,
};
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
        .expect("create skill-removal test temp dir")
}

/// A profile whose home is the temp dir: the removal route composes its roots —
/// the Reasonix home's skills dir among them — from this binding, so a stray
/// root here is a root this file can see and delete.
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
    /// The project skills directory the route walks first (`ConventionDirs`'
    /// `.reasonix`, so a skill here is scope `project`).
    fn project_skills(&self) -> PathBuf {
        Path::new(&self.root).join(".reasonix").join("skills")
    }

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
    // The hub files the runtime's root under its own clean path and the route
    // composes its roots from that, so the seed has to be written where the
    // route will look rather than where this file asked.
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

/// One skill file, written where the route will look for it.
fn seed(dir: &Path, rel: &str, body: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create skill folder");
    std::fs::write(&path, body).expect("write skill");
    path
}

const PDF: &str = "---\nname: pdf\ndescription: Reads a PDF\n---\nBody\n";
const NOTES: &str = "---\nname: notes\ndescription: Another skill\n---\nBody\n";
const FLAT: &str = "---\nname: solo\ndescription: A flat skill\n---\nBody\n";
const NO_NAME: &str = "---\ndescription: Reads a PDF\n---\nBody\n";

/// A path spelled the way the route spells it: `removal_target` cleans, so a
/// temp-dir join carries separators an expectation built from it does not.
fn spelled(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn body(fields: &[(&str, &str)]) -> String {
    let mut map = serde_json::Map::new();
    for (key, value) in fields {
        map.insert(
            (*key).to_owned(),
            serde_json::Value::String((*value).to_owned()),
        );
    }
    serde_json::Value::Object(map).to_string()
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
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("body reads");
    let json = serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null);
    (status, bytes.to_vec(), json)
}

async fn call(
    app: &Router,
    method: Method,
    path: &str,
    raw: &str,
) -> (StatusCode, serde_json::Value) {
    let (status, _, json) = send(app, method, path, raw, false).await;
    (status, json)
}

async fn remove(app: &Router, raw: &str) -> (StatusCode, Vec<u8>, serde_json::Value) {
    send(app, Method::POST, "/rt/r1/skills/remove", raw, false).await
}

async fn read_envelope(response: Response) -> (StatusCode, serde_json::Value) {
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

/// An independent re-scan of the directory the route walked: the listing the
/// pane draws next is built the same way, so the removed skill is gone from it.
fn listed(dir: &Path, name: &str) -> bool {
    let activations: Activations = Arc::new(|_| Activation {
        enabled: true,
        switch_scope: String::new(),
    });
    let store = SkillStore::new(SkillStoreOptions {
        roots: vec![SkillRoot {
            dir: dir.to_path_buf(),
            scope: SkillScope::Project,
            plugins: Vec::new(),
            flat_marker_required: false,
            force_subagent: false,
        }],
        max_depth: 5,
        disabled: static_disabled(&[]),
        activations,
    });
    store.list().iter().any(|sk| sk.name == name)
}

/// Go `skill_remove.go:54-55`: the accepted removal answers 204 with nothing,
/// and the flat file is gone from both the disk and the next listing.
#[tokio::test]
async fn a_listed_flat_skill_answers_no_content_and_leaves_the_listing() {
    let surface = surface("skill-remove-flat");
    let file = seed(&surface.project_skills(), "solo.md", FLAT);
    let (status, raw, json) = remove(
        &surface.app,
        &body(&[
            ("name", "solo"),
            ("scope", "project"),
            ("path", &spelled(&file)),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(raw.is_empty(), "a 204 carries no body: {raw:?}");
    assert!(!file.exists(), "the listed file went");
    assert!(
        !listed(&surface.project_skills(), "solo"),
        "the re-scan no longer answers the name"
    );
}

/// Go `Store.RemovalTarget` (skill.go:1100): a directory-layout skill loses its
/// folder and every sibling in it, because what a person is shown is the folder.
#[tokio::test]
async fn a_directory_skill_loses_its_whole_folder() {
    let surface = surface("skill-remove-folder");
    let file = seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let sibling = seed(
        &surface.project_skills(),
        "pdf/assets/reference.txt",
        "sibling\n",
    );
    let (status, _, json) = remove(
        &surface.app,
        &body(&[
            ("name", "pdf"),
            ("scope", "project"),
            ("path", &spelled(&file)),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(
        !surface.project_skills().join("pdf").exists(),
        "the folder and everything in it went"
    );
    assert!(!sibling.exists());
    assert!(!listed(&surface.project_skills(), "pdf"));
}

/// Go `skillRemovable` (control/skill.go:226) and `skill_remove.go:57`: a skill a
/// package owns has no folder of the user's own, and the refusal is 409 with the
/// package's files untouched — byte-for-byte, not merely still parseable.
#[tokio::test]
async fn a_package_skill_is_refused_and_stays_where_it_was() {
    let surface = surface("skill-remove-package");
    let package = surface.home.join("plugins").join("alpha");
    let manifest = serde_json::json!({
        "apiVersion": reasonix_config::plugin_install::MANIFEST_API_VERSION_V2,
        "name": "alpha",
        "version": "0.1.0",
        "contributes": { "skills": ["skills"] },
    });
    let owned = seed(&package.join("skills"), "packed/SKILL.md", NO_NAME);
    let bytes = std::fs::read(&owned).expect("seed bytes");
    std::fs::create_dir_all(&package).expect("package root");
    std::fs::write(package.join("reasonix-plugin.json"), manifest.to_string())
        .expect("write manifest");
    std::fs::write(
        surface
            .home
            .join(reasonix_config::plugin_install::INSTALLED_STATE_FILE),
        serde_json::json!({
            "version": 1,
            "plugins": [{
                "name": "alpha",
                "root": spelled(&package),
                "version": "0.1.0",
                "enabled": true,
            }],
        })
        .to_string(),
    )
    .expect("write install state");

    let (status, _, json) = remove(
        &surface.app,
        &body(&[
            ("name", "packed"),
            ("scope", "custom"),
            ("path", &spelled(&owned)),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILL_NOT_REMOVABLE, "{json}");
    assert_eq!(
        keys(&json),
        ["code", "error"]
            .iter()
            .map(|k| (*k).to_owned())
            .collect::<BTreeSet<String>>(),
        "Go sends the sentinel's text with no params (skill_remove.go:57)"
    );
    assert_eq!(std::fs::read(&owned).expect("bytes after"), bytes);
    assert!(
        owned.is_file(),
        "a package's skill goes when the package does"
    );
}

/// The two conflict arms are the envelope's `code`, never a sentence, and each
/// leaves the file behind. Go's built-in arm shares the identity with this one;
/// the row records that no built-in skill set is ported, so `scope: "builtin"`
/// answers through the same writer guard this asserts.
#[tokio::test]
async fn a_record_the_writer_will_not_delete_is_the_not_removable_conflict() {
    let (status, json) = read_envelope(reasonix_serve::refuse::skill_removal(
        &reasonix_ext::skill::RemovalError::NotRemovable,
    ))
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILL_NOT_REMOVABLE, "{json}");
    assert!(
        !reasonix_ext::skill::removable(&record("builtin", "/elsewhere/pdf/SKILL.md", "")),
        "a built-in has no folder of the user's own"
    );
    assert!(
        !reasonix_ext::skill::removable(&record("project", "(builtin)", "")),
        "a record with no file behind it is the same answer"
    );
    assert!(
        !reasonix_ext::skill::removable(&record("custom", "/elsewhere/pdf/SKILL.md", "alpha")),
        "a package's skill is not the user's to delete"
    );
}

fn record(scope: &str, path: &str, plugin: &str) -> reasonix_ext::adapters::SkillRecord {
    reasonix_ext::adapters::SkillRecord {
        name: "pdf".to_owned(),
        plugin: plugin.to_owned(),
        slash_prefix: String::new(),
        scope: scope.to_owned(),
        path: path.to_owned(),
        description: String::new(),
        body: String::new(),
        subagent: false,
        model: String::new(),
        effort: String::new(),
        allowed_tools: Vec::new(),
        read_only: false,
        invocation: String::new(),
        disable_model_invocation: false,
        disable_user_invocation: false,
        license: String::new(),
        compatibility: String::new(),
        metadata: Default::default(),
        enabled: true,
        switch_scope: String::new(),
    }
}

/// Go `RemoveSkill` (control/skill.go:214-219) compares the record and only then
/// deletes: a listing whose scope or path no longer holds is 409 `skill.changed`,
/// and neither the listed file nor the path the body named moves.
#[tokio::test]
async fn a_stale_listing_is_the_changed_conflict_and_deletes_nothing() {
    let surface = surface("skill-remove-stale");
    let file = seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let bytes = std::fs::read(&file).expect("seed bytes");

    // Right path, wrong scope: what the pane drew before another root claimed
    // the name is a different skill than the one the store now resolves.
    let (status, _, json) = remove(
        &surface.app,
        &body(&[
            ("name", "pdf"),
            ("scope", "global"),
            ("path", &spelled(&file)),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILL_CHANGED, "{json}");

    // Right scope, another listed skill's path: the name still resolves, so only
    // the path pins which record the pane was shown.
    let other = seed(&surface.project_skills(), "notes/SKILL.md", NOTES);
    let (status, _, json) = remove(
        &surface.app,
        &body(&[
            ("name", "pdf"),
            ("scope", "project"),
            ("path", &spelled(&other)),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILL_CHANGED, "{json}");

    assert_eq!(
        std::fs::read(&file).expect("bytes after"),
        bytes,
        "a stale listing deleted neither file"
    );
    assert!(other.is_file());

    // A separator spelling alone is not a change: Go cleans both sides.
    let slashed = spelled(&file).replace('\\', "/");
    let (status, _, json) = remove(
        &surface.app,
        &body(&[("name", "pdf"), ("scope", "project"), ("path", &slashed)]),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(!surface.project_skills().join("pdf").exists());
    assert!(
        other.is_file(),
        "the folder whose path the refusal named is untouched"
    );
}

/// THE SECURITY CASE. The body may name any path at all; what is deleted is the
/// path the store's record carries. A file that answers to the same name outside
/// every root survives byte-for-byte, and so does the listed skill the request
/// was supposedly about. This is the only assertion that distinguishes
/// "validated the path" from "never used the path as a target".
#[tokio::test]
async fn a_path_outside_every_root_is_never_the_deletion_target() {
    let surface = surface("skill-remove-escape");
    let recorded = seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let victim = seed(
        &surface._scratch.path().join("outside").join("pdf"),
        "SKILL.md",
        PDF,
    );
    let before = std::fs::read(&victim).expect("victim bytes");
    let recorded_before = std::fs::read(&recorded).expect("recorded bytes");

    let (status, _, json) = remove(
        &surface.app,
        &body(&[
            ("name", "pdf"),
            ("scope", "project"),
            ("path", &spelled(&victim)),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{json}");
    assert_eq!(json["code"], SKILL_CHANGED, "{json}");
    assert_eq!(
        std::fs::read(&victim).expect("victim still reads"),
        before,
        "the path the request named was never a target"
    );
    assert!(victim.is_file(), "and it is still there whole");
    assert_eq!(
        std::fs::read(&recorded).expect("record still reads"),
        recorded_before,
        "the store's own file survived a refusal to delete it"
    );
    assert!(
        listed(&surface.project_skills(), "pdf"),
        "and the listing still answers the name"
    );
}

/// Go `skill_remove.go:61-64` hands an unresolvable name to `notFound`, which is
/// this tree's `refuse::not_found` — 404 `request.not_found` naming kind and
/// name, not a `skill.*` code the shell has no phrasing for.
#[tokio::test]
async fn an_unknown_name_is_the_not_found_envelope() {
    let surface = surface("skill-remove-unknown");
    let (status, _, json) = remove(
        &surface.app,
        &body(&[
            ("name", "ghost"),
            ("scope", "project"),
            ("path", &spelled(&surface.project_skills().join("ghost.md"))),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], NOT_FOUND, "{json}");
    assert_eq!(json["params"]["kind"], "skill", "{json}");
    assert_eq!(json["params"]["name"], "ghost", "{json}");
}

/// Go reads the three fields out of a map, so which one a body missing several
/// names is unspecified there and fixed by the body's order here; a body that
/// did not decode is its own identity, as is one over the read bound.
#[tokio::test]
async fn a_missing_or_undecodable_or_oversized_body_is_refused_by_name() {
    let surface = surface("skill-remove-bodies");
    let file = seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let cases: Vec<(&str, &str)> = vec![
        (r#"{"scope":"project","path":"x"}"#, "name"),
        (r#"{"name":"   ","scope":"project","path":"x"}"#, "name"),
        (r#"{"name":"pdf","path":"x"}"#, "scope"),
        (r#"{"name":"pdf","scope":"  ","path":"x"}"#, "scope"),
        (r#"{"name":"pdf","scope":"project"}"#, "path"),
        (r#"{"name":"pdf","scope":"project","path":"   "}"#, "path"),
    ];
    for (raw, field) in cases {
        let (status, json) = call(&surface.app, Method::POST, "/rt/r1/skills/remove", raw).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{raw} -> {json}");
        assert_eq!(json["code"], MISSING_FIELD, "{raw} -> {json}");
        assert_eq!(json["params"]["field"], field, "{raw} -> {json}");
    }

    for raw in ["not json at all", ""] {
        let (status, json) = call(&surface.app, Method::POST, "/rt/r1/skills/remove", raw).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{raw} -> {json}");
        assert_eq!(json["code"], BAD_BODY, "{raw} -> {json}");
    }

    let huge = body(&[
        ("name", &"a".repeat(70 << 10)),
        ("scope", "project"),
        ("path", "x"),
    ]);
    let (status, json) = call(&surface.app, Method::POST, "/rt/r1/skills/remove", &huge).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], BAD_BODY, "the read bound is its own refusal");

    assert!(file.is_file(), "no refused body deleted the skill on disk");
}

/// HOST-066's root lane, again for this verb: the capability-scope picker that
/// would resolve another open project is unported, so a stated root the runtime
/// is not opened on is refused rather than read as the open one — and a stated
/// root that *is* the runtime's removes the skill like an unstated one.
#[tokio::test]
async fn a_root_this_runtime_is_not_opened_on_is_refused() {
    let surface = surface("skill-remove-other-root");
    let file = seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let (status, _, json) = remove(
        &surface.app,
        &body(&[
            ("name", "pdf"),
            ("scope", "project"),
            ("path", &spelled(&file)),
            ("root", "C:/elsewhere/repo"),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{json}");
    assert_eq!(json["code"], UNKNOWN_PROJECT, "{json}");
    assert_eq!(json["params"]["root"], "C:/elsewhere/repo", "{json}");
    assert!(file.is_file(), "the refused arm deleted nothing");

    let (status, _, json) = remove(
        &surface.app,
        &body(&[
            ("name", "pdf"),
            ("scope", "project"),
            ("path", &spelled(&file)),
            ("root", &surface.root.clone()),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(
        !file.exists(),
        "the same root stated outright is still this arm"
    );
}

/// Go gates the handler on a bare `hostReach` before it reads the body
/// (`skill_remove.go:23-26`), because the route is in neither reach table. The
/// window still removes the skill.
#[tokio::test]
async fn a_paired_device_is_refused_while_the_window_removes() {
    let surface = surface("skill-remove-device");
    let file = seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let raw = body(&[
        ("name", "pdf"),
        ("scope", "project"),
        ("path", &spelled(&file)),
    ]);
    let (status, _, json) = send(
        &surface.app,
        Method::POST,
        "/rt/r1/skills/remove",
        &raw,
        true,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{json}");
    assert_eq!(json["code"], DEVICE_HOST_ONLY, "{json}");
    assert!(file.is_file(), "the refusal ran before the body was read");

    let (status, _, json) = remove(&surface.app, &raw).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(!file.exists(), "the window's own request removed it");
}

/// A verb that deletes files is also behind the crate's method-wide `csrfGuard`
/// (auth.rs:749): a page in another tab cannot post this as a form, and no route
/// can be forgotten because the guard reads the method rather than a table.
#[tokio::test]
async fn a_form_encoded_post_is_refused_before_the_body_is_read() {
    let surface = surface("skill-remove-content-type");
    let file = seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let raw = body(&[
        ("name", "pdf"),
        ("scope", "project"),
        ("path", &spelled(&file)),
    ]);
    for ctype in ["application/x-www-form-urlencoded", "text/plain"] {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/rt/r1/skills/remove")
            .header(COOKIE, format!("{TOKEN_COOKIE}=tkn"))
            .header(CONTENT_TYPE, ctype)
            .body(Body::from(raw.clone()))
            .expect("static request");
        let response = surface
            .app
            .clone()
            .oneshot(request)
            .await
            .expect("router call");
        let (status, json) = read_envelope(response).await;
        assert_eq!(
            status,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "{ctype} -> {json}"
        );
        assert_eq!(json["code"], BAD_CONTENT_TYPE, "{ctype} -> {json}");
    }
    assert!(
        file.is_file(),
        "the guard ran on the method, so no path was ever resolved"
    );
}

/// Only `POST` Go registers answers; a third method is the typed 405, and the
/// bare unprefixed path reaches the hub's default dispatch, not this pane.
#[tokio::test]
async fn the_route_refuses_a_method_the_shell_never_drives() {
    let surface = surface("skill-remove-method");
    seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    for method in [Method::GET, Method::DELETE, Method::PUT] {
        let (status, raw, json) = send(
            &surface.app,
            method.clone(),
            "/rt/r1/skills/remove",
            "{}",
            false,
        )
        .await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{method} -> {json}");
        assert_eq!(json["code"], METHOD_NOT_ALLOWED, "{method} -> {json}");
        assert!(!raw.is_empty(), "the 405 names its code, Go's 405 does not");
    }
    let (status, _) = call(&surface.app, Method::POST, "/skills/remove", "{}").await;
    assert_ne!(
        status,
        StatusCode::NO_CONTENT,
        "the verb rides the runtime mux"
    );
}

/// The pin against a future "fix": Go gates this handler with a bare
/// `hostReach` (skill_remove.go:23) and names the path in neither
/// `host_routes.go:16-44` nor `hub.go`, so adding it to either table would
/// refuse a window route the reference answers, and adding a grant row would
/// gate a write Go does not gate.
#[test]
fn the_removal_is_in_no_reach_or_grant_table() {
    for method in [Method::GET, Method::POST, Method::DELETE] {
        assert!(!host_only_route(&method, "/skills/remove"));
        assert!(!window_route(&method, "/skills/remove"));
    }
    let paths: Vec<&str> = GRANT_ROUTES.iter().map(|row| row.path).collect();
    assert!(
        !paths.contains(&"/skills/remove"),
        "a gate invented here would refuse the removal the reference answers"
    );
}

/// The documented divergence, tested rather than claimed: Go's `Delete` unlinks
/// files and touches no activation record, so the switch's row outlives the
/// skill it governed.
#[tokio::test]
async fn the_activation_row_survives_the_removal() {
    let surface = surface("skill-remove-activation");
    let file = seed(&surface.project_skills(), "pdf/SKILL.md", PDF);
    let (status, json) = call(
        &surface.app,
        Method::POST,
        "/rt/r1/skills/enabled",
        r#"{"name":"pdf","enabled":false,"scope":"project"}"#,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{json}");
    assert!(surface.record().is_file(), "the switch wrote its row");

    let (status, _, json) = remove(
        &surface.app,
        &body(&[
            ("name", "pdf"),
            ("scope", "project"),
            ("path", &spelled(&file)),
        ]),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{json}");
    assert!(!file.exists());
    assert!(
        surface.record().is_file(),
        "the removal deleted files only, as Go's Delete does"
    );
    assert_eq!(
        surface.store().skill_override_scope("pdf", &surface.root),
        Ok(Some(ActivationScope::Project)),
        "and the row that governed the skill is still the record it left"
    );
}
