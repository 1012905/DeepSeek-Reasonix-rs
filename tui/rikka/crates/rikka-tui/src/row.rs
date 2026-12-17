//! 正文行：文本行与按钮行，自带测量与绘制
//!
//! 全项目只有这一处“一行正文”的画法：底色、缩进、行尾留白与行级命中都在这里。
//! 带媒体载荷的行由宿主在自绘层组合，不把图片与终端编码拖进组件库

use tui_render::{CursorIcon, HitRegion, Painter, Rect, Style, TextCache, TextNode};

use crate::button::{self, Item};
use crate::theme::Theme;

/// 落款按钮行：悬停底色由当帧 hover 决定，命中区与 id 都由按钮自带
#[derive(Debug, Clone)]
pub struct ButtonRow {
    pub items: Vec<Item<'static>>,
    pub theme: Theme,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub node: TextNode,
    pub indent: u16,
    /// 行底色：只铺文字行，行尾 spacing 留白不铺，卡片之间才看得出边界
    pub background: Option<Style>,
    /// 悬停底色：悬停身份被当帧 hover 命中时铺；常驻底色在场时以它为准
    pub hover_background: Option<Style>,
    /// 底色与命中区的左边界：从行首往右缩这么多列，卡片贴着正文缩进，不铺到竖条那一列
    pub background_inset: u16,
    pub spacing: u16,
    /// 行级命中区：点击卡片的任一行都发同一个 id
    pub hit: Option<String>,
    /// 悬停上报的身份：与点击身份分开，单态卡才能各自点亮；`None` 不亮悬停底色
    pub hover: Option<String>,
    /// 落款按钮行；有它时 `node` 只占位，不参与测量与绘制
    pub buttons: Option<ButtonRow>,
}

impl Row {
    /// 一行正文；底色、间距与命中按需再挂
    pub fn text(node: TextNode) -> Self {
        Self {
            node,
            indent: 0,
            background: None,
            hover_background: None,
            background_inset: 0,
            spacing: 0,
            hit: None,
            hover: None,
            buttons: None,
        }
    }

    pub fn height(&self, width: u16, cache: &mut TextCache) -> u16 {
        if self.buttons.is_some() {
            return 1u16.saturating_add(self.spacing);
        }
        let inner = width.saturating_sub(self.indent);
        cache
            .wrap_node(&self.node, inner)
            .height()
            .saturating_add(self.spacing)
    }

    pub fn paint(&self, rect: Rect, painter: &mut Painter<'_>, hover: Option<&str>) {
        // 行尾 spacing 是卡与卡之间的留白：底色不铺它；有底色的行命中区也不含它
        let body = Rect::new(
            rect.x,
            rect.y,
            rect.width,
            rect.height.saturating_sub(self.spacing),
        );
        // 卡片的左边界：底色与命中区都从缩进处起，左侧留给竖条与页边距
        let card = Rect::new(
            body.x.saturating_add(self.background_inset),
            body.y,
            body.width.saturating_sub(self.background_inset),
            body.height,
        );
        let hovered = self.hover.as_deref().is_some_and(|id| Some(id) == hover);
        let background = self
            .background
            .or_else(|| self.hover_background.filter(|_| hovered));
        if let Some(background) = background {
            painter.fill(card, background);
        }
        let inner = Rect::new(
            rect.x.saturating_add(self.indent),
            rect.y,
            rect.width.saturating_sub(self.indent),
            rect.height,
        );
        if let Some(buttons) = &self.buttons {
            button::row(painter, inner, &buttons.items, hover, &buttons.theme, false);
        } else {
            painter.text_node(inner, &self.node);
        }
        if let Some(id) = self.hit.as_ref() {
            // 有底色的行整块都是卡片；悬停才铺底色的行同理，否则指针停在卡内边距上
            // 会高亮不起来。左边界与底色一致，卡外那几列不算点中
            let target = if self.background.is_some() || self.hover_background.is_some() {
                card
            } else {
                inner
            };
            let mut region = HitRegion::new(id.clone(), target).cursor(CursorIcon::Pointer);
            if let Some(hover) = self.hover.as_ref() {
                region = region.hover(hover.clone());
            }
            painter.add_hit(region);
        }
    }
}
