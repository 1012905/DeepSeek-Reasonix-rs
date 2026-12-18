//! 媒体文案、媒体模式与格数换算

use tui_media::MediaError;
use tui_render::ImageEncodeError;

use crate::i18n::{Lang, current, fill, t, t_in_opt};

/// 正文缩略图与预览的几何：格盒上限与预览占内容区的比例
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageGeometry {
    /// 正文缩略图格盒上限（列, 行）
    pub thumbnail: (u16, u16),
    /// 预览占内容区的百分比（宽, 高）
    pub preview_ratio: (u16, u16),
    /// 预览格盒硬上限，含边框
    pub preview_max: (u16, u16),
}

impl Default for ImageGeometry {
    fn default() -> Self {
        Self {
            thumbnail: (tui_media::THUMBNAIL_COLUMNS, tui_media::THUMBNAIL_ROWS),
            preview_ratio: (90, 85),
            preview_max: (tui_media::PREVIEW_COLUMNS, tui_media::PREVIEW_ROWS),
        }
    }
}

/// 终端编码状态：图形协议下，编码完成前画加载文案，失败画原因
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeState {
    Pending,
    Ready,
    Failed(ImageEncodeError),
}

/// 编码失败按变体查文案，不解析内部字符串
pub fn encode_error_text(error: &ImageEncodeError) -> String {
    match error {
        ImageEncodeError::TooLarge { bytes, limit } => fill(
            t("media.encode.too_large"),
            &[("bytes", &bytes.to_string()), ("limit", &limit.to_string())],
        ),
        ImageEncodeError::Encoder(detail) => fill(t("media.encode.failed"), &[("detail", detail)]),
    }
}

/// 媒体错误在渲染时按 code 查表；code 缺失时退回外部细节，不把内部 code 上屏
pub fn error_text(error: &MediaError) -> String {
    error_text_in(current(), error)
}

pub fn error_text_in(language: Lang, error: &MediaError) -> String {
    let key = format!("media.error.{}", error.code);
    match t_in_opt(language, &key) {
        Some(template) => fill(template, &[("detail", &error.detail)]),
        None if error.detail.is_empty() => error.code.to_owned(),
        None => error.detail.clone(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaMode {
    /// Math prefers rasters, Mermaid prefers text; both fall back to text.
    #[default]
    Auto,
    Text,
    Graphics,
}

impl MediaMode {
    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::Text,
            Self::Text => Self::Graphics,
            Self::Graphics => Self::Auto,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Auto => Self::Graphics,
            Self::Text => Self::Auto,
            Self::Graphics => Self::Text,
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Auto => "media.mode.auto",
            Self::Text => "media.mode.text",
            Self::Graphics => "media.mode.graphics",
        }
    }

    /// Resolve a block's path: `raster_first` is the Auto preference.
    pub const fn resolve(self, raster_first: bool, graphics: bool) -> bool {
        match self {
            Self::Text => false,
            Self::Graphics => graphics,
            Self::Auto => raster_first && graphics,
        }
    }
}
