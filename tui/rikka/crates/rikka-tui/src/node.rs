//! 拼装叶子：底色块、命中块、样式补丁与按格定位的文本
//!
//! 屏只拼装、不自绘：`fill` 铺背景，`hit` 划点击区，`patch` 只叠属性不动
//! 字形，`text` 把一段文本钉在指定格子上，`layers` 把同一块矩形上的叶子依次
//! 叠起来。矩形都相对父节点交给它的矩形，与 `Node::Area` 同一套坐标；越界
//! 部分由叶子自身夹在父矩形里

use std::sync::Arc;

use tui_render::{
    CursorIcon, CustomPaint, HitAction, HitRegion, HitTip, Layer, LayersNode, Node, Painter, Rect,
    Size, Style, TextCache, TextNode,
};

use crate::tooltip::Tooltip;

/// 铺一块底色。底色要先于文字：字形写入沿用格子背景，后写的字不会盖掉它
pub fn fill(rect: Rect, style: Style) -> Node<'static> {
    Node::Custom(Box::new(Fill { at: rect, style }))
}

/// 只登记命中区，不落任何字形
pub fn hit(rect: Rect, id: impl Into<String>) -> Node<'static> {
    Node::Custom(Box::new(Hit {
        at: rect,
        id: id.into(),
        action: None,
        tip: None,
    }))
}

/// 带动作载荷的命中区；点击语义只按 id 走时用 [`hit`]
pub fn hit_action(rect: Rect, id: impl Into<String>, action: HitAction) -> Node<'static> {
    Node::Custom(Box::new(Hit {
        at: rect,
        id: id.into(),
        action: Some(action),
        tip: None,
    }))
}

/// 绑定提示的命中区：指针停留或点击时由提示层弹出，供非按钮组件声明
// 提示本体要与命中区共享同一份装箱，而 `HitTip::from_arc` 只收 `Arc`：留 `Arc`，`Rc` 接不上
pub fn hit_tooltip(rect: Rect, id: impl Into<String>, tooltip: Tooltip) -> Node<'static> {
    Node::Custom(Box::new(Hit {
        at: rect,
        id: id.into(),
        action: None,
        tip: Some(Arc::new(tooltip)),
    }))
}

/// 把一段文本钉在指定矩形里
pub fn text(rect: Rect, text: TextNode) -> Node<'static> {
    Node::Area {
        rect,
        child: Box::new(Node::Text(text)),
    }
}

/// 只往已画的格子上叠样式，不动字形：整行下划线这类整行属性最后压上去，
/// 文字与空白格一并带上，也不会把悬停底色擦掉
pub fn patch(rect: Rect, style: Style) -> Node<'static> {
    Node::Custom(Box::new(Patch { at: rect, style }))
}

/// 同一块矩形上按顺序叠放：后面的层压在前面之上，同格的命中区也是后者赢
pub fn layers(children: Vec<Node<'static>>) -> Node<'static> {
    if children.is_empty() {
        return Node::Empty;
    }
    Node::Layers(LayersNode {
        layers: children
            .into_iter()
            .map(|node| Layer { node, opaque: None })
            .collect(),
    })
}

/// 相对矩形换成父节点给的矩形里的实际位置
fn placed(assigned: Rect, at: Rect) -> Rect {
    Rect::new(
        assigned.x.saturating_add(at.x),
        assigned.y.saturating_add(at.y),
        at.width,
        at.height,
    )
}

/// 叶子在父节点里占的尺寸：与 `Node::Area` 一致，按矩形的右下角算
fn extent(at: Rect, max_width: u16, max_height: u16) -> Size {
    Size::new(at.right().min(max_width), at.bottom().min(max_height))
}

struct Fill {
    at: Rect,
    style: Style,
}

impl CustomPaint for Fill {
    fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
        extent(self.at, max_width, max_height)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        painter.fill(placed(rect, self.at).intersect(rect), self.style);
    }
}

struct Hit {
    at: Rect,
    id: String,
    action: Option<HitAction>,
    tip: Option<Arc<Tooltip>>,
}

impl CustomPaint for Hit {
    fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
        extent(self.at, max_width, max_height)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        // 夹在父节点给的矩形里：状态行这类按列号算出的命中区遇到窄列时
        // 不能伸到隔壁列去
        let target = placed(rect, self.at).intersect(rect);
        if target.is_empty() {
            return;
        }
        let mut region = HitRegion::new(self.id.clone(), target).cursor(CursorIcon::Pointer);
        if let Some(action) = self.action.clone() {
            region = region.action(action);
        }
        if let Some(tip) = &self.tip {
            region = region.tip(HitTip::from_arc(Arc::clone(tip)));
        }
        painter.add_hit(region);
    }
}

struct Patch {
    at: Rect,
    style: Style,
}

impl CustomPaint for Patch {
    fn measure(&self, max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
        extent(self.at, max_width, max_height)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        painter.patch_style(placed(rect, self.at).intersect(rect), self.style);
    }
}

#[cfg(test)]
mod tests {
    use tui_render::Renderer;

    use super::*;
    use crate::tooltip::{Tooltip, Trigger};

    #[test]
    fn a_tooltip_hit_registers_its_payload() {
        let mut root = hit_tooltip(
            Rect::new(2, 1, 6, 1),
            "trace-chip",
            Tooltip::text(Trigger::hover(), "完整信息"),
        );
        let mut renderer = Renderer::new();
        let frame = renderer.render(20, 6, &mut root);
        let region = frame
            .hits()
            .iter()
            .find(|region| region.id == "trace-chip")
            .expect("hit region painted");
        assert_eq!(region.rect, Rect::new(2, 1, 6, 1));
        let tip = region.tip.clone().expect("tip payload attached");
        assert_eq!(
            tip.get::<Tooltip>().map(Tooltip::trigger),
            Some(Trigger::hover())
        );
    }
}
