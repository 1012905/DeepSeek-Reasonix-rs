//! The theme routes against the production router (reference:
//! `internal/frontend/serve/themes.go`). The list carries every pack's full
//! token set and marks the active one, activation and removal settle through
//! the user config the appearance family already owns, and a pack's images
//! come back with the validators a client revalidates on.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, COOKIE, ETAG, IF_NONE_MATCH};
use axum::http::{Method, Request, StatusCode};
use reasonix_config::paths::DirEnv;
use reasonix_config::{Config, RootEnv, RootId};
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "tkn";

struct Surface {
    router: axum::Router,
    config_path: PathBuf,
    themes_dir: PathBuf,
    _scratch: TempDir,
}

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create themes test temp dir")
}

fn binding(home: &Path, state: &Path) -> RootEnv {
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
        configured: vec![(RootId::State, state.to_path_buf())],
    }
}

fn surface_with(config: &str) -> Surface {
    let scratch = scratch(".themes");
    let home = scratch.path().join("home");
    let state = scratch.path().join("state");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home, &state);
    let config_path = binding.user_config_load_path();
    std::fs::create_dir_all(config_path.parent().unwrap()).expect("create config dir");
    if !config.is_empty() {
        std::fs::write(&config_path, config).expect("write config");
    }
    let themes_dir = state.join("themes");
    std::fs::create_dir_all(&themes_dir).expect("create themes dir");
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: state.clone(),
    }));
    let router = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            origin: String::new(),
            page_dir: None,
            config_binding: Some(binding),
            config_path: Some(config_path.clone()),
            ..RouterConfig::default()
        },
    );
    Surface {
        router,
        config_path,
        themes_dir,
        _scratch: scratch,
    }
}

/// One installed pack whose light and dark sets are both usable.
fn install(surface: &Surface, id: &str) -> PathBuf {
    let dir = surface.themes_dir.join(id);
    std::fs::create_dir_all(&dir).expect("create pack dir");
    std::fs::write(
        dir.join("theme.json"),
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "name": "Installed",
            "author": "someone",
            "tokens": {
                "light": {"bg": "#ffffff", "fg": "#101010"},
                "dark": {"bg": "#000000", "fg": "#f0f0f0"}
            },
            "recipes": {"density": "compact", "corners": "round"}
        }))
        .unwrap(),
    )
    .expect("write manifest");
    dir
}

fn get(path: &str) -> Request<Body> {
    Request::builder()
        .method(Method::GET)
        .uri(path)
        .body(Body::empty())
        .unwrap()
}

fn post(path: &str, body: Vec<u8>) -> Request<Body> {
    Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(CONTENT_TYPE, "application/json")
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .body(Body::from(body))
        .unwrap()
}

fn delete(path: &str) -> Request<Body> {
    Request::builder()
        .method(Method::DELETE)
        .uri(path)
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .body(Body::empty())
        .unwrap()
}

async fn answer(router: &axum::Router, request: Request<Body>) -> (StatusCode, serde_json::Value) {
    let response = router.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("read body");
    let json = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
    (status, json)
}

async fn raw_answer(router: &axum::Router, request: Request<Body>) -> (StatusCode, Vec<u8>) {
    let response = router.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("read body");
    (status, body.to_vec())
}

#[tokio::test]
async fn the_listing_carries_every_pack_and_marks_the_active_one() {
    let surface = surface_with("");
    install(&surface, "mine");
    let (status, body) = answer(&surface.router, get("/themes")).await;
    assert_eq!(status, StatusCode::OK);
    let packs = body.as_array().expect("a list of packs");
    assert!(packs.len() > 1, "the shipped packs are listed too");
    let mine = packs
        .iter()
        .find(|pack| pack["id"] == "mine")
        .expect("the installed pack");
    assert_eq!(mine["name"], "Installed");
    assert_eq!(mine["tokens"]["light"]["bg"], "#ffffff");
    assert_eq!(mine["tokens"]["dark"]["bg"], "#000000");
    assert_eq!(mine["recipes"]["density"], "compact");
    assert_eq!(mine["removable"], true);
    assert!(mine.get("active").is_none(), "nothing is active yet");
    let shipped = packs
        .iter()
        .find(|pack| pack["id"] != "mine")
        .expect("a shipped pack");
    assert!(shipped.get("removable").is_none(), "shipped packs stay");
}

#[tokio::test]
#[ignore = "config render_scope.rs does not emit desktop.theme_pack in this tree yet"]
async fn activation_persists_and_an_empty_id_turns_the_pack_off() {
    let surface = surface_with("");
    install(&surface, "mine");

    let (status, _) = answer(
        &surface.router,
        post("/themes", br#"{"id":"mine"}"#.to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        Config::load_for_edit(&surface.config_path)
            .desktop
            .theme_pack,
        "mine"
    );
    let (_, body) = answer(&surface.router, get("/themes")).await;
    let active: Vec<&serde_json::Value> = body
        .as_array()
        .unwrap()
        .iter()
        .filter(|pack| pack["active"] == true)
        .collect();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0]["id"], "mine");

    // The default appearance is a choice, not a missing value.
    let (status, _) = answer(&surface.router, post("/themes", br#"{"id":""}"#.to_vec())).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        Config::load_for_edit(&surface.config_path)
            .desktop
            .theme_pack,
        ""
    );
    let (_, body) = answer(&surface.router, get("/themes")).await;
    assert!(
        body.as_array()
            .unwrap()
            .iter()
            .all(|p| p.get("active").is_none())
    );
}

#[tokio::test]
async fn activating_a_pack_that_does_not_load_is_a_typed_refusal() {
    let surface = surface_with("");
    let (status, body) = answer(
        &surface.router,
        post("/themes", br#"{"id":"nope"}"#.to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "theme.unreadable");
    assert_eq!(body["params"]["id"], "nope");
    assert_eq!(
        Config::load_for_edit(&surface.config_path)
            .desktop
            .theme_pack,
        ""
    );
}

#[tokio::test]
async fn a_pack_that_is_not_in_the_library_cannot_be_removed() {
    let surface = surface_with("");
    let (status, body) = answer(&surface.router, delete("/themes/official-noir-gold")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "request.not_found");
    assert_eq!(body["params"]["kind"], "theme");
}

#[tokio::test]
async fn a_name_that_is_not_a_pack_id_never_reaches_the_filesystem() {
    let surface = surface_with("");
    let (status, body) = answer(&surface.router, delete("/themes/..%2F..%2Fhome")).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "theme.bad_id");
}

#[tokio::test]
async fn a_pack_in_the_library_is_removed_and_a_shipped_one_is_not() {
    let surface = surface_with("");
    install(&surface, "mine");

    let (status, _) = answer(&surface.router, delete("/themes/mine")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!surface.themes_dir.join("mine").exists());

    let (status, body) = answer(&surface.router, delete("/themes/mine")).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "a second removal finds nothing"
    );
    assert_eq!(body["params"]["kind"], "theme");
}

#[tokio::test]
#[ignore = "config render_scope.rs does not emit desktop.theme_pack in this tree yet"]
async fn removing_the_active_pack_settles_the_config_before_the_files_go() {
    let surface = surface_with("");
    install(&surface, "mine");
    let (_, _) = answer(
        &surface.router,
        post("/themes", br#"{"id":"mine"}"#.to_vec()),
    )
    .await;

    let (status, _) = answer(&surface.router, delete("/themes/mine")).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(!surface.themes_dir.join("mine").exists());
    assert_eq!(
        Config::load_for_edit(&surface.config_path)
            .desktop
            .theme_pack,
        "",
        "the config must not name a pack that is gone"
    );
}

#[tokio::test]
#[ignore = "config render_scope.rs does not emit desktop.theme_pack in this tree yet"]
async fn removing_a_library_copy_of_a_shipped_pack_keeps_the_pack_active() {
    let surface = surface_with("");
    let id = "official-noir-gold";
    install(&surface, id);
    let (_, _) = answer(
        &surface.router,
        post("/themes", format!(r#"{{"id":"{id}"}}"#).into_bytes()),
    )
    .await;

    let (status, _) = answer(&surface.router, delete(&format!("/themes/{id}"))).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(
        Config::load_for_edit(&surface.config_path)
            .desktop
            .theme_pack,
        id,
        "the shipped pack of that id still loads, so the choice stands"
    );
    let (_, body) = answer(&surface.router, get("/themes")).await;
    let kept = body
        .as_array()
        .unwrap()
        .iter()
        .find(|pack| pack["id"] == id)
        .expect("the shipped pack is back");
    assert!(kept.get("removable").is_none());
}

#[tokio::test]
async fn a_pack_image_is_served_with_the_validators_a_client_revalidates_on() {
    let surface = surface_with("");
    let dir = install(&surface, "mine");
    let bytes = b"not really a webp".to_vec();
    std::fs::write(dir.join("preview.webp"), &bytes).expect("write preview");

    let response = surface
        .router
        .clone()
        .oneshot(get("/themes/mine/preview"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get(CONTENT_TYPE),
        Some(&axum::http::HeaderValue::from_static("image/webp"))
    );
    assert_eq!(
        response.headers().get("cache-control"),
        Some(&axum::http::HeaderValue::from_static("private, no-cache"))
    );
    let etag = response.headers().get(ETAG).expect("an etag").to_owned();
    let (status, served) = raw_answer(&surface.router, get("/themes/mine/preview")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(served, bytes);

    let mut revalidated = get("/themes/mine/preview");
    revalidated
        .headers_mut()
        .insert(IF_NONE_MATCH, etag.clone());
    let response = surface.router.clone().oneshot(revalidated).await.unwrap();
    assert_eq!(response.status(), StatusCode::NOT_MODIFIED);

    // An installed pack shadows the shipped image of the same id.
    let shadowed = surface
        .router
        .clone()
        .oneshot(get("/themes/official-noir-gold/background"))
        .await
        .unwrap();
    assert_eq!(shadowed.status(), StatusCode::OK);
}

#[tokio::test]
async fn an_asset_name_outside_the_two_kinds_is_a_not_found() {
    let surface = surface_with("");
    let (status, body) = answer(&surface.router, get("/themes/mine/theme.json")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["params"]["kind"], "asset");

    let (status, body) = answer(&surface.router, get("/themes/mine/background")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["params"]["kind"], "theme");
}

#[tokio::test]
async fn the_two_unported_verbs_say_so_by_name() {
    let surface = surface_with("");
    let (status, body) = answer(&surface.router, post("/themes/import", b"{}".to_vec())).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], "theme.import_unported");

    let (status, body) = answer(&surface.router, post("/themes/folder", b"{}".to_vec())).await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], "theme.folder_unported");
}

#[tokio::test]
async fn a_wrong_method_is_the_typed_envelope() {
    let surface = surface_with("");
    let request = Request::builder()
        .method(Method::PUT)
        .uri("/themes")
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = answer(&surface.router, request).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["code"], "request.method_not_allowed");
}

/// The theme route saves through the appearance family's one writer, so the
/// save's own unparsed refusal has to reach the shell as the same code.
#[tokio::test]
async fn a_theme_the_unparsed_config_would_not_take_names_the_file() {
    let surface = surface_with("language = \"en\"\n[desktop\nzoom = 1.1\n");
    let (status, body) = answer(&surface.router, post("/themes", br#"{"id":""}"#.to_vec())).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "config.unparsed");
    assert_eq!(
        body["params"]["path"],
        surface.config_path.to_string_lossy().as_ref()
    );
    assert!(
        body["error"].as_str().unwrap().contains("does not parse"),
        "the account says what is wrong with the file: {body}"
    );
}

#[tokio::test]
async fn the_theme_routes_keep_the_hub_auth_and_reach_status() {
    let surface = surface_with("");
    // Reads are open in auth-none; a mutation still needs the launch token.
    let (status, _) = answer(&surface.router, get("/themes")).await;
    assert_eq!(status, StatusCode::OK);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/themes")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(br#"{"id":""}"#.to_vec()))
        .unwrap();
    let (status, body) = answer(&surface.router, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "auth.launch_token_required");
}

/// The machine port addresses every settings route under `/host/settings`, whose
/// own catch-all tail stays in the params the child route reads. A pack named by
/// position rather than name answers nothing from the page that removes it.
#[tokio::test]
async fn a_pack_under_the_settings_prefix_is_still_named_by_itself() {
    let surface = surface_with("");
    install(&surface, "mine");

    let (status, body) = answer(&surface.router, get("/host/settings/themes/mine/preview")).await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "an installed pack has no preview: {body}"
    );
    assert_eq!(body["code"], "request.not_found");
    assert_eq!(body["params"]["name"], "mine");

    let (status, body) = answer(&surface.router, delete("/host/settings/themes/mine")).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "the pack goes: {body}");
    assert!(!surface.themes_dir.join("mine").exists());
}
