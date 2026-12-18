//! 两条 SVG 栅格路径共用的算术：系统字体、em 锚定缩放与成品打包
//!
//! Mermaid 与宿主 SVG 只差在语法树从哪来；锚定、画布分配与去预乘都一样

use std::sync::{Arc, LazyLock};

use resvg::tiny_skia::Pixmap;

use tui_core::ImageSurface;

use crate::picture::demultiply_alpha;

/// 目标 em 与终端格高的比例：16px 格高约等于 14px 字号
pub(crate) const EM_RATIO: f32 = 0.875;

/// 系统字体只扫一次；第一次栅格付这次扫描的钱
pub(crate) fn fonts() -> Arc<fontdb::Database> {
    static FONTS: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    });
    Arc::clone(&FONTS)
}

/// 终端一格高对应的 em 像素
pub(crate) fn em_px(cell_h: u16) -> f32 {
    f32::from(cell_h) * EM_RATIO
}

/// 矢量图按 em 锚定的输出尺寸：先按终端字号排自然尺寸，只有超出请求盒才缩小
pub(crate) fn em_scale(
    source_w: f32,
    source_h: f32,
    font_px: f32,
    cell_h: u16,
    width_px: u32,
    height_px: u32,
) -> (u32, u32, f64) {
    let box_w = width_px.max(1);
    let box_h = height_px.max(1);
    let scale = (f64::from(em_px(cell_h)) / f64::from(font_px))
        .min(f64::from(box_w) / f64::from(source_w))
        .min(f64::from(box_h) / f64::from(source_h));
    let out_w = (f64::from(source_w) * scale)
        .ceil()
        .clamp(1.0, f64::from(box_w)) as u32;
    let out_h = (f64::from(source_h) * scale)
        .ceil()
        .clamp(1.0, f64::from(box_h)) as u32;
    (out_w, out_h, scale)
}

/// 画布交给 RGBA：resvg 出的是预乘 alpha，终端要直通色
pub(crate) fn surface(pixmap: Pixmap) -> ImageSurface {
    let width = pixmap.width();
    let height = pixmap.height();
    let mut rgba = pixmap.take();
    demultiply_alpha(&mut rgba);
    ImageSurface {
        width,
        height,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn em_px_follows_the_cell_height() {
        assert_eq!(em_px(16), 14.0);
        assert_eq!(em_px(32), 28.0);
    }

    #[test]
    fn em_scale_keeps_natural_size_until_the_box_bites() {
        assert_eq!(em_scale(680.0, 240.0, 14.0, 16, 704, 832), (680, 240, 1.0));
        assert_eq!(
            em_scale(680.0, 240.0, 14.0, 32, 2048, 1024),
            (1360, 480, 2.0)
        );
        assert_eq!(em_scale(680.0, 240.0, 14.0, 16, 340, 120), (340, 120, 0.5));
    }

    #[test]
    fn alpha_demultiplication_keeps_white_opaque() {
        let mut rgba = [10, 20, 30, 128];
        demultiply_alpha(&mut rgba);
        assert_eq!(rgba[0], 20);
        assert_eq!(rgba[3], 128);
    }
}
