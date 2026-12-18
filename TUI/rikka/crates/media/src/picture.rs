//! Bitmap decode, thumbnail/preview scaling and half-block conversion.
//!
//! Huawei: the shell never hands raw pixels to the UI; every surface here is
//! already bounded by the L6 decode and working-copy budgets.

use std::io::Cursor;
use std::sync::Arc;

use image::GenericImageView;
use image::imageops::FilterType;
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{Options, Tree};
use tui_core::{ImageSurface, ink_margin};

use crate::image::{ImageFit, ImageTransform};
use crate::{
    IMAGE_WORK_MAX_EDGE, MAX_IMAGE_EDGE, MAX_IMAGE_PIXELS, MediaError, MediaErrorKind, error_code,
};

/// Decode one blob into a bounded working copy. The full-size RGBA is dropped
/// immediately after downscaling, so the cache only holds the 2048-edge copy.
pub fn decode_working_copy(bytes: &[u8]) -> Result<Arc<ImageSurface>, MediaError> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| {
            MediaError::new(MediaErrorKind::Decode, error_code::PICTURE_DECODE)
                .with_detail(error.to_string())
        })?;
    if reader.format().is_none() {
        return Err(MediaError::new(
            MediaErrorKind::Unsupported,
            error_code::PICTURE_UNSUPPORTED_FORMAT,
        ));
    }
    let (width, height) = reader.into_dimensions().map_err(|error| {
        MediaError::new(MediaErrorKind::Decode, error_code::PICTURE_DECODE)
            .with_detail(error.to_string())
    })?;
    if width == 0 || height == 0 {
        return Err(MediaError::new(
            MediaErrorKind::Decode,
            error_code::PICTURE_EMPTY,
        ));
    }
    if width > MAX_IMAGE_EDGE || height > MAX_IMAGE_EDGE {
        return Err(
            MediaError::new(MediaErrorKind::TooLarge, error_code::PICTURE_EDGE_TOO_LARGE)
                .with_detail(format!("{width}x{height}")),
        );
    }
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(
            MediaError::new(MediaErrorKind::TooLarge, error_code::PICTURE_PIXEL_BUDGET)
                .with_detail(format!("{width}x{height}")),
        );
    }

    let decoded = image::load_from_memory(bytes)
        .map_err(|error| {
            MediaError::new(MediaErrorKind::Decode, error_code::PICTURE_DECODE)
                .with_detail(error.to_string())
        })?
        .to_rgba8();
    let working = downscale_to_edge(decoded, IMAGE_WORK_MAX_EDGE);
    Ok(Arc::new(surface_from_rgba(working)))
}

fn downscale_to_edge(image: image::RgbaImage, max_edge: u32) -> image::RgbaImage {
    let (width, height) = image.dimensions();
    let edge = width.max(height);
    if edge <= max_edge {
        return image;
    }
    let scale = f64::from(max_edge) / f64::from(edge);
    let target_w = (f64::from(width) * scale).round().max(1.0) as u32;
    let target_h = (f64::from(height) * scale).round().max(1.0) as u32;
    image::imageops::resize(&image, target_w, target_h, FilterType::Triangle)
}

/// Fit the whole working copy into the thumbnail cell box. Cells are one pixel
/// wide and two pixels high in half-block mode.
pub fn thumbnail(
    surface: &ImageSurface,
    width_px: u32,
    height_px: u32,
) -> Result<ImageSurface, MediaError> {
    let viewport_w = width_px.max(1);
    let viewport_h = height_px.max(1);
    let (width, height) = fit(surface.width, surface.height, viewport_w, viewport_h);
    Ok(resize_surface(surface, width, height))
}

/// 预览视图：源图里看到的那块矩形，以及它缩放到输出的比例
///
/// 反解锚点要用同一份算术：UI 由指针在输出里的相对位置求源点，再求平移百分比
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// 可见矩形左上角，源像素坐标
    pub left: f64,
    pub top: f64,
    /// 可见矩形尺寸，源像素
    pub width: f64,
    pub height: f64,
    /// 源像素到输出像素的比例
    pub scale: f64,
}

impl Window {
    /// 输出里的相对位置（0..1）落在源图的哪个像素
    pub fn source_at(&self, u: f64, v: f64) -> (f64, f64) {
        (self.left + u * self.width, self.top + v * self.height)
    }
}

/// 预览窗口：`zoom_percent` 相对适屏，平移百分比按各轴可平移余量夹紧
pub fn preview_window(
    source: (u32, u32),
    viewport: (u32, u32),
    zoom_percent: u16,
    pan_x_percent: i16,
    pan_y_percent: i16,
) -> Window {
    let viewport_w = f64::from(viewport.0.max(1));
    let viewport_h = f64::from(viewport.1.max(1));
    let src = (source.0.max(1), source.1.max(1));
    let src_w = f64::from(src.0);
    let src_h = f64::from(src.1);
    let fit = (viewport_w / src_w).min(viewport_h / src_h);
    let zoom = f64::from(zoom_percent.max(1)) / 100.0;
    let scale = fit * zoom;
    if zoom < 1.0 {
        // 适屏以下整图可见，居中留白，没有可平移的余量
        return Window {
            left: 0.0,
            top: 0.0,
            width: src_w,
            height: src_h,
            scale,
        };
    }
    let width = (viewport_w / scale).min(src_w).max(1.0);
    let height = (viewport_h / scale).min(src_h).max(1.0);
    window_at(src, (width, height), pan_x_percent, pan_y_percent, scale)
}

/// 给定可见尺寸求窗口：中心由平移百分比在可平移余量里插值
fn window_at(
    source: (u32, u32),
    size: (f64, f64),
    pan_x_percent: i16,
    pan_y_percent: i16,
    scale: f64,
) -> Window {
    let src_w = f64::from(source.0.max(1));
    let src_h = f64::from(source.1.max(1));
    let (width, height) = size;
    let max_dx = (src_w - width).max(0.0);
    let max_dy = (src_h - height).max(0.0);
    let center_x = src_w / 2.0 + f64::from(pan_x_percent.clamp(-100, 100)) / 100.0 * max_dx / 2.0;
    let center_y = src_h / 2.0 + f64::from(pan_y_percent.clamp(-100, 100)) / 100.0 * max_dy / 2.0;
    Window {
        left: (center_x - width / 2.0).clamp(0.0, max_dx),
        top: (center_y - height / 2.0).clamp(0.0, max_dy),
        width,
        height,
        scale,
    }
}

/// 让源点 `anchor` 落在输出的相对位置 `at` 所需的平移百分比
///
/// 缩放一步之后用它补平移，`zoom_percent` 传新值；该轴被源图尺寸钉死（没有
/// 余量）时平移归零
pub fn pan_for_anchor(
    source: (u32, u32),
    viewport: (u32, u32),
    zoom_percent: u16,
    anchor: (f64, f64),
    at: (f64, f64),
) -> (i16, i16) {
    let window = preview_window(source, viewport, zoom_percent, 0, 0);
    let axis = |anchor: f64, at: f64, size: f64, src: f64| -> i16 {
        let src = src.max(1.0);
        let max_d = (src - size).max(0.0);
        if max_d <= 0.0 {
            return 0;
        }
        let left = (anchor - at * size).clamp(0.0, max_d);
        let center = left + size / 2.0;
        let percent = (center - src / 2.0) / (max_d / 2.0) * 100.0;
        percent.round().clamp(-100.0, 100.0) as i16
    };
    (
        axis(anchor.0, at.0, window.width, f64::from(source.0.max(1))),
        axis(anchor.1, at.1, window.height, f64::from(source.1.max(1))),
    )
}

/// 拖动一格折合的平移百分数：屏幕上图像位移与指针位移一致
///
/// 平移百分数的 −100..100 正好走完一整段可平移余量，所以一格（`cell_px`
/// 输出像素）折合 `200 * cell_px / (scale * 余量)`。没有余量的轴给 0，
/// `zoom_percent <= 100` 时两轴都动不了
pub fn pan_per_cell(window: &Window, source: (u32, u32), cell_px: (u16, u16)) -> (f64, f64) {
    let axis = |cell: u16, visible: f64, source: f64| -> f64 {
        let margin = (source - visible).max(0.0);
        if margin <= 0.0 || cell == 0 || window.scale <= 0.0 {
            return 0.0;
        }
        200.0 * f64::from(cell) / (window.scale * margin)
    };
    (
        axis(cell_px.0, window.width, f64::from(source.0.max(1))),
        axis(cell_px.1, window.height, f64::from(source.1.max(1))),
    )
}

/// Crop and scale a working copy for the preview panel. `zoom_percent` is
/// relative to the fit scale; pan percentages clamp to the crop bounds.
pub fn preview(
    surface: &ImageSurface,
    width_px: u32,
    height_px: u32,
    zoom_percent: u16,
    pan_x_percent: i16,
    pan_y_percent: i16,
) -> Result<ImageSurface, MediaError> {
    let window = preview_window(
        (surface.width, surface.height),
        (width_px, height_px),
        zoom_percent,
        pan_x_percent,
        pan_y_percent,
    );
    Ok(crop_and_scale(surface, (width_px, height_px), window))
}

/// 按窗口裁剪工作副本再缩放到输出盒；输出不超过视口
fn crop_and_scale(surface: &ImageSurface, viewport: (u32, u32), window: Window) -> ImageSurface {
    let viewport_w = viewport.0.max(1);
    let viewport_h = viewport.1.max(1);
    let buffer_w = (window.width as u32).max(1);
    let buffer_h = (window.height as u32).max(1);
    let left = window.left as u32;
    let top = window.top as u32;
    let view = SurfaceView(surface);
    let crop =
        image::ImageBuffer::from_fn(buffer_w, buffer_h, |x, y| view.get_pixel(left + x, top + y));
    let output_w = (window.width * window.scale)
        .round()
        .clamp(1.0, f64::from(viewport_w)) as u32;
    let output_h = (window.height * window.scale)
        .round()
        .clamp(1.0, f64::from(viewport_h)) as u32;
    surface_from_rgba(image::imageops::resize(
        &crop,
        output_w,
        output_h,
        FilterType::Triangle,
    ))
}

/// One half-block cell: foreground `▀` uses the top pixel, background the
/// bottom pixel. Alpha is composited over the terminal background first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HalfblockCell {
    pub top: [u8; 3],
    pub bottom: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HalfblockRow {
    pub cells: Vec<HalfblockCell>,
}

pub fn halfblocks(surface: &ImageSurface, background: [u8; 3]) -> Vec<HalfblockRow> {
    let width = surface.width as usize;
    let height = surface.height as usize;
    let mut rows = Vec::with_capacity(height.div_ceil(2));
    for y in 0..height.div_ceil(2) {
        let mut cells = Vec::with_capacity(width);
        for x in 0..width {
            let top = composite(surface, x, y * 2, background);
            let bottom = if y * 2 + 1 < height {
                composite(surface, x, y * 2 + 1, background)
            } else {
                background
            };
            cells.push(HalfblockCell { top, bottom });
        }
        rows.push(HalfblockRow { cells });
    }
    rows
}

fn composite(surface: &ImageSurface, x: usize, y: usize, background: [u8; 3]) -> [u8; 3] {
    let index = (y * surface.width as usize + x) * 4;
    let pixel = &surface.rgba[index..index + 4];
    let alpha = u16::from(pixel[3]);
    let blend = |channel: u8, bg: u8| -> u8 {
        let mixed = (u16::from(channel) * alpha + u16::from(bg) * (255 - alpha)) / 255;
        u8::try_from(mixed).unwrap_or(u8::MAX)
    };
    [
        blend(pixel[0], background[0]),
        blend(pixel[1], background[1]),
        blend(pixel[2], background[2]),
    ]
}

fn fit(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> (u32, u32) {
    let scale = (f64::from(dst_w) / f64::from(src_w.max(1)))
        .min(f64::from(dst_h) / f64::from(src_h.max(1)));
    let width = (f64::from(src_w) * scale).round().max(1.0) as u32;
    let height = (f64::from(src_h) * scale).round().max(1.0) as u32;
    (width.min(dst_w), height.min(dst_h))
}

fn resize_surface(surface: &ImageSurface, width: u32, height: u32) -> ImageSurface {
    let resized =
        image::imageops::resize(&SurfaceView(surface), width, height, FilterType::Triangle);
    surface_from_rgba(resized)
}

/// Downscale a surface to fit the box; smaller surfaces are returned untouched.
/// Engine output (math, Mermaid) uses this to stay inside its cell budget
/// without blurring small artwork up.
pub fn fit_within(surface: &ImageSurface, max_width: u32, max_height: u32) -> ImageSurface {
    let max_width = max_width.max(1);
    let max_height = max_height.max(1);
    if surface.width <= max_width && surface.height <= max_height {
        return surface.clone();
    }
    let scale = (f64::from(max_width) / f64::from(surface.width))
        .min(f64::from(max_height) / f64::from(surface.height))
        .min(1.0);
    let width = (f64::from(surface.width) * scale).round().max(1.0) as u32;
    let height = (f64::from(surface.height) * scale).round().max(1.0) as u32;
    resize_surface(surface, width.min(max_width), height.min(max_height))
}

/// 按适配方式把工作副本缩放/裁剪到目标像素盒；缩放与平移复用预览语义
///
/// `Contain` 保证整图可见，`Cover` 填满盒子并裁掉溢出部分，`Fill` 直接拉伸
pub fn fit_transform(
    surface: &ImageSurface,
    width_px: u32,
    height_px: u32,
    fit: ImageFit,
    transform: ImageTransform,
) -> ImageSurface {
    let viewport = (width_px.max(1), height_px.max(1));
    if fit == ImageFit::Fill {
        return resize_surface(surface, viewport.0, viewport.1);
    }
    let src = (surface.width.max(1), surface.height.max(1));
    let src_w = f64::from(src.0);
    let src_h = f64::from(src.1);
    let base = if fit == ImageFit::Contain {
        (f64::from(viewport.0) / src_w).min(f64::from(viewport.1) / src_h)
    } else {
        (f64::from(viewport.0) / src_w).max(f64::from(viewport.1) / src_h)
    };
    let zoom = f64::from(transform.zoom_percent.max(1)) / 100.0;
    let scale = base * zoom;
    if zoom < 1.0 {
        let whole = Window {
            left: 0.0,
            top: 0.0,
            width: src_w,
            height: src_h,
            scale,
        };
        return crop_and_scale(surface, viewport, whole);
    }

    let width = (f64::from(viewport.0) / scale).min(src_w).max(1.0);
    let height = (f64::from(viewport.1) / scale).min(src_h).max(1.0);
    let window = window_at(
        src,
        (width, height),
        transform.pan_x_percent,
        transform.pan_y_percent,
        scale,
    );
    crop_and_scale(surface, viewport, window)
}

/// 固定色着色：保留 alpha，替换所有非透明像素的 RGB
pub fn tint_surface(surface: &ImageSurface, color: [u8; 3]) -> ImageSurface {
    let mut tinted = surface.clone();
    let (pixels, _) = tinted.rgba.as_chunks_mut::<4>();
    for pixel in pixels {
        if pixel[3] != 0 {
            pixel[..3].copy_from_slice(&color);
        }
    }
    tinted
}

/// 把可见内容（非透明像素的包围盒）在画布内居中，画布尺寸不变
///
/// 人物头像常把人画在画布偏下的位置，格盒中线不等于可见内容的中线：按格对齐
/// 之前先用它把墨迹摆正，免得排版算得对、看上去还是偏
pub fn center_ink(surface: &ImageSurface) -> ImageSurface {
    let margin = ink_margin(surface);
    // 两侧余量摊平：墨迹往余量多的那侧挪一半差
    let shift_x = i64::from((margin.left + margin.right) / 2) - i64::from(margin.left);
    let shift_y = i64::from((margin.top + margin.bottom) / 2) - i64::from(margin.top);
    if shift_x == 0 && shift_y == 0 {
        return surface.clone();
    }
    translate(surface, shift_x, shift_y)
}

/// 整像素平移，移出的部分留透明；画布尺寸不变
fn translate(surface: &ImageSurface, shift_x: i64, shift_y: i64) -> ImageSurface {
    let width = i64::from(surface.width);
    let height = i64::from(surface.height);
    let expected = (surface.width as usize)
        .saturating_mul(surface.height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || surface.rgba.len() != expected {
        return surface.clone();
    }
    let mut moved = ImageSurface {
        width: surface.width,
        height: surface.height,
        rgba: vec![0; expected],
    };
    let x0 = 0.max(shift_x);
    let x1 = width.min(width + shift_x);
    let y0 = 0.max(shift_y);
    let y1 = height.min(height + shift_y);
    if x1 <= x0 || y1 <= y0 {
        return moved;
    }
    let stride = (surface.width as usize) * 4;
    let span = (x1 - x0) as usize * 4;
    for y in y0..y1 {
        let source_y = (y - shift_y) as usize;
        let target_y = y as usize;
        let source_x = (x0 - shift_x) as usize;
        let target_x = x0 as usize;
        let source = source_y * stride + source_x * 4;
        let target = target_y * stride + target_x * 4;
        moved.rgba[target..target + span].copy_from_slice(&surface.rgba[source..source + span]);
    }
    moved
}

/// 把 SVG 栅格化到目标盒内。内置图标用它处理不在阶梯上的尺寸
pub fn rasterize_svg(
    svg: &[u8],
    width_px: u32,
    height_px: u32,
) -> Result<ImageSurface, MediaError> {
    let text = std::str::from_utf8(svg).map_err(|error| {
        MediaError::new(MediaErrorKind::Decode, error_code::ASSET_RASTER)
            .with_detail(error.to_string())
    })?;
    let tree = Tree::from_str(text, &Options::default()).map_err(|error| {
        MediaError::new(MediaErrorKind::Decode, error_code::ASSET_RASTER)
            .with_detail(error.to_string())
    })?;
    let size = tree.size();
    let (source_w, source_h) = (size.width(), size.height());
    if !source_w.is_finite() || !source_h.is_finite() || source_w <= 0.0 || source_h <= 0.0 {
        return Err(
            MediaError::new(MediaErrorKind::Decode, error_code::ASSET_RASTER)
                .with_detail("invalid SVG size"),
        );
    }
    let scale = (f64::from(width_px.max(1)) / f64::from(source_w))
        .min(f64::from(height_px.max(1)) / f64::from(source_h));
    let output_w = (f64::from(source_w) * scale).round().max(1.0) as u32;
    let output_h = (f64::from(source_h) * scale).round().max(1.0) as u32;
    let mut pixmap = Pixmap::new(output_w, output_h).ok_or_else(|| {
        MediaError::new(MediaErrorKind::TooLarge, error_code::ASSET_RASTER)
            .with_detail(format!("{output_w}x{output_h}"))
    })?;
    resvg::render(
        &tree,
        Transform::from_scale(scale as f32, scale as f32),
        &mut pixmap.as_mut(),
    );
    let mut rgba = pixmap.take();
    demultiply_alpha(&mut rgba);
    Ok(ImageSurface {
        width: output_w,
        height: output_h,
        rgba,
    })
}

/// tiny-skia 输出预乘 RGBA；终端编码器与着色按直通 alpha 处理
pub(crate) fn demultiply_alpha(rgba: &mut [u8]) {
    let (pixels, _) = rgba.as_chunks_mut::<4>();
    for pixel in pixels {
        let alpha = u16::from(pixel[3]);
        if alpha == 0 {
            pixel[0] = 0;
            pixel[1] = 0;
            pixel[2] = 0;
        } else if alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha) as u8;
            }
        }
    }
}

/// 直接借用工作副本的像素，避免每次裁剪/缩放都复制整张 RGBA
struct SurfaceView<'a>(&'a ImageSurface);

impl GenericImageView for SurfaceView<'_> {
    type Pixel = image::Rgba<u8>;

    fn dimensions(&self) -> (u32, u32) {
        (self.0.width, self.0.height)
    }

    fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
        let index = (y as usize * self.0.width as usize + x as usize) * 4;
        let pixel = &self.0.rgba[index..index + 4];
        image::Rgba([pixel[0], pixel[1], pixel[2], pixel[3]])
    }
}

/// `image` 的 RGBA 缓冲转成表面；这是媒体层对像素来源的唯一适配点
pub fn surface_from_rgba(image: image::RgbaImage) -> ImageSurface {
    let (width, height) = image.dimensions();
    ImageSurface {
        width,
        height,
        rgba: image.into_raw(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(width: u32, height: u32, color: [u8; 4]) -> ImageSurface {
        let mut rgba = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            rgba.extend_from_slice(&color);
        }
        ImageSurface {
            width,
            height,
            rgba,
        }
    }

    #[test]
    fn thumbnail_keeps_aspect_and_cell_budget() {
        let surface = solid(640, 480, [10, 20, 30, 255]);
        let thumb = thumbnail(&surface, 40, 24).unwrap();
        assert!(thumb.width <= 40);
        assert!(thumb.height <= 24);
        assert_eq!(thumb.width, 32);
        assert_eq!(thumb.height, 24);
    }

    #[test]
    fn preview_at_fit_keeps_the_whole_image() {
        let surface = solid(640, 480, [10, 20, 30, 255]);
        let previewed = preview(&surface, 40, 24, 100, 0, 0).unwrap();
        assert_eq!((previewed.width, previewed.height), (32, 24));
    }

    #[test]
    fn preview_zoom_crops_without_leaving_the_image() {
        let surface = solid(640, 480, [10, 20, 30, 255]);
        let previewed = preview(&surface, 40, 24, 800, 100, 100).unwrap();
        assert_eq!((previewed.width, previewed.height), (40, 24));
    }

    #[test]
    fn below_fit_the_whole_image_shows() {
        let window = preview_window((640, 480), (320, 192), 50, 100, 100);
        assert_eq!(
            (window.left, window.top, window.width, window.height),
            (0.0, 0.0, 640.0, 480.0)
        );
    }

    #[test]
    fn anchored_zoom_keeps_the_source_point_in_place() {
        let source = (640, 480);
        let viewport = (320, 192);
        let point = (160.0, 40.0);
        let before = preview_window(source, viewport, 100, 0, 0);
        let at = (
            (point.0 - before.left) / before.width,
            (point.1 - before.top) / before.height,
        );
        let (pan_x, pan_y) = pan_for_anchor(source, viewport, 200, point, at);
        let after = preview_window(source, viewport, 200, pan_x, pan_y);
        let moved = after.source_at(at.0, at.1);
        assert!(
            (moved.0 - point.0).abs() < 4.0 && (moved.1 - point.1).abs() < 4.0,
            "锚点漂了：{point:?} -> {moved:?}"
        );
    }

    #[test]
    fn anchored_pan_clamps_at_the_edges() {
        let (pan_x, pan_y) = pan_for_anchor((640, 480), (320, 192), 400, (0.0, 0.0), (0.0, 0.0));
        assert_eq!((pan_x, pan_y), (-100, -100), "贴左上角就顶到边界");
    }

    #[test]
    fn one_drag_cell_moves_one_cell_of_the_picture() {
        let source = (688, 384);
        let window = preview_window(source, (688, 384), 400, 0, 0);
        let (per_x, per_y) = pan_per_cell(&window, source, (8, 16));
        // 400% 时窗口 172×96，余量 516×288；一格折合 cell_px / scale 的源像素
        assert!((per_x * 516.0 / 200.0 - 2.0).abs() < 1e-9, "{per_x}");
        assert!((per_y * 288.0 / 200.0 - 4.0).abs() < 1e-9, "{per_y}");
    }

    #[test]
    fn dragging_without_a_margin_has_no_rate() {
        let source = (688, 384);
        let fit = preview_window(source, (688, 384), 100, 0, 0);
        assert_eq!(pan_per_cell(&fit, source, (8, 16)), (0.0, 0.0));
        // 纵轴被源图钉死：视口再高也没有可平移的余量
        let tall = preview_window(source, (688, 1024), 200, 0, 0);
        assert_eq!(pan_per_cell(&tall, source, (8, 16)).1, 0.0);
    }

    #[test]
    fn fit_within_scales_down_but_never_up() {
        let surface = solid(64, 32, [1, 2, 3, 255]);
        let fitted = fit_within(&surface, 32, 32);
        assert_eq!((fitted.width, fitted.height), (32, 16));
        let untouched = fit_within(&surface, 128, 128);
        assert_eq!((untouched.width, untouched.height), (64, 32));
    }

    #[test]
    fn ink_is_centered_within_the_canvas() {
        let mut surface = solid(6, 6, [0, 0, 0, 0]);
        // 2×2 墨迹贴在左上角，居中后应落在 (2, 2)
        for y in 0..2 {
            for x in 0..2 {
                let index = ((y * 6 + x) * 4) as usize;
                surface.rgba[index..index + 4].copy_from_slice(&[1, 2, 3, 255]);
            }
        }
        let centered = center_ink(&surface);
        assert_eq!((centered.width, centered.height), (6, 6));
        let index = ((2 * 6 + 2) * 4) as usize;
        assert_eq!(&centered.rgba[index..index + 4], &[1, 2, 3, 255]);
        assert_eq!(centered.rgba[3], 0, "左上角应空出来");
    }

    #[test]
    fn a_blank_canvas_has_nothing_to_center() {
        let surface = solid(4, 4, [0, 0, 0, 0]);
        assert_eq!(center_ink(&surface), surface);
    }

    #[test]
    fn halfblocks_composite_alpha_over_the_background() {
        let mut surface = solid(1, 2, [255, 0, 0, 255]);
        surface.rgba[4..8].copy_from_slice(&[0, 0, 0, 0]);
        let rows = halfblocks(&surface, [255, 255, 255]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].cells[0].top, [255, 0, 0]);
        assert_eq!(rows[0].cells[0].bottom, [255, 255, 255]);
    }

    #[test]
    fn halfblocks_leave_an_odd_last_row_half_empty() {
        let surface = solid(1, 3, [255, 0, 0, 255]);
        let rows = halfblocks(&surface, [0, 0, 0]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].cells[0].top, [255, 0, 0]);
        assert_eq!(
            rows[1].cells[0].bottom,
            [0, 0, 0],
            "缺配对的下半行时留背景，不复制上一行"
        );
    }

    #[test]
    fn decodes_png_into_a_bounded_copy() {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        let decoded = decode_working_copy(&bytes).unwrap();
        assert_eq!((decoded.width, decoded.height), (2, 2));
        assert_eq!(&decoded.rgba[..4], &[1, 2, 3, 255]);
    }
}
