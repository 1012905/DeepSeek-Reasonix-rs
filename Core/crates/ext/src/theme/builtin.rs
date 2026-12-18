//! The packs that ship with the app: their manifests and their two images.
//!
//! Shipped assets are flat rather than one directory per pack, so the id has to
//! carry no separator for the names to stay inside this table — `plain_id` is
//! what says so.

/// Every shipped manifest, keyed by the id its file name declares.
static MANIFESTS: [(&str, &str); 12] = [
    (
        "official-clear-blue",
        include_str!("builtin/official-clear-blue.json"),
    ),
    (
        "official-cloudsea-gilt",
        include_str!("builtin/official-cloudsea-gilt.json"),
    ),
    (
        "official-crimson-horizon",
        include_str!("builtin/official-crimson-horizon.json"),
    ),
    (
        "official-cyan-stage",
        include_str!("builtin/official-cyan-stage.json"),
    ),
    (
        "official-fortune-forge",
        include_str!("builtin/official-fortune-forge.json"),
    ),
    (
        "official-noir-gold",
        include_str!("builtin/official-noir-gold.json"),
    ),
    (
        "official-patina",
        include_str!("builtin/official-patina.json"),
    ),
    (
        "official-rose-dawn",
        include_str!("builtin/official-rose-dawn.json"),
    ),
    (
        "official-sage-breeze",
        include_str!("builtin/official-sage-breeze.json"),
    ),
    (
        "official-spark-notebook",
        include_str!("builtin/official-spark-notebook.json"),
    ),
    (
        "official-tea-green",
        include_str!("builtin/official-tea-green.json"),
    ),
    (
        "official-violet-starlight",
        include_str!("builtin/official-violet-starlight.json"),
    ),
];

/// Every shipped image: the pack, the kind, the extension it was shipped under,
/// and its bytes.
static ASSETS: [(&str, &str, &str, &[u8]); 16] = [
    (
        "official-crimson-horizon",
        "background",
        ".webp",
        include_bytes!("builtin/official-crimson-horizon.background.webp"),
    ),
    (
        "official-cyan-stage",
        "background",
        ".webp",
        include_bytes!("builtin/official-cyan-stage.background.webp"),
    ),
    (
        "official-fortune-forge",
        "background",
        ".webp",
        include_bytes!("builtin/official-fortune-forge.background.webp"),
    ),
    (
        "official-noir-gold",
        "background",
        ".webp",
        include_bytes!("builtin/official-noir-gold.background.webp"),
    ),
    (
        "official-rose-dawn",
        "background",
        ".webp",
        include_bytes!("builtin/official-rose-dawn.background.webp"),
    ),
    (
        "official-sage-breeze",
        "background",
        ".webp",
        include_bytes!("builtin/official-sage-breeze.background.webp"),
    ),
    (
        "official-spark-notebook",
        "background",
        ".webp",
        include_bytes!("builtin/official-spark-notebook.background.webp"),
    ),
    (
        "official-violet-starlight",
        "background",
        ".webp",
        include_bytes!("builtin/official-violet-starlight.background.webp"),
    ),
    (
        "official-crimson-horizon",
        "preview",
        ".webp",
        include_bytes!("builtin/official-crimson-horizon.preview.webp"),
    ),
    (
        "official-cyan-stage",
        "preview",
        ".webp",
        include_bytes!("builtin/official-cyan-stage.preview.webp"),
    ),
    (
        "official-fortune-forge",
        "preview",
        ".webp",
        include_bytes!("builtin/official-fortune-forge.preview.webp"),
    ),
    (
        "official-noir-gold",
        "preview",
        ".webp",
        include_bytes!("builtin/official-noir-gold.preview.webp"),
    ),
    (
        "official-rose-dawn",
        "preview",
        ".webp",
        include_bytes!("builtin/official-rose-dawn.preview.webp"),
    ),
    (
        "official-sage-breeze",
        "preview",
        ".webp",
        include_bytes!("builtin/official-sage-breeze.preview.webp"),
    ),
    (
        "official-spark-notebook",
        "preview",
        ".webp",
        include_bytes!("builtin/official-spark-notebook.preview.webp"),
    ),
    (
        "official-violet-starlight",
        "preview",
        ".webp",
        include_bytes!("builtin/official-violet-starlight.preview.webp"),
    ),
];

/// One shipped manifest's bytes, or `None` when no pack of that id ships.
pub fn manifest(id: &str) -> Option<&'static str> {
    MANIFESTS
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, body)| *body)
}

/// One shipped image's bytes for an exact extension, or `None`.
pub fn asset(id: &str, kind: &str, extension: &str) -> Option<&'static [u8]> {
    ASSETS
        .iter()
        .find(|(pack, known_kind, known_extension, _)| {
            *pack == id && *known_kind == kind && *known_extension == extension
        })
        .map(|(_, _, _, bytes)| *bytes)
}

/// The id of every pack that ships, in table order.
pub fn ids() -> impl Iterator<Item = &'static str> {
    MANIFESTS.iter().map(|(id, _)| *id)
}
