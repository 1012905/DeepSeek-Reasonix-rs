//! 列的整帧合成：横向排一列列，列间只画一条竖线，折叠时页边距角上留 `«` / `»`
//!
//! 每个屏仍按自己的局部宽高排版（`content_rect` 的页边距是屏内坐标），外层
//! `Stack` 负责把列平移到整帧位置；`Surface` 里的几何在这一层换算成整帧坐标，
//! 浮层、通知与 caret 才不用知道列的存在
//!
//! 列内子屏也在这里落位：宿主屏把槽位矩形报进 `Surface.slots`（列内坐标），
//! 子屏的树用 `Area` 摆进那个矩形、叠在宿主之上，并把整帧矩形写回，供点击与
//! 滚轮归位

use tui_render::{
    Constraint, CursorIcon, CustomPaint, Direction, HitRegion, Layer, LayersNode, Node, Painter,
    Rect, Size, StackNode, Style, TextCache, TextNode,
};
use tui_shell::AppState;

use super::{InsetPlan, Placed, WindowId, divider_id, layout};
use crate::view::{Cx, Surface};
use crate::{Screen, Theme, Ui, UiState};

/// 一帧的列合成结果
pub(crate) struct Composition {
    pub root: Node<'static>,
    /// 焦点列的 `Surface`：浮层、通知与光标都按它摆
    pub focused: Surface,
    /// 每列的整帧矩形，点击归列与滚轮路由用
    pub rects: Vec<Placed>,
    /// 这一帧被折叠的列
    pub folded: Vec<crate::WindowId>,
}

impl Ui {
    pub(crate) fn render_columns(
        &mut self,
        app: &AppState,
        width: u16,
        height: u16,
        now_ms: u64,
    ) -> Composition {
        let theme = self.state.prefs.theme;
        let plan = self.state.windows.layout(width, height);
        let focused_id = self.state.windows.focused().id;
        let mut focused_inset = self.state.windows.focused_inset();
        let dragging = self.state.windows.dragging();
        let hover = self.state.interaction.hover.clone();
        let (fold_left, fold_right) = self.state.windows.fold_sides(&plan.folded);
        // 子屏矩形每帧重取：宿主不报槽位就是这一帧没画，旧矩形不能继续接点击
        self.state.windows.clear_inset_rects();
        let mut stack = StackNode::new(Direction::Horizontal);
        let mut focused = None;
        for (index, placed) in plan.placed.iter().enumerate() {
            let is_focused = placed.id == focused_id;
            if index > 0 {
                let left = plan.placed[index - 1].id;
                let id = divider_id(left);
                let active = dragging == Some((left, placed.id));
                let hovered = hover.as_deref() == Some(id.as_str());
                stack = stack.child(Constraint::Length(1), rule(theme, id, hovered, active));
            }
            let screen = self
                .state
                .windows
                .screen_at(placed.id)
                .cloned()
                .expect("layout plan only contains live columns");
            let insets = self.state.windows.plans_of(placed.id, placed.rect.width);
            // 宽度 0 的子屏这一帧画不出来：先把键盘交回宿主，宿主按焦点画
            if let Some(id) = focused_inset
                && insets
                    .iter()
                    .any(|inset| inset.id == id && inset.width == 0)
            {
                self.state.windows.clear_inset_focus();
                focused_inset = None;
            }
            // 键盘住在那块子屏：宿主这一列不再算「焦点归它」，免得两处同时亮
            let keyboard_here = is_focused && focused_inset.is_none();
            let mut surface = self.render_view(
                app,
                Pane {
                    column: placed.id,
                    area: placed.rect,
                    screen: &screen,
                    focused: keyboard_here,
                    inset: false,
                    insets: &insets,
                    room: layout::inset_room(placed.rect.width, &screen),
                },
                now_ms,
            );
            // 请求面板随各列自己的对话视图画，不在这里另铺
            // 根节点交给外层 Stack，几何留在 Surface 里给浮层与光标用
            let host = std::mem::replace(&mut surface.root, Node::Empty);
            let mut layers = vec![Layer {
                node: host,
                opaque: None,
            }];
            for inset in &insets {
                // 宿主这一帧没报这个槽位就是没画：身份留着，宽回来第一帧恢复
                let Some(slot) = surface
                    .slots
                    .iter()
                    .find(|(name, _)| *name == inset.slot)
                    .map(|(_, rect)| *rect)
                else {
                    continue;
                };
                if slot.width < 2 || slot.height < 1 {
                    continue;
                }
                let area = Rect::new(
                    placed.rect.x.saturating_add(slot.x),
                    slot.y,
                    slot.width,
                    slot.height,
                );
                let view = self.render_view(
                    app,
                    Pane {
                        column: placed.id,
                        area,
                        screen: &inset.screen,
                        focused: is_focused && focused_inset == Some(inset.id),
                        inset: true,
                        insets: &[],
                        room: None,
                    },
                    now_ms,
                );
                self.state.windows.set_inset_rect(inset.id, area);
                layers.push(Layer {
                    node: Node::Area {
                        rect: slot,
                        child: Box::new(view.root),
                    },
                    opaque: Some(area),
                });
            }
            let root = match layers.len() {
                1 => layers.pop().expect("base layer").node,
                _ => Node::Layers(LayersNode { layers }),
            };
            stack = stack.child(Constraint::Length(placed.rect.width), root);
            if is_focused {
                focused = Some(surface);
            }
        }
        // 宿主这一帧没画出这块子屏：键盘不能留在看不见的地方
        if let Some(id) = focused_inset
            && self
                .state
                .windows
                .inset(id)
                .is_some_and(|inset| inset.rect.width == 0 || inset.rect.height == 0)
        {
            self.state.windows.clear_inset_focus();
        }
        Composition {
            root: fold_mark(Node::Stack(stack), fold_left, fold_right, theme, width),
            focused: focused.expect("列容器至少一列"),
            rects: plan.placed,
            folded: plan.folded,
        }
    }

    /// 一块屏：列本身或它里面的子屏，只按局部矩形排版
    fn render_view(&mut self, app: &AppState, pane: Pane<'_>, now_ms: u64) -> Surface {
        let area = pane.area;
        let cache = self.renderer.cache();
        let UiState {
            prefs,
            interaction,
            #[cfg(feature = "media")]
            media,
            windows,
            views,
            logo_art,
            ..
        } = &mut self.state;
        let cx = Cx {
            app,
            theme: prefs.theme,
            hover: interaction.hover.as_deref(),
            keymap: &prefs.keymap,
            theme_catalog: &prefs.theme_catalog,
            kernels: &prefs.kernels,
            #[cfg(feature = "media")]
            media,
            drag: interaction.drag.as_ref(),
            protocol: prefs.image_protocol,
            #[cfg(feature = "media")]
            cell_px: prefs.image_cell_px,
            #[cfg(feature = "media")]
            geometry: prefs.image_geometry,
            #[cfg(feature = "media")]
            media_mode: prefs.media_mode,
            #[cfg(feature = "media")]
            avatar: prefs.avatar,
            utc_offset_seconds: prefs.utc_offset_seconds,
            syntax: prefs.syntax,
            host_tools: &prefs.host_tools,
            logo: &prefs.logo,
            logo_art,
            system: &prefs.system,
            now_ms,
            column: pane.column,
            width: area.width,
            focused: pane.focused,
            // 子屏不拥有会话，也不挂会话级浮层：这两样都由宿主列回答
            owner: if pane.inset {
                None
            } else {
                windows.session_of(pane.column)
            },
            overlay: match pane.screen {
                Screen::Chat(session) if !pane.inset => windows.session(session),
                _ => None,
            },
            inset_room: pane.room,
            insets: pane.insets,
        };
        // 会话没了先由 `sync` 把列归位；这里兜底画落地页
        if let Screen::Chat(session) = pane.screen
            && app.sessions.get(session).is_none()
        {
            return crate::screens::launchpad::view::render_launchpad(
                views.launchpad_mut(),
                &cx,
                area,
                cache,
            );
        }
        views
            .ensure(pane.screen, pane.column)
            .render(&cx, area, cache)
    }
}

/// 一块屏要的那一列事实：落在哪个列、占哪块矩形、是不是列里的子屏
struct Pane<'a> {
    column: WindowId,
    area: Rect,
    screen: &'a Screen,
    /// 键盘与配色是否归它：非焦点列、非焦点子屏都是 false
    focused: bool,
    /// 列里的子屏：不拥有会话，也不挂会话级浮层
    inset: bool,
    /// 本列已有的子屏与右侧可给出的列数；只有宿主屏读
    insets: &'a [InsetPlan],
    room: Option<u16>,
}

/// 折叠标记：折叠列不在整帧里，页边距角上标出哪一侧还有列
///
/// 左折画 `«` 在左上角，右折画 `»` 在右上角；两侧都折就叠两个标记，
/// 宽度只剩一列时两处重合，只画左标记。标记不接点击，列的身份、绑定与
/// 返回栈都还在，宽回来就恢复
fn fold_mark(
    root: Node<'static>,
    left: bool,
    right: bool,
    theme: Theme,
    width: u16,
) -> Node<'static> {
    if !left && !right {
        return root;
    }
    let mut layers = vec![Layer {
        node: root,
        opaque: None,
    }];
    if left {
        layers.push(fold_layer(0, "«", theme));
    }
    // 宽 1 时左右都是这一格，左标记已经画过
    if right && (width > 1 || !left) {
        layers.push(fold_layer(width.saturating_sub(1), "»", theme));
    }
    Node::Layers(LayersNode { layers })
}

/// 一个角上的折叠标记：一列宽，`muted` 色压在页边距上
fn fold_layer(x: u16, glyph: &'static str, theme: Theme) -> Layer<'static> {
    Layer {
        node: Node::Area {
            rect: Rect::new(x, 0, 1, 1),
            child: Box::new(Node::Text(TextNode::styled(glyph, theme.dim()))),
        },
        opaque: None,
    }
}

/// 列间的一条竖线：一列宽，`rule` 色，底色跟内容区一致
///
/// 整列登记成拖拽源：按住它开始调宽；悬停或拖动中换成 accent 与 `┃`，告诉
/// 用户这条线是可以抓的。命中区只用于拖拽，点击本身不做动作
fn rule(theme: Theme, id: String, hovered: bool, active: bool) -> Node<'static> {
    let (line, background, glyph) = if active {
        (
            Style::new().fg(theme.accent).bg(theme.hover),
            Style::new().bg(theme.hover),
            "┃",
        )
    } else if hovered {
        (
            Style::new().fg(theme.accent).bg(theme.hover),
            Style::new().bg(theme.hover),
            "│",
        )
    } else {
        (theme.border(), theme.surface(), "│")
    };
    Node::Custom(Box::new(RuleNode {
        id,
        glyph,
        line,
        background,
    }))
}

struct RuleNode {
    id: String,
    glyph: &'static str,
    line: Style,
    background: Style,
}

impl CustomPaint for RuleNode {
    fn measure(&self, _max_width: u16, max_height: u16, _cache: &mut TextCache) -> Size {
        Size::new(1, max_height)
    }

    fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
        painter.fill(rect, self.background);
        for y in rect.y..rect.bottom() {
            painter.put_str(rect.x, y, self.glyph, self.line);
        }
        painter.add_hit(HitRegion::new(self.id.clone(), rect).cursor(CursorIcon::ResizeHorizontal));
    }
}
