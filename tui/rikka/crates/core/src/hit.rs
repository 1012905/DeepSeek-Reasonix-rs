//! 光标请求与命中区：绘制时登记，输入时按 z 序取最上层

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use crate::geometry::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Bar,
    Underline,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CursorIcon {
    #[default]
    Default,
    Pointer,
    Text,
    ResizeHorizontal,
    ResizeVertical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorRequest {
    pub x: u16,
    pub y: u16,
    pub visible: bool,
    pub shape: CursorShape,
}

/// 命中区携带的动作载荷
///
/// 渲染层不解释它：只做复制、按身份比较与转运。宿主用自己的动作类型装箱，
/// 命中回来时再取回，这样绘制层不必认识任何产品动作枚举
#[derive(Clone)]
pub struct HitAction(Arc<dyn Any + Send + Sync>);

impl HitAction {
    pub fn new<A: Any + Send + Sync>(action: A) -> Self {
        Self(Arc::new(action))
    }

    pub fn get<A: Any + Send + Sync>(&self) -> Option<&A> {
        self.0.downcast_ref()
    }
}

impl fmt::Debug for HitAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HitAction")
    }
}

/// 按身份比较：只有同一个命中区复制出来的载荷才相等
impl PartialEq for HitAction {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for HitAction {}

/// 提示载荷：命中区随身携带的浮层提示内容
///
/// 与 `HitAction` 一样不透明，渲染层只做复制与转运。不要求 `Send + Sync`：
/// 提示内容可能引用任意组件树，本就在渲染线程内逐帧重建
#[derive(Clone)]
pub struct HitTip(Arc<dyn Any>);

impl HitTip {
    pub fn new<T: Any>(payload: T) -> Self {
        Self(Arc::new(payload))
    }

    /// 共享载荷直接挂上：逐帧重建的组件不必复制提示本体
    pub fn from_arc<T: Any>(payload: Arc<T>) -> Self {
        Self(payload)
    }

    pub fn get<T: Any>(&self) -> Option<&T> {
        (*self.0).downcast_ref()
    }
}

impl fmt::Debug for HitTip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HitTip")
    }
}

/// 按身份比较：只有同一份提示载荷的副本才相等
impl PartialEq for HitTip {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for HitTip {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HitRegion {
    pub rect: Rect,
    pub z: u16,
    pub id: String,
    /// 指针悬停上报的身份；`None` 表示沿用 `id`。点击始终按 `id`
    pub hover: Option<String>,
    /// 动作由宿主装箱，绘制层只负责带到命中结果里
    pub action: Option<HitAction>,
    /// 提示内容：指针停住或点击时可弹出浮层，解释与转运都在宿主
    pub tip: Option<HitTip>,
    pub enabled: bool,
    /// 兜底命中区：只承接空白格。落点上有画在它上层的可选文字时让位，
    /// 面板遮罩就是这种——留白归它，输入位归文字
    pub fallback: bool,
    pub cursor: CursorIcon,
}

impl HitRegion {
    pub fn new(id: impl Into<String>, rect: Rect) -> Self {
        Self {
            rect,
            z: 0,
            id: id.into(),
            hover: None,
            action: None,
            tip: None,
            enabled: true,
            fallback: false,
            cursor: CursorIcon::Default,
        }
    }

    /// 悬停身份与点击身份分开：指针落上来时报这个 id，点击仍发 `id`
    pub fn hover(mut self, id: impl Into<String>) -> Self {
        self.hover = Some(id.into());
        self
    }

    pub fn hover_id(&self) -> &str {
        self.hover.as_deref().unwrap_or(&self.id)
    }

    pub fn action(mut self, action: HitAction) -> Self {
        self.action = Some(action);
        self
    }

    /// 绑定提示载荷：指针停留或点击时由宿主决定怎么弹出
    pub fn tip(mut self, tip: HitTip) -> Self {
        self.tip = Some(tip);
        self
    }

    pub const fn z(mut self, z: u16) -> Self {
        self.z = z;
        self
    }

    pub const fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// 标成兜底：面板遮罩这类「留白」命中区用它，同格上更上层的可选文字优先
    pub const fn fallback(mut self) -> Self {
        self.fallback = true;
        self
    }

    pub const fn cursor(mut self, cursor: CursorIcon) -> Self {
        self.cursor = cursor;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitBlocker {
    pub rect: Rect,
    pub z: u16,
}

#[derive(Debug, Default, Clone)]
pub struct HitMap {
    regions: Vec<HitRegion>,
    blockers: Vec<HitBlocker>,
}

impl HitMap {
    pub fn push(&mut self, region: HitRegion) {
        self.regions.push(region);
    }

    /// Registers an opaque region. It hides regions with a lower z order but
    /// leaves regions at the same z order hittable (overlay controls).
    pub fn block(&mut self, rect: Rect, z: u16) {
        if !rect.is_empty() {
            self.blockers.push(HitBlocker { rect, z });
        }
    }

    pub fn hit_test(&self, x: u16, y: u16) -> Option<&HitRegion> {
        let top = self
            .regions
            .iter()
            .filter(|region| region.rect.contains(x, y))
            .max_by_key(|region| region.z)?;
        let blocked = self
            .blockers
            .iter()
            .filter(|blocker| blocker.rect.contains(x, y))
            .map(|blocker| blocker.z)
            .max()
            .is_some_and(|blocker_z| blocker_z > top.z);
        if blocked { None } else { Some(top) }
    }

    pub fn len(&self) -> usize {
        self.regions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &HitRegion> {
        self.regions.iter()
    }

    pub fn blockers(&self) -> impl Iterator<Item = &HitBlocker> {
        self.blockers.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hover_identity_falls_back_to_the_click_id() {
        let plain = HitRegion::new("row", Rect::new(0, 0, 4, 1));
        assert_eq!(plain.hover_id(), "row");
        let card = HitRegion::new("message:m", Rect::new(0, 0, 4, 1)).hover("card");
        assert_eq!(card.id, "message:m");
        assert_eq!(card.hover_id(), "card");
    }

    #[test]
    fn later_hit_regions_win_at_same_z() {
        let mut hit = HitMap::default();
        hit.push(HitRegion::new("a", Rect::new(0, 0, 4, 1)));
        hit.push(HitRegion::new("b", Rect::new(2, 0, 4, 1)).enabled(false));
        assert_eq!(hit.hit_test(2, 0).unwrap().id, "b");
        assert!(!hit.hit_test(2, 0).unwrap().enabled);
        assert_eq!(hit.hit_test(0, 0).unwrap().id, "a");
    }

    #[test]
    fn hit_actions_are_opaque_and_compare_by_identity() {
        let action = HitAction::new(7u32);
        let copy = action.clone();
        assert_eq!(action.get::<u32>(), Some(&7));
        assert!(action.get::<String>().is_none());
        assert_eq!(action, copy);
        assert_ne!(action, HitAction::new(7u32));
    }

    #[test]
    fn a_shared_tip_payload_travels_with_the_region() {
        let tip = HitTip::from_arc(Arc::new("hint".to_owned()));
        let region = HitRegion::new("button", Rect::new(0, 0, 4, 1)).tip(tip.clone());
        assert_eq!(region.tip.as_ref(), Some(&tip));
        assert_eq!(
            region
                .tip
                .as_ref()
                .unwrap()
                .get::<String>()
                .map(String::as_str),
            Some("hint")
        );
        assert_ne!(tip, HitTip::from_arc(Arc::new("hint".to_owned())));
        assert_eq!(HitRegion::new("plain", Rect::new(0, 0, 1, 1)).tip, None);
    }

    #[test]
    fn higher_z_wins_over_later_paint() {
        let mut hit = HitMap::default();
        hit.push(HitRegion::new("overlay", Rect::new(0, 0, 4, 1)).z(5));
        hit.push(HitRegion::new("base", Rect::new(1, 0, 2, 1)));
        assert_eq!(hit.hit_test(1, 0).unwrap().id, "overlay");
    }

    #[test]
    fn blockers_hide_lower_z_but_keep_same_z_hittable() {
        let mut hit = HitMap::default();
        hit.push(HitRegion::new("base", Rect::new(0, 0, 10, 5)));
        hit.block(Rect::new(0, 0, 10, 5), 10);
        assert!(hit.hit_test(1, 1).is_none());

        hit.push(HitRegion::new("overlay", Rect::new(1, 1, 3, 1)).z(10));
        assert_eq!(hit.hit_test(1, 1).unwrap().id, "overlay");
    }
}
