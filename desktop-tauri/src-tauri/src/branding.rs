/// User-visible product identity. The version is injected from the crate at
/// build time (`CARGO_PKG_VERSION`); no display string hardcodes a version.
///
/// `DISPLAY_NAME` is the full runtime name: window title, dialogs, the about
/// panel, the log header and the `--version` output. `BASE_NAME` is the
/// version-less product name for surfaces that record a stable identity.
pub const DISPLAY_NAME: &str = concat!("Reasonix Studio ", env!("CARGO_PKG_VERSION"), " (Rust)");
pub const BASE_NAME: &str = "Reasonix Studio (Rust)";
