/// User-visible product identity. The version is injected from the crate at
/// build time (`CARGO_PKG_VERSION`); no display string hardcodes a version.
///
/// `DISPLAY_NAME` is the full runtime name: window title, the about panel, the
/// log header and the `--version` output.
pub const DISPLAY_NAME: &str = concat!("Reasonix Studio ", env!("CARGO_PKG_VERSION"), " (Rust)");
