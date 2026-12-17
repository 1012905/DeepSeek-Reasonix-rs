//! 正文块：Markdown 文本、块级公式、Mermaid 与图片缩略图
//!
//! 两种媒体各有一条文本路径与一条栅格路径；这里按全局模式与块内覆盖挑一条，
//! 并把另一条注册成 `alt_key` 供在线切换。无媒体构建里这些位置只留虚线占位

use std::sync::Arc;

#[cfg(feature = "media")]
use tui_media::{
    ImagePurpose, MATH_RASTER_MAX_ROWS, MATH_TEXT_MAX_LINES, MERMAID_RASTER_MAX_ROWS, MediaKey,
};
use tui_model::BlobRef;
#[cfg(feature = "media")]
use tui_render::ImageProtocol;
use tui_render::{Style, TextNode, WrapMode};

use crate::i18n::t;
#[cfg(feature = "media")]
use crate::media::{self, thumbnail_key};
#[cfg(not(feature = "media"))]
use crate::placeholder::{Placeholder, PlaceholderKind};
use rikka_tui::highlight;
use rikka_tui::markdown::{MarkdownBlock, render_markdown};

use super::Band;
use super::RowBuilder;
use super::card::Card;
#[cfg(feature = "media")]
use crate::screens::chat::transcript::row::{MediaRow, MediaRowKind};

/// Mermaid 与宿主 SVG 共用正文宽减 4 的图框
#[cfg(feature = "media")]
const MERMAID_BODY_INSET: u16 = 4;

impl RowBuilder<'_> {
    pub(super) fn text(&mut self, text: &str) {
        let theme = self.theme;
        #[cfg(feature = "media")]
        let (blocks, inline_keys) = {
            let session = self.session.clone();
            let store = Arc::clone(&self.media);
            let mut inline_keys = Vec::new();
            let blocks = {
                let mut resolve = |source: &str| {
                    let key = media::inline_math_key(&session, source);
                    let request =
                        media::inline_math_request(key, &session, Arc::from(source), &theme);
                    inline_keys.push(key);
                    store.inline_math_text(key, request)
                };
                render_markdown(text, &theme, self.content_columns, &mut resolve)
            };
            (blocks, inline_keys)
        };
        #[cfg(not(feature = "media"))]
        let blocks = {
            // 行内公式直接留源码：不画占位框，也不让 `$` 分隔符上屏
            let mut resolve = |source: &str| -> Option<String> { Some(source.to_owned()) };
            render_markdown(text, &theme, self.content_columns, &mut resolve)
        };
        #[cfg(feature = "media")]
        for key in inline_keys {
            self.register_media(key);
        }
        for block in blocks {
            match block {
                MarkdownBlock::Text {
                    node,
                    wrap,
                    spacing,
                } => {
                    self.push(node, wrap, 2, None, spacing);
                }
                MarkdownBlock::Code { node, lang } => {
                    // 围栏按标签分词；认不得的语言或配置关掉时整段保持正文色
                    let lang = self.language(lang);
                    let spans =
                        highlight::spans_or(node.text(), lang, &self.theme, self.theme.body());
                    let mut card = Card::new(Some(Style::new().bg(self.theme.code_background)));
                    card.push(TextNode::from_spans(spans), WrapMode::NoWrap, 2);
                    self.push_card(card, None, false);
                }
                MarkdownBlock::Math { source, spacing } => {
                    self.push_math(source, spacing);
                }
                MarkdownBlock::Mermaid { source, spacing } => {
                    self.push_mermaid(source, spacing);
                }
            }
        }
    }

    #[cfg(feature = "media")]
    pub(super) fn image(&mut self, blob: &BlobRef) {
        let row = self.image_row(blob);
        self.push_media(row, 2, 1, Band::default());
        self.register_media(self.image_key(blob));
    }

    #[cfg(not(feature = "media"))]
    pub(super) fn image(&mut self, blob: &BlobRef) {
        let placeholder = self.image_placeholder(blob);
        self.push_placeholder(placeholder, 2, 1, Band::default());
    }

    /// 图片占位的统一文案：文件名 + 停用提示；正文与工具卡共用
    #[cfg(not(feature = "media"))]
    pub(super) fn image_placeholder(&self, blob: &BlobRef) -> Placeholder {
        let label = format!("{} · {}", blob.display_name(), t("chat.media_disabled"));
        Placeholder::new(PlaceholderKind::Image, label, self.theme)
    }

    /// 缩略图行本身：卡片内与正文里用的是同一套尺寸与命中区
    #[cfg(feature = "media")]
    pub(super) fn image_row(&self, blob: &BlobRef) -> MediaRow {
        let key = self.image_key(blob);
        // 等待期按缩略图盒占位，成品按占格；协议关闭与失败只留一行提示
        let height = if self.protocol == ImageProtocol::None {
            1
        } else {
            match self.media.snapshot(key) {
                Some(snapshot) if snapshot.error.is_some() => 1,
                Some(snapshot) => snapshot.cells.1.max(1),
                None => self.thumbnail_rows.max(1),
            }
        };
        MediaRow {
            key,
            request: media::image_request(
                key,
                &self.session,
                blob,
                ImagePurpose::Thumbnail,
                self.thumbnail_columns,
                self.thumbnail_rows,
                self.cell_px,
                &self.theme,
            ),
            alt_key: None,
            kind: MediaRowKind::Image,
            height,
            alt: blob.display_name().to_owned(),
            theme: self.theme,
            protocol: self.protocol,
            hit: Some(format!("image:{}", blob.id)),
            side: None,
            portrait: None,
        }
    }

    #[cfg(feature = "media")]
    fn image_key(&self, blob: &BlobRef) -> MediaKey {
        thumbnail_key(
            &self.session,
            blob,
            self.thumbnail_columns,
            self.thumbnail_rows,
            self.cell_px,
        )
    }

    #[cfg(feature = "media")]
    fn push_math(&mut self, source: Arc<str>, spacing: u16) {
        let base = media::math_base_key(&self.session, &source);
        let raster = self.block_raster(base, true);
        let text_height = u16::try_from(MATH_TEXT_MAX_LINES).unwrap_or(u16::MAX);
        let target_height = if raster {
            MATH_RASTER_MAX_ROWS
        } else {
            text_height
        };
        let key = media::block_math_key(
            &self.session,
            &source,
            raster,
            self.content_columns,
            target_height,
            self.cell_px,
            &self.theme,
        );
        let alt_height = if raster {
            text_height
        } else {
            MATH_RASTER_MAX_ROWS
        };
        let alt_key = media::block_math_key(
            &self.session,
            &source,
            !raster,
            self.content_columns,
            alt_height,
            self.cell_px,
            &self.theme,
        );
        let height = self.media.cells(key).map_or(2, |(_, height)| height.max(1));
        let request = media::block_math_request(
            key,
            &self.session,
            Arc::clone(&source),
            raster,
            self.content_columns,
            target_height,
            self.cell_px,
            &self.theme,
        );
        self.push_media(
            MediaRow {
                key,
                request,
                alt_key: Some(alt_key),
                kind: MediaRowKind::Math { source },
                height,
                alt: t("chat.math").to_owned(),
                theme: self.theme,
                protocol: self.protocol,
                hit: Some(format!("media:math:{base}")),
                side: None,
                portrait: None,
            },
            2,
            spacing,
            Band::default(),
        );
        self.register_media(key);
    }

    #[cfg(not(feature = "media"))]
    fn push_math(&mut self, _source: Arc<str>, spacing: u16) {
        let label = format!("{} · {}", t("chat.math"), t("chat.media_disabled"));
        self.push_placeholder(
            Placeholder::new(PlaceholderKind::Math, label, self.theme),
            2,
            spacing,
            Band::default(),
        );
    }

    /// Mermaid defaults to the text path; a per-block override wins.
    #[cfg(feature = "media")]
    fn push_mermaid(&mut self, source: Arc<str>, spacing: u16) {
        let base = media::mermaid_base_key(&self.session, &source);
        let raster = self.block_raster(base, false);
        let target_height = MERMAID_RASTER_MAX_ROWS;
        // 与宿主 SVG 同宽：正文宽减 4
        let width = self
            .content_columns
            .saturating_sub(MERMAID_BODY_INSET)
            .max(1);
        let key = media::mermaid_key(
            &self.session,
            &source,
            raster,
            width,
            target_height,
            self.cell_px,
            &self.theme,
        );
        let alt_key = media::mermaid_key(
            &self.session,
            &source,
            !raster,
            width,
            target_height,
            self.cell_px,
            &self.theme,
        );
        let height = self
            .media
            .cells(key)
            .map_or(12, |(_, height)| height.max(1));
        let request = media::mermaid_request(
            key,
            &self.session,
            Arc::clone(&source),
            raster,
            width,
            target_height,
            self.cell_px,
            &self.theme,
        );
        self.push_media(
            MediaRow {
                key,
                request,
                alt_key: Some(alt_key),
                kind: MediaRowKind::Mermaid { source },
                height,
                alt: t("chat.mermaid").to_owned(),
                theme: self.theme,
                protocol: self.protocol,
                hit: Some(format!("media:mermaid:{base}")),
                side: None,
                portrait: None,
            },
            2,
            spacing,
            Band::default(),
        );
        self.register_media(key);
    }

    #[cfg(not(feature = "media"))]
    fn push_mermaid(&mut self, _source: Arc<str>, spacing: u16) {
        let label = format!("{} · {}", t("chat.mermaid"), t("chat.media_disabled"));
        self.push_placeholder(
            Placeholder::new(PlaceholderKind::Mermaid, label, self.theme),
            2,
            spacing,
            Band::default(),
        );
    }

    /// Global mode picks the default path; a per-block override wins.
    #[cfg(feature = "media")]
    fn block_raster(&self, base: u64, raster_first: bool) -> bool {
        if let Some(explicit) = self.overrides.get(&base) {
            return *explicit && self.protocol.is_graphics();
        }
        self.mode.resolve(raster_first, self.protocol.is_graphics())
    }
}
