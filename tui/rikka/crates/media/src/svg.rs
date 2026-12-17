//! 宿主 SVG：模型写的矢量图 → RGBA
//!
//! 栅格与 Mermaid 共用 em 锚定：按宿主设计空间的 14px 基准与终端字号对齐，
//! 小图保持自然尺寸，只有超出请求盒才缩小。
//! resvg 不执行脚本、不取外部资源；这里再拒掉 XML 层会拉外部东西的写法。
//! `<style>` 放行：样式表在 resvg 里既不能联网也不能执行，最坏是画错；
//! 宿主另有一份可信样式表注入到根元素里，供 guide 的类名使用。
//! `check` 与 `render` 用同一套判据：执行器先问一遍，模型能当场拿到失败码，
//! 渲染再问一遍，界面上的错误与执行结果一致

use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};

use tui_core::ImageSurface;

use crate::raster;
use crate::{MediaError, MediaErrorKind, MediaTheme, error_code};

/// SVG 工具自身的源字节上限；执行与渲染两侧都按它拒绝
pub const SVG_MAX_SOURCE_BYTES: usize = 64 * 1024;
/// 宿主 SVG 正文高度上限；宽高都封在请求盒
pub const SVG_MAX_ROWS: u16 = 52;

/// 宿主设计空间的基准字号：与 `host_style.css` 的 `.t/.th` 同源，栅格按它换算 em
pub const HOST_FONT_PX: f32 = 14.0;

/// 宿主样式表：随二进制编译，注入到根元素里，模型用它声明的类名
const HOST_STYLE: &str = include_str!("host_style.css");

/// XML 层会拉外部资源或执行内容的写法；命中任意一条就拒绝
const REJECTED: &[(&str, &str)] = &[
    ("<foreignobject", "foreignObject"),
    ("<image", "image"),
    ("href", "href"),
    ("<script", "script"),
    ("<animate", "animate"),
];

/// 廉价检查：空、超长、外部引用。执行器与渲染器共用
pub fn check(source: &str) -> Result<(), MediaError> {
    let source = source.trim();
    if source.is_empty() {
        return Err(MediaError::new(
            MediaErrorKind::Unsupported,
            error_code::SVG_EMPTY,
        ));
    }
    if source.len() > SVG_MAX_SOURCE_BYTES {
        return Err(MediaError::new(
            MediaErrorKind::Unsupported,
            error_code::SVG_SOURCE_TOO_LONG,
        ));
    }
    let lower = source.to_ascii_lowercase();
    for (needle, label) in REJECTED {
        if lower.contains(needle) {
            return Err(
                MediaError::new(MediaErrorKind::Unsupported, error_code::SVG_REJECTED)
                    .with_detail((*label).to_owned()),
            );
        }
    }
    Ok(())
}

pub fn render(
    source: &str,
    width_px: u32,
    height_px: u32,
    cell_h: u16,
    theme: MediaTheme,
) -> Result<ImageSurface, MediaError> {
    render_with(source, width_px, height_px, cell_h, theme, HOST_STYLE)
}

/// 带样式表的渲染：生产传 `HOST_STYLE`，测试用它验证注入链路
fn render_with(
    source: &str,
    width_px: u32,
    height_px: u32,
    cell_h: u16,
    theme: MediaTheme,
    style: &str,
) -> Result<ImageSurface, MediaError> {
    check(source)?;
    let source = decorate(source.trim(), theme, style);
    let options = Options {
        fontdb: raster::fonts(),
        ..Options::default()
    };
    let tree = Tree::from_str(&source, &options).map_err(|error| {
        MediaError::new(MediaErrorKind::Parse, error_code::SVG_PARSE).with_detail(error.to_string())
    })?;
    let size = tree.size();
    let (source_w, source_h) = (size.width(), size.height());
    if !source_w.is_finite() || !source_h.is_finite() || source_w <= 0.0 || source_h <= 0.0 {
        return Err(MediaError::new(
            MediaErrorKind::Decode,
            error_code::SVG_INVALID_SIZE,
        ));
    }
    let (out_w, out_h, scale) = raster::em_scale(
        source_w,
        source_h,
        HOST_FONT_PX,
        cell_h,
        width_px,
        height_px,
    );
    let mut pixmap = Pixmap::new(out_w, out_h).ok_or_else(|| {
        MediaError::new(MediaErrorKind::TooLarge, error_code::SVG_CANVAS_ALLOC)
            .with_detail(format!("{out_w}x{out_h}"))
    })?;
    resvg::render(
        &tree,
        Transform::from_scale(scale as f32, scale as f32),
        &mut pixmap.as_mut(),
    );
    Ok(raster::surface(pixmap))
}

/// 根标签补主题前景色与暗色标记，并把宿主样式表作为第一个子节点插进去；
/// `currentColor`、`.dark` 与宿主定义的类名都靠这一步生效
fn decorate(source: &str, theme: MediaTheme, style: &str) -> String {
    let Some(open) = source.find("<svg") else {
        return source.to_owned();
    };
    let after = &source[open + 4..];
    // 只认根元素：`<svg:svg`、`<svgfoo` 都不是
    if !after.starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/') {
        return source.to_owned();
    }
    let Some(close) = after.find('>') else {
        return source.to_owned();
    };
    let attrs = &after[..close];
    // 自闭合根元素没有子节点位置，原样返回
    if attrs.ends_with('/') {
        return source.to_owned();
    }
    let mut attrs = attrs.to_owned();
    if !attrs
        .split_whitespace()
        .any(|attr| attr.starts_with("color="))
    {
        let [r, g, b] = theme.foreground;
        attrs.insert_str(0, &format!(" color=\"#{r:02x}{g:02x}{b:02x}\""));
    }
    if is_dark(theme.background) {
        attrs = with_class(&attrs, "dark");
    }
    let mut out = String::with_capacity(source.len() + style.len() + 32);
    out.push_str(&source[..open + 4]);
    out.push_str(&attrs);
    out.push('>');
    if !style.trim().is_empty() {
        // 注入在模型自己的样式表之前：同等优先级下模型可以覆盖宿主
        out.push_str("<style>");
        out.push_str(style);
        out.push_str("</style>");
    }
    out.push_str(&after[close + 1..]);
    out
}

/// 背景亮度低于中线就算暗色：CSS 里只有 `.dark` 一套覆盖
fn is_dark(rgb: [u8; 3]) -> bool {
    let luma = 0.2126 * f32::from(rgb[0]) + 0.7152 * f32::from(rgb[1]) + 0.0722 * f32::from(rgb[2]);
    luma < 128.0
}

/// 根元素已有 `class` 时并进去，没有就新加一个；`class` 只允许出现一次
fn with_class(attrs: &str, name: &str) -> String {
    let fallback = || format!("{attrs} class=\"{name}\"");
    let Some(start) = attrs.find("class=") else {
        return fallback();
    };
    let before = &attrs[..start];
    if !(before.is_empty() || before.ends_with(char::is_whitespace)) {
        return fallback();
    }
    let rest = &attrs[start + "class=".len()..];
    let Some(quote @ ('"' | '\'')) = rest.chars().next() else {
        return fallback();
    };
    let Some(end) = rest[1..].find(quote) else {
        return fallback();
    };
    let value = &rest[1..1 + end];
    let merged = if value.split_whitespace().any(|class| class == name) {
        value.to_owned()
    } else if value.is_empty() {
        name.to_owned()
    } else {
        format!("{value} {name}")
    };
    format!(
        "{}{quote}{merged}{quote}{}",
        &attrs[..start + "class=".len()],
        &rest[end + 2..]
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MediaErrorKind;

    const SQUARE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><rect width="10" height="10" fill="#ff0000"/></svg>"##;

    #[test]
    fn a_square_rasters_at_its_own_size() {
        let surface = render(SQUARE, 320, 192, 16, MediaTheme::LIGHT).unwrap();
        assert_eq!((surface.width, surface.height), (10, 10));
        assert_eq!(&surface.rgba[..4], &[255, 0, 0, 255]);
    }

    /// 小图按宿主基准字号 1:1 出图，不铺满；格高翻倍，字号跟着翻倍
    #[test]
    fn small_documents_anchor_to_the_terminal_cell() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="5" viewBox="0 0 10 5"><rect width="10" height="5" fill="#ff0000"/></svg>"##;
        let surface = render(svg, 320, 192, 16, MediaTheme::LIGHT).unwrap();
        assert_eq!((surface.width, surface.height), (10, 5));
        let doubled = render(svg, 320, 192, 32, MediaTheme::LIGHT).unwrap();
        assert_eq!((doubled.width, doubled.height), (20, 10));
    }

    /// guide 的根标签只有 viewBox 与 width="100%"：尺寸取 viewBox，锚定后不铺满
    #[test]
    fn a_percentage_width_root_anchors_to_the_viewbox() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 680 200" width="100%"><rect width="680" height="200" fill="#00ff00"/></svg>"##;
        let surface = render(svg, 704, 832, 16, MediaTheme::LIGHT).unwrap();
        assert_eq!((surface.width, surface.height), (680, 200));
    }

    #[test]
    fn current_color_follows_the_theme() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><rect width="10" height="10" fill="currentColor"/></svg>"##;
        let theme = MediaTheme {
            foreground: [0x12, 0x34, 0x56],
            background: [0, 0, 0],
        };
        let surface = render(svg, 320, 192, 16, theme).unwrap();
        assert_eq!(&surface.rgba[..4], &[0x12, 0x34, 0x56, 255]);
    }

    #[test]
    fn big_canvases_scale_into_the_target_box() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="2000" height="1000"><rect width="2000" height="1000" fill="#00ff00"/></svg>"##;
        let surface = render(svg, 320, 192, 16, MediaTheme::LIGHT).unwrap();
        assert_eq!((surface.width, surface.height), (320, 160));
    }

    #[test]
    fn external_references_are_rejected_before_parsing() {
        for source in [
            r##"<svg xmlns="http://www.w3.org/2000/svg"><image href="http://x/y.png"/></svg>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg"><a href="#x"/></svg>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject/></svg>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg"><animate/></svg>"##,
        ] {
            let error = render(source, 320, 192, 16, MediaTheme::LIGHT).unwrap_err();
            assert_eq!(error.code, error_code::SVG_REJECTED, "{source}");
        }
    }

    /// 宿主样式表由 `decorate` 插到根元素里，模型只写类名
    #[test]
    fn the_host_stylesheet_reaches_the_document() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><rect class="box" width="10" height="10"/></svg>"##;
        let surface = render_with(
            source,
            320,
            192,
            16,
            MediaTheme::LIGHT,
            ".box{fill:#00ff00}",
        )
        .unwrap();
        assert_eq!(&surface.rgba[..4], &[0, 255, 0, 255]);
    }

    /// `<style>` 放行：resvg 既不联网也不执行脚本，样式表最坏只是画错
    #[test]
    fn a_model_stylesheet_is_allowed() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><style>.box{fill:#00ff00}</style><rect class="box" width="10" height="10"/></svg>"##;
        let surface = render(source, 320, 192, 16, MediaTheme::LIGHT).unwrap();
        let center = (5 * surface.width as usize + 5) * 4;
        assert_eq!(&surface.rgba[center..center + 4], &[0, 255, 0, 255]);
    }

    /// 真实样式表里的 `.box` 生效：浅色下是 #f5f5f5
    #[test]
    fn the_host_stylesheet_paints_a_box() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><rect class="box" width="10" height="10"/></svg>"##;
        let surface = render(source, 320, 192, 16, MediaTheme::LIGHT).unwrap();
        let center = (5 * surface.width as usize + 5) * 4;
        assert_eq!(&surface.rgba[center..center + 4], &[0xf5, 0xf5, 0xf5, 255]);
    }

    /// 暗色主题给根元素加 `.dark`，同一张图换成暗色那套
    #[test]
    fn a_dark_theme_switches_the_palette() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10"><rect class="box" width="10" height="10"/></svg>"##;
        let theme = MediaTheme {
            foreground: [0xe0, 0xe0, 0xe0],
            background: [0x10, 0x10, 0x10],
        };
        let surface = render(source, 320, 192, 16, theme).unwrap();
        let center = (5 * surface.width as usize + 5) * 4;
        assert_eq!(&surface.rgba[center..center + 4], &[0x2a, 0x2a, 0x2a, 255]);
    }

    /// 模型自己写的 class 不能和 `dark` 打架：并进去，不能出现两个 class 属性
    #[test]
    fn the_dark_class_is_merged_into_the_root() {
        let theme = MediaTheme {
            foreground: [0xe0, 0xe0, 0xe0],
            background: [0x10, 0x10, 0x10],
        };
        let merged = decorate(
            r##"<svg class="mine" width="10" height="10"></svg>"##,
            theme,
            "",
        );
        assert!(merged.contains(r#"class="mine dark""#), "{merged}");
        let added = decorate(r##"<svg width="10" height="10"></svg>"##, theme, "");
        assert!(added.contains(r#"class="dark""#), "{added}");
        let light = decorate(
            r##"<svg width="10" height="10"></svg>"##,
            MediaTheme::LIGHT,
            "",
        );
        assert!(!light.contains("dark"), "{light}");
    }

    #[test]
    fn empty_and_oversized_sources_are_rejected() {
        assert_eq!(check("  ").unwrap_err().code, error_code::SVG_EMPTY);
        let source = format!("<svg>{}</svg>", "x".repeat(SVG_MAX_SOURCE_BYTES));
        let error = check(&source).unwrap_err();
        assert_eq!(error.kind, MediaErrorKind::Unsupported);
        assert_eq!(error.code, error_code::SVG_SOURCE_TOO_LONG);
    }

    #[test]
    fn a_broken_document_reports_a_parse_error() {
        let error = render("<svg", 320, 192, 16, MediaTheme::LIGHT).unwrap_err();
        assert_eq!(error.code, error_code::SVG_PARSE);
    }
}
