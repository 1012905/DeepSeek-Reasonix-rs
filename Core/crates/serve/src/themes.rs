//! Installed theme packs and which one is active (reference:
//! `internal/frontend/serve/themes.go`, on top of `reasonix_ext::theme`).
//!
//! `GET /themes` lists every pack with its full token set and marks the active
//! one, so a picker can preview on hover without a second fetch.
//! `POST /themes` activates a pack, or the default appearance when the id is
//! empty — which is how a user turns a pack off, and is a choice rather than a
//! missing value. `DELETE /themes/{pack}` removes a pack from the user's own
//! library. `GET /themes/{pack}/{asset}` serves a pack's background or preview.
//!
//! Import and open-folder are not ported: this tree has no archive reader and
//! no open-folder primitive, so both answer a typed refusal rather than a
//! route that half works.

use std::collections::BTreeMap;

use axum::Router;
use axum::body::Body;
use axum::extract::{Path as UrlPath, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{delete, get, post};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use reasonix_config::{Config, RootId};
use reasonix_ext::theme::{self, Background, Error, Kind, Library, Recipes, Sky};

use crate::refuse::{
    self, Reason, THEME_BAD_ID, THEME_FOLDER_UNPORTED, THEME_IMPORT_UNPORTED, THEME_REMOVE_FAILED,
    THEME_UNREADABLE,
};
use crate::router::RouterState;

/// The routes mount on the hub mux beside the appearance family, so they keep
/// the hub's auth and reach status.
pub(crate) fn themes_routes() -> Router<RouterState> {
    Router::new()
        .route(
            "/themes",
            get(list_themes).post(activate_theme).fallback(wrong_method),
        )
        .route(
            "/themes/import",
            post(unported_import).fallback(wrong_method),
        )
        .route(
            "/themes/folder",
            post(unported_folder).fallback(wrong_method),
        )
        .route(
            "/themes/{pack}",
            delete(remove_theme).fallback(wrong_method),
        )
        .route(
            "/themes/{pack}/{asset}",
            get(theme_asset).fallback(wrong_method),
        )
}

/// A pack off the route, named for what it is: `Path` reads every parameter the
/// request accumulated, and the settings prefix leaves its own tail in that map.
#[derive(Debug, Deserialize)]
struct PackPath {
    pack: String,
}

/// The same pack with the one image asked for out of it.
#[derive(Debug, Deserialize)]
struct AssetPath {
    pack: String,
    asset: String,
}

/// One pack on the wire (port/look.ts `ThemePack`): the library's own pack
/// plus whether it is the one in force. The pack's names are spelled out
/// rather than flattened, since `#[serde(flatten)]` inlines another type's
/// wire names and the wire-parity gate refuses to compare that.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PackView {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    author: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    tokens: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recipes: Option<Recipes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    background: Option<Background>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sky: Option<Sky>,
    #[serde(skip_serializing_if = "is_false")]
    has_preview: bool,
    #[serde(skip_serializing_if = "is_false")]
    removable: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    warnings: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    active: bool,
}

/// The body of `POST /themes` (port/sse_theme.ts `activateTheme`).
#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ActivateBody {
    id: String,
}

async fn wrong_method() -> Response {
    refuse::method_not_allowed()
}

/// The library the binding names, never the live home.
fn library(state: &RouterState) -> Library {
    let (_, binding) = state.appearance.config_target();
    Library::new(binding.dir(RootId::State).join("themes"))
}

async fn list_themes(State(state): State<RouterState>, headers: HeaderMap) -> Response {
    let (config_path, _) = state.appearance.config_target();
    let active = Config::load_for_edit(config_path)
        .desktop
        .theme_pack
        .trim()
        .to_owned();
    let packs: Vec<PackView> = library(&state)
        .list()
        .into_iter()
        .map(|pack| {
            let is_active = pack.id == active;
            PackView {
                id: pack.id,
                name: pack.name,
                author: pack.author,
                description: pack.description,
                tokens: pack.tokens,
                recipes: pack.recipes,
                background: pack.background,
                sky: pack.sky,
                has_preview: pack.has_preview,
                removable: pack.removable,
                warnings: pack.warnings,
                active: is_active,
            }
        })
        .collect();
    cached_json(&packs, &headers)
}

async fn activate_theme(State(state): State<RouterState>, request: Request) -> Response {
    let raw = match axum::body::to_bytes(request.into_body(), refuse::BODY_LIMIT).await {
        Ok(raw) => raw,
        Err(_) => return refuse::bad_body(),
    };
    let body: ActivateBody = match refuse::decode_json(&raw) {
        Ok(body) => body,
        Err(error) => return refuse::write_err(StatusCode::BAD_REQUEST, &error),
    };
    let id = body.id.trim().to_owned();
    if !id.is_empty()
        && let Err(error) = library(&state).load(&id)
    {
        return theme_unreadable(&error, &id);
    }

    let _guard = state.appearance.write_lock();
    let (config_path, binding) = state.appearance.config_target();
    let mut config = Config::load_for_edit(config_path);
    config.desktop.theme_pack = id;
    if let Err(error) = config.save_to_in(binding, config_path) {
        return crate::appearance::save_failed(&error);
    }
    no_content()
}

async fn remove_theme(
    State(state): State<RouterState>,
    UrlPath(PackPath { pack }): UrlPath<PackPath>,
) -> Response {
    let id = pack.trim().to_owned();
    let library = library(&state);
    if let Err(error) = library.can_remove(&id) {
        return match error {
            Error::BadId => refuse::refuse_response(
                StatusCode::BAD_REQUEST,
                &Reason::new(THEME_BAD_ID, "that is not a theme id"),
            ),
            Error::NotInstalled => refuse::not_found("theme", &id),
            other => remove_failed(&other),
        };
    }

    let _guard = state.appearance.write_lock();
    let (config_path, binding) = state.appearance.config_target();
    let mut config = Config::load_for_edit(config_path);
    let active = config.desktop.theme_pack.trim().to_owned();
    // The config settles first: if the files then refuse to go, the old choice
    // is put back rather than leaving the config naming a pack that is gone.
    let resets = active == id && !theme::shipped(&id);
    if resets {
        config.desktop.theme_pack = String::new();
        if let Err(error) = config.save_to_in(binding, config_path) {
            return crate::appearance::save_failed(&error);
        }
    }
    if let Err(error) = library.remove(&id) {
        if resets {
            config.desktop.theme_pack = active;
            let _ = config.save_to_in(binding, config_path);
        }
        return remove_failed(&error);
    }
    no_content()
}

async fn theme_asset(
    State(state): State<RouterState>,
    UrlPath(AssetPath { pack, asset }): UrlPath<AssetPath>,
    headers: HeaderMap,
) -> Response {
    let Some(kind) = Kind::parse(&asset) else {
        return refuse::not_found("asset", &asset);
    };
    match library(&state).asset(&pack, kind) {
        Ok(image) => cached(
            image.bytes,
            image.content_type,
            "private, no-cache",
            &headers,
        ),
        Err(_) => refuse::not_found("theme", &pack),
    }
}

async fn unported_import() -> Response {
    refuse::refuse_response(
        StatusCode::NOT_IMPLEMENTED,
        &Reason::new(
            THEME_IMPORT_UNPORTED,
            "importing a theme pack is not ported in this build",
        ),
    )
}

async fn unported_folder() -> Response {
    refuse::refuse_response(
        StatusCode::NOT_IMPLEMENTED,
        &Reason::new(
            THEME_FOLDER_UNPORTED,
            "opening the theme folder is not ported in this build",
        ),
    )
}

/// Go `saveFailed(422, "theme.unreadable", err)`: the load error is the words a
/// reader acts on, so it travels as `params.detail` beside the pack id.
fn theme_unreadable(error: &Error, id: &str) -> Response {
    refuse::refuse_response(
        StatusCode::UNPROCESSABLE_ENTITY,
        &Reason::with_detail(THEME_UNREADABLE, error.to_string()).with_param("id", id),
    )
}

fn remove_failed(error: &Error) -> Response {
    refuse::refuse_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        &Reason::with_detail(THEME_REMOVE_FAILED, error.to_string()),
    )
}

fn no_content() -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NO_CONTENT;
    response
}

/// Go `writeJSONCached`: the listing is revalidated rather than cached, so a
/// pack the user has just installed or removed is never served stale.
fn cached_json<T: Serialize>(value: &T, headers: &HeaderMap) -> Response {
    let mut body = match serde_json::to_vec(value) {
        Ok(body) => body,
        Err(err) => {
            tracing::warn!("serve: theme listing encode failed: {err}");
            return refuse::refuse_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &Reason::new("internal.failed", "something went wrong on this side"),
            );
        }
    };
    body.push(b'\n');
    cached(
        body,
        "application/json",
        "private, max-age=0, must-revalidate",
        headers,
    )
}

/// The bytes with the validators a client needs to revalidate them. A pack
/// can replace its images at the same URL, so the asset answer is never
/// cacheable without asking.
fn cached(
    bytes: Vec<u8>,
    content_type: &'static str,
    cache_control: &'static str,
    headers: &HeaderMap,
) -> Response {
    let etag = etag_of(&bytes);
    let unchanged = headers
        .get(IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        == Some(etag.as_str());
    let mut response = Response::new(if unchanged {
        Body::empty()
    } else {
        Body::from(bytes)
    });
    if unchanged {
        *response.status_mut() = StatusCode::NOT_MODIFIED;
    } else {
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    }
    if let Ok(value) = HeaderValue::from_str(&etag) {
        response.headers_mut().insert(ETAG, value);
    }
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static(cache_control));
    response
}

fn etag_of(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut etag = String::with_capacity(66);
    etag.push('"');
    for byte in digest {
        etag.push_str(&format!("{byte:02x}"));
    }
    etag.push('"');
    etag
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn envelope(response: Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice(&body).expect("refusal body"))
    }

    /// The shell sentences for both codes interpolate `{detail}`; a refusal
    /// that leaves it out renders the token itself to the user.
    #[tokio::test]
    async fn theme_refusals_carry_the_detail_the_shell_interpolates() {
        let error = Error::Unreadable {
            id: "nope".to_owned(),
            detail: "manifest is not TOML".to_owned(),
        };
        let (status, body) = envelope(theme_unreadable(&error, "nope")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(body["code"], THEME_UNREADABLE);
        assert_eq!(body["params"]["id"], "nope");
        assert_eq!(body["params"]["detail"], "theme nope: manifest is not TOML");
        let (status, body) = envelope(remove_failed(&error)).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body["code"], THEME_REMOVE_FAILED);
        assert_eq!(body["params"]["detail"], "theme nope: manifest is not TOML");
    }

    /// `PackView`'s wire bytes when every field is present: the names, the
    /// declaration order and the value spellings `port/look.ts`'s `ThemePack`
    /// reads, held byte-for-byte.
    const PACKVIEW_WIRE_BYTES: &str = r##"{"id":"aurora","name":"Aurora","author":"reasonix","description":"a cold blue theme","tokens":{"dark":{"accent":"#7c9dff"},"light":{"accent":"#4f7cff"}},"recipes":{"density":"comfortable","corners":"round"},"background":{"image":true,"focusX":0.5,"focusY":0.5,"safeArea":"center","homeOpacity":1.0,"taskOpacity":0.2,"overlayStrength":0.65,"textGlow":"soft","surfaceOpacity":{"light":{"nav":0.4,"rail":0.55}}},"sky":{"ray":"#ffffff","cloud":"#dde6ff","cloudLit":"#c4d4ff","rayAlpha":0.35,"cloudAlpha":0.5},"hasPreview":true,"removable":true,"warnings":["dropped token nope: unknown name"],"active":true}"##;

    #[test]
    fn packview_serializes_exactly_the_theme_pack_wire_names() {
        use reasonix_ext::theme::{
            Background, Pack, Recipes, Sky, SurfaceOpacities, SurfaceOpacity,
        };
        use std::collections::BTreeMap;
        use std::collections::BTreeSet;

        let mut tokens: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        tokens.insert(
            "light".to_owned(),
            BTreeMap::from([("accent".to_owned(), "#4f7cff".to_owned())]),
        );
        tokens.insert(
            "dark".to_owned(),
            BTreeMap::from([("accent".to_owned(), "#7c9dff".to_owned())]),
        );
        let pack = Pack {
            id: "aurora".to_owned(),
            name: "Aurora".to_owned(),
            author: "reasonix".to_owned(),
            description: "a cold blue theme".to_owned(),
            tokens,
            recipes: Some(Recipes {
                density: "comfortable".to_owned(),
                corners: "round".to_owned(),
            }),
            background: Some(Background {
                image: true,
                focus_x: 0.5,
                focus_y: 0.5,
                safe_area: "center".to_owned(),
                home_opacity: 1.0,
                task_opacity: 0.2,
                overlay_strength: 0.65,
                text_glow: "soft".to_owned(),
                surface_opacity: Some(SurfaceOpacities {
                    light: Some(SurfaceOpacity {
                        nav: Some(0.4),
                        rail: Some(0.55),
                        chrome: None,
                        side: None,
                        compose: None,
                    }),
                    dark: None,
                }),
            }),
            sky: Some(Sky {
                ray: "#ffffff".to_owned(),
                cloud: "#dde6ff".to_owned(),
                cloud_lit: "#c4d4ff".to_owned(),
                ray_alpha: 0.35,
                cloud_alpha: 0.5,
            }),
            has_preview: true,
            removable: true,
            warnings: vec!["dropped token nope: unknown name".to_owned()],
        };
        let view = PackView {
            id: pack.id,
            name: pack.name,
            author: pack.author,
            description: pack.description,
            tokens: pack.tokens,
            recipes: pack.recipes,
            background: pack.background,
            sky: pack.sky,
            has_preview: pack.has_preview,
            removable: pack.removable,
            warnings: pack.warnings,
            active: true,
        };
        assert_eq!(serde_json::to_string(&view).unwrap(), PACKVIEW_WIRE_BYTES);
        let wire = serde_json::to_value(&view).unwrap();
        let keys: BTreeSet<&str> = wire
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            BTreeSet::from([
                "active",
                "author",
                "background",
                "description",
                "hasPreview",
                "id",
                "name",
                "recipes",
                "removable",
                "sky",
                "tokens",
                "warnings",
            ])
        );
    }

    #[test]
    fn packview_omits_every_absent_value_from_the_wire() {
        use std::collections::BTreeMap;

        let view = PackView {
            id: "bare".to_owned(),
            name: "Bare".to_owned(),
            author: String::new(),
            description: String::new(),
            tokens: BTreeMap::new(),
            recipes: None,
            background: None,
            sky: None,
            has_preview: false,
            removable: false,
            warnings: Vec::new(),
            active: false,
        };
        assert_eq!(
            serde_json::to_string(&view).unwrap(),
            r#"{"id":"bare","name":"Bare","tokens":{}}"#
        );
    }
}
