//! 图片载荷：像素、放置、编码预算与协议档
//!
//! 这一层只描述“图往哪放、多大、按哪档预算编码”，不解码也不编码

use std::sync::Arc;

use crate::geometry::Rect;

/// 终端图片编码缓存的总字节上限（编码载荷与保留像素一起计）
pub const TERMINAL_ENCODE_BYTES: usize = 32 * 1024 * 1024;

/// 一张 RGBA 像素表面；媒体层生产，终端层消费
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSurface {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl ImageSurface {
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// 可见内容（非透明像素包围盒）到画布四边的空白，像素
///
/// 图里常带一圈透明边衬，格盒因此不等于肉眼看到的宽度：品牌区按它把墨迹
/// 而不是格盒摆上中线，并排对象之间的间距也从墨迹边缘量起
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InkMargin {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

/// 量出非透明像素包围盒到四边的空白；全透明画布或缓冲长度不符时给零
pub fn ink_margin(surface: &ImageSurface) -> InkMargin {
    let width = usize::try_from(surface.width).unwrap_or(0);
    let height = usize::try_from(surface.height).unwrap_or(0);
    let expected = width.saturating_mul(height).saturating_mul(4);
    if width == 0 || height == 0 || surface.rgba.len() != expected {
        return InkMargin::default();
    }
    let (pixels, _) = surface.rgba.as_chunks::<4>();
    let mut left = width;
    let mut right = 0;
    let mut top = height;
    let mut bottom = 0;
    for y in 0..height {
        let row = &pixels[y * width..][..width];
        let (Some(first), Some(last)) = (
            row.iter().position(|pixel| pixel[3] != 0),
            row.iter().rposition(|pixel| pixel[3] != 0),
        ) else {
            continue;
        };
        left = left.min(first);
        right = right.max(last);
        top = top.min(y);
        bottom = y;
    }
    if left == width {
        return InkMargin::default();
    }
    InkMargin {
        left: u32::try_from(left).unwrap_or(u32::MAX),
        top: u32::try_from(top).unwrap_or(u32::MAX),
        right: u32::try_from(width - 1 - right).unwrap_or(u32::MAX),
        bottom: u32::try_from(height - 1 - bottom).unwrap_or(u32::MAX),
    }
}

/// 质量档：决定终端编码的色板与抖动，解析层只把它带进缓存键
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageQuality {
    /// 线稿/图标，少色、无抖动
    Icon,
    /// 照片，256 色阶梯，误差扩散
    Photo,
    /// 已经只有前景/背景两色，编码时直接走两色调色板
    Mono,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageProtocol {
    #[default]
    Halfblocks,
    None,
    Sixel,
}

impl ImageProtocol {
    pub const fn is_graphics(self) -> bool {
        matches!(self, Self::Sixel)
    }

    pub const fn cell_px(self) -> (u16, u16) {
        if self.is_graphics() { (8, 16) } else { (1, 2) }
    }
}

/// 图片来源对应的编码预算档
///
/// 与 `ImageQuality` 正交：class 只决定用哪一档字节上限与缩放下限，
/// 色板与抖动仍由 quality 决定
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImageClass {
    Photo,
    Mermaid,
    Math,
}

/// 单档编码上限
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncodeLimits {
    /// 单张图编码后的字节上限
    pub payload_limit: usize,
    /// 降采样下限（百分比，相对原始目标像素）
    pub min_scale_percent: u16,
}

/// 编码策略：帧预算全局共享，三档各自有单图上限
///
/// 由 app 从配置构造，UI 与终端层只消费
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageEncodePolicy {
    /// 一帧内新发射的载荷总量上限；放不下的图留到下一帧
    pub frame_budget: usize,
    pub photo: EncodeLimits,
    pub mermaid: EncodeLimits,
    pub math: EncodeLimits,
}

impl ImageEncodePolicy {
    pub const DEFAULT: Self = Self {
        frame_budget: 2 * 1024 * 1024,
        photo: EncodeLimits {
            payload_limit: 1024 * 1024,
            min_scale_percent: 50,
        },
        mermaid: EncodeLimits {
            payload_limit: 512 * 1024,
            min_scale_percent: 75,
        },
        math: EncodeLimits {
            payload_limit: 512 * 1024,
            min_scale_percent: 75,
        },
    };

    pub const fn limits(&self, class: ImageClass) -> EncodeLimits {
        match class {
            ImageClass::Photo => self.photo,
            ImageClass::Mermaid => self.mermaid,
            ImageClass::Math => self.math,
        }
    }
}

impl Default for ImageEncodePolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// 编码失败的原因；UI 按变体查文案，不解析字符串
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageEncodeError {
    /// 降采样与色板都试过，仍然超过单图上限
    TooLarge { bytes: usize, limit: usize },
    /// 编码器本身报错
    Encoder(String),
}

/// 屏幕格坐标的矩形；允许负起点表示被滚动视口裁到画布外的部分
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellRect {
    pub x: i32,
    pub y: i32,
    pub width: u16,
    pub height: u16,
}

impl CellRect {
    pub const fn new(x: i32, y: i32, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// 与画布求交，得到可发射的非负屏幕矩形
    pub fn clamp(self, bounds: Rect) -> Rect {
        let left = self.x.max(i32::from(bounds.x));
        let top = self.y.max(i32::from(bounds.y));
        let right = self.right().min(i32::from(bounds.right()));
        let bottom = self.bottom().min(i32::from(bounds.bottom()));
        if right <= left || bottom <= top {
            return Rect::new(0, 0, 0, 0);
        }
        Rect::new(
            u16::try_from(left).unwrap_or(u16::MAX),
            u16::try_from(top).unwrap_or(u16::MAX),
            u16::try_from(right - left).unwrap_or(u16::MAX),
            u16::try_from(bottom - top).unwrap_or(u16::MAX),
        )
    }
}

/// 载荷表面内的源像素矩形，左上角为原点
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    pub const fn full(surface: &ImageSurface) -> Self {
        Self {
            x: 0,
            y: 0,
            width: surface.width,
            height: surface.height,
        }
    }

    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// 是否覆盖整张载荷；终端据此判断能否跳过裁剪
    pub const fn covers(self, surface: &ImageSurface) -> bool {
        self.x == 0 && self.y == 0 && self.width == surface.width && self.height == surface.height
    }
}

/// 一份图片载荷：像素、可选预编码内容、质量档与预算档
///
/// `encoded` 由媒体层生成，终端层只在协议匹配且未裁剪时直接复用；绘制层
/// 不解释它的协议
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImagePayload {
    pub surface: Arc<ImageSurface>,
    pub encoded: Option<Arc<str>>,
    pub quality: ImageQuality,
    /// 来源预算档：终端据此选择单图上限与缩放下限
    pub class: ImageClass,
}

/// 一帧内的图片放置
///
/// `id` 是放置身份，`payload` 是像素身份：同一张图多处复用时共用 payload，
/// 但每个位置保留独立的 placement id。`rect`、`visible`、`source` 分别表达
/// 完整目标、实际可见格与要采样的源像素
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImagePlacement {
    pub id: String,
    pub payload: Option<String>,
    pub rect: CellRect,
    pub visible: Rect,
    pub source: PixelRect,
    pub z: u16,
}

impl ImagePlacement {
    /// 整张载荷都参与绘制；为假时终端需要裁剪或整张跳过
    pub fn is_fully_visible(&self, surface: &ImageSurface) -> bool {
        self.source.covers(surface)
    }
}
