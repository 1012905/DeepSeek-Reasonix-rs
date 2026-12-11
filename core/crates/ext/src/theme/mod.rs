//! Installed theme packs (parity target: `internal/ext/theme`).
//!
//! A pack is data — named colours for a light and a dark scheme — with no
//! code, stylesheet, or script in it, so anything that can write a JSON file
//! can author one and no frontend has to trust what it loads. Every value a
//! pack carries is checked here rather than downstream: the renderer
//! interpolates them straight into a stylesheet.
//!
//! The library root is a parameter rather than a process global, so a stated
//! binding reads the packs it names and never the live home.

pub mod asset;
pub mod builtin;
pub mod tokens;

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use asset::{ASSET_EXTENSIONS, Asset, Kind, MAX_ASSET_BYTES, content_type};
pub use tokens::{TokenKind, drop_reason, kind_of, token_names, valid_token};

/// The manifest file name a pack directory holds.
pub const MANIFEST_NAME: &str = "theme.json";

/// The only manifest shape this reader understands. A pack declaring a newer
/// one is skipped rather than half-read: a theme is cosmetic, and guessing at
/// unknown fields is worse than staying default.
pub const SCHEMA_VERSION: i64 = 1;

/// The namespace only an enabled plugin writes into. No plugin package reader
/// is ported in this tree, so such an id names nothing a caller can reach — but
/// it still must never be joined onto the library root.
pub const PLUGIN_PREFIX: &str = "plugin:";

/// The largest manifest this reader will load.
const MAX_MANIFEST_BYTES: u64 = 1 << 20;

/// Why a pack, an image, or a removal could not be served. Each variant is an
/// identity a caller branches on; the prose is for a log, never for a match.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An id that cannot name a pack: empty, a path, or one the file system
    /// would read differently from how it was written.
    #[error("theme: not a pack id")]
    BadId,
    /// A removal of a pack the user's library does not hold: shipped packs and
    /// plugin-contributed ones are not the library's to delete.
    #[error("theme: not in the user library")]
    NotInstalled,
    #[error("theme {id}: no such pack")]
    NoPack { id: String },
    #[error("theme {id}: no {kind} image")]
    NoAsset { id: String, kind: &'static str },
    #[error("theme {id}: {kind} is {size} bytes")]
    AssetTooLarge {
        id: String,
        kind: &'static str,
        size: u64,
    },
    #[error("theme {id}: {detail}")]
    Unreadable { id: String, detail: String },
    #[error("theme {id}: {source}")]
    Io {
        id: String,
        #[source]
        source: std::io::Error,
    },
}

/// One installed theme. Tokens are keyed by scheme (`light`/`dark`) and then
/// by the pack's own colour names; a frontend maps those onto its own
/// variables, because only it knows what each surface in its layout is called.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pack {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    pub tokens: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recipes: Option<Recipes>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sky: Option<Sky>,
    #[serde(skip_serializing_if = "is_false")]
    pub has_preview: bool,
    /// True for a pack that lives in the user's own library, which is the only
    /// place a removal reaches.
    #[serde(skip_serializing_if = "is_false")]
    pub removable: bool,
    /// The values that were dropped and why. The pack still loads: one bad
    /// value must not cost the author every good one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// What a pack says about shape and rhythm rather than colour: two tiers the
/// schema publishes and no token carries.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Recipes {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub density: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub corners: String,
}

/// How a pack's image wants to be placed, not just that it has one. Focus is
/// the point that survives cropping; the two opacities are the same image at
/// rest and at work, because a picture that is right behind an idle home
/// screen is in the way of a transcript being read.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Background {
    /// Set when the pack ships an image; the bytes come from [`Library::asset`].
    pub image: bool,
    /// `0..1` within the image.
    pub focus_x: f64,
    pub focus_y: f64,
    /// The side the content sits on: `left` | `center` | `right`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub safe_area: String,
    /// Applies when nothing is running.
    pub home_opacity: f64,
    /// Applies while a turn is.
    pub task_opacity: f64,
    pub overlay_strength: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text_glow: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_opacity: Option<SurfaceOpacities>,
}

impl Default for Background {
    fn default() -> Self {
        Self {
            image: false,
            focus_x: 0.5,
            focus_y: 0.5,
            safe_area: String::new(),
            home_opacity: 1.0,
            task_opacity: 0.2,
            overlay_strength: 0.65,
            text_glow: String::new(),
            surface_opacity: None,
        }
    }
}

/// Independent backdrop surface alphas for each scheme. Omitted schemes and
/// surfaces leave the frontend's existing paint unchanged.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceOpacities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub light: Option<SurfaceOpacity>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dark: Option<SurfaceOpacity>,
}

/// The alpha of each shell surface's own background. `None` is an omitted
/// value, which is not the same as a fully transparent surface.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceOpacity {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nav: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rail: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chrome: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compose: Option<f64>,
}

/// A live backdrop rather than a picture: drifting cloud, a sun, and a few
/// light shafts, drawn by the window. Its colours ride here rather than in
/// tokens because a pack without a sky has no use for them.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sky {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub ray: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cloud: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub cloud_lit: String,
    pub ray_alpha: f64,
    pub cloud_alpha: f64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Manifest {
    schema_version: i64,
    name: String,
    author: String,
    description: String,
    tokens: BTreeMap<String, BTreeMap<String, String>>,
    recipes: Option<ManifestRecipes>,
    background: Option<ManifestBackground>,
    sky: Option<ManifestSky>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ManifestRecipes {
    density: String,
    corners: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ManifestSky {
    ray: String,
    cloud: String,
    cloud_lit: String,
    ray_alpha: Option<f64>,
    cloud_alpha: Option<f64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ManifestBackground {
    focus_x: Option<f64>,
    focus_y: Option<f64>,
    safe_area: String,
    home_opacity: Option<f64>,
    task_opacity: Option<f64>,
    overlay_strength: Option<f64>,
    text_glow: Option<String>,
    surface_opacity: Option<BTreeMap<String, BTreeMap<String, Option<f64>>>>,
}

/// The user's own pack library: one directory per pack, each with a
/// `theme.json`, under a root the caller names.
#[derive(Debug, Clone)]
pub struct Library {
    root: PathBuf,
}

impl Library {
    /// The library whose packs live under `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The directory packs are read from.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every readable pack, shipped and installed, sorted by id. A missing
    /// directory is not an error — it means nothing is installed. An unreadable
    /// or malformed pack is skipped so one bad file cannot hide the rest. An
    /// installed pack shadows a shipped one of the same id: the user's copy of
    /// a palette is the one they meant.
    pub fn list(&self) -> Vec<Pack> {
        let mut by_id: BTreeMap<String, Pack> = builtin::ids()
            .filter_map(|id| {
                let raw = builtin::manifest(id)?;
                self.decode(raw.as_bytes(), id).ok()
            })
            .map(|pack| (pack.id.clone(), pack))
            .collect();
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return by_id.into_values().collect();
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(id) = name.to_str() else { continue };
            if id.starts_with('.') || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Some(dir) = self.pack_dir(id) else {
                continue;
            };
            let Ok(pack) = self.read_pack(&dir, id) else {
                continue;
            };
            by_id.insert(
                pack.id.clone(),
                Pack {
                    removable: true,
                    ..pack
                },
            );
        }
        by_id.into_values().collect()
    }

    /// One pack by id. An installed pack shadows a shipped one; an installed
    /// pack this reader cannot read falls back to the shipped one, so one bad
    /// file cannot hide a palette the app still has.
    pub fn load(&self, id: &str) -> Result<Pack, Error> {
        let id = id.trim();
        if is_plugin_id(id) {
            return Err(Error::NoPack { id: id.to_owned() });
        }
        if !plain_id(id) {
            return Err(Error::BadId);
        }
        if let Some(dir) = self.pack_dir(id)
            && let Ok(pack) = self.read_pack(&dir, id)
        {
            return Ok(pack);
        }
        let raw = builtin::manifest(id).ok_or_else(|| Error::NoPack { id: id.to_owned() })?;
        self.decode(raw.as_bytes(), id)
    }

    /// One pack's image bytes and content type. An installed pack shadows a
    /// shipped one, matching [`Library::list`] and [`Library::load`].
    pub fn asset(&self, id: &str, kind: Kind) -> Result<Asset, Error> {
        let id = id.trim();
        if is_plugin_id(id) {
            return Err(Error::NoAsset {
                id: id.to_owned(),
                kind: kind.as_str(),
            });
        }
        if !plain_id(id) {
            return Err(Error::BadId);
        }
        if let Some(dir) = self.pack_dir(id) {
            for extension in ASSET_EXTENSIONS {
                let Some(path) = contained_file(&dir, &format!("{}{extension}", kind.as_str()))
                else {
                    continue;
                };
                let size = std::fs::metadata(&path)
                    .map_err(|source| Error::Io {
                        id: id.to_owned(),
                        source,
                    })?
                    .len();
                if size > MAX_ASSET_BYTES {
                    return Err(Error::AssetTooLarge {
                        id: id.to_owned(),
                        kind: kind.as_str(),
                        size,
                    });
                }
                let bytes = std::fs::read(&path).map_err(|source| Error::Io {
                    id: id.to_owned(),
                    source,
                })?;
                return Ok(Asset {
                    bytes,
                    content_type: content_type(extension).unwrap_or("application/octet-stream"),
                });
            }
        }
        for extension in ASSET_EXTENSIONS {
            if let Some(bytes) = builtin::asset(id, kind.as_str(), extension) {
                return Ok(Asset {
                    bytes: bytes.to_vec(),
                    content_type: content_type(extension).unwrap_or("application/octet-stream"),
                });
            }
        }
        Err(Error::NoAsset {
            id: id.to_owned(),
            kind: kind.as_str(),
        })
    }

    /// Whether [`Library::remove`] would act on `id`, so a caller can settle
    /// what depends on the pack before the files go.
    pub fn can_remove(&self, id: &str) -> Result<(), Error> {
        let id = id.trim();
        if is_plugin_id(id) {
            return Err(Error::NotInstalled);
        }
        if !plain_id(id) {
            return Err(Error::BadId);
        }
        let Some(dir) = self.pack_dir(id) else {
            return Err(Error::NotInstalled);
        };
        if contained_file(&dir, MANIFEST_NAME).is_none() {
            return Err(Error::NotInstalled);
        }
        Ok(())
    }

    /// Deletes a pack from the user's library. A shipped pack of the same id
    /// shows again afterwards, which is what removing a copy of it means.
    pub fn remove(&self, id: &str) -> Result<(), Error> {
        self.can_remove(id)?;
        let id = id.trim();
        std::fs::remove_dir_all(self.root.join(id)).map_err(|source| Error::Io {
            id: id.to_owned(),
            source,
        })
    }

    /// One library pack's directory, or `None` when the id cannot name one
    /// inside the root: a plugin id is never joined onto the library path, and
    /// a directory that resolves anywhere but directly under the root — a
    /// symlink out of it, most of all — is not a pack this library owns.
    fn pack_dir(&self, id: &str) -> Option<PathBuf> {
        if !plain_id(id) || is_plugin_id(id) {
            return None;
        }
        let root = std::fs::canonicalize(&self.root).ok()?;
        let dir = std::fs::canonicalize(root.join(id)).ok()?;
        (dir.parent() == Some(root.as_path())).then_some(dir)
    }

    fn read_pack(&self, dir: &Path, id: &str) -> Result<Pack, Error> {
        let path = contained_file(dir, MANIFEST_NAME)
            .ok_or_else(|| Error::NoPack { id: id.to_owned() })?;
        let size = std::fs::metadata(&path)
            .map_err(|source| Error::Io {
                id: id.to_owned(),
                source,
            })?
            .len();
        if size > MAX_MANIFEST_BYTES {
            return Err(Error::Unreadable {
                id: id.to_owned(),
                detail: format!("{MANIFEST_NAME} is {size} bytes"),
            });
        }
        let raw = std::fs::read(&path).map_err(|source| Error::Io {
            id: id.to_owned(),
            source,
        })?;
        self.decode(&raw, id)
    }

    fn has_asset(&self, id: &str, kind: Kind) -> bool {
        if !plain_id(id) || is_plugin_id(id) {
            return false;
        }
        let dir = self.pack_dir(id);
        ASSET_EXTENSIONS.iter().any(|extension| {
            let name = format!("{}{extension}", kind.as_str());
            dir.as_deref()
                .and_then(|dir| contained_file(dir, &name))
                .is_some()
                || builtin::asset(id, kind.as_str(), extension).is_some()
        })
    }

    fn decode(&self, raw: &[u8], dir_id: &str) -> Result<Pack, Error> {
        let mut pack = decode_manifest(raw, dir_id)?;
        if self.has_asset(dir_id, Kind::Background) {
            pack.background
                .get_or_insert_with(Background::default)
                .image = true;
        }
        pack.has_preview = self.has_asset(dir_id, Kind::Preview);
        Ok(pack)
    }
}

/// Whether a pack of this id ships with the app, so removing a library copy of
/// it leaves something to load.
pub fn shipped(id: &str) -> bool {
    plain_id(id) && builtin::manifest(id).is_some()
}

/// Whether `id` names one pack directory and nothing else: not empty, not a
/// path, not a name the file system would read differently from how it was
/// written, and not one ending in a dot the OS may drop.
pub fn plain_id(id: &str) -> bool {
    let id = id.trim();
    if id.is_empty() || id.ends_with('.') || id.contains(['/', '\\', '\0']) {
        return false;
    }
    let mut components = Path::new(id).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(name)), None) if name == std::ffi::OsStr::new(id)
    )
}

fn is_plugin_id(id: &str) -> bool {
    id.starts_with(PLUGIN_PREFIX)
}

/// One file that really lives inside `dir`, so a symlink inside a pack cannot
/// hand the reader a path somewhere else.
fn contained_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let path = std::fs::canonicalize(dir.join(name)).ok()?;
    (path.starts_with(dir) && path.is_file()).then_some(path)
}

fn decode_manifest(raw: &[u8], dir_id: &str) -> Result<Pack, Error> {
    let manifest: Manifest = serde_json::from_slice(raw).map_err(|error| Error::Unreadable {
        id: dir_id.to_owned(),
        detail: error.to_string(),
    })?;
    if manifest.schema_version != SCHEMA_VERSION {
        return Err(Error::Unreadable {
            id: dir_id.to_owned(),
            detail: format!("unsupported schemaVersion {}", manifest.schema_version),
        });
    }
    // The directory name is the address the user activates by, so it wins over
    // whatever the manifest claims its id is.
    let name = manifest.name.trim();
    let name = if name.is_empty() { dir_id } else { name };
    let mut warnings = Vec::new();
    let mut tokens = BTreeMap::new();
    for scheme in ["light", "dark"] {
        let declared = manifest.tokens.get(scheme).filter(|set| !set.is_empty());
        let Some(declared) = declared else {
            return Err(Error::Unreadable {
                id: dir_id.to_owned(),
                detail: format!("no {scheme} tokens"),
            });
        };
        let mut kept = BTreeMap::new();
        for (token, value) in declared {
            if valid_token(token, value) {
                kept.insert(token.clone(), value.clone());
                continue;
            }
            // A dropped token is reported rather than silently ignored: the
            // author is the only one who can fix it, and a pack that half
            // applies looks like the app is broken rather than the pack.
            warnings.push(drop_reason(scheme, token, value));
        }
        if kept.is_empty() {
            return Err(Error::Unreadable {
                id: dir_id.to_owned(),
                detail: format!("no usable {scheme} tokens"),
            });
        }
        tokens.insert(scheme.to_owned(), kept);
    }
    let recipes = recipes_of(manifest.recipes.as_ref(), &mut warnings);
    let background = background_of(manifest.background.as_ref(), &mut warnings);
    // Map iteration order would otherwise make the same pack report its
    // problems in a different order on every read.
    warnings.sort();
    Ok(Pack {
        id: dir_id.to_owned(),
        name: name.to_owned(),
        author: manifest.author.trim().to_owned(),
        description: manifest.description.trim().to_owned(),
        tokens,
        recipes,
        background,
        sky: sky_of(manifest.sky.as_ref()),
        has_preview: false,
        removable: false,
        warnings,
    })
}

/// Keeps the tiers the schema publishes and reports anything else. A recipe is
/// not interpolated anywhere, but a value the frontend cannot spell leaves the
/// pack reading as one that declared nothing.
fn recipes_of(manifest: Option<&ManifestRecipes>, warnings: &mut Vec<String>) -> Option<Recipes> {
    const DENSITY_TIERS: [&str; 2] = ["compact", "comfortable"];
    const CORNER_TIERS: [&str; 3] = ["square", "soft", "round"];
    let manifest = manifest?;
    let density = recipe_tier("density", &manifest.density, &DENSITY_TIERS, warnings);
    let corners = recipe_tier("corners", &manifest.corners, &CORNER_TIERS, warnings);
    if density.is_empty() && corners.is_empty() {
        return None;
    }
    Some(Recipes { density, corners })
}

fn recipe_tier(field: &str, value: &str, tiers: &[&str], warnings: &mut Vec<String>) -> String {
    let value = value.trim();
    if value.is_empty() {
        return String::new();
    }
    if tiers.contains(&value) {
        return value.to_owned();
    }
    warnings.push(format!(
        "recipes.{field}: {value:?} is not one of {}",
        tiers.join("|")
    ));
    String::new()
}

/// Keeps the placement even when the image is missing: a pack that declares a
/// focus and two opacities has said how it wants to be shown, and a user
/// dropping their own picture next to the manifest gets that placement rather
/// than a centred default.
fn background_of(
    manifest: Option<&ManifestBackground>,
    warnings: &mut Vec<String>,
) -> Option<Background> {
    let manifest = manifest?;
    let text_glow = match manifest.text_glow.as_deref().map(str::trim) {
        None | Some("") => String::new(),
        Some(value @ ("default" | "none")) => value.to_owned(),
        Some(other) => {
            warnings.push(format!(
                "background: {other:?} is not a valid textGlow value"
            ));
            String::new()
        }
    };
    Some(Background {
        image: false,
        focus_x: manifest.focus_x.map_or(0.5, clamp01),
        focus_y: manifest.focus_y.map_or(0.5, clamp01),
        safe_area: if matches!(manifest.safe_area.as_str(), "left" | "center" | "right") {
            manifest.safe_area.clone()
        } else {
            String::new()
        },
        home_opacity: manifest.home_opacity.map_or(1.0, clamp01),
        task_opacity: manifest.task_opacity.map_or(0.2, clamp01),
        overlay_strength: manifest.overlay_strength.map_or(0.65, clamp01),
        text_glow,
        surface_opacity: surface_opacities_of(manifest.surface_opacity.as_ref(), warnings),
    })
}

fn surface_opacities_of(
    raw: Option<&BTreeMap<String, BTreeMap<String, Option<f64>>>>,
    warnings: &mut Vec<String>,
) -> Option<SurfaceOpacities> {
    let raw = raw?;
    let mut out = SurfaceOpacities::default();
    for (scheme, surfaces) in raw {
        let target = match scheme.as_str() {
            "light" => &mut out.light,
            "dark" => &mut out.dark,
            other => {
                warnings.push(format!(
                    "background.surfaceOpacity: {other:?} is not a scheme"
                ));
                continue;
            }
        };
        let mut values = SurfaceOpacity::default();
        let mut named = false;
        for (name, value) in surfaces {
            let field = match name.as_str() {
                "nav" => &mut values.nav,
                "rail" => &mut values.rail,
                "chrome" => &mut values.chrome,
                "side" => &mut values.side,
                "compose" => &mut values.compose,
                other => {
                    warnings.push(format!(
                        "background.surfaceOpacity.{scheme}: {other:?} is not a surface"
                    ));
                    continue;
                }
            };
            if let Some(value) = value {
                *field = Some(clamp01(*value));
                named = true;
            }
        }
        if named {
            *target = Some(values);
        }
    }
    (out.light.is_some() || out.dark.is_some()).then_some(out)
}

/// Drops a colour the validator refuses rather than the whole sky: an author
/// who mistyped one tint still gets the layer, in the default tone.
fn sky_of(manifest: Option<&ManifestSky>) -> Option<Sky> {
    let manifest = manifest?;
    Some(Sky {
        ray: colour_or(&manifest.ray, ""),
        cloud: colour_or(&manifest.cloud, ""),
        cloud_lit: colour_or(&manifest.cloud_lit, ""),
        ray_alpha: manifest.ray_alpha.map_or(0.85, clamp01),
        cloud_alpha: manifest.cloud_alpha.map_or(0.4, clamp01),
    })
}

/// Passes a value through the same check a token colour gets: every one of
/// these is interpolated into a stylesheet, so none may be trusted because it
/// arrived in a different section of the manifest.
fn colour_or(value: &str, fallback: &str) -> String {
    let value = value.trim();
    if !value.is_empty() && tokens::is_colour(value) {
        return value.to_owned();
    }
    fallback.to_owned()
}

/// A cosmetic number out of range is clamped rather than rejected: an opacity
/// of 4 should read as opaque, not fail to load.
fn clamp01(value: f64) -> f64 {
    if value.is_nan() {
        return 0.0;
    }
    value.clamp(0.0, 1.0)
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[cfg(test)]
#[path = "theme_tests.rs"]
mod tests;
