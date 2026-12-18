//! 卡片：一组共底色的行，卡后留一行不铺底的间距；左边界与正文缩进对齐
//!
//! 工具卡、宿主调用卡、围栏代码块、diff 都走这里：底色范围、卡后间距、点击与悬停身份只在这一处决定。
//! 底色分常驻与悬停两档：折叠态的卡不铺底色，指针落在卡的任一行上才亮；没有第二态的卡
//! 不登记卡级点击，悬停身份照给，指针落在哪张卡就只亮哪张。卡片自己只管往里放行，怎么排版
//! 由各自模块说了算。媒体行可以进卡，但保留自己的命中 id——点图是开大图预览，不是折叠整卡

use tui_render::{Style, TextNode, WrapMode};

use super::{Band, HitId, RowBuilder};
#[cfg(not(feature = "media"))]
use crate::placeholder::Placeholder;
#[cfg(feature = "media")]
use crate::screens::chat::transcript::row::MediaRow;

/// 卡片左边界：与正文缩进对齐，底色与命中区都从这里起
///
/// 左边是消息竖条那一列与它右侧的留白，卡片不铺过去——否则竖条会被卡片底色包住，
/// 看着像卡外多出一列高亮
pub(super) const CARD_INSET: u16 = 2;

/// 卡片里的一行
enum CardRow {
    Text {
        node: TextNode,
        wrap: WrapMode,
        indent: u16,
        /// 行自己的命中身份：树里的子条目各有自己的折叠键，不跟整卡走
        hit: Option<RowHit>,
    },
    /// 媒体行比文本行大得多，卡片里按盒装放，免得每个文本行都跟着变宽
    #[cfg(feature = "media")]
    Media { row: Box<MediaRow>, indent: u16 },
    #[cfg(not(feature = "media"))]
    Placeholder { row: Box<Placeholder>, indent: u16 },
}

/// 一行自己的命中身份：键与是否可点
pub(super) struct RowHit {
    pub key: String,
    pub clickable: bool,
}

/// 一张卡：同一底色下的若干行
pub(super) struct Card {
    /// 常驻底色：`None` 表示平时融进正文，只在悬停时浮起来
    background: Option<Style>,
    /// 悬停底色：指针落在整卡的命中区时铺
    hover_background: Option<Style>,
    rows: Vec<CardRow>,
}

impl Card {
    pub(super) fn new(background: Option<Style>) -> Self {
        Self {
            background,
            hover_background: None,
            rows: Vec::new(),
        }
    }

    /// 悬停才铺的底色：折叠态的卡平时不铺底色，指针落上去才亮起来
    pub(super) fn hover(mut self, background: Style) -> Self {
        self.hover_background = Some(background);
        self
    }

    /// 追加一行；空文本不占行，免得卡片里多出一条空底色
    pub(super) fn push(&mut self, node: TextNode, wrap: WrapMode, indent: u16) {
        self.push_hit(node, wrap, indent, None);
    }

    /// 追加一行并给它自己的命中身份：子树里的行各自折叠，点哪行切哪行
    pub(super) fn push_hit(
        &mut self,
        node: TextNode,
        wrap: WrapMode,
        indent: u16,
        hit: Option<RowHit>,
    ) {
        if node.text().is_empty() {
            return;
        }
        self.rows.push(CardRow::Text {
            node,
            wrap,
            indent,
            hit,
        });
    }

    /// 追加一个媒体行；高度与命中区由媒体行走自己的判据
    #[cfg(feature = "media")]
    pub(super) fn push_media(&mut self, row: MediaRow, indent: u16) {
        self.rows.push(CardRow::Media {
            row: Box::new(row),
            indent,
        });
    }

    /// 无媒体构建：卡内媒体位置同样只留占位
    #[cfg(not(feature = "media"))]
    pub(super) fn push_placeholder(&mut self, row: Placeholder, indent: u16) {
        self.rows.push(CardRow::Placeholder {
            row: Box::new(row),
            indent,
        });
    }
}

impl RowBuilder<'_> {
    /// 把卡片铺成行：整卡共用底色，最后一行留一行卡后间距
    ///
    /// 间距不铺底色，卡片之间靠这行留白分开；行内不留上下内边距，
    /// 工具调用密集时卡片才不至于把一屏撑满
    ///
    /// `id` 是卡片身份：指针落在卡上按它报悬停，`clickable` 决定点击是否也发它。
    /// 没有第二态的卡不登记卡级点击（点击只落到所属请求的消息命中区），但悬停
    /// 仍按整卡点亮，且只亮指针下这一张
    pub(super) fn push_card(&mut self, card: Card, id: Option<String>, clickable: bool) {
        let last = card.rows.len().saturating_sub(1);
        let ids = match id {
            Some(id) if clickable => HitId::both(id),
            Some(id) => HitId::hover_only(id),
            None => HitId::default(),
        };
        let band = Band {
            background: card.background,
            hover: card.hover_background,
            inset: CARD_INSET,
        };
        for (index, row) in card.rows.into_iter().enumerate() {
            let spacing = u16::from(index == last);
            match row {
                CardRow::Text {
                    node,
                    wrap,
                    indent,
                    hit,
                } => {
                    let ids = match hit {
                        Some(hit) if hit.clickable => HitId::both(hit.key),
                        Some(hit) => HitId::hover_only(hit.key),
                        None => ids.clone(),
                    };
                    self.push_row(node, wrap, indent, band, spacing, ids)
                }
                // 媒体行带自己的命中区：卡内点图要开预览，而不是折叠卡片
                #[cfg(feature = "media")]
                CardRow::Media { row, indent } => self.push_media(*row, indent, spacing, band),
                #[cfg(not(feature = "media"))]
                CardRow::Placeholder { row, indent } => {
                    self.push_placeholder(*row, indent, spacing, band)
                }
            }
        }
    }
}
