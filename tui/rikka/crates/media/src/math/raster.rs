//! RaTeX raster path for terminals with a graphics protocol.

use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_render::{RenderOptions, render_to_png};
use ratex_types::color::Color;

use tui_core::ImageSurface;

use crate::picture::fit_within;
use crate::{MediaError, MediaErrorKind, MediaTheme, error_code};

/// Render one LaTeX formula into RGBA, bounded by the target cell box.
pub fn render(
    source: &str,
    width_px: u32,
    height_px: u32,
    theme: MediaTheme,
) -> Result<ImageSurface, MediaError> {
    let nodes = ratex_parser::parse(source.trim()).map_err(|error| {
        MediaError::new(MediaErrorKind::Parse, error_code::MATH_PARSE)
            .with_detail(error.to_string())
    })?;
    let [r, g, b] = theme.foreground;
    let options = LayoutOptions {
        color: Color::rgb(
            f32::from(r) / 255.0,
            f32::from(g) / 255.0,
            f32::from(b) / 255.0,
        ),
        ..LayoutOptions::default()
    };
    let tree = layout(&nodes, &options);
    validate_layout(&tree).map_err(|error| {
        MediaError::new(MediaErrorKind::Budget, error_code::MATH_TOO_MANY_NODES).with_detail(error)
    })?;
    let display = to_display_list(&tree);
    let png = render_to_png(
        &display,
        &RenderOptions {
            font_size: 32.0,
            padding: 2.0,
            background_color: Color::new(0.0, 0.0, 0.0, 0.0),
            font_dir: String::new(),
            device_pixel_ratio: 1.0,
        },
    )
    .map_err(|error| {
        MediaError::new(MediaErrorKind::Font, error_code::MATH_RASTER_FONT).with_detail(error)
    })?;
    let decoded = image::load_from_memory(&png)
        .map_err(|error| {
            MediaError::new(MediaErrorKind::Decode, error_code::MATH_DECODE)
                .with_detail(error.to_string())
        })?
        .to_rgba8();
    Ok(fit_within(
        &crate::picture::surface_from_rgba(decoded),
        width_px.max(1),
        height_px.max(1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_stays_inside_the_cell_box() {
        let surface = render(r"x^2+1", 80, 96, MediaTheme::LIGHT).unwrap();
        assert!(surface.width <= 80);
        assert!(surface.height <= 96);
        assert!(!surface.rgba.is_empty());
    }

    #[test]
    fn broken_sources_fail_instead_of_panicking() {
        assert!(render(r"\frac", 80, 96, MediaTheme::LIGHT).is_err());
    }
}
