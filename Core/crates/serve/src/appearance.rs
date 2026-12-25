//! The window's appearance route and the kernel language it switches
//! (reference: `internal/frontend/serve/appearance.go`, host.md §6.2,
//! config.md §8.3).
//!
//! `GET /appearance` answers what the window draws; `POST /appearance` persists
//! the scales and, when `language` is present, points the kernel's live language
//! handle at the newly resolved tag (the same matrix `resolveKernelLanguage`
//! uses at boot). `POST /appearance/wallpaper` stores the uploaded file inside
//! `<state>/appearance` under its content address, and
//! `GET /appearance/wallpaper/{name}` serves it back.
//!
//! The bytes an appearance file is addressed by never change, so the file name
//! is the hash. That is also why the routes live on the hub mux rather than the
//! window-only mux: a paired device renders the same window (host.md §1.2).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Query, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use serde::Deserialize;
use serde::Serialize;
use sha2::{Digest, Sha256};

use reasonix_config::{
    Config, RootEnv, SaveError, TEXT_SIZE_MAX, TEXT_SIZE_MIN, UnparsedFile, WIDTH_PERCENT_MAX,
    WIDTH_PERCENT_MIN, WallpaperSection, ZOOM_MAX, ZOOM_MIN,
};

use crate::refuse::{self, Reason, RefuseError};
use crate::router::{RouterState, write_json};
use crate::updater::pin::{self, VersionHold};

/// An wallpaper upload is capped at this many bytes (`UPLOAD_LIMIT_MB.image` in
/// the window's upload.ts; the kernel is the authority, the window is a hint).
pub const WALLPAPER_MAX_BYTES: usize = 10 << 20;

/// The scene import route's typed refusal. The Wallpaper Engine package reader
/// is not ported in this tree; the route says so instead of pretending a scene
/// was imported.
pub const WALLPAPER_SCENE_UNPORTED: &str = "wallpaper.scene_unported";

/// The MIME types the window accepts (`ACCEPT` in port/look.ts).
const WALLPAPER_MIME_TYPES: [(&str, &str); 7] = [
    ("image/png", "png"),
    ("image/jpeg", "jpg"),
    ("image/webp", "webp"),
    ("image/avif", "avif"),
    ("image/gif", "gif"),
    ("video/mp4", "mp4"),
    ("video/webm", "webm"),
];

/// The live kernel language (host.md §6.2). The host builds one at boot from
/// the top-level `language` + `REASONIX_SYSTEM_LANG` matrix and hands the same
/// handle to the router; `POST /appearance` swaps its tag in place, so a
/// running host observes the switch without a restart.
#[derive(Clone)]
pub struct KernelLanguage {
    resolver: Arc<dyn Fn(&str) -> String + Send + Sync>,
    state: Arc<Mutex<LanguageState>>,
}

#[derive(Debug, Clone)]
struct LanguageState {
    /// The raw top-level setting the file carries ("" for auto).
    preference: String,
    /// The wire spelling the window's `Appearance.language` speaks.
    wire: String,
    /// The tag the kernel's catalogue is pointed at.
    tag: String,
}

impl KernelLanguage {
    /// Builds the handle from the top-level setting. `resolver` runs the full
    /// matrix (explicit setting -> environment -> machine) and returns the tag.
    pub fn new(preference: &str, resolver: Arc<dyn Fn(&str) -> String + Send + Sync>) -> Self {
        let tag = resolver(preference);
        Self {
            resolver,
            state: Arc::new(Mutex::new(LanguageState {
                preference: preference.to_owned(),
                wire: wire_language(preference),
                tag,
            })),
        }
    }

    /// Builds the handle from the environment alone. The host always passes
    /// its platform-probed resolver instead; this keeps a hub built without one
    /// (the serve-CLI shape) coherent.
    pub fn from_config(config: &Config) -> Self {
        let resolver: Arc<dyn Fn(&str) -> String + Send + Sync> = Arc::new(|preference| {
            reasonix_core::i18n::detect_language_with(
                preference,
                |key| std::env::var(key).unwrap_or_default(),
                String::new,
            )
        });
        Self::new(&config.language, resolver)
    }

    /// The tag the kernel speaks now.
    pub fn tag(&self) -> String {
        self.lock().tag.clone()
    }

    /// The top-level setting as the window's `Appearance.language` spells it.
    pub fn preference(&self) -> String {
        self.lock().wire.clone()
    }

    /// Points the handle at `preference`, resolving through the same matrix.
    /// Returns the tag now in force.
    pub fn set(&self, preference: &str) -> String {
        let tag = (self.resolver)(preference);
        let mut state = self.lock();
        state.preference = preference.to_owned();
        state.wire = wire_language(preference);
        state.tag = tag.clone();
        tag
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LanguageState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }
}

/// `"zh" | "en" | ""` — the window's interface only distinguishes these; a
/// `zh-Hant` locale is still Chinese to it.
fn wire_language(preference: &str) -> String {
    match reasonix_core::i18n::normalize_locale(preference) {
        Some("en") => "en".to_owned(),
        Some(_) => "zh".to_owned(),
        None => String::new(),
    }
}

/// Where the appearance route reads and writes: the user config plus the
/// content-addressed asset directory. Production resolves both from the
/// process roots; tests and stated bindings hand in their own.
#[derive(Clone)]
pub struct AppearanceRuntime {
    config_path: PathBuf,
    binding: RootEnv,
    appearance_dir: PathBuf,
    language: Arc<KernelLanguage>,
    write: Arc<Mutex<()>>,
}

impl AppearanceRuntime {
    pub fn new(
        config_path: PathBuf,
        binding: RootEnv,
        appearance_dir: PathBuf,
        language: Arc<KernelLanguage>,
    ) -> Self {
        Self {
            config_path,
            binding,
            appearance_dir,
            language,
            write: Arc::new(Mutex::new(())),
        }
    }

    /// The user config and the root binding it belongs to, for the machine
    /// routes that read and write the same file through the same binding.
    pub(crate) fn config_target(&self) -> (&Path, &RootEnv) {
        (&self.config_path, &self.binding)
    }

    /// Serializes a config write against the appearance route's own.
    pub(crate) fn write_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.write.lock().unwrap_or_else(|error| error.into_inner())
    }
}

/// The user config's version hold, the one writer every hold change shares: the
/// `POST /studio/pin` route and an install that moves the hold both come through
/// here, so neither can lose an update to the other's load-mutate-save cycle.
impl VersionHold for AppearanceRuntime {
    fn held(&self) -> String {
        // No lock on the read: a user-config save is an atomic rename, so a read
        // answers the old file or the new one, never one half-written.
        pin::held(self.config_target().0)
    }

    fn set_held(&self, release: &str) -> Result<(), SaveError> {
        let (path, binding) = self.config_target();
        let _guard = self.write_lock();
        pin::hold(path, binding, release)
    }
}

/// The window's `Appearance` (port/look.ts). Absent fields are the ones the
/// window treats as "unset"; the ranges always ride the answer.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Appearance {
    pub language: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zoom: Option<f64>,
    pub zoom_range: Range,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_size: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_size: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_ui: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_mono: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<String>,
    pub width_percent: i64,
    pub width_range: Range,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wallpaper: Option<Wallpaper>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Wallpaper {
    pub url: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub audios: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub audio_tracks: Vec<AudioTrack>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<WallpaperLayer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_width: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scene_height: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parallax: Option<f64>,
    pub muted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<f64>,
    pub opacity: f64,
    pub dim: f64,
    pub focus_x: f64,
    pub focus_y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTrack {
    pub url: String,
    pub volume: f64,
    pub r#loop: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WallpaperLayer {
    pub url: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub alpha: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<String>,
}

impl Appearance {
    fn from_config(config: &Config) -> Self {
        let a = &config.desktop.appearance;
        Self {
            language: wire_language(&config.language),
            zoom: (a.zoom != 0.0).then_some(a.zoom),
            zoom_range: Range {
                min: ZOOM_MIN,
                max: ZOOM_MAX,
                step: reasonix_config::ZOOM_STEP,
            },
            read_size: (a.read_size != 0).then_some(a.read_size),
            text_size: (a.text_size != 0.0).then_some(a.text_size),
            font_ui: (!a.font_ui.is_empty()).then(|| a.font_ui.clone()),
            font_mono: (!a.font_mono.is_empty()).then(|| a.font_mono.clone()),
            width: Some(config.desktop.conversation_width().to_owned()),
            width_percent: a.effective_width_percent(),
            width_range: Range {
                min: WIDTH_PERCENT_MIN as f64,
                max: WIDTH_PERCENT_MAX as f64,
                step: 1.0,
            },
            wallpaper: a
                .has_wallpaper()
                .then(|| Wallpaper::from_section(&a.wallpaper)),
        }
    }
}

impl Wallpaper {
    fn from_section(w: &WallpaperSection) -> Self {
        let url = wallpaper_url(&w.file);
        let audios: Vec<String> = w.audios.iter().map(|name| wallpaper_url(name)).collect();
        let audio_tracks: Vec<AudioTrack> = w
            .audios
            .iter()
            .enumerate()
            .map(|(index, name)| AudioTrack {
                url: wallpaper_url(name),
                volume: w.audio_volumes.get(index).copied().unwrap_or(1.0),
                r#loop: w.audio_loops.get(index).copied().unwrap_or(true),
            })
            .collect();
        let layers: Vec<WallpaperLayer> = w
            .layers
            .iter()
            .map(|layer| WallpaperLayer {
                url: wallpaper_url(&layer.file),
                x: layer.x,
                y: layer.y,
                w: layer.w,
                h: layer.h,
                alpha: layer.alpha,
                effects: layer.effects.clone(),
            })
            .collect();
        Self {
            url,
            kind: w.kind.clone(),
            title: (!w.title.is_empty()).then(|| w.title.clone()),
            audio: (!w.audio.is_empty()).then(|| wallpaper_url(&w.audio)),
            audios,
            audio_tracks,
            layers,
            scene_width: (w.scene_width != 0).then_some(w.scene_width),
            scene_height: (w.scene_height != 0).then_some(w.scene_height),
            parallax: (w.parallax != 0.0).then_some(w.parallax),
            muted: w.muted,
            volume: w.volume,
            opacity: w.opacity,
            dim: w.dim,
            focus_x: w.focus_x,
            focus_y: w.focus_y,
        }
    }
}

fn wallpaper_url(name: &str) -> String {
    format!("/appearance/wallpaper/{name}")
}

/// The body of `POST /appearance` (port/sse_look.ts `saveAppearance`). Every
/// field is optional so a partial save (a test, a future panel) cannot silently
/// reset the settings it did not name; the window always sends all of them.
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppearancePatch {
    pub language: Option<String>,
    pub zoom: Option<f64>,
    pub read_size: Option<i64>,
    pub text_size: Option<f64>,
    pub font_ui: Option<String>,
    pub font_mono: Option<String>,
    pub width: Option<String>,
    pub width_percent: Option<f64>,
    pub opacity: Option<f64>,
    pub dim: Option<f64>,
    pub focus_x: Option<f64>,
    pub focus_y: Option<f64>,
    pub muted: Option<bool>,
    pub volume: Option<f64>,
}

/// The appearance routes: the hub mux's own, not the window-only split. They
/// therefore keep the hub's auth and reach status (host.md §1.2).
pub(crate) fn appearance_routes() -> axum::Router<RouterState> {
    Router::new()
        .route(
            "/appearance",
            get(get_appearance)
                .post(save_appearance)
                .fallback(wrong_method),
        )
        .route(
            "/appearance/wallpaper",
            post(upload_wallpaper)
                .delete(delete_wallpaper)
                .fallback(wrong_method),
        )
        .route(
            "/appearance/wallpaper/scene",
            post(import_scene).fallback(wrong_method),
        )
        .route(
            "/appearance/wallpaper/{name}",
            get(get_wallpaper).fallback(wrong_method),
        )
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

async fn get_appearance(State(state): State<RouterState>) -> Response {
    let config = Config::load_for_edit(&state.appearance.config_path);
    if let Some(unparsed) = config.unparsed() {
        return unparsed_guard(
            unparsed,
            "the appearance cannot be read until the config file is fixed",
        );
    }
    write_json(&Appearance::from_config(&config))
}

async fn save_appearance(State(state): State<RouterState>, request: Request) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return refuse::bad_body(),
    };
    let patch: AppearancePatch = match refuse::decode_json(&raw) {
        Ok(patch) => patch,
        Err(error) => return refuse::write_err(StatusCode::BAD_REQUEST, &error),
    };
    if let Some(language) = &patch.language {
        let trimmed = language.trim();
        if !matches!(trimmed, "" | "auto" | "en" | "zh") {
            return refuse::http_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                &format!("language {language:?}: must be auto, en or zh"),
            );
        }
    }

    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(&state.appearance.config_path);
    if let Some(unparsed) = config.unparsed() {
        return unparsed_guard(
            unparsed,
            "the appearance cannot be saved until the config file is fixed",
        );
    }

    if let Some(language) = &patch.language
        && let Err(error) = config.set_language(language)
    {
        return refuse::http_error(StatusCode::UNPROCESSABLE_ENTITY, &error.to_string());
    }
    apply_patch(&mut config, &patch);

    if let Err(error) = config.save_to_in(&state.appearance.binding, &state.appearance.config_path)
    {
        return save_failed(&error);
    }
    // The live switch: a running host's handle observes the new tag here, and
    // the catalog it points at follows on the next rendered line.
    state.appearance.language.set(&config.language);
    write_json(&Appearance::from_config(&config))
}

/// Project the patch onto the loaded config. A zero scale is the window's own
/// "unset" and is kept as zero rather than clamped, so the next answer omits it
/// again instead of reporting the bound.
fn apply_patch(config: &mut Config, patch: &AppearancePatch) {
    let a = &mut config.desktop.appearance;
    if let Some(zoom) = patch.zoom {
        a.zoom = if zoom == 0.0 {
            0.0
        } else {
            zoom.clamp(ZOOM_MIN, ZOOM_MAX)
        };
    }
    if let Some(text_size) = patch.text_size {
        a.text_size = if text_size == 0.0 {
            0.0
        } else {
            text_size.clamp(TEXT_SIZE_MIN, TEXT_SIZE_MAX)
        };
    }
    if let Some(read_size) = patch.read_size {
        a.read_size = read_size.max(0);
    }
    if let Some(width_percent) = patch.width_percent
        && width_percent != 0.0
    {
        a.width_percent = width_percent
            .round()
            .clamp(WIDTH_PERCENT_MIN as f64, WIDTH_PERCENT_MAX as f64)
            as i64;
    }
    if let Some(font_ui) = &patch.font_ui {
        a.font_ui = font_ui.trim().to_owned();
    }
    if let Some(font_mono) = &patch.font_mono {
        a.font_mono = font_mono.trim().to_owned();
    }
    if let Some(width) = &patch.width {
        config.desktop.conversation_width = match width.trim().to_lowercase().as_str() {
            "full" => "full",
            "full-all" => "full-all",
            "custom" => "custom",
            _ => "standard",
        }
        .to_owned();
    }
    if let Some(opacity) = patch.opacity {
        a.wallpaper.opacity = opacity.clamp(0.0, 1.0);
    }
    if let Some(dim) = patch.dim {
        a.wallpaper.dim = dim.clamp(0.0, 1.0);
    }
    if let Some(focus_x) = patch.focus_x {
        a.wallpaper.focus_x = focus_x.clamp(0.0, 1.0);
    }
    if let Some(focus_y) = patch.focus_y {
        a.wallpaper.focus_y = focus_y.clamp(0.0, 1.0);
    }
    if let Some(muted) = patch.muted {
        a.wallpaper.muted = muted;
    }
    if let Some(volume) = patch.volume {
        a.wallpaper.volume = Some(volume.clamp(0.0, 1.0));
    }
}

async fn upload_wallpaper(
    State(state): State<RouterState>,
    Query(query): Query<HashMap<String, String>>,
    request: Request,
) -> Response {
    let mime = query
        .get("mime")
        .map(|value| value.trim().to_lowercase())
        .unwrap_or_default();
    let Some((mime, extension)) = WALLPAPER_MIME_TYPES
        .iter()
        .find(|(known, _)| *known == mime)
        .copied()
    else {
        return refuse::refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new(
                "wallpaper.unsupported_type",
                "that file type cannot be a wallpaper",
            )
            .with_param("mime", serde_json::Value::String(mime)),
        );
    };
    let body = match axum::body::to_bytes(request.into_body(), WALLPAPER_MAX_BYTES + 1).await {
        Ok(body) => body,
        Err(_) => return wallpaper_too_large(),
    };
    if body.len() > WALLPAPER_MAX_BYTES {
        return wallpaper_too_large();
    }
    if body.is_empty() {
        return refuse::refuse_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &Reason::new("wallpaper.empty", "the uploaded file was empty"),
        );
    }

    let file = content_address(&body, extension);
    let path = state.appearance.appearance_dir.join(&file);
    if let Err(error) = write_asset(&state.appearance.appearance_dir, &path, &body) {
        return refuse::http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("save wallpaper: {error}"),
        );
    }

    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(&state.appearance.config_path);
    if let Some(unparsed) = config.unparsed() {
        return unparsed_guard(
            unparsed,
            "the wallpaper cannot be saved until the config file is fixed",
        );
    }
    let kind = if mime.starts_with("video/") {
        "video"
    } else {
        "image"
    };
    config.desktop.appearance.wallpaper = WallpaperSection {
        file,
        kind: kind.to_owned(),
        // The window's fixture defaults (mock_look.ts upload): half opacity,
        // a 0.55 wash, and a centred crop.
        opacity: 0.5,
        dim: 0.55,
        focus_x: 0.5,
        focus_y: 0.5,
        ..WallpaperSection::default()
    };
    if let Err(error) = config.save_to_in(&state.appearance.binding, &state.appearance.config_path)
    {
        return save_failed(&error);
    }
    write_json(&Appearance::from_config(&config))
}

async fn delete_wallpaper(State(state): State<RouterState>) -> Response {
    let _guard = state.appearance.write_lock();
    let mut config = Config::load_for_edit(&state.appearance.config_path);
    if let Some(unparsed) = config.unparsed() {
        return unparsed_guard(
            unparsed,
            "the wallpaper cannot be cleared until the config file is fixed",
        );
    }
    config.desktop.appearance.wallpaper = WallpaperSection::default();
    if let Err(error) = config.save_to_in(&state.appearance.binding, &state.appearance.config_path)
    {
        return save_failed(&error);
    }
    write_json(&Appearance::from_config(&config))
}

/// The scene import needs the Wallpaper Engine package reader (project.json +
/// `scene.pkg` unpacking), which is not ported here. Refusing by name is the
/// honest surface; a stand-in scene built from the preview alone would show the
/// window a wallpaper its soundtrack and layers cannot back.
async fn import_scene() -> Response {
    refuse::refuse_response(
        StatusCode::NOT_IMPLEMENTED,
        &Reason::new(
            WALLPAPER_SCENE_UNPORTED,
            "Wallpaper Engine scene import is not ported in this build",
        ),
    )
}

/// One stored wallpaper off the route, named for what it is: `Path` reads every
/// parameter the request accumulated, and the settings prefix leaves its own tail.
#[derive(Debug, Deserialize)]
struct WallpaperPath {
    name: String,
}

async fn get_wallpaper(
    State(state): State<RouterState>,
    UrlPath(WallpaperPath { name }): UrlPath<WallpaperPath>,
) -> Response {
    if !safe_asset_name(&name) {
        return refuse::http_error(StatusCode::NOT_FOUND, "no such wallpaper");
    }
    let path = state.appearance.appearance_dir.join(&name);
    let bytes = match tokio::fs::read(&path).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return refuse::http_error(StatusCode::NOT_FOUND, "no such wallpaper");
        }
        Err(error) => {
            return refuse::http_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("read wallpaper: {error}"),
            );
        }
    };
    let mut response = Response::new(Body::from(bytes));
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static(content_type_for(&name)),
    );
    response.headers_mut().insert(
        CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=31536000, immutable"),
    );
    response
}

fn content_type_for(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, extension)| extension) {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("gif") => "image/gif",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("ogg" | "oga") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("m4a") => "audio/mp4",
        Some("aac") => "audio/aac",
        _ => "application/octet-stream",
    }
}

/// One safe path segment under the appearance directory. The route serves the
/// file a config names, including assets a previous install wrote with a
/// different naming scheme, so it does not demand this build's hash spelling;
/// it only refuses anything that is not a single plain segment.
fn safe_asset_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':', '\0'])
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

fn content_address(body: &[u8], extension: &str) -> String {
    let digest = Sha256::digest(body);
    let mut name = String::with_capacity(64 + 1 + extension.len());
    for byte in digest {
        name.push_str(&format!("{byte:02x}"));
    }
    name.push('.');
    name.push_str(extension);
    name
}

fn write_asset(dir: &Path, path: &Path, body: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    if path.exists() {
        return Ok(());
    }
    reasonix_core::fileutil::atomic_write_file(path, body, 0o644)
}

fn wallpaper_too_large() -> Response {
    refuse::refuse_response(
        StatusCode::PAYLOAD_TOO_LARGE,
        &Reason::new(
            "wallpaper.too_large",
            format!(
                "the wallpaper is larger than {} MB",
                WALLPAPER_MAX_BYTES >> 20
            ),
        )
        .with_param(
            "limit_mb",
            serde_json::Value::from(WALLPAPER_MAX_BYTES >> 20),
        ),
    )
}

pub(crate) fn save_failed(error: &reasonix_config::SaveError) -> Response {
    match error {
        reasonix_config::SaveError::LoadedFromUnparsed { path, message } => {
            refuse::refuse_response(
                StatusCode::CONFLICT,
                &Reason::unparsed_config(path, message),
            )
        }
        other => refuse::http_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("save appearance: {other}"),
        ),
    }
}

/// A config the loader could not read is 409 `config.unparsed` with the file's
/// own coordinates, the same refusal `write_err` says elsewhere; `panel` is the
/// thing this route cannot do until the file is fixed.
fn unparsed_guard(unparsed: &UnparsedFile, panel: &str) -> Response {
    refuse::write_err(
        StatusCode::CONFLICT,
        &RefuseError::UnparsedConfig {
            path: unparsed.path.clone(),
            line: unparsed.line as i64,
            excerpt: unparsed.excerpt.clone(),
            repair: unparsed.repair.clone(),
            recovered: unparsed.recovered.clone(),
            message: panel.to_owned(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolver(tag: &'static str) -> Arc<dyn Fn(&str) -> String + Send + Sync> {
        Arc::new(move |preference| match preference {
            "" | "auto" => tag.to_owned(),
            "zh" => "zh".to_owned(),
            "zh-TW" => "zh-TW".to_owned(),
            "en" => "en".to_owned(),
            other => other.to_owned(),
        })
    }

    #[test]
    fn the_live_language_handle_switches_and_reports_the_wire_spelling() {
        let language = KernelLanguage::new("", resolver("zh"));
        assert_eq!(language.tag(), "zh");
        assert_eq!(language.preference(), "");
        let tag = language.set("en");
        assert_eq!(tag, "en");
        assert_eq!(language.tag(), "en");
        assert_eq!(language.preference(), "en");
        language.set("");
        assert_eq!(language.preference(), "");
        assert_eq!(language.tag(), "zh");
    }

    #[test]
    fn a_traditional_chinese_setting_reads_as_chinese_to_the_window() {
        assert_eq!(wire_language("zh-TW"), "zh");
        assert_eq!(wire_language("zh-Hant-HK"), "zh");
        assert_eq!(wire_language("en-US"), "en");
        assert_eq!(wire_language("auto"), "");
        assert_eq!(wire_language(""), "");
    }

    #[test]
    fn the_content_address_is_the_hash_plus_the_extension() {
        let name = content_address(b"paper", "png");
        assert_eq!(name.len(), 64 + 1 + 3);
        assert!(name.ends_with(".png"));
        assert!(safe_asset_name(&name));
        // A previous install's spelling still serves; only traversal is out.
        assert!(safe_asset_name("legacy-paper.png"));
        assert!(safe_asset_name("unknown.bin"));
        assert!(!safe_asset_name(""));
        assert!(!safe_asset_name("../paper.png"));
        assert!(!safe_asset_name("./paper.png"));
        assert!(!safe_asset_name("..\\paper.png"));
        assert!(!safe_asset_name("C:paper.png"));
    }

    #[test]
    fn the_wire_answer_carries_the_contract_ranges() {
        let config = Config::default();
        let answer = Appearance::from_config(&config);
        assert_eq!(answer.width.as_deref(), Some("standard"));
        assert_eq!(answer.width_percent, reasonix_config::WIDTH_PERCENT_DEFAULT);
        assert_eq!(answer.zoom_range.min, ZOOM_MIN);
        assert_eq!(answer.zoom_range.max, ZOOM_MAX);
        assert_eq!(answer.width_range.min, WIDTH_PERCENT_MIN as f64);
        assert_eq!(answer.width_range.max, WIDTH_PERCENT_MAX as f64);
        assert!(answer.wallpaper.is_none());
    }

    #[test]
    fn a_wallpaper_maps_its_files_to_route_urls_and_defaults_its_tracks() {
        let section = WallpaperSection {
            file: "a.png".to_owned(),
            kind: "scene".to_owned(),
            audio: "main.mp3".to_owned(),
            audios: vec!["one.mp3".to_owned(), "two.mp3".to_owned()],
            audio_volumes: vec![0.5],
            audio_loops: vec![false],
            layers: vec![reasonix_config::WallpaperSectionLayer {
                file: "layer.png".to_owned(),
                alpha: 0.25,
                ..reasonix_config::WallpaperSectionLayer::default()
            }],
            ..WallpaperSection::default()
        };
        let wallpaper = Wallpaper::from_section(&section);
        assert_eq!(wallpaper.url, "/appearance/wallpaper/a.png");
        assert_eq!(
            wallpaper.audio.as_deref(),
            Some("/appearance/wallpaper/main.mp3")
        );
        assert_eq!(wallpaper.audio_tracks.len(), 2);
        assert_eq!(wallpaper.audio_tracks[0].volume, 0.5);
        assert!(!wallpaper.audio_tracks[0].r#loop);
        assert_eq!(wallpaper.audio_tracks[1].volume, 1.0);
        assert!(wallpaper.audio_tracks[1].r#loop);
        assert_eq!(wallpaper.layers[0].alpha, 0.25);
    }

    #[test]
    fn a_patch_projects_onto_the_config_and_keeps_a_zero_scale_unset() {
        let mut config = Config::default();
        let untouched = config.desktop.appearance.clone();
        apply_patch(
            &mut config,
            &AppearancePatch {
                zoom: Some(0.0),
                text_size: Some(9_000.0),
                read_size: Some(-4),
                width: Some("  Full-ALL ".to_owned()),
                font_ui: Some("  Inter  ".to_owned()),
                volume: Some(3.0),
                width_percent: Some(0.0),
                ..Default::default()
            },
        );
        let a = &config.desktop.appearance;
        assert_eq!(a.zoom, 0.0, "a zero zoom is unset, not the lower bound");
        assert_eq!(a.text_size, TEXT_SIZE_MAX);
        assert_eq!(a.read_size, 0);
        assert_eq!(a.font_ui, "Inter");
        assert_eq!(a.font_mono, untouched.font_mono);
        assert_eq!(a.width_percent, untouched.width_percent);
        assert_eq!(a.wallpaper.opacity, untouched.wallpaper.opacity);
        assert_eq!(a.wallpaper.volume, Some(1.0));
        assert_eq!(config.desktop.conversation_width, "full-all");

        apply_patch(
            &mut config,
            &AppearancePatch {
                width: Some("wide".to_owned()),
                opacity: Some(-1.0),
                zoom: Some(99.0),
                ..Default::default()
            },
        );
        assert_eq!(config.desktop.conversation_width, "standard");
        assert_eq!(config.desktop.appearance.zoom, ZOOM_MAX);
        assert_eq!(config.desktop.appearance.wallpaper.opacity, 0.0);
    }
}
