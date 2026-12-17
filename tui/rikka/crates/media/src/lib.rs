//! Media contract: math, Mermaid, host SVG and images all produce the same `Artwork`.
//!
//! Engines live behind this boundary; callers never depend on a specific
//! renderer. Threads, caches and blob transfer belong to `app`, not here.

use std::sync::Arc;

use tui_core::ImageSurface;
use tui_model::{BlobRef, SessionId};
use unicode_width::UnicodeWidthStr;

pub mod asset;
pub mod image;
pub mod math;
pub mod mermaid;
pub mod picture;
mod raster;
pub mod svg;

pub use math::{MATH_RASTER_MAX_ROWS, MATH_TEXT_MAX_LINES};
pub use mermaid::MERMAID_RASTER_MAX_ROWS;
pub use svg::SVG_MAX_ROWS;
pub use tui_model::BLOB_CHUNK_BYTES;

pub const MAX_IMAGE_PIXELS: u64 = 4096 * 4096;
pub const MAX_IMAGE_EDGE: u32 = 8192;
pub const MAX_IMAGE_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const IMAGE_WORK_MAX_EDGE: u32 = 2048;
pub const THUMBNAIL_COLUMNS: u16 = 40;
pub const THUMBNAIL_ROWS: u16 = 12;
pub const PREVIEW_COLUMNS: u16 = 160;
pub const PREVIEW_ROWS: u16 = 48;

/// Stable identity of one rendered media block within a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MediaKey(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImagePurpose {
    Thumbnail,
    Preview {
        zoom_percent: u16,
        pan_x_percent: i16,
        pan_y_percent: i16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaKind {
    /// Inline formula; the worker returns a single linearized text line.
    InlineMath,
    /// Block formula; `raster` is chosen by the UI from the terminal protocol.
    BlockMath {
        raster: bool,
    },
    Mermaid {
        raster: bool,
    },
    /// 宿主交来的 SVG；只有栅格一条路，非图形终端由半块绘制降级
    Svg,
    Image {
        purpose: ImagePurpose,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaSource {
    Text(Arc<str>),
    Blob(BlobRef),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaTheme {
    pub foreground: [u8; 3],
    pub background: [u8; 3],
}

impl MediaTheme {
    pub const LIGHT: Self = Self {
        foreground: [0x2b, 0x2b, 0x2b],
        background: [0xf7, 0xf7, 0xf7],
    };
}

impl Default for MediaTheme {
    fn default() -> Self {
        Self::LIGHT
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaRequest {
    pub key: MediaKey,
    pub session: SessionId,
    pub kind: MediaKind,
    pub source: MediaSource,
    /// Target cell width.
    pub width: u16,
    /// Target cell height.
    pub height: u16,
    /// Pixels per terminal cell for this target path.
    pub cell_px: (u16, u16),
    pub theme: MediaTheme,
}

impl MediaRequest {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        key: MediaKey,
        session: SessionId,
        kind: MediaKind,
        source: MediaSource,
        width: u16,
        height: u16,
        cell_px: (u16, u16),
        theme: MediaTheme,
    ) -> Self {
        Self {
            key,
            session,
            kind,
            source,
            width,
            height,
            cell_px,
            theme,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaStyle {
    pub bold: bool,
    pub dim: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledLine {
    pub text: String,
    pub style: MediaStyle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Artwork {
    Lines(Vec<StyledLine>),
    Raster(Arc<ImageSurface>),
    /// 图片成品：像素、可选预编码载荷与质量档
    Image(Arc<crate::image::ResolvedImage>),
}

impl Artwork {
    pub fn max_line_width(&self) -> usize {
        match self {
            Self::Lines(lines) => lines
                .iter()
                .map(|line| UnicodeWidthStr::width(line.text.as_str()))
                .max()
                .unwrap_or(0),
            Self::Raster(image) => usize::try_from(image.width).unwrap_or(usize::MAX),
            Self::Image(image) => usize::try_from(image.surface.width).unwrap_or(usize::MAX),
        }
    }

    pub fn byte_len(&self) -> usize {
        match self {
            Self::Lines(lines) => lines
                .iter()
                .map(|line| line.text.len() + std::mem::size_of::<StyledLine>())
                .sum(),
            Self::Raster(image) => image.byte_len(),
            Self::Image(image) => image.byte_len(),
        }
    }

    /// 占格：图片/栅格按像素与格像素换算，文本按行数
    pub fn cells(&self, cell_px: (u16, u16)) -> (u16, u16) {
        match self {
            Self::Lines(lines) => (0, u16::try_from(lines.len()).unwrap_or(u16::MAX)),
            Self::Raster(image) => (
                cells_for(image.width, cell_px.0),
                cells_for(image.height, cell_px.1),
            ),
            Self::Image(image) => (
                cells_for(image.surface.width, cell_px.0),
                cells_for(image.surface.height, cell_px.1),
            ),
        }
    }
}

fn cells_for(pixels: u32, cell: u16) -> u16 {
    u16::try_from(pixels.div_ceil(u32::from(cell.max(1))).max(1)).unwrap_or(u16::MAX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaErrorKind {
    Unsupported,
    Parse,
    Decode,
    TooLarge,
    Budget,
    Font,
    Blob,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaError {
    pub kind: MediaErrorKind,
    /// 前端自有文案的稳定 code；UI 按 `media.error.{code}` 查表
    pub code: &'static str,
    /// 解析器、解码器等外部细节；参与文案时填入 `{detail}`
    pub detail: String,
}

impl MediaError {
    pub fn new(kind: MediaErrorKind, code: &'static str) -> Self {
        Self {
            kind,
            code,
            detail: String::new(),
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = detail.into();
        self
    }
}

/// 媒体错误 code 表；新增 code 必须同步两份 locale（ui 侧测试遍历 `ALL`）
pub mod error_code {
    pub const QUEUE_FULL: &str = "queue_full";
    pub const MATH_NEEDS_TEXT: &str = "math_needs_text";
    pub const DIAGRAM_NEEDS_TEXT: &str = "diagram_needs_text";
    pub const IMAGE_NEEDS_BLOB: &str = "image_needs_blob";
    pub const TEXT_SOURCE_UNSUPPORTED: &str = "text_source_unsupported";
    pub const UNSUPPORTED_IMAGE_FORMAT: &str = "unsupported_image_format";
    pub const IMAGE_READ: &str = "image_read";
    pub const IMAGE_BYTES_MISSING: &str = "image.bytes_missing";
    pub const IMAGE_FILE_READ: &str = "image.file_read";
    pub const IMAGE_FILE_TOO_LARGE: &str = "image.file_too_large";
    pub const ASSET_MISSING: &str = "asset.missing";
    pub const ASSET_RASTER: &str = "asset.raster";
    pub const MATH_EMPTY: &str = "math.empty";
    pub const MATH_SOURCE_TOO_LONG: &str = "math.source_too_long";
    pub const MATH_PARSE: &str = "math.parse";
    pub const MATH_EMPTY_CONTENT: &str = "math.empty_content";
    pub const MATH_TOO_MANY_NODES: &str = "math.too_many_nodes";
    pub const MATH_TOO_DEEP: &str = "math.too_deep";
    pub const MATH_OUTPUT_TOO_LONG: &str = "math.output_too_long";
    pub const MATH_UNSUPPORTED_OPERATOR: &str = "math.unsupported_operator";
    pub const MATH_MISSING_OPERATOR: &str = "math.missing_operator";
    pub const MATH_UNSUPPORTED_COMMAND: &str = "math.unsupported_command";
    pub const MATH_RASTER_FONT: &str = "math.raster_font";
    pub const MATH_DECODE: &str = "math.decode";
    pub const DIAGRAM_EMPTY: &str = "diagram.empty";
    pub const DIAGRAM_SOURCE_TOO_LONG: &str = "diagram.source_too_long";
    pub const DIAGRAM_EMPTY_CONTENT: &str = "diagram.empty_content";
    pub const DIAGRAM_UNSUPPORTED_TYPE: &str = "diagram.unsupported_type";
    pub const DIAGRAM_PARSE: &str = "diagram.parse";
    pub const DIAGRAM_TOO_WIDE: &str = "diagram.too_wide";
    pub const DIAGRAM_RASTER: &str = "diagram.raster";
    pub const DIAGRAM_INVALID_SIZE: &str = "diagram.invalid_size";
    pub const DIAGRAM_CANVAS_ALLOC: &str = "diagram.canvas_alloc";
    pub const DIAGRAM_DECODE: &str = "diagram.decode";
    pub const PICTURE_UNSUPPORTED_FORMAT: &str = "picture.unsupported_format";
    pub const PICTURE_EMPTY: &str = "picture.empty";
    pub const PICTURE_EDGE_TOO_LARGE: &str = "picture.edge_too_large";
    pub const PICTURE_PIXEL_BUDGET: &str = "picture.pixel_budget";
    pub const PICTURE_DECODE: &str = "picture.decode";
    pub const SVG_NEEDS_TEXT: &str = "svg_needs_text";
    pub const SVG_EMPTY: &str = "svg.empty";
    pub const SVG_SOURCE_TOO_LONG: &str = "svg.source_too_long";
    pub const SVG_REJECTED: &str = "svg.rejected";
    pub const SVG_PARSE: &str = "svg.parse";
    pub const SVG_INVALID_SIZE: &str = "svg.invalid_size";
    pub const SVG_CANVAS_ALLOC: &str = "svg.canvas_alloc";

    pub const ALL: &[&str] = &[
        QUEUE_FULL,
        MATH_NEEDS_TEXT,
        DIAGRAM_NEEDS_TEXT,
        IMAGE_NEEDS_BLOB,
        TEXT_SOURCE_UNSUPPORTED,
        UNSUPPORTED_IMAGE_FORMAT,
        IMAGE_READ,
        IMAGE_BYTES_MISSING,
        IMAGE_FILE_READ,
        IMAGE_FILE_TOO_LARGE,
        ASSET_MISSING,
        ASSET_RASTER,
        MATH_EMPTY,
        MATH_SOURCE_TOO_LONG,
        MATH_PARSE,
        MATH_EMPTY_CONTENT,
        MATH_TOO_MANY_NODES,
        MATH_TOO_DEEP,
        MATH_OUTPUT_TOO_LONG,
        MATH_UNSUPPORTED_OPERATOR,
        MATH_MISSING_OPERATOR,
        MATH_UNSUPPORTED_COMMAND,
        MATH_RASTER_FONT,
        MATH_DECODE,
        DIAGRAM_EMPTY,
        DIAGRAM_SOURCE_TOO_LONG,
        DIAGRAM_EMPTY_CONTENT,
        DIAGRAM_UNSUPPORTED_TYPE,
        DIAGRAM_PARSE,
        DIAGRAM_TOO_WIDE,
        DIAGRAM_RASTER,
        DIAGRAM_INVALID_SIZE,
        DIAGRAM_CANVAS_ALLOC,
        DIAGRAM_DECODE,
        PICTURE_UNSUPPORTED_FORMAT,
        PICTURE_EMPTY,
        PICTURE_EDGE_TOO_LARGE,
        PICTURE_PIXEL_BUDGET,
        PICTURE_DECODE,
        SVG_NEEDS_TEXT,
        SVG_EMPTY,
        SVG_SOURCE_TOO_LONG,
        SVG_REJECTED,
        SVG_PARSE,
        SVG_INVALID_SIZE,
        SVG_CANVAS_ALLOC,
    ];
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_core::TERMINAL_ENCODE_BYTES;

    #[test]
    fn line_artwork_reports_its_widest_line() {
        let artwork = Artwork::Lines(vec![
            StyledLine {
                text: "abc".to_owned(),
                style: MediaStyle::default(),
            },
            StyledLine {
                text: "abcdef".to_owned(),
                style: MediaStyle::default(),
            },
        ]);
        assert_eq!(artwork.max_line_width(), 6);
    }

    #[test]
    fn raster_artwork_reports_its_width() {
        let artwork = Artwork::Raster(Arc::new(ImageSurface {
            width: 12,
            height: 4,
            rgba: vec![0; 12 * 4 * 4],
        }));
        assert_eq!(artwork.max_line_width(), 12);
        assert_eq!(artwork.byte_len(), 12 * 4 * 4);
    }

    #[test]
    fn artwork_cells_round_up_pixels_and_count_text_lines() {
        let raster = Artwork::Raster(Arc::new(ImageSurface {
            width: 17,
            height: 33,
            rgba: vec![0; 17 * 33 * 4],
        }));
        assert_eq!(raster.cells((8, 16)), (3, 3));
        let lines = Artwork::Lines(vec![
            StyledLine {
                text: "a".to_owned(),
                style: MediaStyle::default(),
            },
            StyledLine {
                text: "b".to_owned(),
                style: MediaStyle::default(),
            },
        ]);
        assert_eq!(lines.cells((8, 16)), (0, 2));
    }

    #[test]
    fn decode_and_encode_budgets_stay_under_a_cap() {
        // 解码源图归 tui-cache，终端编码归 core；两层是本链路最重的常驻内存
        let decode = tui_cache::limits::bytes(tui_cache::Class::Source);
        assert!(decode + TERMINAL_ENCODE_BYTES as u64 <= 96 * 1024 * 1024);
        assert_eq!(MAX_IMAGE_PIXELS, 4096_u64 * 4096);
        assert_eq!(BLOB_CHUNK_BYTES, 256 * 1024);
    }

    #[test]
    fn blob_source_keeps_display_name() {
        let source = MediaSource::Blob(BlobRef {
            id: "blob-1".to_owned(),
            mime: "image/png".to_owned(),
            size: 4,
            sha256: "0".repeat(64),
            name: None,
        });
        let MediaSource::Blob(blob) = source else {
            panic!("expected blob source");
        };
        assert_eq!(blob.display_name(), "blob-1");
    }

    #[test]
    fn errors_keep_their_kind_and_detail() {
        let error = MediaError::new(MediaErrorKind::TooLarge, error_code::PICTURE_PIXEL_BUDGET)
            .with_detail("too big");
        assert_eq!(error.kind, MediaErrorKind::TooLarge);
        assert_eq!(error.code, error_code::PICTURE_PIXEL_BUDGET);
        assert_eq!(error.detail, "too big");
    }
}
