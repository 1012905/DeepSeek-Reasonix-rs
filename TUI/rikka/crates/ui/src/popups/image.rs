//! 图片预览窗口：缩放、拖拽平移与协议图像绘制
//!
//! 键位缩放围绕视图中心；滚轮带指针位置，把指针下的那一点留在原地。拖拽走
//! 输入层的手势流（`Press` 认领、`DragOver` 换算、`Drop` 收尾），每格位移
//! 折合的百分数由当帧视图反解，指针抓哪儿哪儿不动。视图算术在
//! `tui_media::picture`，这里只管交互与落点

use std::sync::Arc;

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_media::{Artwork, ImagePurpose, MediaKey, picture};
use tui_model::BlobRef;
use tui_render::{
    Align, Constraint, Direction, ImageClass, ImageNode, ImageProtocol, ImageQuality, Justify,
    Layer, LayersNode, Node, Rect, StackNode, Style, TextNode, TextPoint, WrapMode,
};
use tui_shell::SessionEntry;

use super::{Ctx, HandleCx, Outside, Overlay, OverlayId, PopupOutcome, dismisses};
use crate::i18n::t;
use crate::media::{self, EncodeState, ImageGeometry, MediaStore};
use crate::shortcuts::Entry;
use rikka_tui::button::{Button, Item};
use rikka_tui::surface::{Anchor, Extent, Footer, Shell, Title, fit, place, shell};
use rikka_tui::theme::Theme;

const PANEL: &str = "image-panel";
const HIT_PREFIX: &str = "overlay:image:";
const RESET: &str = "overlay:image:reset";
const CLOSE: &str = "overlay:image:close";

/// 面板左右占掉的列：边框各 1，`panel()` 的内边距再各 1
const PANEL_INSET_X: u16 = 4;
/// 正文起点相对面板左边的列：边框与内边距
const BODY_OFFSET_X: u16 = 2;

/// 缩放步长：键位粗、滚轮细，都夹在 25%–800%
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Key,
    Wheel,
}

impl Step {
    /// 一步之后的百分数；到顶或到底时原样返回
    fn next(self, current: u16, larger: bool) -> u16 {
        let (numerator, denominator) = match (self, larger) {
            (Self::Key, true) => (5, 4),
            (Self::Key, false) => (4, 5),
            (Self::Wheel, true) => (115, 100),
            (Self::Wheel, false) => (100, 115),
        };
        let scaled = u32::from(current) * numerator / denominator;
        u16::try_from(scaled).unwrap_or(u16::MAX).clamp(25, 800)
    }
}

/// 图像在正文里的格矩形（正文坐标）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placement {
    x: u16,
    y: u16,
    cols: u16,
    rows: u16,
}

/// 上一帧画出来的图：指针落点换算要靠它
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Painted {
    /// 正文矩形（屏幕格坐标）
    body: Rect,
    /// 图像格矩形（屏幕格坐标）
    image: Rect,
    cell_px: (u16, u16),
}

/// 一次按住拖动：前一落点与浮点平移
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageDrag {
    /// 上一次落点（屏幕格）
    last: (u16, u16),
    /// 当前平移（百分数）；夹在 ±100，只为写回字段时取整
    pan: (f64, f64),
}

#[derive(Debug, Clone)]
pub struct ImageOverlay {
    pub blob: BlobRef,
    pub zoom_percent: u16,
    pub pan_x_percent: i16,
    pub pan_y_percent: i16,
    /// 按住拖动的进度；只认面板内图区的按下
    pub drag: Option<ImageDrag>,
    /// 最近一次成功绘制的画面与占格；缩放/平移结果到达前继续显示，避免闪回加载态
    pub last_frame: Option<(Arc<Artwork>, (u16, u16))>,
    /// 该帧的格像素；格像素变了，旧帧的占格只能作废
    frame_cell_px: Option<(u16, u16)>,
    /// 上一帧的图像落点；只画状态文案时为空，缩放退回视图中心
    pub painted: Option<Painted>,
    /// 源图尺寸（工作副本像素）；随成品记下，缩放反解要用
    pub source: Option<(u32, u32)>,
}

pub fn open_image(blob: BlobRef) -> ImageOverlay {
    ImageOverlay {
        blob,
        zoom_percent: 100,
        pan_x_percent: 0,
        pan_y_percent: 0,
        drag: None,
        last_frame: None,
        frame_cell_px: None,
        painted: None,
        source: None,
    }
}

/// 点外面收起的判据：面板遮罩与面板内的按钮
pub(super) fn outside() -> Outside {
    Outside {
        hits: &[PANEL],
        prefixes: &[HIT_PREFIX],
        surfaces: &[],
    }
}

/// 面板内的滚轮归预览：面板外滚的是正文
pub(super) fn owns_scroll(target: Option<&str>) -> bool {
    target.is_some_and(|id| id == PANEL || id.starts_with(HIT_PREFIX))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compose(
    session: &SessionEntry,
    image: &mut ImageOverlay,
    content: Rect,
    theme: &Theme,
    media_store: &MediaStore,
    protocol: ImageProtocol,
    cell_px: (u16, u16),
    geometry: ImageGeometry,
    hover: Option<&str>,
) -> Option<(Node<'static>, Option<TextPoint>)> {
    let ratio_w = u32::from(geometry.preview_ratio.0.clamp(1, 100));
    let ratio_h = u32::from(geometry.preview_ratio.1.clamp(1, 100));
    let rect = place(
        Extent {
            width: u16::try_from(u32::from(content.width) * ratio_w / 100)
                .unwrap_or(u16::MAX)
                .min(geometry.preview_max.0.saturating_add(PANEL_INSET_X))
                .max(3),
            height: u16::try_from(u32::from(content.height) * ratio_h / 100)
                .unwrap_or(u16::MAX)
                .min(geometry.preview_max.1.saturating_add(2))
                .max(3),
        },
        Anchor::Center,
        content,
        content,
    );
    // 正文只管边框内的内边距之外：图片铺到正文矩形就正好落在面板里
    let inner_w = rect.width.saturating_sub(PANEL_INSET_X).max(1);
    let inner_h = rect.height.saturating_sub(2).max(1);
    // 底栏两行（分隔线 + 键位）留在正文之外，矮面板只留图
    let chrome = inner_h >= 3;
    let image_h = if chrome { inner_h - 2 } else { inner_h };
    let body_rect = Rect::new(
        rect.x.saturating_add(BODY_OFFSET_X),
        rect.y.saturating_add(1),
        inner_w,
        image_h,
    );
    let purpose = ImagePurpose::Preview {
        zoom_percent: image.zoom_percent,
        pan_x_percent: image.pan_x_percent,
        pan_y_percent: image.pan_y_percent,
    };
    let key = media::preview_key(
        &session.meta.id,
        &image.blob,
        purpose,
        inner_w,
        image_h,
        cell_px,
    );
    let request = media::image_request(
        key,
        &session.meta.id,
        &image.blob,
        purpose,
        inner_w,
        image_h,
        cell_px,
        theme,
    );
    let notice = |text: String| centered_notice(&text, theme.dim(), inner_w);
    // 正文只报状态；矮面板没有标题时才补上名字
    let name = image.blob.display_name().to_owned();
    // 预览的 placement 跨缩放保持不变，终端才能把新载荷放回同一张图
    let placement_id = format!("preview:{}", session.meta.id);
    let status = |reason: &str| {
        if chrome {
            reason.to_owned()
        } else {
            format!("{name} · {reason}")
        }
    };
    // 一帧的成品与打底文案：编码中给成品垫文案，失败、缺失与协议关闭只报状态
    let mut artwork: Option<(Arc<Artwork>, (u16, u16))> = None;
    let mut fallback = None;
    match media_store.snapshot(key) {
        Some(snapshot) => match snapshot.artwork {
            Some(frame) => {
                image.last_frame = Some((Arc::clone(&frame), snapshot.cells));
                image.frame_cell_px = Some(cell_px);
                match media_store.encode_state(key) {
                    Some(EncodeState::Pending) => {
                        fallback = Some(status(t("chat.image_loading")));
                        artwork = Some((frame, snapshot.cells));
                    }
                    Some(EncodeState::Failed(error)) => {
                        fallback = Some(status(&media::encode_error_text(&error)));
                    }
                    _ => artwork = Some((frame, snapshot.cells)),
                }
            }
            None => {
                let reason = snapshot.error.map_or_else(
                    || t("chat.image_loading").to_owned(),
                    |error| crate::media::error_text(&error),
                );
                fallback = Some(status(&reason));
            }
        },
        None => {
            if protocol == ImageProtocol::None {
                fallback = Some(status(t("chat.image_protocol_off")));
            } else {
                if !media_store.is_pending(key) {
                    media_store.request(request);
                }
                fallback = Some(status(t("chat.image_loading")));
                // 旧帧只在同一格像素下可复用：换了格像素，占格会错位或被终端跳过
                if image.frame_cell_px == Some(cell_px) {
                    artwork = image.last_frame.clone();
                }
            }
        }
    }
    let size = artwork.as_ref().and_then(|(frame, _)| size_of(frame));
    if let Some((_, source)) = size {
        image.source = Some(source);
    }
    // 落点只在这一帧真的画图时才算：只报状态时下一次滚轮退回视图中心
    let mut placed = None;
    image.painted = None;
    if let (Some((_, cells)), true) = (artwork.as_ref(), protocol != ImageProtocol::None) {
        let cell = placement(*cells, (inner_w, image_h));
        image.painted = Some(Painted {
            body: body_rect,
            image: Rect::new(
                body_rect.x.saturating_add(cell.x),
                body_rect.y.saturating_add(cell.y),
                cell.cols,
                cell.rows,
            ),
            cell_px,
        });
        placed = Some(cell);
    }
    let body = match (artwork.as_ref(), placed) {
        (Some((frame, _)), Some(cell)) => match fallback {
            // 文案打底，图像照常登记：终端要先看到目标才会开始编码
            Some(text) => Node::Layers(LayersNode {
                layers: vec![
                    Layer {
                        node: notice(text),
                        opaque: None,
                    },
                    Layer {
                        node: preview_artwork(frame, cell, theme, protocol, key, &placement_id),
                        opaque: None,
                    },
                ],
            }),
            None => preview_artwork(frame, cell, theme, protocol, key, &placement_id),
        },
        _ => notice(fallback.unwrap_or_else(|| t("chat.image_protocol_off").to_owned())),
    };

    let mut stack = StackNode::new(Direction::Vertical);
    stack = stack.child(Constraint::Fill(1), body);
    let mut spec = Shell::new(theme.overlay_border())
        .shield(PANEL)
        .hover(hover);
    if chrome {
        // 缩放、平移只是键位说明；复位可点，Esc 在标题行右上角。适屏与缩小
        // 没有可平移的余量，提示改说「放大后」
        let pan_hint = if image.zoom_percent > 100 {
            t("overlay.image_pan")
        } else {
            t("overlay.image_pan_fit")
        };
        let hints = vec![
            Item::label(t("overlay.image_zoom")),
            Item::label(pan_hint),
            Item::button(Button::new(RESET, t("overlay.image_reset"), theme.dim())),
        ];
        spec = spec
            .title(
                Title::new(t("chat.image_view"))
                    .meta(format!("{}%", image.zoom_percent))
                    .close(CLOSE),
            )
            .footer(Footer::hints(hints));
    }

    Some((shell(rect, spec, theme, Node::Stack(stack)), None))
}

/// 成品的输出像素尺寸与源图像素尺寸：文本成品没有图
fn size_of(artwork: &Artwork) -> Option<((u32, u32), (u32, u32))> {
    match artwork {
        Artwork::Image(image) => Some(((image.surface.width, image.surface.height), image.source)),
        Artwork::Raster(surface) => Some((
            (surface.width, surface.height),
            (surface.width, surface.height),
        )),
        Artwork::Lines(_) => None,
    }
}

/// 图像在正文里居中后的格矩形；格数由成品占格决定
fn placement(cells: (u16, u16), body: (u16, u16)) -> Placement {
    let cols = cells.0.min(body.0).max(1);
    let rows = cells.1.min(body.1).max(1);
    Placement {
        x: body.0.saturating_sub(cols) / 2,
        y: body.1.saturating_sub(rows) / 2,
        cols,
        rows,
    }
}

/// 状态文案落在正文正中：外层占满正文并垂直居中，文本行水平居中
fn centered_notice(text: &str, style: Style, width: u16) -> Node<'static> {
    let line = TextNode::styled(fit(text, width), style)
        .wrap(WrapMode::NoWrap)
        .align(Align::Center);
    Node::Stack(
        StackNode::new(Direction::Vertical)
            .justify(Justify::Center)
            .child(Constraint::Length(1), Node::Text(line)),
    )
}

/// 预览正文：协议图像铺在正文中心，其余情况仍走文本
fn preview_artwork(
    artwork: &Artwork,
    cell: Placement,
    theme: &Theme,
    protocol: ImageProtocol,
    key: MediaKey,
    placement: &str,
) -> Node<'static> {
    if protocol == ImageProtocol::None {
        return Node::Text(
            TextNode::styled(t("chat.image_protocol_off"), theme.dim()).wrap(WrapMode::NoWrap),
        );
    }
    if protocol.is_graphics() {
        let payload = match artwork {
            Artwork::Image(image) => Some((
                Arc::clone(&image.surface),
                image.sixel.clone(),
                image.quality,
            )),
            Artwork::Raster(surface) => Some((Arc::clone(surface), None, ImageQuality::Photo)),
            Artwork::Lines(_) => None,
        };
        if let Some((surface, encoded, quality)) = payload {
            return Node::Area {
                rect: Rect::new(cell.x, cell.y, cell.cols, cell.rows),
                child: Box::new(Node::Image(
                    ImageNode::pixels(
                        placement.to_owned(),
                        surface,
                        encoded,
                        quality,
                        ImageClass::Photo,
                        cell.cols,
                        cell.rows,
                    )
                    .payload(format!("media:{}", key.0)),
                )),
            };
        }
    }
    Node::Area {
        rect: Rect::new(cell.x, cell.y, cell.cols, cell.rows),
        child: Box::new(Node::Text(media::artwork_node(artwork, theme))),
    }
}

pub(super) fn handle(image: &mut ImageOverlay, effect: &crate::Effect, outcome: &mut PopupOutcome) {
    if dismisses(effect) {
        outcome.close = true;
        return;
    }
    match effect {
        crate::Effect::Hit { id, .. } if id == CLOSE => {
            outcome.close = true;
        }
        crate::Effect::Hit { id, .. } if id == RESET => {
            reset(image);
        }
        // 不越过阈值就松手：收尾走 `Hit` 而不是 `Drop`，起点也要收掉
        crate::Effect::Hit { .. } => image.drag = None,
        // 拖动走输入层的手势流：按下认领，经过按增量换算，松手与取消收尾
        crate::Effect::Press { point, hit } => {
            image.drag = start_drag(image, (point.x, point.y), hit.as_deref());
        }
        crate::Effect::DragOver { point } => {
            drag(image, (point.x, point.y));
        }
        crate::Effect::Drop { .. } | crate::Effect::DragCancel | crate::Effect::Resize { .. } => {
            image.drag = None
        }
        crate::Effect::Key(KeyEvent { code, .. }) => match code {
            KeyCode::Char('+') | KeyCode::Char('=') => {
                zoom(image, true, Step::Key, None);
            }
            KeyCode::Char('-') | KeyCode::Char('_') => {
                zoom(image, false, Step::Key, None);
            }
            KeyCode::Char('0') => {
                reset(image);
            }
            KeyCode::Left => {
                image.pan_x_percent = image.pan_x_percent.saturating_sub(10).max(-100);
            }
            KeyCode::Right => {
                image.pan_x_percent = image.pan_x_percent.saturating_add(10).min(100);
            }
            KeyCode::Up => {
                image.pan_y_percent = image.pan_y_percent.saturating_sub(10).max(-100);
            }
            KeyCode::Down => {
                image.pan_y_percent = image.pan_y_percent.saturating_add(10).min(100);
            }
            _ => {}
        },
        // 浮层里的滚轮已归一化成 Scroll：一次事件算一步，围着指针放大
        crate::Effect::Scroll { point, lines, .. } if *lines != 0 => {
            zoom(image, *lines < 0, Step::Wheel, Some((point.x, point.y)));
        }
        _ => {}
    }
}

/// 按下认领拖动：命中面板本身（不是标题行 `Esc`、也不是底栏复位），且落在
/// 图区里；只画状态文案的帧没有落点
fn start_drag(image: &ImageOverlay, point: (u16, u16), hit: Option<&str>) -> Option<ImageDrag> {
    if hit != Some(PANEL) {
        return None;
    }
    let painted = image.painted?;
    if !painted.body.contains(point.0, point.1) {
        return None;
    }
    Some(ImageDrag {
        last: point,
        pan: (
            f64::from(image.pan_x_percent),
            f64::from(image.pan_y_percent),
        ),
    })
}

/// 一格位移：按当帧视图反解，增量累加在浮点上；返回平移是否真的变了
///
/// 增量而不是「按下点 + 当前指针」的绝对值：绝对值贴边后要往回拖过溢出量
/// 才动，会留死区
fn drag(image: &mut ImageOverlay, point: (u16, u16)) -> bool {
    let (Some(painted), Some(source)) = (image.painted, image.source) else {
        return false;
    };
    let Some(state) = image.drag.as_mut() else {
        return false;
    };
    let viewport = (
        u32::from(painted.body.width).saturating_mul(u32::from(painted.cell_px.0)),
        u32::from(painted.body.height).saturating_mul(u32::from(painted.cell_px.1)),
    );
    let window = picture::preview_window(
        source,
        viewport,
        image.zoom_percent,
        image.pan_x_percent,
        image.pan_y_percent,
    );
    let per_cell = picture::pan_per_cell(&window, source, painted.cell_px);
    let dx = f64::from(i32::from(point.0) - i32::from(state.last.0));
    let dy = f64::from(i32::from(point.1) - i32::from(state.last.1));
    // 抓住图往右拖，画面跟着走：窗口往左，平移百分比反向
    state.pan.0 = (state.pan.0 - dx * per_cell.0).clamp(-100.0, 100.0);
    state.pan.1 = (state.pan.1 - dy * per_cell.1).clamp(-100.0, 100.0);
    state.last = point;
    let next = (state.pan.0.round() as i16, state.pan.1.round() as i16);
    if next == (image.pan_x_percent, image.pan_y_percent) {
        return false;
    }
    image.pan_x_percent = next.0;
    image.pan_y_percent = next.1;
    true
}

/// 回到 100%：缩放与平移都归零，拖动进度作废
fn reset(image: &mut ImageOverlay) {
    image.zoom_percent = 100;
    image.pan_x_percent = 0;
    image.pan_y_percent = 0;
    image.drag = None;
}

/// 一步缩放；滚轮还带上指针，把指针下的源点留在原地。返回是否真的变了
fn zoom(image: &mut ImageOverlay, larger: bool, step: Step, anchor: Option<(u16, u16)>) -> bool {
    let next = step.next(image.zoom_percent, larger);
    if next == image.zoom_percent {
        return false;
    }
    if let Some((pan_x, pan_y)) = anchored_pan(image, next, anchor) {
        image.pan_x_percent = pan_x;
        image.pan_y_percent = pan_y;
    }
    image.zoom_percent = next;
    // 缩放换了视图，拖动进度作废，避免下一格按旧速率跳一下
    image.drag = None;
    true
}

/// 让指针下的源点留在原地所需的平移；指针不在图上时交给视图中心兜底
fn anchored_pan(
    image: &ImageOverlay,
    next_zoom: u16,
    anchor: Option<(u16, u16)>,
) -> Option<(i16, i16)> {
    let painted = image.painted?;
    let source = image.source?;
    let (x, y) = anchor?;
    if !painted.image.contains(x, y) {
        return None;
    }
    let cols = painted.image.width;
    let rows = painted.image.height;
    if cols == 0 || rows == 0 {
        return None;
    }
    // 指针在图上的相对位置：取格中心，避免锚在格子边缘抖
    let at = (
        (f64::from(x - painted.image.x) + 0.5) / f64::from(cols),
        (f64::from(y - painted.image.y) + 0.5) / f64::from(rows),
    );
    let viewport = (
        u32::from(painted.body.width).saturating_mul(u32::from(painted.cell_px.0)),
        u32::from(painted.body.height).saturating_mul(u32::from(painted.cell_px.1)),
    );
    if viewport.0 == 0 || viewport.1 == 0 {
        return None;
    }
    let window = picture::preview_window(
        source,
        viewport,
        image.zoom_percent,
        image.pan_x_percent,
        image.pan_y_percent,
    );
    let point = window.source_at(at.0, at.1);
    Some(picture::pan_for_anchor(
        source, viewport, next_zoom, point, at,
    ))
}

impl Overlay for ImageOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::IMAGE
    }

    fn handle(&mut self, _cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        handle(self, effect, &mut outcome);
        outcome
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        compose(
            cx.session?,
            self,
            cx.layout.content,
            cx.theme,
            cx.media,
            cx.protocol,
            cx.cell_px,
            cx.geometry,
            cx.hover,
        )
    }

    fn owns_scroll(&self, target: Option<&str>) -> bool {
        owns_scroll(target)
    }

    fn outside(&self) -> Option<Outside> {
        Some(outside())
    }

    fn claims(&self, key: KeyEvent) -> bool {
        matches!(
            key.code,
            KeyCode::Esc
                | KeyCode::Char('+' | '=' | '-' | '_' | '0')
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Up
                | KeyCode::Down
        )
    }

    fn shortcuts(&self, _session: Option<&SessionEntry>) -> Vec<Entry> {
        let bare = |code| Chord::new(code, Modifiers::NONE);
        vec![
            Entry::new(
                vec![bare(KeyCode::Char('+')), bare(KeyCode::Char('='))],
                t("shortcut.zoom_in").to_owned(),
            ),
            Entry::new(
                vec![bare(KeyCode::Char('-')), bare(KeyCode::Char('_'))],
                t("shortcut.zoom_out").to_owned(),
            ),
            Entry::key(KeyCode::Char('0'), t("shortcut.reset_view").to_owned()),
            Entry::new(
                vec![
                    bare(KeyCode::Left),
                    bare(KeyCode::Right),
                    bare(KeyCode::Up),
                    bare(KeyCode::Down),
                ],
                t("shortcut.pan").to_owned(),
            ),
            Entry::key(KeyCode::Esc, t("shortcut.close").to_owned()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlay() -> ImageOverlay {
        let mut image = ImageOverlay {
            blob: BlobRef {
                id: "blob-1".to_owned(),
                mime: "image/png".to_owned(),
                size: 4,
                sha256: "a".repeat(64),
                name: Some("one.png".to_owned()),
            },
            zoom_percent: 100,
            pan_x_percent: 0,
            pan_y_percent: 0,
            drag: None,
            last_frame: None,
            frame_cell_px: None,
            painted: None,
            source: Some((688, 384)),
        };
        image.painted = Some(Painted {
            body: Rect::new(10, 5, 86, 24),
            // 源图与视口同比例：100% 时正好铺满正文
            image: Rect::new(10, 5, 86, 24),
            cell_px: (8, 16),
        });
        image
    }

    #[test]
    fn steps_are_coarse_on_keys_and_fine_on_the_wheel() {
        assert_eq!(Step::Key.next(100, true), 125);
        assert_eq!(Step::Key.next(125, false), 100);
        assert_eq!(Step::Wheel.next(100, true), 115);
        assert_eq!(Step::Wheel.next(115, false), 100);
        assert_eq!(Step::Wheel.next(800, true), 800, "到顶不动");
        assert_eq!(Step::Wheel.next(25, false), 25, "到底不动");
    }

    #[test]
    fn the_wheel_keeps_the_point_under_the_cursor() {
        let mut image = overlay();
        // 指针落在图像右上角那一带
        let point = (image.painted.unwrap().image.right() - 4, 8);
        assert!(zoom(&mut image, true, Step::Wheel, Some(point)));
        assert_eq!(image.zoom_percent, 115);
        assert!(image.pan_x_percent > 0, "放大后要往右上看");

        // 新的窗口里，同一个源点仍落在原相对位置
        let painted = image.painted.unwrap();
        let viewport = (
            u32::from(painted.body.width) * u32::from(painted.cell_px.0),
            u32::from(painted.body.height) * u32::from(painted.cell_px.1),
        );
        let before = picture::preview_window((688, 384), viewport, 100, 0, 0);
        let at = (
            (f64::from(point.0 - painted.image.x) + 0.5) / f64::from(painted.image.width),
            (f64::from(point.1 - painted.image.y) + 0.5) / f64::from(painted.image.height),
        );
        let source = before.source_at(at.0, at.1);
        let after = picture::preview_window(
            (688, 384),
            viewport,
            115,
            image.pan_x_percent,
            image.pan_y_percent,
        );
        let moved = after.source_at(at.0, at.1);
        assert!(
            (source.0 - moved.0).abs() <= 8.0 && (source.1 - moved.1).abs() <= 8.0,
            "锚点漂了：{source:?} -> {moved:?}"
        );
    }

    #[test]
    fn keys_and_off_image_wheels_stay_centered() {
        let mut image = overlay();
        assert!(zoom(&mut image, true, Step::Key, None));
        assert_eq!((image.zoom_percent, image.pan_x_percent), (125, 0));

        // 指针不在图上（这里取正文上方的标题行）：没有落点，缩放不改平移
        let mut image = overlay();
        let body = image.painted.unwrap().body;
        assert!(zoom(
            &mut image,
            true,
            Step::Wheel,
            Some((body.x, body.y - 1))
        ));
        assert_eq!((image.zoom_percent, image.pan_x_percent), (115, 0));
    }

    #[test]
    fn reset_clears_zoom_pan_and_drag() {
        let mut image = overlay();
        image.zoom_percent = 400;
        image.pan_x_percent = 30;
        image.pan_y_percent = -20;
        image.drag = start_drag(&image, (20, 8), Some(PANEL));
        reset(&mut image);
        assert_eq!((image.zoom_percent, image.pan_x_percent), (100, 0));
        assert_eq!(image.drag, None);
    }

    #[test]
    fn a_drag_starts_only_inside_the_picture_area() {
        let image = overlay();
        assert!(
            start_drag(&image, (20, 8), Some(PANEL)).is_some(),
            "面板里的图区可以起拖"
        );
        assert!(
            start_drag(&image, (20, 8), Some(RESET)).is_none(),
            "底栏按钮不是拖动源"
        );
        assert!(
            start_drag(&image, (20, 4), Some(PANEL)).is_none(),
            "标题行不起拖"
        );
        assert!(
            start_drag(&image, (20, 8), None).is_none(),
            "面板外按下不认领"
        );
        let mut loading = overlay();
        loading.painted = None;
        assert!(
            start_drag(&loading, (20, 8), Some(PANEL)).is_none(),
            "只画状态文案的帧没有落点"
        );
    }

    #[test]
    fn dragging_pans_with_the_pointer_and_stops_at_the_edge() {
        let mut image = overlay();
        // 200% 时一格 ≈ 2.33%：拖 6 格 ≈ 14%
        image.zoom_percent = 200;
        image.drag = start_drag(&image, (20, 8), Some(PANEL));
        assert!(drag(&mut image, (26, 8)));
        assert_eq!(image.pan_x_percent, -14, "右拖看更左边，平移往负走");
        assert_eq!(image.pan_y_percent, 0);

        // 一路拖出边界：夹到 -100
        assert!(drag(&mut image, (500, 8)));
        assert_eq!(image.pan_x_percent, -100);
        // 贴边后往回三格立刻离开边界，不留死区
        assert!(drag(&mut image, (497, 8)));
        assert!(image.pan_x_percent > -100, "反向要立刻动");
    }

    #[test]
    fn dragging_back_returns_to_the_start() {
        let mut image = overlay();
        image.zoom_percent = 200;
        image.drag = start_drag(&image, (20, 8), Some(PANEL));
        assert!(drag(&mut image, (32, 20)));
        assert!(image.pan_x_percent < 0 && image.pan_y_percent < 0);
        assert!(drag(&mut image, (20, 8)));
        assert_eq!(
            (image.pan_x_percent, image.pan_y_percent),
            (0, 0),
            "原路拖回要归位"
        );
    }

    #[test]
    fn a_drag_ends_on_drop_hit_or_zoom() {
        let mut image = overlay();
        image.zoom_percent = 200;
        image.drag = start_drag(&image, (20, 8), Some(PANEL));
        let mut outcome = PopupOutcome::default();
        handle(
            &mut image,
            &crate::Effect::Drop {
                point: tui_input::Point { x: 26, y: 8 },
            },
            &mut outcome,
        );
        assert_eq!(image.drag, None, "松手收尾");

        image.drag = start_drag(&image, (20, 8), Some(PANEL));
        handle(
            &mut image,
            &crate::Effect::Hit {
                id: PANEL.to_owned(),
                action: None,
                count: 1,
            },
            &mut outcome,
        );
        assert_eq!(image.drag, None, "原地点击也收尾");

        image.drag = start_drag(&image, (20, 8), Some(PANEL));
        assert!(zoom(&mut image, true, Step::Key, None));
        assert_eq!(image.drag, None, "缩放换视图，拖动作废");
    }

    #[test]
    fn a_drag_at_fit_does_not_move() {
        let mut image = overlay();
        image.drag = start_drag(&image, (20, 8), Some(PANEL));
        assert!(!drag(&mut image, (60, 20)), "适屏没有余量");
        assert_eq!((image.pan_x_percent, image.pan_y_percent), (0, 0));
    }

    #[test]
    fn only_the_panel_takes_the_wheel() {
        assert!(owns_scroll(Some("image-panel")));
        assert!(owns_scroll(Some("overlay:image:close")));
        assert!(!owns_scroll(Some("body")));
        assert!(!owns_scroll(None));
    }
}
