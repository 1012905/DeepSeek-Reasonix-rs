//! Mermaid → SVG → RGBA via `mermaid-svg` and `resvg`.

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};

use tui_core::ImageSurface;

use crate::mermaid::MERMAID_MAX_SOURCE_CHARS;
use crate::raster;
use crate::{MediaError, MediaErrorKind, MediaTheme, error_code};

use super::FONT_PX;

/// 子图标题带在 cluster 顶边上又占了 14px：框顶 = 最高节点顶 24 - 16 - 14 = -6，
/// 而 mermaid-svg 只按最大坐标算画布，顶边整条落在 viewBox 外。根视口上边补 8.5px：
/// 8px 会让 1px 的顶边正好压在两行像素的接缝上，阈值化后仍是半透明；多出的 0.5px
/// 把它落到像素中心
const TOP_MARGIN_PX: f64 = 8.5;

pub fn render(
    source: &str,
    max_w_px: u32,
    max_h_px: u32,
    cell_h: u16,
    theme: MediaTheme,
) -> Result<ImageSurface, MediaError> {
    let source = source.trim();
    if source.chars().count() > MERMAID_MAX_SOURCE_CHARS {
        return Err(MediaError::new(
            MediaErrorKind::Unsupported,
            error_code::DIAGRAM_SOURCE_TOO_LONG,
        ));
    }
    let svg = mermaid_svg::render_with(source, &svg_theme(theme, FONT_PX)).map_err(|error| {
        MediaError::new(MediaErrorKind::Parse, error_code::DIAGRAM_RASTER)
            .with_detail(error.to_string())
    })?;
    let svg = pad_viewport(&svg, TOP_MARGIN_PX);
    let options = Options {
        fontdb: raster::fonts(),
        ..Options::default()
    };
    let tree = Tree::from_str(&svg, &options).map_err(|error| {
        MediaError::new(MediaErrorKind::Decode, error_code::DIAGRAM_DECODE)
            .with_detail(error.to_string())
    })?;
    let size = tree.size();
    let (source_w, source_h) = (size.width(), size.height());
    if !source_w.is_finite() || !source_h.is_finite() || source_w <= 0.0 || source_h <= 0.0 {
        return Err(MediaError::new(
            MediaErrorKind::Decode,
            error_code::DIAGRAM_INVALID_SIZE,
        ));
    }
    let (output_w, output_h, scale) =
        raster::em_scale(source_w, source_h, FONT_PX, cell_h, max_w_px, max_h_px);
    let mut pixmap = Pixmap::new(output_w, output_h).ok_or_else(|| {
        MediaError::new(MediaErrorKind::TooLarge, error_code::DIAGRAM_CANVAS_ALLOC)
            .with_detail(format!("{output_w}x{output_h}"))
    })?;
    resvg::render(
        &tree,
        Transform::from_scale(scale as f32, scale as f32),
        &mut pixmap.as_mut(),
    );
    Ok(two_tone(raster::surface(pixmap), theme))
}

/// 把彩色 Mermaid 图压成前景/背景两色。
///
/// Mermaid 默认主题会给节点填浅色，终端里既费色板又容易和正文抢注意力。
/// 这里先按 alpha 合成到主题背景，再用亮度阈值分成两色，边缘不做灰度过渡。
fn two_tone(surface: ImageSurface, theme: MediaTheme) -> ImageSurface {
    let [fr, fg, fb] = theme.foreground;
    let [br, bg, bb] = theme.background;
    let fg_luma = luma(fr, fg, fb);
    let bg_luma = luma(br, bg, bb);
    let threshold = (fg_luma + bg_luma) / 2.0;
    let foreground = [fr, fg, fb, 255];
    let background = [br, bg, bb, 255];
    let mut surface = surface;
    for pixel in surface.rgba.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = *pixel;
        let alpha = f32::from(a) / 255.0;
        let value = luma(r, g, b) * alpha + bg_luma * (1.0 - alpha);
        pixel.copy_from_slice(if value < threshold {
            &foreground
        } else {
            &background
        });
    }
    surface
}

fn luma(r: u8, g: u8, b: u8) -> f32 {
    0.299 * f32::from(r) + 0.587 * f32::from(g) + 0.114 * f32::from(b)
}

/// Mermaid 的彩色主题会在 SVG 里留下大量浅色 fill 和彩色 stroke，
/// 转两色时这些中间色会变成边缘碎点。这里先把 SVG 本身收成前景/背景两色，
/// 再交给 resvg；最后仍然做一次阈值，保证落盘像素只有两种颜色。
/// 字体优先雅黑/Noto CJK：默认 sans-serif 在 14px 阈值化后笔画容易断。
fn svg_theme(theme: MediaTheme, font_size: f32) -> mermaid_svg::Theme {
    let fg = hex(theme.foreground);
    let bg = hex(theme.background);
    let palette: Vec<std::borrow::Cow<'static, str>> = vec![fg.clone().into(), bg.clone().into()];
    mermaid_svg::Theme {
        responsive: false,
        fg: fg.clone().into(),
        fg_muted: fg.clone().into(),
        bg: "transparent".into(),
        actor_fill: bg.clone().into(),
        actor_stroke: fg.clone().into(),
        actor_text_color: Some(fg.clone().into()),
        lifeline: fg.clone().into(),
        arrow_stroke: fg.clone().into(),
        signal_text_color: Some(fg.clone().into()),
        note_fill: bg.clone().into(),
        note_stroke: fg.clone().into(),
        activation_fill: bg.clone().into(),
        activation_stroke: fg.clone().into(),
        frame_label_fill: bg.clone().into(),
        title_color: Some(fg.clone().into()),
        flow_node_fill: bg.clone().into(),
        flow_node_stroke: fg.clone().into(),
        flow_edge_stroke: fg.clone().into(),
        flow_label_bg: bg.clone().into(),
        flow_cluster_fill: bg.clone().into(),
        flow_cluster_stroke: fg.clone().into(),
        cscale_palette: std::borrow::Cow::Owned(palette.clone()),
        pie_palette: std::borrow::Cow::Owned(palette.clone()),
        git_palette: std::borrow::Cow::Owned(palette.clone()),
        xychart_palette: std::borrow::Cow::Owned(palette),
        pie_stroke: Some(fg.clone().into()),
        pie_opacity: Some("1".into()),
        commit_label_color: Some(fg.clone().into()),
        tag_label_color: Some(fg.clone().into()),
        quadrant_fills: [
            Some(bg.clone().into()),
            Some(bg.clone().into()),
            Some(bg.clone().into()),
            Some(bg.clone().into()),
        ],
        quadrant_default_fills: [
            bg.clone().into(),
            bg.clone().into(),
            bg.clone().into(),
            bg.into(),
        ],
        font_family:
            "Microsoft YaHei UI, Microsoft YaHei, Noto Sans CJK SC, Noto Sans SC, DejaVu Sans, sans-serif"
                .into(),
        font_size: font_size.into(),
    }
}

fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// 根视口向上扩 `pad`：viewBox 的 min-y 下移、height 同步加。
///
/// 只改 viewBox 不够：`responsive: false` 的文档带固定 `height`，视口尺寸不变时
/// 内容会被纵向压扁，所以数值高度也要一起加。
fn pad_viewport(svg: &str, pad: f64) -> String {
    let Some(open) = svg.find("<svg") else {
        return svg.to_owned();
    };
    let attrs_at = open + 4;
    let Some(gt) = svg[attrs_at..].find('>') else {
        return svg.to_owned();
    };
    let attrs = &svg[attrs_at..attrs_at + gt];
    let Some((x, y, w, h)) = view_box(attrs) else {
        return svg.to_owned();
    };
    let mut padded = replace_attr(
        attrs,
        "viewBox",
        &format!("{x} {} {w} {}", y - pad, h + pad),
    );
    if let Some(height) = attr_value(attrs, "height").and_then(|value| value.parse::<f64>().ok()) {
        padded = replace_attr(&padded, "height", &format!("{}", height + pad));
    }
    format!("{}{padded}{}", &svg[..attrs_at], &svg[attrs_at + gt..])
}

fn view_box(attrs: &str) -> Option<(f64, f64, f64, f64)> {
    let value = attr_value(attrs, "viewBox")?;
    let mut parts = value.split_whitespace();
    Some((
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

/// 只在属性名的前一个字节是空白时命中，避免 `xxxheight=` 之类的子串
fn attr_value<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let (start, end) = attr_bounds(attrs, name)?;
    Some(&attrs[start..end])
}

fn replace_attr(attrs: &str, name: &str, value: &str) -> String {
    let Some((start, end)) = attr_bounds(attrs, name) else {
        return attrs.to_owned();
    };
    format!("{}{value}{}", &attrs[..start], &attrs[end..])
}

fn attr_bounds(attrs: &str, name: &str) -> Option<(usize, usize)> {
    let needle = format!("{name}=\"");
    let mut from = 0;
    while let Some(relative) = attrs[from..].find(&needle) {
        let at = from + relative;
        if at == 0 || attrs.as_bytes()[at - 1].is_ascii_whitespace() {
            let start = at + needle.len();
            let end = start + attrs[start..].find('"')?;
            return Some((start, end));
        }
        from = at + needle.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mermaid::FONT_PX;

    #[test]
    fn root_viewport_is_padded_above_the_canvas() {
        let svg = r#"<svg width="176" height="288" viewBox="0 0 176 288"></svg>"#;
        let padded = pad_viewport(svg, 8.0);
        assert!(padded.contains(r#"viewBox="0 -8 176 296""#), "{padded}");
        assert!(padded.contains(r#"height="296""#), "{padded}");

        let fluid = r#"<svg width="100%" viewBox="0 0 176 288"></svg>"#;
        let padded = pad_viewport(fluid, 8.0);
        assert!(padded.contains(r#"viewBox="0 -8 176 296""#), "{padded}");
        assert!(!padded.contains("height="), "{padded}");
    }

    #[test]
    fn subgraph_frames_keep_their_top_border() {
        let surface = render(
            "flowchart TB\n  subgraph group[\"Group\"]\n    node[\"Node\"]\n  end",
            320,
            192,
            16,
            MediaTheme::LIGHT,
        )
        .unwrap();
        let fg = MediaTheme::LIGHT.foreground;
        let longest = (0..surface.height.min(12))
            .map(|y| longest_run(&surface, y, fg))
            .max()
            .unwrap_or(0);
        assert!(longest >= 40, "顶边只有 {longest}px 连续前景");
    }

    fn longest_run(surface: &ImageSurface, y: u32, color: [u8; 3]) -> usize {
        let mut best = 0;
        let mut run = 0;
        for x in 0..surface.width {
            let index = ((y * surface.width + x) * 4) as usize;
            if surface.rgba[index] == color[0]
                && surface.rgba[index + 1] == color[1]
                && surface.rgba[index + 2] == color[2]
            {
                run += 1;
                best = best.max(run);
            } else {
                run = 0;
            }
        }
        best
    }

    #[test]
    fn flowchart_rasters_keep_natural_size_below_the_box() {
        let surface = render(
            "flowchart LR\n  A[Start] --> B[End]",
            320,
            192,
            16,
            MediaTheme::LIGHT,
        )
        .unwrap();
        assert!(surface.width < 320, "{}", surface.width);
        assert!(surface.height < 192, "{}", surface.height);
        assert!(!surface.rgba.is_empty());
    }

    #[test]
    fn doubling_the_em_doubles_the_natural_raster() {
        let source = "flowchart LR\n  A[Start] --> B[End]";
        let small = render(source, 1024, 512, 16, MediaTheme::LIGHT).unwrap();
        let large = render(source, 1024, 512, 32, MediaTheme::LIGHT).unwrap();
        assert!(
            large.width.abs_diff(small.width * 2) <= 1,
            "{} -> {}",
            small.width,
            large.width
        );
        assert!(
            large.height.abs_diff(small.height * 2) <= 1,
            "{} -> {}",
            small.height,
            large.height
        );
    }

    #[test]
    fn large_diagrams_are_scaled_into_the_box() {
        let surface = render(
            "flowchart LR\n  A[Start] --> B[End] --> C[Next] --> D[End]",
            48,
            32,
            16,
            MediaTheme::LIGHT,
        )
        .unwrap();
        assert_eq!(surface.width, 48);
        assert!(surface.height <= 32, "{}", surface.height);
    }

    #[test]
    fn rasters_use_only_the_two_theme_colors() {
        let surface = render(
            "flowchart LR\n  A[Start] --> B[End]",
            320,
            192,
            16,
            MediaTheme::LIGHT,
        )
        .unwrap();
        assert_eq!(color_count(&surface), 2);
    }

    #[test]
    fn svg_theme_drops_mermaid_default_colors() {
        let svg = mermaid_svg::render_with(
            "flowchart LR\n  A[Start] --> B[End]",
            &svg_theme(MediaTheme::LIGHT, FONT_PX),
        )
        .unwrap();
        assert!(!svg.contains("#ECECFF"));
        assert!(!svg.contains("#9370DB"));
        assert!(svg.contains("Microsoft YaHei UI"));
    }

    #[test]
    fn non_flow_diagrams_are_also_two_tone() {
        for source in [
            "sequenceDiagram\n  A->>B: hello",
            "pie\n  \"A\": 1\n  \"B\": 2",
        ] {
            let surface = render(source, 320, 192, 16, MediaTheme::LIGHT).unwrap();
            assert_eq!(color_count(&surface), 2, "{source}");
        }
    }

    fn color_count(surface: &ImageSurface) -> usize {
        let mut colors = std::collections::BTreeSet::new();
        for pixel in surface.rgba.as_chunks::<4>().0 {
            colors.insert(*pixel);
        }
        colors.len()
    }

    #[test]
    fn oversized_sources_are_rejected_before_parsing() {
        let source = format!(
            "flowchart LR\n  A[{}] --> B",
            "x".repeat(MERMAID_MAX_SOURCE_CHARS)
        );
        let error = render(&source, 320, 192, 16, MediaTheme::LIGHT).unwrap_err();
        assert_eq!(error.kind, MediaErrorKind::Unsupported);
    }
}
