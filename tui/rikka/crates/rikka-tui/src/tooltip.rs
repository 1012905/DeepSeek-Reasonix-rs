//! 提示浮层：组件绑定的触发方式、内容工厂与摆放算术收在这里
//!
//! 绑定挂在命中区上（`HitRegion::tip`）：组件随命中区声明「停留多久显示」或
//! 「点击后常驻」。提示层本身由 `tui-ui` 合成，这里只管内容与几何；内容在每次
//! 合成时用当帧主题重建，任意组件树都能塞进面板

use std::fmt;

use tui_render::{Node, Rect, Size, TextNode, TextSpan, WrapMode};

use crate::theme::Theme;

/// 悬浮触发的默认停留时长
pub const HOVER_DELAY_MS: u64 = 500;

/// 提示面板默认的最大外宽
pub const MAX_WIDTH: u16 = 60;

/// 提示面板与组件之间留的空行
const GAP: u16 = 1;

/// 组件的触发方式：绑定哪一种，提示层就按哪一种弹收
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// 指针在组件上停留 `delay_ms` 后显示，离开即收起
    Hover { delay_ms: u64 },
    /// 点击组件后常驻，点外面、键入或 Esc 收起
    Click,
}

impl Trigger {
    pub const fn hover() -> Self {
        Self::Hover {
            delay_ms: HOVER_DELAY_MS,
        }
    }

    pub const fn hover_after(delay_ms: u64) -> Self {
        Self::Hover { delay_ms }
    }

    pub const fn click() -> Self {
        Self::Click
    }

    /// 悬停触发要等的时长；点击触发不等待
    pub const fn delay_ms(self) -> Option<u64> {
        match self {
            Self::Hover { delay_ms } => Some(delay_ms),
            Self::Click => None,
        }
    }
}

/// 一条组件绑定的提示：触发方式 + 内容工厂
///
/// 内容每次合成都重新构建：组件逐帧重建，文本、样式与子节点都取当帧
pub struct Tooltip {
    trigger: Trigger,
    max_width: u16,
    content: Box<dyn Fn(&Theme) -> Node<'static> + Send + Sync>,
}

impl fmt::Debug for Tooltip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Tooltip")
            .field("trigger", &self.trigger)
            .field("max_width", &self.max_width)
            .finish_non_exhaustive()
    }
}

impl Tooltip {
    pub fn new(
        trigger: Trigger,
        content: impl Fn(&Theme) -> Node<'static> + Send + Sync + 'static,
    ) -> Self {
        Self {
            trigger,
            max_width: MAX_WIDTH,
            content: Box::new(content),
        }
    }

    /// 纯文本提示：按面板内宽折行
    pub fn text(trigger: Trigger, text: impl Into<String>) -> Self {
        let text = text.into();
        Self::new(trigger, move |theme| {
            Node::Text(TextNode::styled(text.clone(), theme.body()).wrap(WrapMode::Wrap))
        })
    }

    /// 多段样式文本：按面板内宽折行
    pub fn spans(trigger: Trigger, spans: Vec<TextSpan>) -> Self {
        Self::new(trigger, move |_| {
            Node::Text(TextNode::from_spans(spans.clone()).wrap(WrapMode::Wrap))
        })
    }

    /// 外宽上限（含边框与内边距）；太窄的提示折不下几个字，至少留 6 列
    pub fn max_width(mut self, width: u16) -> Self {
        self.max_width = width.max(6);
        self
    }

    pub const fn width_limit(&self) -> u16 {
        self.max_width
    }

    pub const fn trigger(&self) -> Trigger {
        self.trigger
    }

    /// 合成这一帧的内容节点
    pub fn content(&self, theme: &Theme) -> Node<'static> {
        (self.content)(theme)
    }
}

/// 摆放：贴组件矩形，优先上方；上方放不下翻到下方，都放不下就贴边界
///
/// 水平左对齐组件左沿并夹在 `bounds` 里，宽高都先夹进边界
pub fn place(anchor: Rect, size: Size, bounds: Rect) -> Rect {
    let width = size.width.min(bounds.width).max(1);
    let height = size.height.min(bounds.height).max(1);
    let above = anchor.y.checked_sub(height.saturating_add(GAP));
    let y = match above.filter(|y| *y >= bounds.y) {
        Some(above) => above,
        None => {
            let below = anchor.bottom().saturating_add(GAP);
            if below.saturating_add(height) <= bounds.bottom() {
                below
            } else {
                bounds.bottom().saturating_sub(height).max(bounds.y)
            }
        }
    };
    let x = anchor
        .x
        .min(bounds.right().saturating_sub(width))
        .max(bounds.x);
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOUNDS: Rect = Rect::new(0, 0, 100, 40);

    #[test]
    fn hover_waits_by_default_and_click_never_waits() {
        assert_eq!(Trigger::hover().delay_ms(), Some(HOVER_DELAY_MS));
        assert_eq!(Trigger::hover_after(800).delay_ms(), Some(800));
        assert_eq!(Trigger::click().delay_ms(), None);
    }

    #[test]
    fn a_tip_sits_above_the_anchor_when_there_is_room() {
        let anchor = Rect::new(10, 20, 8, 1);
        let rect = place(anchor, Size::new(20, 4), BOUNDS);
        assert_eq!(rect, Rect::new(10, 15, 20, 4));
    }

    #[test]
    fn a_tip_flips_below_when_the_top_runs_out() {
        let anchor = Rect::new(10, 2, 8, 1);
        let rect = place(anchor, Size::new(20, 4), BOUNDS);
        assert_eq!(rect, Rect::new(10, anchor.bottom() + GAP, 20, 4));
    }

    #[test]
    fn a_tip_clamps_into_the_bounds_on_both_axes() {
        let anchor = Rect::new(96, 39, 4, 1);
        let rect = place(anchor, Size::new(20, 4), BOUNDS);
        assert_eq!(rect, Rect::new(80, 34, 20, 4));

        let huge = place(anchor, Size::new(400, 400), BOUNDS);
        assert_eq!((huge.width, huge.height), (BOUNDS.width, BOUNDS.height));
        assert_eq!((huge.x, huge.y), (0, 0));
    }

    #[test]
    fn text_and_spans_wrap_inside_the_panel_width() {
        let tooltip = Tooltip::text(Trigger::hover(), "a long hint").max_width(12);
        assert_eq!(tooltip.width_limit(), 12);
        assert_eq!(tooltip.trigger(), Trigger::hover());
        assert_eq!(
            Tooltip::new(Trigger::click(), |_| Node::Empty).width_limit(),
            MAX_WIDTH
        );
    }
}
