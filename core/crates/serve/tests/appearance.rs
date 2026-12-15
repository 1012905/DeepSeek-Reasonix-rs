//! The appearance route against the production router (HOST-027): the scales
//! round-trip through the user config, the language switch is live and
//! persisted, and wallpaper bytes are stored under their content address and
//! served back. The route sits on the hub mux, so it keeps the hub's auth and
//! reach status.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{Method, Request, StatusCode};
use reasonix_config::paths::DirEnv;
use reasonix_config::{Config, RootEnv};
use reasonix_serve::appearance::KernelLanguage;
use reasonix_serve::gate::TOKEN_COOKIE;
use reasonix_serve::reach::HOST_ONLY_ROUTES;
use reasonix_serve::router::{RouterConfig, build_router};
use reasonix_session::hub::{Hub, HubPaths};
use tempfile::TempDir;
use tower::ServiceExt;

const TOKEN: &str = "tkn";

fn scratch(name: &str) -> TempDir {
    let base = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../target/test-tmp");
    std::fs::create_dir_all(&base).expect("create test-tmp base");
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(&base)
        .expect("create appearance test temp dir")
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

fn live_language(tag: &'static str) -> Arc<KernelLanguage> {
    Arc::new(KernelLanguage::new(
        "",
        Arc::new(move |preference| match preference {
            "" | "auto" => tag.to_owned(),
            "zh" => "zh".to_owned(),
            "zh-TW" => "zh-TW".to_owned(),
            "en" => "en".to_owned(),
            other => other.to_owned(),
        }),
    ))
}

struct Surface {
    router: axum::Router,
    config_path: PathBuf,
    language: Arc<KernelLanguage>,
    _scratch: TempDir,
}

fn surface_with(config: &str) -> Surface {
    let scratch = scratch(".appearance");
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let binding = binding(&home);
    let config_path = binding.user_config_load_path();
    std::fs::create_dir_all(config_path.parent().unwrap()).expect("create config dir");
    if !config.is_empty() {
        std::fs::write(&config_path, config).expect("write config");
    }
    let hub = Arc::new(Hub::new(HubPaths {
        state_root: scratch.path().join("state"),
    }));
    let language = live_language("zh");
    let router = build_router(
        hub,
        RouterConfig {
            token: TOKEN.to_owned(),
            origin: String::new(),
            page_dir: None,
            config_binding: Some(binding),
            config_path: Some(config_path.clone()),
            language: Some(language.clone()),
            ..RouterConfig::default()
        },
    );
    Surface {
        router,
        config_path,
        language,
        _scratch: scratch,
    }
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

async fn bytes_answer(router: &axum::Router, request: Request<Body>) -> (StatusCode, Vec<u8>) {
    let response = router.clone().oneshot(request).await.expect("router call");
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .expect("read body");
    (status, body.to_vec())
}

fn appearance_body(overrides: serde_json::Value) -> Vec<u8> {
    let mut body = serde_json::json!({
        "language": "",
        "zoom": 0,
        "readSize": 0,
        "textSize": 0,
        "fontUi": "",
        "fontMono": "",
        "width": "standard",
        "widthPercent": 80,
        "opacity": 0,
        "dim": 0,
        "focusX": 0,
        "focusY": 0,
        "muted": false,
        "volume": 0
    });
    if let (Some(base), Some(extra)) = (body.as_object_mut(), overrides.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    serde_json::to_vec(&body).unwrap()
}

#[tokio::test]
async fn the_default_answer_carries_the_contract_ranges() {
    let surface = surface_with("");
    let (status, body) = answer(&surface.router, get("/appearance")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["language"], "");
    assert_eq!(body["widthPercent"], 80);
    assert_eq!(body["zoomRange"]["min"], 0.8);
    assert_eq!(body["zoomRange"]["max"], 1.8);
    assert_eq!(body["zoomRange"]["step"], 0.05);
    assert_eq!(body["widthRange"]["min"], 30.0);
    assert_eq!(body["widthRange"]["max"], 100.0);
    assert_eq!(body["width"], "standard");
    assert!(body.get("wallpaper").is_none());
}

#[tokio::test]
async fn the_language_switch_is_live_persisted_and_observed_by_the_host() {
    let surface = surface_with("");
    assert_eq!(surface.language.tag(), "zh");

    let (status, body) = answer(
        &surface.router,
        post(
            "/appearance",
            appearance_body(serde_json::json!({"language": "en"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["language"], "en");
    // The running host's handle sees the switch without a restart.
    assert_eq!(surface.language.tag(), "en");
    assert_eq!(surface.language.preference(), "en");

    // The top-level setting, not the desktop-only key, is what persisted.
    let saved = std::fs::read_to_string(&surface.config_path).unwrap();
    assert!(saved.contains("language = \"en\""), "{saved}");
    let reloaded = Config::load_for_edit(&surface.config_path);
    assert_eq!(reloaded.language, "en");
    assert_eq!(reloaded.desktop.language, "");

    // A fresh host on the same file reads the switch back.
    let (_, body) = answer(&surface.router, get("/appearance")).await;
    assert_eq!(body["language"], "en");
}

#[tokio::test]
async fn the_scales_are_clamped_and_survive_a_restart() {
    let surface = surface_with("");
    let (status, body) = answer(
        &surface.router,
        post(
            "/appearance",
            appearance_body(serde_json::json!({
                "zoom": 2.4,
                "textSize": 0.5,
                "widthPercent": 12,
                "readSize": 17,
                "fontUi": "Inter",
                "width": "custom"
            })),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["zoom"], 1.8);
    assert_eq!(body["textSize"], 0.85);
    assert_eq!(body["widthPercent"], 30);
    assert_eq!(body["readSize"], 17);
    assert_eq!(body["fontUi"], "Inter");

    let file = surface.config_path.clone();
    let (status, body) = answer(
        &surface.router,
        post(
            "/appearance",
            appearance_body(serde_json::json!({"zoom": 1.8, "width": "full"})),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["width"], "full");
    let reloaded = Config::load_for_edit(&file);
    assert_eq!(reloaded.desktop.conversation_width(), "full");
    assert_eq!(reloaded.desktop.appearance.zoom, 1.8);
}

#[tokio::test]
async fn a_wallpaper_is_content_addressed_and_served_back() {
    let surface = surface_with("");
    let png = b"\x89PNG\r\n\x1a\nfake bytes".to_vec();
    let request = Request::builder()
        .method(Method::POST)
        .uri("/appearance/wallpaper?mime=image/png")
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .body(Body::from(png.clone()))
        .unwrap();
    let (status, body) = answer(&surface.router, request).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["wallpaper"]["kind"], "image");
    assert_eq!(body["wallpaper"]["opacity"], 0.5);
    assert_eq!(body["wallpaper"]["dim"], 0.55);
    let url = body["wallpaper"]["url"].as_str().expect("wallpaper url");
    assert!(url.starts_with("/appearance/wallpaper/"));
    assert!(url.ends_with(".png"));
    let name = url.rsplit('/').next().unwrap().to_owned();
    assert_eq!(name.len(), 64 + 1 + 3);

    let (status, served) = bytes_answer(&surface.router, get(url)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(served, png);
    let response = surface.router.clone().oneshot(get(url)).await.unwrap();
    assert_eq!(
        response.headers().get(CONTENT_TYPE),
        Some(&axum::http::HeaderValue::from_static("image/png"))
    );

    // The same bytes are the same address, and a second upload is a no-op.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/appearance/wallpaper?mime=image/png")
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .body(Body::from(png.clone()))
        .unwrap();
    let (_, second) = answer(&surface.router, request).await;
    assert_eq!(second["wallpaper"]["url"], url);

    // Clearing the wallpaper leaves the config clean.
    let (status, body) = answer(&surface.router, delete("/appearance/wallpaper")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("wallpaper").is_none());
    let reloaded = Config::load_for_edit(&surface.config_path);
    assert!(!reloaded.desktop.appearance.has_wallpaper());
}

/// The settings port addresses the look routes under `/host/settings`, whose own
/// registration keeps a catch-all tail in the params the child route reads, so a
/// picture named by position answers nothing to the page that shows it.
#[tokio::test]
async fn a_wallpaper_reads_under_the_settings_prefix_too() {
    let surface = surface_with("");
    let png = b"\x89PNG\r\n\x1a\nfake bytes".to_vec();
    let request = Request::builder()
        .method(Method::POST)
        .uri("/appearance/wallpaper?mime=image/png")
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .body(Body::from(png.clone()))
        .unwrap();
    let (_, body) = answer(&surface.router, request).await;
    let url = body["wallpaper"]["url"]
        .as_str()
        .expect("wallpaper url")
        .to_owned();

    let (status, served) =
        bytes_answer(&surface.router, get(&format!("/host/settings{url}"))).await;
    assert_eq!(status, StatusCode::OK, "the machine port reads it too");
    assert_eq!(served, png);
}

#[tokio::test]
async fn a_wallpaper_file_name_cannot_escape_the_appearance_directory() {
    let surface = surface_with("");
    let (status, _) = bytes_answer(
        &surface.router,
        get("/appearance/wallpaper/..%2Fconfig.toml"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_unsupported_type_is_a_typed_refusal() {
    let surface = surface_with("");
    let request = Request::builder()
        .method(Method::POST)
        .uri("/appearance/wallpaper?mime=application/pdf")
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .body(Body::from(vec![1u8, 2, 3]))
        .unwrap();
    let (status, body) = answer(&surface.router, request).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "wallpaper.unsupported_type");
    assert_eq!(body["params"]["mime"], "application/pdf");
}

#[tokio::test]
async fn the_scene_import_is_explicitly_unported() {
    let surface = surface_with("");
    let (status, body) = answer(
        &surface.router,
        post(
            "/appearance/wallpaper/scene",
            br#"{"project":"","scene":"","preview":""}"#.to_vec(),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(body["code"], "wallpaper.scene_unported");
}

#[tokio::test]
async fn the_appearance_route_keeps_the_hub_auth_and_reach_status() {
    let surface = surface_with("");
    // Not window-only: a device reaches the same hub mux.
    assert!(
        !HOST_ONLY_ROUTES
            .iter()
            .any(|route| route.path.contains("/appearance")),
        "appearance is a hub route, not a host-only action"
    );

    // Reads are open in auth-none; mutations still need the launch token.
    let (status, _) = answer(&surface.router, get("/appearance")).await;
    assert_eq!(status, StatusCode::OK);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/appearance")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(appearance_body(serde_json::json!({}))))
        .unwrap();
    let (status, body) = answer(&surface.router, request).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "auth.launch_token_required");
}

#[tokio::test]
async fn a_wrong_method_is_the_typed_envelope() {
    let surface = surface_with("");
    let request = Request::builder()
        .method(Method::DELETE)
        .uri("/appearance")
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = answer(&surface.router, request).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body["code"], "request.method_not_allowed");
}

/// A table header the parser stops on: the file exists and is read, so the
/// recovery is the unparsed one and not a missing-file default.
const UNPARSED: &str = "language = \"en\"\n[desktop\nzoom = 1.1\n";

/// The shell has one sentence for `config.unparsed` and it interpolates `{path}`,
/// so every refusal of this condition has to carry the file it names.
fn assert_unparsed(surface: &Surface, status: StatusCode, body: &serde_json::Value) {
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "config.unparsed");
    assert_eq!(
        body["params"]["path"],
        surface.config_path.to_string_lossy().as_ref()
    );
    assert!(
        body["params"]["line"].as_i64().unwrap_or_default() > 0,
        "the refusal names the line the loader stopped at: {body}"
    );
    assert_eq!(body["params"]["recovered"], "defaults");
}

#[tokio::test]
async fn an_unparsed_config_refuses_the_appearance_read_by_code_and_file() {
    let surface = surface_with(UNPARSED);
    let (status, body) = answer(&surface.router, get("/appearance")).await;
    assert_unparsed(&surface, status, &body);
    assert!(
        body["error"].as_str().unwrap().contains("appearance"),
        "the fallback sentence says what was blocked: {body}"
    );
}

#[tokio::test]
async fn an_unparsed_config_refuses_the_appearance_save_by_code_and_file() {
    let surface = surface_with(UNPARSED);
    let (status, body) = answer(
        &surface.router,
        post(
            "/appearance",
            appearance_body(serde_json::json!({"zoom": 1.4})),
        ),
    )
    .await;
    assert_unparsed(&surface, status, &body);
    assert!(body["error"].as_str().unwrap().contains("saved"));
    // The refusal left the broken file alone: nothing was patched over it.
    assert_eq!(
        std::fs::read_to_string(&surface.config_path).unwrap(),
        UNPARSED
    );
}

#[tokio::test]
async fn an_unparsed_config_refuses_both_wallpaper_verbs_by_code_and_file() {
    let surface = surface_with(UNPARSED);
    let request = Request::builder()
        .method(Method::POST)
        .uri("/appearance/wallpaper?mime=image/png")
        .header(CONTENT_TYPE, "application/octet-stream")
        .header(COOKIE, format!("{TOKEN_COOKIE}={TOKEN}"))
        .body(Body::from(b"\x89PNG\r\n\x1a\npaper".to_vec()))
        .unwrap();
    let (status, body) = answer(&surface.router, request).await;
    assert_unparsed(&surface, status, &body);
    assert!(body["error"].as_str().unwrap().contains("wallpaper"));

    let (status, body) = answer(&surface.router, delete("/appearance/wallpaper")).await;
    assert_unparsed(&surface, status, &body);
    assert!(body["error"].as_str().unwrap().contains("cleared"));
}
