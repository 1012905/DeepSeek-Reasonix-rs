//! 按钮：一段可点文本，指针悬停时铺底色
//!
//! 渲染层只有命中区（`HitRegion`），没有按钮控件。这里把「文案 + 命中 id +
//! 常态样式」收成一处，状态行分段与底栏快捷键提示共用同一套画法与悬停判定。
//! 点击语义由命中 id 决定，组件不携带领域动作

use std::borrow::Cow;
use std::sync::Arc;

use tui_render::{
    Align, CursorIcon, CustomPaint, HitRegion, HitTip, Node, Painter, Rect, Size, Style, TextCache,
};

use crate::text;
use crate::theme::Theme;
use crate::tooltip::Tooltip;

/// 按钮之间的分隔符，与状态行一致
pub const SEP: &str = " · ";

#[derive(Debug, Clone)]
pub struct Button<'a> {
    id: Cow<'a, str>,
    text: String,
    style: Style,
    trail: u16,
    tip: Option<Arc<Tooltip>>,
}

impl<'a> Button<'a> {
    pub fn new(id: impl Into<Cow<'a, str>>, text: impl Into<String>, style: Style) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
            style,
            trail: 0,
            tip: None,
        }
    }

    /// 绑定提示：指针停留或点击时由提示层弹出
    // 提示本体要与命中区共享同一份装箱，而 `HitTip::from_arc` 只收 `Arc`：留 `Arc`，`Rc` 接不上
    pub fn tooltip(mut self, tooltip: Tooltip) -> Self {
        self.tip = Some(Arc::new(tooltip));
        self
    }

    /// 文字右侧留 `trail` 列：悬停底色与命中区一并变宽。缺字的图标常被回退
    /// 字体按比一格更宽的笔形画出来，右侧留一列才盖得住溢出的那半个字
    pub const fn trail(mut self, trail: u16) -> Self {
        self.trail = trail;
        self
    }

    pub fn id(&self) -> &str {
        self.id.as_ref()
    }

    pub fn width(&self) -> u16 {
        text::width(&self.text).saturating_add(self.trail)
    }

    /// 画在 `rect` 上并登记命中区。悬停时先铺底色：字形写入沿用格子背景，
    /// 底色不会盖掉文字。`faint` 给非焦点列的提示行用：整段再退一档，仍可点
    pub fn paint(
        &self,
        painter: &mut Painter<'_>,
        rect: Rect,
        hover: Option<&str>,
        theme: &Theme,
        faint: bool,
    ) {
        if hover == Some(self.id()) {
            painter.fill(rect, theme.hover());
        }
        let style = if faint { self.style.dim() } else { self.style };
        painter.put_str(rect.x, rect.y, &self.text, style);
        let mut region =
            HitRegion::new(self.id.clone().into_owned(), rect).cursor(CursorIcon::Pointer);
        if let Some(tip) = &self.tip {
            region = region.tip(HitTip::from_arc(Arc::clone(tip)));
        }
        painter.add_hit(region);
    }
}

/// 单个按钮节点：占满可用宽度，按对齐只画这一段按钮
pub struct ButtonNode {
    button: Button<'static>,
    align: Align,
    hover: Option<String>,
    theme: Theme,
}

impl ButtonNode {
    pub fn new(button: Button<'static>, align: Align, hover: Option<&str>, theme: Theme) -> Self {
        Self {
            button,
            align,
            hover: hover.map(str::to_owned),
            theme,
        }
    }
}

/// 单个按钮的节点形态：屏里要可点的一段文字，用这个而不是自拼命中区
pub fn node(
    button: Button<'static>,
    align: Align,
    hover: Option<&str>,
    theme: Theme,
) -> Node<'static> {
    Node::Custom(Box::new(ButtonNode::new(button, align, hover, theme)))
}

/// 底栏的主操作：实心底色的一段文字，两侧各留一列
///
/// 面板底栏只有一个实心按钮——它是这个窗口唯一会改变状态的动作；其余动作
/// 退成纯字，不给并列的视觉重量
#[derive(Debug, Clone)]
pub struct Primary {
    id: Cow<'static, str>,
    label: String,
    fill: Style,
    /// 悬停实心底色：同色系一档，块宽与字色都不变
    hover_fill: Style,
    text: Style,
    tip: Option<Arc<Tooltip>>,
}

impl Primary {
    pub fn new(
        id: impl Into<Cow<'static, str>>,
        label: impl Into<String>,
        fill: Style,
        text: Style,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            fill,
            hover_fill: fill,
            text,
            tip: None,
        }
    }

    /// 绑定提示：指针停留或点击时由提示层弹出
    // 提示本体要与命中区共享同一份装箱，而 `HitTip::from_arc` 只收 `Arc`：留 `Arc`，`Rc` 接不上
    pub fn tooltip(mut self, tooltip: Tooltip) -> Self {
        self.tip = Some(Arc::new(tooltip));
        self
    }

    /// 悬停时的实心底色；不设时与常态同色
    pub const fn hover_fill(mut self, fill: Style) -> Self {
        self.hover_fill = fill;
        self
    }

    /// 主操作：警示色实心，字取底色
    ///
    /// 所有窗口的唯一实心按钮都走这里：同一个位置只一种颜色，不随动作的危险
    /// 程度在窗口之间换色
    pub fn solid(
        id: impl Into<Cow<'static, str>>,
        label: impl Into<String>,
        theme: &Theme,
    ) -> Self {
        let fill = theme.warning;
        Self::new(
            id,
            label,
            Style::new().bg(fill),
            Style::new().fg(theme.background).bold(),
        )
        .hover_fill(Style::new().bg(theme.solid_hover(fill)))
    }

    pub fn width(&self) -> u16 {
        text::width(&self.label).saturating_add(2)
    }

    /// 悬停时只把实心底提亮/压暗一档：块宽与字色都不变，两侧留白跟着一起换色
    pub fn paint(&self, painter: &mut Painter<'_>, rect: Rect, hover: Option<&str>) {
        let hit = hover == Some(self.id.as_ref());
        painter.fill(rect, if hit { self.hover_fill } else { self.fill });
        let x = rect
            .x
            .saturating_add(rect.width.saturating_sub(text::width(&self.label)) / 2);
        painter.put_str(x, rect.y, &self.label, self.text);
        let mut region =
            HitRegion::new(self.id.clone().into_owned(), rect).cursor(CursorIcon::Pointer);
        if let Some(tip) = &self.tip {
            region = region.tip(HitTip::from_arc(Arc::clone(tip)));
        }
        painter.add_hit(region);
    }
}

pub struct PrimaryNode {
    primary: Primary,
    hover: Option<String>,
}

/// 主操作的节点形态：占满分到的宽度，实心块自己定宽，靠右由父栈给约束
pub fn primary(primary: Primary, hover: Option<&str>) -> Node<'static> {
    Node::Custom(Box::new(PrimaryNode {
        primary,
        hover: hover.map(str::to_owned),
    }))
}

impl CustomPaint for PrimaryNode {
    fn measure(&self, max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width, 1)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        let width = self.primary.width().min(rect.width);
        self.primary.paint(
            painter,
            Rect::new(rect.x, rect.y, width, 1),
            self.hover.as_deref(),
        );
    }
}

impl CustomPaint for ButtonNode {
    fn measure(&self, max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width, 1)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        let width = self.button.width().min(rect.width);
        let x = match self.align {
            Align::Left => rect.x,
            Align::Center => rect.x.saturating_add(rect.width.saturating_sub(width) / 2),
            Align::Right => rect.right().saturating_sub(width),
        };
        self.button.paint(
            painter,
            Rect::new(x, rect.y, width, 1),
            self.hover.as_deref(),
            &self.theme,
            false,
        );
    }
}

/// 提示行节点：`row` 的节点形态，悬停 id、缩进与主题随节点走。
/// 窗口里一行提示要可点，用这个而不是自拼 `TextNode`
pub struct RowNode {
    items: Vec<Item<'static>>,
    indent: u16,
    hover: Option<String>,
    theme: Theme,
    faint: bool,
}

impl RowNode {
    pub fn new(items: Vec<Item<'static>>, hover: Option<&str>, theme: Theme) -> Self {
        Self {
            items,
            indent: 0,
            hover: hover.map(str::to_owned),
            theme,
            faint: false,
        }
    }

    /// 行首空出 `indent` 列：分隔符与命中区一起右移
    pub const fn indent(mut self, indent: u16) -> Self {
        self.indent = indent;
        self
    }

    /// 非焦点列：整行提示退一档，仍然可点
    pub const fn faint(mut self, faint: bool) -> Self {
        self.faint = faint;
        self
    }
}

impl CustomPaint for RowNode {
    fn measure(&self, max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(max_width, 1)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        let indent = self.indent.min(rect.width);
        let rect = Rect::new(
            rect.x.saturating_add(indent),
            rect.y,
            rect.width.saturating_sub(indent),
            1,
        );
        row(
            painter,
            rect,
            &self.items,
            self.hover.as_deref(),
            &self.theme,
            self.faint,
        );
    }
}

/// 提示行的节点形态：放不下的项由 [`fit`] 先裁好
pub fn row_node(
    items: Vec<Item<'static>>,
    hover: Option<&str>,
    theme: Theme,
    faint: bool,
) -> Node<'static> {
    Node::Custom(Box::new(RowNode::new(items, hover, theme).faint(faint)))
}

/// 提示行的一项：可点的按钮，或没有动作的说明（如 `↑↓ 滚动`）
#[derive(Debug, Clone)]
pub enum Item<'a> {
    Label(Cow<'a, str>),
    Button(Button<'a>),
}

impl<'a> Item<'a> {
    pub fn label(text: impl Into<Cow<'a, str>>) -> Self {
        Self::Label(text.into())
    }

    pub fn button(button: Button<'a>) -> Self {
        Self::Button(button)
    }

    pub fn width(&self) -> u16 {
        match self {
            Self::Label(text) => text::width(text),
            Self::Button(button) => button.width(),
        }
    }
}

/// 一行提示：` · ` 分隔，按钮各自登记命中区；放不下的项整项不画，
/// 半截按钮比没有更糟。`faint` 让整行退一档：非焦点列的提示行不再抢视线
pub fn row(
    painter: &mut Painter<'_>,
    rect: Rect,
    items: &[Item<'_>],
    hover: Option<&str>,
    theme: &Theme,
    faint: bool,
) {
    let soft = if faint { theme.faint() } else { theme.dim() };
    let mut x = rect.x;
    for (index, item) in items.iter().enumerate() {
        let sep = if index > 0 { text::width(SEP) } else { 0 };
        let width = item.width();
        // 整项放不下就停手；先画分隔符会在行尾留下一条悬空的 ` · `
        if x.saturating_add(sep).saturating_add(width) > rect.right() {
            return;
        }
        if index > 0 {
            painter.put_str(x, rect.y, SEP, soft);
            x = x.saturating_add(sep);
        }
        match item {
            Item::Label(text) => painter.put_str(x, rect.y, text, soft),
            Item::Button(button) => {
                button.paint(painter, Rect::new(x, rect.y, width, 1), hover, theme, faint)
            }
        }
        x = x.saturating_add(width);
    }
}

/// 行宽：各项宽度加中间的分隔符
pub fn row_width(items: &[Item<'_>]) -> u16 {
    let Some(last) = items.len().checked_sub(1) else {
        return 0;
    };
    let seps = text::width(SEP).saturating_mul(u16::try_from(last).unwrap_or(u16::MAX));
    items
        .iter()
        .map(Item::width)
        .fold(seps, u16::saturating_add)
}

/// 放不下时从尾部丢，首项与末项（进入 / 返回）始终保留；只剩末项还放不下时
/// 只留末项——出口比入口更不能消失
pub fn fit(mut items: Vec<Item<'_>>, width: u16) -> Vec<Item<'_>> {
    while items.len() > 2 && row_width(&items) > width {
        items.remove(items.len() - 2);
    }
    if items.len() == 2 && row_width(&items) > width {
        items.remove(0);
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(labels: &[&'static str]) -> Vec<Item<'static>> {
        labels.iter().map(|label| Item::label(*label)).collect()
    }

    #[test]
    fn fit_drops_from_the_tail_and_keeps_both_ends() {
        let all = items(&["enter", "search", "new", "back"]);
        assert_eq!(fit(all, 40).len(), 4);

        let trimmed = fit(items(&["enter", "search", "new", "back"]), 20);
        assert_eq!(
            trimmed
                .iter()
                .map(|item| match item {
                    Item::Label(text) => text.as_ref(),
                    Item::Button(_) => "button",
                })
                .collect::<Vec<_>>(),
            ["enter", "back"]
        );
    }

    #[test]
    fn fit_keeps_the_exit_when_even_two_items_overflow() {
        let trimmed = fit(items(&["⏎/双击 进入", "Esc 返回"]), 10);
        assert_eq!(trimmed.len(), 1);
        assert_eq!(row_width(&trimmed), 8);
    }

    #[test]
    fn row_width_counts_separators() {
        assert_eq!(row_width(&items(&[])), 0);
        assert_eq!(row_width(&items(&["abc"])), 3);
        assert_eq!(row_width(&items(&["abc", "de"])), 8);
    }

    #[test]
    fn a_bound_tooltip_travels_with_the_button_hit() {
        use tui_render::{Node, Renderer};

        use crate::theme::Theme;
        use crate::tooltip::{Tooltip, Trigger};

        let theme = Theme::default();
        let button =
            Button::new("b", "hi", theme.body()).tooltip(Tooltip::text(Trigger::hover(), "hint"));
        let mut root = Node::Custom(Box::new(ButtonNode::new(button, Align::Left, None, theme)));
        let mut renderer = Renderer::new();
        let frame = renderer.render(20, 1, &mut root);
        let tip = frame
            .hits()
            .iter()
            .find(|region| region.id == "b")
            .and_then(|region| region.tip.clone())
            .expect("tooltip rides on the hit region");
        assert_eq!(
            tip.get::<Tooltip>().map(Tooltip::trigger),
            Some(Trigger::hover())
        );
    }
}
