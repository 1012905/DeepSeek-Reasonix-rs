//! 正文行：文本行由 `rikka_tui::row` 画，媒体行在这里
//!
//! 媒体行的绘制与 `tui-media` 的产物、终端编码状态绑定，所以不进组件层；
//! 文本侧的底色、缩进与命中仍只有 `rikka_tui::row::Row` 一份实现

use rikka_tui::row::Row as TextRow;
#[cfg(feature = "media")]
use tui_render::TextNode;
use tui_render::{Painter, Rect, Style, TextCache};

/// 消息竖条：用户消息常驻；模型侧一次请求一条，只在聚焦时出现
const BAR: &str = "▌";

#[cfg(feature = "media")]
use std::sync::Arc;
#[cfg(feature = "media")]
use tui_media::{Artwork, MediaKey, MediaRequest};
#[cfg(feature = "media")]
use tui_render::{ImageClass, ImagePayload, ImageProtocol, ImageQuality};

#[cfg(not(feature = "media"))]
use crate::placeholder::Placeholder;

#[cfg(feature = "media")]
use crate::i18n::t;
#[cfg(feature = "media")]
use crate::media::{self, EncodeState, MediaStore};

#[cfg(feature = "media")]
#[derive(Debug, Clone)]
pub enum MediaRowKind {
    Image,
    Math {
        source: Arc<str>,
    },
    Mermaid {
        source: Arc<str>,
    },
    /// 宿主能力的正文交给媒体层渲染；目前只有 SVG 一条，非图形终端走半块
    Host,
    /// 内置头像：只走图形路径；没有协议时整块改排信息，不进这里
    Portrait,
}

#[cfg(feature = "media")]
impl MediaRowKind {
    /// 来源对应的编码预算档
    pub const fn class(&self) -> ImageClass {
        match self {
            Self::Image | Self::Portrait => ImageClass::Photo,
            // 矢量图与图表同档：都不是照片，按 512 KiB / 75% 编
            Self::Mermaid { .. } | Self::Host => ImageClass::Mermaid,
            Self::Math { .. } => ImageClass::Math,
        }
    }

    /// Mermaid 栅格已经是两色；其余来源仍按照片/图标色板编码
    pub const fn quality(&self) -> ImageQuality {
        match self {
            Self::Mermaid { .. } => ImageQuality::Mono,
            Self::Image | Self::Host | Self::Math { .. } | Self::Portrait => ImageQuality::Photo,
        }
    }
}

/// 媒体行右侧的旁注：头像占左侧格盒，信息逐行排在它右边
#[cfg(feature = "media")]
#[derive(Debug, Clone)]
pub struct MediaSide {
    /// 旁注起始列，相对行矩形左边界
    pub inset: u16,
    pub lines: Vec<TextNode>,
}

/// 内置头像的成品：预编码载荷与它占的格数
///
/// 定义在常驻表那边：一张资产在一个格尺寸下只解一次，行复用同一份 `Arc`
#[cfg(feature = "media")]
pub use crate::media::PortraitArt;

#[cfg(feature = "media")]
#[derive(Debug, Clone)]
pub struct MediaRow {
    pub key: MediaKey,
    pub request: MediaRequest,
    /// 另一条路径的 key；只有数学/图表有两条路径，图片为 `None`
    pub alt_key: Option<MediaKey>,
    pub kind: MediaRowKind,
    pub height: u16,
    pub alt: String,
    pub theme: rikka_tui::Theme,
    pub protocol: ImageProtocol,
    pub hit: Option<String>,
    /// 右侧旁注；`None` 时这一行只有图
    pub side: Option<MediaSide>,
    /// 内置头像：常驻表里那一份，直接发预编码，不经媒体队列
    pub portrait: Option<Arc<PortraitArt>>,
}

#[cfg(feature = "media")]
impl MediaRow {
    fn paint(&self, rect: Rect, painter: &mut Painter<'_>, store: &MediaStore) {
        self.paint_side(rect, painter);
        // 内置头像自带预编码：不进队列，也不查缓存
        if let Some(art) = &self.portrait {
            self.paint_portrait(rect, painter, art);
            return;
        }
        // 图片与宿主 SVG 只有图形路径：协议没开就只报一句，不去画半块
        if matches!(self.kind, MediaRowKind::Image | MediaRowKind::Host)
            && self.protocol == ImageProtocol::None
        {
            self.paint_text(
                rect,
                painter,
                &format!("{} · {}", self.alt, t("chat.image_protocol_off")),
            );
            return;
        }
        // 图形协议下成品还要经过终端编码：未就绪画占位框，失败画原因
        if self.protocol.is_graphics() {
            match store.encode_state(self.key) {
                Some(EncodeState::Pending) => {
                    if let Some(snapshot) = store.snapshot(self.key)
                        && let Some(artwork) = snapshot.artwork.as_ref()
                    {
                        self.paint_placeholder(rect, painter, snapshot.cells);
                        // 文案打底，但仍要登记图像：终端要先看到目标才会开始编码
                        self.paint_artwork(rect, painter, artwork, snapshot.cells);
                    } else {
                        self.paint_placeholder(rect, painter, self.request_box());
                    }
                    return;
                }
                Some(EncodeState::Failed(error)) => {
                    self.paint_text(
                        rect,
                        painter,
                        &format!(
                            "{} · {}",
                            self.fallback_text(),
                            media::encode_error_text(&error)
                        ),
                    );
                    return;
                }
                _ => {}
            }
        }
        match store.snapshot(self.key) {
            Some(snapshot) if snapshot.artwork.is_some() => {
                let artwork = snapshot.artwork.expect("checked");
                self.paint_artwork(rect, painter, &artwork, snapshot.cells);
            }
            Some(snapshot) => {
                let reason = snapshot.error.map_or_else(
                    || t("chat.image_loading").to_owned(),
                    |error| media::error_text(&error),
                );
                self.paint_text(
                    rect,
                    painter,
                    &format!("{} · {reason}", self.fallback_text()),
                );
            }
            None => {
                if !store.is_pending(self.key) {
                    store.request(self.request.clone());
                }
                self.paint_placeholder(rect, painter, self.request_box());
            }
        }
    }

    /// 占位框的目标格盒：请求时的缩略图/预览盒，绘制时再按行矩形裁
    fn request_box(&self) -> (u16, u16) {
        (self.request.width, self.request.height)
    }

    /// 内置头像：预编码只在比例与格盒一致时直接复用，裁剪由终端处理
    fn paint_portrait(&self, rect: Rect, painter: &mut Painter<'_>, art: &PortraitArt) {
        if !self.protocol.is_graphics() {
            return;
        }
        let width = art.columns.min(rect.width);
        let height = art.rows.min(rect.height);
        if width == 0 || height == 0 {
            return;
        }
        let placement = format!("portrait:{}", self.key.0);
        painter.image_data(
            placement.clone(),
            placement,
            ImagePayload {
                surface: Arc::clone(&art.surface),
                encoded: Some(Arc::clone(&art.encoded)),
                quality: ImageQuality::Photo,
                class: ImageClass::Photo,
            },
            Rect::new(rect.x, rect.y, width, height),
        );
    }

    /// 右侧旁注：从 inset 列起逐行落一行，超出图高就截
    fn paint_side(&self, rect: Rect, painter: &mut Painter<'_>) {
        let Some(side) = &self.side else {
            return;
        };
        let x = rect.x.saturating_add(side.inset);
        let width = rect.width.saturating_sub(side.inset);
        if width == 0 {
            return;
        }
        for (index, node) in side.lines.iter().enumerate() {
            let Ok(offset) = u16::try_from(index) else {
                break;
            };
            if offset >= rect.height {
                break;
            }
            painter.text_node(Rect::new(x, rect.y + offset, width, 1), node);
        }
    }

    /// 加载中的占位框；非图片媒体与过小的盒子退回单行文案
    fn paint_placeholder(&self, rect: Rect, painter: &mut Painter<'_>, cells: (u16, u16)) {
        let label = format!("{} · {}", self.alt, self.loading_key());
        if !matches!(self.kind, MediaRowKind::Image) {
            self.paint_text(rect, painter, &label);
            return;
        }
        let area = Rect::new(
            rect.x,
            rect.y,
            cells.0.min(rect.width),
            cells.1.min(rect.height),
        );
        if !media::placeholder_box(area, &label, &self.theme, painter) {
            self.paint_text(rect, painter, &label);
        }
    }

    fn loading_key(&self) -> &'static str {
        match self.kind {
            MediaRowKind::Image | MediaRowKind::Portrait => t("chat.image_loading"),
            MediaRowKind::Math { .. } | MediaRowKind::Mermaid { .. } | MediaRowKind::Host => {
                t("chat.media_rendering")
            }
        }
    }

    fn paint_artwork(
        &self,
        rect: Rect,
        painter: &mut Painter<'_>,
        artwork: &Artwork,
        cells: (u16, u16),
    ) {
        if self.protocol.is_graphics() {
            let placement = format!("media:{}", self.key.0);
            if let Artwork::Image(image) = artwork {
                let width = cells.0.min(rect.width);
                let height = cells.1.min(rect.height);
                if width > 0 && height > 0 {
                    painter.image_data(
                        placement.clone(),
                        placement,
                        ImagePayload {
                            surface: Arc::clone(&image.surface),
                            encoded: image.sixel.clone(),
                            quality: image.quality,
                            class: self.kind.class(),
                        },
                        Rect::new(rect.x, rect.y, width, height),
                    );
                    return;
                }
            } else if let Artwork::Raster(surface) = artwork {
                let width = cells.0.min(rect.width);
                let height = cells.1.min(rect.height);
                if width > 0 && height > 0 {
                    painter.image_surface(
                        placement,
                        Arc::clone(surface),
                        self.kind.class(),
                        self.kind.quality(),
                        Rect::new(rect.x, rect.y, width, height),
                    );
                    return;
                }
            }
        }
        let node = media::artwork_node(artwork, &self.theme);
        painter.text_node(rect, &node);
    }

    /// Literal content shown when the engine fails: the image alt or the block
    /// source, per the fixed fallback chain.
    fn fallback_text(&self) -> &str {
        match &self.kind {
            MediaRowKind::Image | MediaRowKind::Portrait => &self.alt,
            // 宿主载荷是一整段源码，失败时只留类型名，别把源码压成一行
            MediaRowKind::Host => &self.alt,
            MediaRowKind::Math { source } | MediaRowKind::Mermaid { source } => source,
        }
    }

    fn paint_text(&self, rect: Rect, painter: &mut Painter<'_>, text: &str) {
        painter.text(
            rect,
            text,
            self.theme.dim(),
            tui_render::WrapMode::Truncate,
            tui_render::Align::Left,
        );
    }
}

/// 一条消息或一次请求的竖条；同一段的所有行共用一个键
#[derive(Debug, Clone)]
pub struct MessageBar {
    pub key: String,
    /// 不聚焦也画：用户消息常驻，模型侧只在聚焦时出现
    pub persistent: bool,
    /// 这一段最后一行：竖条不跟进行尾留白
    pub tail: bool,
    pub style: Style,
}

/// 正文的一行：文本/按钮行直接用组件层，媒体行多带一份载荷
#[derive(Debug, Clone)]
pub struct Row {
    pub body: TextRow,
    pub bar: Option<MessageBar>,
    #[cfg(feature = "media")]
    pub media: Option<MediaRow>,
    /// 无媒体构建里图片/公式/流程图的位置：虚线占位，不读成品缓存
    #[cfg(not(feature = "media"))]
    pub placeholder: Option<Placeholder>,
}

impl Row {
    pub fn height(&self, width: u16, cache: &mut TextCache) -> u16 {
        #[cfg(feature = "media")]
        if let Some(media) = &self.media {
            return media.height.saturating_add(self.body.spacing);
        }
        #[cfg(not(feature = "media"))]
        if let Some(placeholder) = &self.placeholder {
            return placeholder.height.saturating_add(self.body.spacing);
        }
        self.body.height(width, cache)
    }

    #[cfg(feature = "media")]
    pub fn paint(
        &self,
        rect: Rect,
        painter: &mut Painter<'_>,
        store: &MediaStore,
        hover: Option<&str>,
        focus: Option<&str>,
    ) {
        // 媒体行直接复用文本行的底色、缩进与命中：空 node 不落字
        self.body.paint(rect, painter, hover);
        if let Some(media) = &self.media {
            let inner = Rect::new(
                rect.x.saturating_add(self.body.indent),
                rect.y,
                rect.width.saturating_sub(self.body.indent),
                rect.height,
            );
            media.paint(inner, painter, store);
        }
        // 竖条最后落笔：卡片的底色从行首铺满整行，先画会被盖掉
        self.paint_bar(rect, painter, focus);
    }

    #[cfg(not(feature = "media"))]
    pub fn paint(
        &self,
        rect: Rect,
        painter: &mut Painter<'_>,
        hover: Option<&str>,
        focus: Option<&str>,
    ) {
        self.body.paint(rect, painter, hover);
        if let Some(placeholder) = &self.placeholder {
            let inner = Rect::new(
                rect.x.saturating_add(self.body.indent),
                rect.y,
                rect.width.saturating_sub(self.body.indent),
                rect.height,
            );
            placeholder.paint(inner, painter);
        }
        self.paint_bar(rect, painter, focus);
    }

    /// 用户消息常驻；模型侧只在聚焦时出现。两处都用同一根粗条
    fn paint_bar(&self, rect: Rect, painter: &mut Painter<'_>, focus: Option<&str>) {
        let Some(bar) = &self.bar else {
            return;
        };
        if !bar.persistent && focus != Some(bar.key.as_str()) {
            return;
        }
        // 行尾留白是消息与下一条之间的空行，竖条不跟进去
        let height = if bar.tail {
            rect.height.saturating_sub(self.body.spacing)
        } else {
            rect.height
        };
        for y in rect.y..rect.y.saturating_add(height) {
            painter.put_str(rect.x, y, BAR, bar.style);
        }
    }
}
