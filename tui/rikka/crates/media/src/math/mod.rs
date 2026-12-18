//! Math pipelines: Unicode linearization for the text path and RaTeX rasters
//! for terminals with a graphics protocol. Both consume the same LaTeX source
//! and never leak engine types past this module.

pub mod raster;
pub mod text;

pub use text::linearize;

/// Raster blocks keep at most six terminal rows.
pub const MATH_RASTER_MAX_ROWS: u16 = 6;
/// Text blocks wrap to at most twelve rows, the last one being a truncation mark.
pub const MATH_TEXT_MAX_LINES: usize = 12;
/// Hard cap before parsing; longer sources fall back to their literal text.
pub const MATH_MAX_SOURCE_CHARS: usize = 4096;
