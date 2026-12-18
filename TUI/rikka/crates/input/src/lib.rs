//! Input semantics: normalized events become shell actions, mouse gestures and
//! logical text selection. Raw terminal parsing lives in `tui-terminal`; this
//! crate never imports terminal crates.

use std::sync::Arc;
use std::time::Instant;

use tui_core::{Frame, HitAction, TextMap, TextPoint, TextRegion};

mod edit;
mod event;
mod keymap;
mod mouse;
mod paste;
mod selection;
mod word;

pub use edit::{EditCommand, KillTarget, Motion};
pub use event::{
    InputEvent, KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind, Point,
    Signal,
};
pub use keymap::{
    BindingError, CHAT, Chord, EDITOR, FILE_PICKER, FILES, FIXED_RESERVED, GLOBAL, KeyBinding,
    Keymap, LAUNCHPAD, MENU, OVERLAY, TRANSCRIPT, parse_chord,
};
pub use mouse::{ClickThreshold, Gesture, classify_gesture, resolve_action};
pub use paste::{CleanPaste, PASTE_LIMIT, sanitize_paste, sanitize_paste_with_limit};
pub use selection::{CopyFailure, FocusMove, SelectionMode, TextSelection};

/// Context supplied by the shell for one frame. Overlay ids are ordered
/// bottom to top; the router resolves them top-down before the screen and the
/// global layer.
#[derive(Debug, Clone, Copy)]
pub struct RouteContext<'a> {
    pub overlays: &'a [&'a str],
    pub screen: &'a str,
    pub editing: bool,
    /// 编辑键位归编辑器：方向键解析成 `Action::Edit`；不设时裸按键交给宿主换算
    pub edit_keys: bool,
    pub allow_hover: bool,
    pub caret: Option<&'a TextPoint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEffect<A> {
    Action(A),
    /// 裸 Ctrl+C：没有全局复制/退出语义，交给当前屏/浮层决定怎么处理
    ControlC,
    /// 鼠标命中：同时携带命中区 id 与连击数，供 UI 做行级/对象级分发
    Hit {
        id: String,
        /// 命中区画的时候带上的载荷，宿主按自己的动作类型取回
        action: Option<HitAction>,
        /// 同一格 500ms 内的连击次数：单击 1，双击 2。命中区与可选文字
        /// 重叠时双击归选词，不派发 hit；要双击的命中区得画在不可选文字上
        count: u8,
    },
    Key(KeyEvent),
    Mouse(MouseEvent),
    /// 左键按下：报位置与按下点的命中 id。点了哪一列由宿主按几何判定，
    /// 浮层不把它当「点到自己身外」——那次判定只认抬起
    Press {
        point: Point,
        hit: Option<String>,
    },
    /// 按下点有命中区、移动越过阈值、且不是文本拖选：拖拽经过这里
    DragOver {
        point: Point,
    },
    /// 拖拽松手；这一次不再补发 `Hit`
    Drop {
        point: Point,
    },
    /// `Esc` 与失焦打断拖拽
    DragCancel,
    Focus(bool),
    Resize {
        width: u16,
        height: u16,
    },
    Scroll {
        /// 指针位置：滚哪一块按几何判定，`target` 只对浮层与列表有意义
        point: Point,
        target: Option<String>,
        lines: i32,
    },
    /// 编辑区拖选越过可见窗口：`edge` 为 `None` 表示回到区内或拖选结束
    Drag {
        region: String,
        edge: Option<DragEdge>,
    },
    /// 正文拖选越过选区 surface 的可见范围；滚动由宿主推进，端点由
    /// [`InputRouter::extend_drag`] 在滚动后的新帧上钉住
    SelectionDrag {
        surface: String,
        edge: Option<DragEdge>,
    },
    SelectionChanged,
    /// 编辑区落点：`extend` 保持 anchor 扩选，`repeat` 是同格连击数（2 选词、3 全选）
    Caret {
        point: TextPoint,
        extend: bool,
        repeat: u8,
    },
    CopyText(String),
    CopyRefused(CopyFailure),
    /// 右键落在没有正文选区的地方：复制输入位自己的选区并取消它。输入位的
    /// 选区归 UI（`Editor`），输入层只报意图；没有选区时 UI 什么也不做
    CopyFocus,
    Hover(Option<String>),
    Paste(CleanPaste),
}

/// 拖选贴边方向：指针越过可见窗口的上/下边界
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragEdge {
    Up,
    Down,
}

/// 贴边中的正文拖选：指针离开了选区所属 surface 的可见范围
struct SelectionEdge {
    surface: Arc<str>,
    edge: DragEdge,
    /// 上一帧钉到的落点；同一帧重复推进直接跳过
    point: Option<TextPoint>,
}

struct ClickTarget {
    id: String,
    action: Option<HitAction>,
}

struct PressContext {
    hit: Option<ClickTarget>,
    text: Option<TextPoint>,
    count: u8,
    shift: bool,
    /// 按下前已有选区：这次单击只负责取消选区，不派发命中区
    dismissed: bool,
    /// 按下落在编辑区：拖动只移动编辑光标，不启动正文选区
    edit: bool,
}

pub struct InputRouter<A> {
    keymap: Keymap<A>,
    mouse: mouse::MouseState,
    selection: TextSelection,
    press: Option<PressContext>,
    threshold: ClickThreshold,
    /// 正文拖选贴边：`Some` 时指针在选区 surface 的可见范围之外
    drag_edge: Option<SelectionEdge>,
}

impl<A: Clone> InputRouter<A> {
    pub fn new(keymap: Keymap<A>) -> Self {
        Self {
            keymap,
            mouse: mouse::MouseState::default(),
            selection: TextSelection::default(),
            press: None,
            threshold: ClickThreshold::default(),
            drag_edge: None,
        }
    }

    pub fn keymap(&self) -> &Keymap<A> {
        &self.keymap
    }

    pub fn keymap_mut(&mut self) -> &mut Keymap<A> {
        &mut self.keymap
    }

    pub fn selection(&self) -> &TextSelection {
        &self.selection
    }

    pub fn selection_mut(&mut self) -> &mut TextSelection {
        &mut self.selection
    }

    pub fn handle(
        &mut self,
        event: &InputEvent,
        frame: &Frame,
        context: &RouteContext<'_>,
        now: Instant,
    ) -> Vec<InputEffect<A>> {
        match event {
            InputEvent::Key(key) => self.handle_key(*key, frame, context),
            InputEvent::Mouse(mouse) => self.handle_mouse(*mouse, frame, context, now),
            InputEvent::Paste(raw) => vec![InputEffect::Paste(sanitize_paste(raw))],
            InputEvent::Focus(focused) => {
                let mut effects = vec![InputEffect::Focus(*focused)];
                if !focused {
                    let had_drag = self.selection.is_active() && self.selection.is_dragging();
                    let hit_drag = self.press.as_ref().is_some_and(|press| {
                        press.hit.is_some() && press.text.is_none() && !press.edit
                    });
                    self.mouse.reset();
                    self.press = None;
                    effects.extend(self.take_drag_edge());
                    if had_drag {
                        self.selection.clear();
                        effects.push(InputEffect::SelectionChanged);
                    }
                    if hit_drag {
                        effects.push(InputEffect::DragCancel);
                    }
                    if let Some(hover) = self.mouse.clear_hover() {
                        effects.push(InputEffect::Hover(hover));
                    }
                }
                effects
            }
            InputEvent::Resize { width, height } => vec![InputEffect::Resize {
                width: *width,
                height: *height,
            }],
            // 终止信号由宿主在进 router 前截走；这里保持空产物，避免把信号
            // 误当成普通输入再分派一次
            InputEvent::Signal(_) => Vec::new(),
        }
    }

    fn handle_key(
        &mut self,
        key: KeyEvent,
        frame: &Frame,
        context: &RouteContext<'_>,
    ) -> Vec<InputEffect<A>> {
        // 屏与键位表只认 BackTab：win32 记录（`?9001h`）与 modifyOtherKeys 会把
        // Shift+Tab 报成 Tab+Shift，在这里统一掉
        let key = normalize_key(key);
        if key.code == KeyCode::Esc && (self.press.is_some() || self.selection.is_active()) {
            let dragging = self
                .press
                .as_ref()
                .is_some_and(|press| press.hit.is_some() && press.text.is_none() && !press.edit);
            self.mouse.reset();
            self.press = None;
            self.selection.clear();
            let mut effects = vec![InputEffect::SelectionChanged];
            effects.extend(self.take_drag_edge());
            if dragging {
                effects.push(InputEffect::DragCancel);
            }
            return effects;
        }
        // 编辑态下 Shift+方向属于文本扩选，由编辑器接手；只有非编辑态才落到正文选区。
        // 闸门用 `editing` 而不是 `edit_keys`：没有键位表的输入位（搜索、重命名）
        // 也一样收扩选，否则 Shift 会被当成正文选区起点
        if !context.editing
            && key.modifiers.shift
            && let Some(movement) = focus_move(key.code)
        {
            if !self.selection.is_active() {
                let Some(caret) = context.caret.cloned() else {
                    return vec![InputEffect::Key(key)];
                };
                self.selection
                    .start_from(frame.texts(), caret.clone(), caret);
            }
            self.selection.move_focus(frame.texts(), movement);
            return vec![InputEffect::SelectionChanged];
        }
        // 裸 Ctrl+C 不是全局复制/退出命令：正文选区还热时先复制，否则作为
        // `ControlC` 消息沿焦点链上送，由视图或浮层决定关闭、清空还是退出
        if matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
            && key.modifiers == Modifiers::ctrl()
        {
            if self.selection.is_active() {
                return self.copy_and_clear(frame.texts());
            }
            return vec![InputEffect::ControlC];
        }
        let contexts = route_contexts(context);
        let action = self
            .keymap
            .resolve(&contexts, Chord::from_event(key))
            .cloned();
        let Some(action) = action else {
            return vec![InputEffect::Key(key)];
        };
        vec![InputEffect::Action(action)]
    }

    fn handle_mouse(
        &mut self,
        mouse: MouseEvent,
        frame: &Frame,
        context: &RouteContext<'_>,
        now: Instant,
    ) -> Vec<InputEffect<A>> {
        let point = Point {
            x: mouse.x,
            y: mouse.y,
        };
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.mouse_down(point, mouse.modifiers, frame, context, now)
            }
            MouseEventKind::Up(MouseButton::Left) => self.mouse_up(mouse, now),
            MouseEventKind::Down(MouseButton::Right) => self.right_click(frame),
            // 右键抬起没有后续：复制在按下那一下已经交付
            MouseEventKind::Up(MouseButton::Right) => Vec::new(),
            MouseEventKind::Move => self.mouse_moved(point, frame, context),
            MouseEventKind::Drag(_) => self.mouse_move(point, frame, context),
            MouseEventKind::ScrollUp => self.scroll(point, -3, frame),
            MouseEventKind::ScrollDown => self.scroll(point, 3, frame),
            _ => vec![InputEffect::Mouse(mouse)],
        }
    }

    /// 新的一次按下先收掉上一次的贴边状态：没收到抬起（终端丢事件）时
    /// 不能让上一轮继续推进
    fn mouse_down(
        &mut self,
        point: Point,
        modifiers: Modifiers,
        frame: &Frame,
        context: &RouteContext<'_>,
        now: Instant,
    ) -> Vec<InputEffect<A>> {
        let mut effects = self.take_drag_edge();
        effects.extend(self.mouse_down_inner(point, modifiers, frame, context, now));
        effects
    }

    fn mouse_down_inner(
        &mut self,
        point: Point,
        modifiers: Modifiers,
        frame: &Frame,
        context: &RouteContext<'_>,
        now: Instant,
    ) -> Vec<InputEffect<A>> {
        let count = self.mouse.press(point, now);
        let text = self.text_point(frame, point);
        // 兜底命中区只承接空白格：这格上有画在它上层的可选文字时，落点归文字，
        // 面板里的输入位靠这条拿 caret；遮罩背后的下层文字仍被挡住
        let hit = frame
            .hits()
            .hit_test(point.x, point.y)
            .filter(|region| region.enabled)
            .filter(|region| !region.fallback || !text_over(frame, text.as_ref(), region.z))
            .map(|region| ClickTarget {
                id: region.id.clone(),
                action: region.action.clone(),
            });
        // 有选区时单击只取消选区；双击、三击与 Shift+click 仍按选区手势走
        let dismissed = !modifiers.shift && self.selection.is_active();
        // 落在编辑区：正文选区让位，点击定位、拖动扩选、连击选词都交给编辑器
        let edit = context.editing
            && text.as_ref().is_some_and(|text| {
                context
                    .caret
                    .as_ref()
                    .is_some_and(|caret| caret.region == text.region)
            });
        if edit {
            self.selection.clear();
            let mut effects = vec![InputEffect::Press {
                point,
                hit: hit.as_ref().map(|hit| hit.id.clone()),
            }];
            let point = text.clone();
            self.press = Some(PressContext {
                hit,
                text,
                count,
                shift: modifiers.shift,
                dismissed: false,
                edit: true,
            });
            let Some(point) = point else {
                return effects;
            };
            effects.push(InputEffect::Caret {
                point,
                extend: modifiers.shift,
                repeat: count,
            });
            return effects;
        }

        if !modifiers.shift {
            self.selection.clear();
        }
        let mut effects = vec![InputEffect::Press {
            point,
            hit: hit.as_ref().map(|hit| hit.id.clone()),
        }];
        if count >= 2
            && let Some(point) = text.as_ref()
        {
            let mode = if count == 2 {
                SelectionMode::Word
            } else {
                SelectionMode::Line
            };
            let span = match mode {
                SelectionMode::Word => self.selection.word_span(frame.texts(), point),
                _ => self.selection.line_span(frame.texts(), point),
            };
            if let Some((lo, hi)) = span {
                self.selection.start_span(frame.texts(), lo, hi, mode);
                effects.push(InputEffect::SelectionChanged);
            }
        } else if modifiers.shift {
            if let Some(clicked) = text.clone() {
                let anchor = self
                    .selection
                    .anchor()
                    .cloned()
                    .or_else(|| context.caret.cloned())
                    .unwrap_or_else(|| clicked.clone());
                self.selection.start_from(frame.texts(), anchor, clicked);
                effects.push(InputEffect::SelectionChanged);
            }
        } else if let Some(text) = text.clone() {
            self.selection.start(frame.texts(), text);
        }
        self.press = Some(PressContext {
            hit,
            text,
            count,
            shift: modifiers.shift,
            dismissed,
            edit: false,
        });
        effects
    }

    fn mouse_move(
        &mut self,
        point: Point,
        frame: &Frame,
        context: &RouteContext<'_>,
    ) -> Vec<InputEffect<A>> {
        if self.mouse.is_pressed() {
            if !self.mouse.drag_to(point) {
                return Vec::new();
            }
            let Some(press) = &self.press else {
                return Vec::new();
            };
            if press.edit {
                let Some(origin) = press.text.as_ref() else {
                    return Vec::new();
                };
                // 越过可见窗口的上下边界：只报贴边，落点由宿主的滚动推进给出；
                // 区内照旧交付光标，拖出别的文本块则原地停住
                let edge = drag_edge(frame, &origin.region, point);
                let mut effects = vec![InputEffect::Drag {
                    region: origin.region.clone(),
                    edge,
                }];
                if edge.is_some() {
                    return effects;
                }
                let Some(focus) = frame.texts().point_at(point.x, point.y) else {
                    return effects;
                };
                if origin.region != focus.region {
                    return effects;
                }
                effects.push(InputEffect::Caret {
                    point: focus,
                    extend: true,
                    repeat: 1,
                });
                return effects;
            }
            if press.text.is_none() {
                // 非文本拖拽：命中区就是拖拽源，UI 按 id 认它
                return if press.hit.is_some() {
                    vec![InputEffect::DragOver { point }]
                } else {
                    Vec::new()
                };
            }
            // 越过选区可见范围：只报贴边方向，落点由宿主滚动后逐帧钉住；
            // 区内照旧把落点交给选区
            let edge = self
                .selection
                .surface()
                .and_then(|surface| surface_edge(frame, surface, point));
            let mut effects = Vec::new();
            if edge != self.drag_edge.as_ref().map(|state| state.edge) {
                match edge {
                    Some(edge) => {
                        let Some(surface) = self.selection.surface().map(Arc::<str>::from) else {
                            return Vec::new();
                        };
                        self.drag_edge = Some(SelectionEdge {
                            surface: Arc::clone(&surface),
                            edge,
                            point: None,
                        });
                        effects.push(InputEffect::SelectionDrag {
                            surface: surface.as_ref().to_owned(),
                            edge: Some(edge),
                        });
                    }
                    None => effects.extend(self.take_drag_edge()),
                }
            }
            if edge.is_some() {
                // 先按当帧钉一次：内容不够滚或已经贴顶时，不会再出帧，选区不能停在半路
                if self.extend_drag(frame.texts()) {
                    effects.push(InputEffect::SelectionChanged);
                }
                return effects;
            }
            let Some(surface) = self.selection.surface() else {
                return effects;
            };
            let Some(focus) = frame.texts().point_at_surface(point.x, point.y, surface) else {
                return effects;
            };
            match self.selection.mode() {
                SelectionMode::Word => self.selection.extend_word(frame.texts(), focus),
                SelectionMode::Line => self.selection.extend_line(frame.texts(), focus),
                SelectionMode::Char => self.selection.extend(frame.texts(), focus),
            }
            effects.push(InputEffect::SelectionChanged);
            return effects;
        }
        let target = frame
            .hits()
            .hit_test(point.x, point.y)
            .map(|region| region.hover_id().to_owned());
        // 编辑态不给悬停聚焦，但指针落在命中区上时仍要派发：按钮的悬停底色
        // 与可点提示都靠它，空白处的悬停照旧不产生事件
        let enabled = context.allow_hover && (!context.editing || target.is_some());
        let change = if enabled {
            self.mouse.set_hover(target)
        } else {
            self.mouse.clear_hover()
        };
        change.map(InputEffect::Hover).into_iter().collect()
    }

    /// 无按键的移动说明按钮已经松开；终端如果把抬起弄丢了，这里补一次收尾，
    /// 否则选区会一直跟着指针走
    fn mouse_moved(
        &mut self,
        point: Point,
        frame: &Frame,
        context: &RouteContext<'_>,
    ) -> Vec<InputEffect<A>> {
        if !self.mouse.is_pressed() {
            return self.mouse_move(point, frame, context);
        }
        let mut effects = self.abandon_press();
        effects.extend(self.mouse_move(point, frame, context));
        effects
    }

    /// 抬起没送到时的收尾，只做手势结束，不补发命中区动作或文件投放
    fn abandon_press(&mut self) -> Vec<InputEffect<A>> {
        self.mouse.reset();
        let mut effects = self.take_drag_edge();
        let Some(press) = self.press.take() else {
            return effects;
        };
        if press.edit {
            if let Some(text) = press.text {
                effects.push(InputEffect::Drag {
                    region: text.region,
                    edge: None,
                });
            }
            return effects;
        }
        if press.hit.is_some() && press.text.is_none() {
            effects.push(InputEffect::DragCancel);
        }
        if press.text.is_some() && self.selection.is_active() {
            effects.extend(self.end_selection());
            return effects;
        }
        if press.dismissed {
            effects.push(InputEffect::SelectionChanged);
        }
        effects
    }

    fn mouse_up(&mut self, mouse: MouseEvent, now: Instant) -> Vec<InputEffect<A>> {
        let mut effects = self.mouse_up_inner(mouse, now);
        effects.extend(self.take_drag_edge());
        effects
    }

    fn mouse_up_inner(&mut self, mouse: MouseEvent, now: Instant) -> Vec<InputEffect<A>> {
        let point = Point {
            x: mouse.x,
            y: mouse.y,
        };
        let release = self.mouse.release(point, now, self.threshold);
        let Some(press) = self.press.take() else {
            return Vec::new();
        };
        // 编辑区的落点在按下与拖动时已经交付，抬起只负责结束贴边推进
        if press.edit {
            self.selection.clear();
            return press.text.map_or_else(Vec::new, |text| {
                vec![InputEffect::Drag {
                    region: text.region,
                    edge: None,
                }]
            });
        }
        if release.dragged {
            if press.text.is_none() && press.hit.is_some() {
                return vec![InputEffect::Drop { point }];
            }
            if press.text.is_some() && self.selection.is_active() {
                return self.end_selection();
            }
            // 拖到不可选内容上也会清掉旧选区，补一次重绘
            if press.dismissed {
                return vec![InputEffect::SelectionChanged];
            }
            return Vec::new();
        }
        if press.shift && self.selection.is_active() {
            return self.end_selection();
        }
        if press.count >= 2 && press.text.is_some() {
            return self.end_selection();
        }
        // 有选区时的单击只取消选区，不触发命中区动作
        if press.dismissed {
            self.selection.clear();
            if let Some(text) = press.text {
                return vec![
                    InputEffect::Caret {
                        point: text,
                        extend: false,
                        repeat: 1,
                    },
                    InputEffect::SelectionChanged,
                ];
            }
            if press.hit.is_some() {
                return vec![InputEffect::SelectionChanged];
            }
            return vec![InputEffect::SelectionChanged, InputEffect::Mouse(mouse)];
        }
        if let Some(hit) = press.hit {
            self.selection.clear();
            return vec![InputEffect::Hit {
                id: hit.id,
                action: hit.action,
                count: press.count,
            }];
        }
        if let Some(text) = press.text {
            self.selection.clear();
            return vec![
                InputEffect::Caret {
                    point: text,
                    extend: false,
                    repeat: 1,
                },
                InputEffect::SelectionChanged,
            ];
        }
        // 没有命中区也没有可选文字的单击交给上层，供浮层判断“点了别处”
        vec![InputEffect::Mouse(mouse)]
    }

    fn scroll(&self, point: Point, lines: i32, frame: &Frame) -> Vec<InputEffect<A>> {
        let target = frame
            .hits()
            .hit_test(point.x, point.y)
            .map(|region| region.id.clone());
        vec![InputEffect::Scroll {
            point,
            target,
            lines,
        }]
    }

    /// 右键就是复制：正文选区先取，取完连高亮一起收；没有正文选区时把机会
    /// 交给输入位自己的选区（`CopyFocus`），两种选区共用一个手势
    fn right_click(&mut self, frame: &Frame) -> Vec<InputEffect<A>> {
        if self.selection.is_active() {
            self.copy_and_clear(frame.texts())
        } else {
            vec![InputEffect::CopyFocus]
        }
    }

    /// 复制并取消选区。复制失败也照样收：留着的选区只会再失败一次
    fn copy_and_clear(&mut self, texts: &TextMap) -> Vec<InputEffect<A>> {
        let copied = self.selection.copy(texts);
        let repaint = InputEffect::SelectionChanged;
        let mut effects = self.take_drag_edge();
        match copied {
            Ok(text) => effects.extend([InputEffect::CopyText(text), repaint]),
            Err(failure) => effects.extend([InputEffect::CopyRefused(failure), repaint]),
        }
        effects
    }

    /// 收掉贴边状态：还在贴边时给宿主一条 `None`，逐帧推进到此为止
    fn take_drag_edge(&mut self) -> Vec<InputEffect<A>> {
        let Some(state) = self.drag_edge.take() else {
            return Vec::new();
        };
        vec![InputEffect::SelectionDrag {
            surface: state.surface.as_ref().to_owned(),
            edge: None,
        }]
    }

    /// 贴边拖选逐帧推进：把焦点钉在滚动后视口的首/末行
    ///
    /// 每帧调用是安全的：落点没变就直接返回。滚动由宿主做，这里只让选区跟着
    /// 新露出来的行长出去——否则停手前的最后一行永远选不进去
    pub fn extend_drag(&mut self, texts: &TextMap) -> bool {
        let Some(state) = self.drag_edge.as_ref() else {
            return false;
        };
        let surface = Arc::clone(&state.surface);
        let edge = state.edge;
        let pinned = state.point.clone();
        let Some(point) = edge_point(texts, surface.as_ref(), edge) else {
            return false;
        };
        if pinned.as_ref() == Some(&point) {
            return false;
        }
        match self.selection.mode() {
            SelectionMode::Word => self.selection.extend_word(texts, point.clone()),
            SelectionMode::Line => self.selection.extend_line(texts, point.clone()),
            SelectionMode::Char => self.selection.extend(texts, point.clone()),
        }
        if let Some(state) = self.drag_edge.as_mut() {
            state.point = Some(point);
        }
        true
    }

    /// 松开：只结束手势，选区留着等右键或 Ctrl+C
    fn end_selection(&mut self) -> Vec<InputEffect<A>> {
        self.selection.settle();
        vec![InputEffect::SelectionChanged]
    }

    /// Selectable text is only reachable when no higher layer covers the point.
    fn text_point(&self, frame: &Frame, point: Point) -> Option<TextPoint> {
        let text = frame.texts().point_at(point.x, point.y)?;
        let region = frame.texts().region(&text.region)?;
        if let Some(hit) = frame.hits().hit_test(point.x, point.y)
            && hit.z > region.z
        {
            return None;
        }
        if frame
            .hits()
            .blockers()
            .any(|blocker| blocker.z > region.z && blocker.rect.contains(point.x, point.y))
        {
            return None;
        }
        Some(text)
    }
}

/// 指针相对编辑区可见窗口的位置：只有上下越界才算贴边
fn drag_edge(frame: &Frame, region: &str, point: Point) -> Option<DragEdge> {
    let area = frame.texts().region(region)?.rect;
    if point.y < area.y {
        Some(DragEdge::Up)
    } else if point.y >= area.bottom() {
        Some(DragEdge::Down)
    } else {
        None
    }
}

/// 指针相对正文选区表面的位置：只有上下越出已绘制范围才算贴边
fn surface_edge(frame: &Frame, surface: &str, point: Point) -> Option<DragEdge> {
    let bounds = frame.texts().surface_bounds(surface)?;
    if point.y < bounds.y {
        Some(DragEdge::Up)
    } else if point.y >= bounds.bottom() {
        Some(DragEdge::Down)
    } else {
        None
    }
}

/// 视口首/末行在选区表面上的落点：贴边时把焦点钉在这里
fn edge_point(texts: &TextMap, surface: &str, edge: DragEdge) -> Option<TextPoint> {
    let mut best: Option<&TextRegion> = None;
    for region in texts.regions() {
        if region.surface.as_ref() != surface {
            continue;
        }
        let better = match (best, edge) {
            (None, _) => true,
            (Some(best), DragEdge::Up) => (region.rect.y, region.flow) < (best.rect.y, best.flow),
            (Some(best), DragEdge::Down) => {
                (region.rect.bottom(), region.flow) > (best.rect.bottom(), best.flow)
            }
        };
        if better {
            best = Some(region);
        }
    }
    let region = best?;
    let row = match edge {
        DragEdge::Up => region.rows.iter().min_by_key(|row| row.y)?,
        DragEdge::Down => region.rows.iter().max_by_key(|row| row.y)?,
    };
    Some(TextPoint {
        region: region.id.clone(),
        offset: match edge {
            DragEdge::Up => row.range.start,
            DragEdge::Down => row.range.end,
        },
    })
}

fn route_contexts<'a>(context: &'a RouteContext<'_>) -> Vec<&'a str> {
    let mut contexts = Vec::with_capacity(context.overlays.len() + 3);
    contexts.extend(context.overlays.iter().rev().copied());
    contexts.push(context.screen);
    // 编辑键位排在屏之后：屏自己的 Tab、Enter 仍然优先，方向键与 Shift 才归编辑器
    if context.edit_keys {
        contexts.push(keymap::EDITOR);
    }
    contexts.push(keymap::GLOBAL);
    contexts
}

/// 落点上的可选文字是否画在这层命中区之上：兜底遮罩据此让位
///
/// 只认层不认「这格有字」：遮罩背后正文的 region 也会落在同一格上，
/// 那种不能算进去，否则点面板留白就成了点正文
fn text_over(frame: &Frame, text: Option<&TextPoint>, z: u16) -> bool {
    text.and_then(|text| frame.texts().region(&text.region))
        .is_some_and(|region| region.z > z)
}

/// Shift+Tab 的两种终端编码：VT 序列给 `BackTab`，win32 记录与
/// modifyOtherKeys 给 `Tab` + Shift。语义层统一成 `BackTab`，
/// 屏、浮层与键位表只处理这一种
fn normalize_key(mut key: KeyEvent) -> KeyEvent {
    if key.code == KeyCode::Tab && key.modifiers.shift && !key.modifiers.ctrl && !key.modifiers.alt
    {
        key.code = KeyCode::BackTab;
    }
    key
}

fn focus_move(code: KeyCode) -> Option<FocusMove> {
    match code {
        KeyCode::Left => Some(FocusMove::Left),
        KeyCode::Right => Some(FocusMove::Right),
        KeyCode::Up => Some(FocusMove::Up),
        KeyCode::Down => Some(FocusMove::Down),
        KeyCode::Home => Some(FocusMove::LineStart),
        KeyCode::End => Some(FocusMove::LineEnd),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_core::{HitAction, HitRegion, Rect, Style, TextNode, TextSpan, WrapMode};
    use tui_render::{
        Constraint, CustomPaint, Direction, Layer, LayersNode, Node, Painter, Renderer, Size,
        StackNode, TextCache,
    };

    /// 测试用键位表：只铺用例按到的和弦，动作名就是断言里出现的字符串
    fn router() -> InputRouter<&'static str> {
        let mut keymap = Keymap::empty();
        keymap.push(
            GLOBAL,
            Chord::new(KeyCode::Char('d'), Modifiers::ctrl()),
            "quit",
        );
        keymap.push(
            GLOBAL,
            Chord::new(
                KeyCode::Char('e'),
                Modifiers {
                    shift: true,
                    ctrl: true,
                    alt: false,
                },
            ),
            "expand_draft",
        );
        InputRouter::new(keymap)
    }

    fn frame(text: &'static str, width: u16, height: u16) -> Frame {
        let mut node = Node::Text(
            TextNode::plain(text)
                .wrap(WrapMode::NoWrap)
                .selectable("body"),
        );
        Renderer::new().render(width, height, &mut node)
    }

    /// 正文式帧：顶上一行页边距，往下每行一块文本；surface 与行 id 和生产一致
    fn transcript_frame(lines: usize) -> Frame {
        let mut stack =
            StackNode::new(Direction::Vertical).child(Constraint::Length(1), Node::Empty);
        for index in 0..lines {
            stack = stack.child(
                Constraint::Length(1),
                Node::Text(
                    TextNode::plain(format!("line {index:02}"))
                        .wrap(WrapMode::NoWrap)
                        .selectable_in("transcript", format!("transcript-{index}"), index as u32),
                ),
            );
        }
        let mut node = Node::Stack(stack);
        Renderer::new().render(12, lines as u16 + 1, &mut node)
    }

    fn key(code: KeyCode, modifiers: Modifiers) -> InputEvent {
        InputEvent::Key(KeyEvent { code, modifiers })
    }

    fn mouse(kind: MouseEventKind, x: u16, y: u16) -> InputEvent {
        mouse_with(kind, x, y, Modifiers::NONE)
    }

    fn mouse_with(kind: MouseEventKind, x: u16, y: u16, modifiers: Modifiers) -> InputEvent {
        InputEvent::Mouse(MouseEvent {
            kind,
            x,
            y,
            modifiers,
        })
    }

    fn context() -> RouteContext<'static> {
        RouteContext {
            overlays: &[],
            screen: "lab",
            editing: false,
            edit_keys: false,
            allow_hover: true,
            caret: None,
        }
    }

    #[test]
    fn a_hit_drag_reports_over_and_drop_without_a_click() {
        let mut node = Node::Text(
            TextNode::from_spans(vec![TextSpan::new("row", Style::default()).hit("row:0")])
                .wrap(WrapMode::NoWrap),
        );
        let frame = Renderer::new().render(10, 1, &mut node);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        let press = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        assert!(
            matches!(press.as_slice(), [InputEffect::Press { hit: Some(id), .. }] if id == "row:0"),
            "{press:?}"
        );
        let over = router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 5, 0),
            &frame,
            &ctx,
            now,
        );
        assert_eq!(
            over,
            vec![InputEffect::DragOver {
                point: Point { x: 5, y: 0 }
            }]
        );
        let up = router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 5, 0),
            &frame,
            &ctx,
            now,
        );
        assert_eq!(
            up,
            vec![InputEffect::Drop {
                point: Point { x: 5, y: 0 }
            }]
        );
        assert!(
            !up.iter()
                .any(|effect| matches!(effect, InputEffect::Hit { .. })),
            "拖拽松手不再补发 Hit"
        );
    }

    #[test]
    fn esc_during_a_hit_drag_cancels_it() {
        let mut node = Node::Text(
            TextNode::from_spans(vec![TextSpan::new("row", Style::default()).hit("row:0")])
                .wrap(WrapMode::NoWrap),
        );
        let frame = Renderer::new().render(10, 1, &mut node);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        let effects = router.handle(&key(KeyCode::Esc, Modifiers::NONE), &frame, &ctx, now);
        assert!(effects.contains(&InputEffect::DragCancel), "{effects:?}");
    }

    #[test]
    fn a_plain_click_still_dispatches_the_hit() {
        let mut node = Node::Text(
            TextNode::from_spans(vec![TextSpan::new("row", Style::default()).hit("row:0")])
                .wrap(WrapMode::NoWrap),
        );
        let frame = Renderer::new().render(10, 1, &mut node);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        let effects = router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        assert!(
            matches!(effects.as_slice(), [InputEffect::Hit { id, count: 1, .. }] if id == "row:0"),
            "{effects:?}"
        );
    }

    /// 面板遮罩：挡住下层命中区，并在同一矩形上登记兜底命中区
    struct Shield(&'static str);

    impl CustomPaint for Shield {
        fn measure(&self, _max_width: u16, _max_height: u16, _cache: &mut TextCache) -> Size {
            Size::ZERO
        }

        fn paint(&self, rect: Rect, painter: &mut Painter<'_>) {
            painter.block(rect);
            painter.add_hit(HitRegion::new(self.0, rect).fallback());
        }
    }

    /// 一层遮罩一层可选文字（文字只占左四格，右边是留白）；`text_first` 把
    /// 文字压到遮罩下面，模拟浮层背后的正文
    fn shielded(text_first: bool) -> Frame {
        let text = Node::Area {
            rect: Rect::new(0, 0, 4, 1),
            child: Box::new(Node::Text(
                TextNode::plain("abcd")
                    .wrap(WrapMode::NoWrap)
                    .selectable("search"),
            )),
        };
        let shield: Node<'static> = Node::Custom(Box::new(Shield("panel")));
        let layers = if text_first {
            vec![
                Layer {
                    node: text,
                    opaque: None,
                },
                Layer {
                    node: shield,
                    opaque: None,
                },
            ]
        } else {
            vec![
                Layer {
                    node: shield,
                    opaque: None,
                },
                Layer {
                    node: text,
                    opaque: None,
                },
            ]
        };
        let mut node = Node::Layers(LayersNode { layers });
        Renderer::new().render(10, 1, &mut node)
    }

    fn click_at(
        router: &mut InputRouter<&'static str>,
        frame: &Frame,
        x: u16,
    ) -> Vec<InputEffect<&'static str>> {
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), x, 0),
            frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), x, 0),
            frame,
            &ctx,
            now,
        )
    }

    #[test]
    fn a_fallback_hit_yields_to_text_painted_above_it() {
        let frame = shielded(false);
        let effects = click_at(&mut router(), &frame, 1);
        assert!(
            matches!(effects.first(), Some(InputEffect::Caret { point, .. }) if point.region == "search"),
            "{effects:?}"
        );
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, InputEffect::Hit { .. })),
            "遮罩不该抢走输入位: {effects:?}"
        );
    }

    #[test]
    fn a_fallback_hit_still_takes_the_blank_cells() {
        let frame = shielded(false);
        let effects = click_at(&mut router(), &frame, 8);
        assert!(
            matches!(effects.as_slice(), [InputEffect::Hit { id, count: 1, .. }] if id == "panel"),
            "留白仍归遮罩: {effects:?}"
        );
    }

    #[test]
    fn text_under_a_fallback_hit_stays_blocked() {
        let frame = shielded(true);
        let effects = click_at(&mut router(), &frame, 1);
        assert!(
            matches!(effects.as_slice(), [InputEffect::Hit { id, .. }] if id == "panel"),
            "遮罩背后的正文不该被点到: {effects:?}"
        );
    }

    #[test]
    fn unbound_keys_pass_through() {
        let frame = frame("abc", 10, 1);
        let mut router = router();
        let effects = router.handle(
            &key(KeyCode::Char('x'), Modifiers::NONE),
            &frame,
            &context(),
            Instant::now(),
        );
        assert_eq!(
            effects,
            vec![InputEffect::Key(KeyEvent {
                code: KeyCode::Char('x'),
                modifiers: Modifiers::NONE
            })]
        );
    }

    #[test]
    fn disabled_regions_do_not_dispatch() {
        let mut hit = tui_core::HitMap::default();
        hit.push(HitRegion::new("disabled", Rect::new(0, 0, 4, 1)).enabled(false));
        assert!(resolve_action(&hit, 1, 0).is_none());
    }

    #[test]
    fn topmost_enabled_region_wins() {
        let mut hit = tui_core::HitMap::default();
        hit.push(HitRegion::new("base", Rect::new(0, 0, 4, 1)).action(HitAction::new("send")));
        hit.push(
            HitRegion::new("overlay", Rect::new(1, 0, 2, 1))
                .action(HitAction::new("switch"))
                .z(2),
        );
        assert_eq!(
            resolve_action(&hit, 2, 0)
                .as_ref()
                .and_then(|payload| payload.get::<&'static str>())
                .copied(),
            Some("switch")
        );
    }

    #[test]
    fn a_drag_only_selects_and_the_right_click_copies() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let start = Instant::now();
        let ctx = context();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            start,
        );
        router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 5, 0),
            &frame,
            &ctx,
            start,
        );
        let effects = router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 5, 0),
            &frame,
            &ctx,
            start,
        );
        assert_eq!(effects, vec![InputEffect::SelectionChanged]);
        assert!(router.selection().is_active(), "松开不复制，选区留着");

        let effects = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Right), 3, 0),
            &frame,
            &ctx,
            start,
        );
        assert_eq!(
            effects,
            vec![
                InputEffect::CopyText("hello".to_owned()),
                InputEffect::SelectionChanged,
            ]
        );
        assert!(!router.selection().is_active(), "复制后选区收起");
    }

    #[test]
    fn a_motion_without_a_button_ends_a_drag_whose_release_was_lost() {
        let frame = frame("hello world", 20, 1);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 5, 0),
            &frame,
            &ctx,
            now,
        );
        let focus = router.selection().focus().cloned().expect("focus");

        // 终端丢了抬起：后面的无按键移动必须收尾，不能继续扩选
        router.handle(&mouse(MouseEventKind::Move, 10, 0), &frame, &ctx, now);
        assert_eq!(router.selection().focus(), Some(&focus), "选区不能跟着走");
        assert!(!router.selection().is_dragging(), "拖动状态要收掉");

        router.handle(&mouse(MouseEventKind::Move, 15, 0), &frame, &ctx, now);
        assert_eq!(router.selection().focus(), Some(&focus), "后续移动也不动");
        assert!(router.selection().is_active(), "选区本身保留");
    }

    #[test]
    fn dragging_above_the_transcript_reports_the_top_edge() {
        let frame = transcript_frame(6);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 3),
            &frame,
            &ctx,
            now,
        );
        // y=0 是页边距，落在正文第一行之上
        let effects = router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        assert_eq!(
            effects[0],
            InputEffect::SelectionDrag {
                surface: "transcript".to_owned(),
                edge: Some(DragEdge::Up),
            }
        );
        // 贴边那一刻就按当帧钉一次：内容不够滚时不会再出帧
        assert_eq!(effects.last(), Some(&InputEffect::SelectionChanged));
        // 回到区内：补一条 None，之后的移动照常扩选
        let effects = router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 0, 4),
            &frame,
            &ctx,
            now,
        );
        assert_eq!(
            effects[0],
            InputEffect::SelectionDrag {
                surface: "transcript".to_owned(),
                edge: None,
            }
        );
        assert_eq!(effects.last(), Some(&InputEffect::SelectionChanged));
        // 抬起不再补：贴边状态在回到区内时就收掉了
        let effects = router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 0, 4),
            &frame,
            &ctx,
            now,
        );
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, InputEffect::SelectionDrag { .. }))
        );
    }

    #[test]
    fn the_edge_pins_the_focus_to_the_first_painted_row() {
        let frame = transcript_frame(6);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 5),
            &frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        assert!(!router.extend_drag(frame.texts()), "贴边那一刻已经钉住");
        let focus = router.selection().focus().cloned().expect("focus");
        assert_eq!(focus.region, "transcript-0");
        assert_eq!(focus.offset, 0);
        // 同一帧重复推进不再重算
        assert!(!router.extend_drag(frame.texts()));
        // 选区从锚点连到首行：复制带上首行
        let copied = router.selection_mut().copy(frame.texts()).expect("copy");
        assert!(copied.starts_with("line 00"), "{copied:?}");
    }

    #[test]
    fn the_bottom_edge_pins_the_focus_to_the_last_row() {
        let frame = transcript_frame(6);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 2),
            &frame,
            &ctx,
            now,
        );
        // 帧高是 7：y=7 在最后一行（y=6）之下
        let effects = router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 0, 7),
            &frame,
            &ctx,
            now,
        );
        assert_eq!(
            effects[0],
            InputEffect::SelectionDrag {
                surface: "transcript".to_owned(),
                edge: Some(DragEdge::Down),
            }
        );
        assert!(!router.extend_drag(frame.texts()), "贴边那一刻已经钉住");
        let focus = router.selection().focus().cloned().expect("focus");
        assert_eq!(focus.region, "transcript-5");
        assert!(router.selection_mut().copy(frame.texts()).is_ok());
    }

    #[test]
    fn a_region_clipped_by_the_viewport_is_still_copied_whole() {
        // 三行高的视口只画得出长段的前三行：跨屏拖选的复制也要带上视口外的部分
        let long = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let mut stack =
            StackNode::new(Direction::Vertical).child(Constraint::Length(1), Node::Empty);
        stack = stack.child(
            Constraint::Length(3),
            Node::Area {
                rect: Rect::new(0, 0, 8, 3),
                child: Box::new(Node::Text(
                    TextNode::plain(long)
                        .wrap(WrapMode::Wrap)
                        .selectable_in("s", "tall", 0),
                )),
            },
        );
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(
                TextNode::plain("SECOND")
                    .wrap(WrapMode::NoWrap)
                    .selectable_in("s", "second", 1),
            ),
        );
        let mut node = Node::Stack(stack);
        let frame = Renderer::new().render(8, 5, &mut node);
        assert_eq!(frame.texts().region("tall").unwrap().rows.len(), 3);
        let mut selection = TextSelection::default();
        selection.start(
            frame.texts(),
            TextPoint {
                region: "tall".to_owned(),
                offset: 0,
            },
        );
        selection.extend(
            frame.texts(),
            TextPoint {
                region: "second".to_owned(),
                offset: "SECOND".len(),
            },
        );
        let copied = selection.copy(frame.texts()).expect("copy");
        assert_eq!(copied, format!("{long}\nSECOND"));
    }

    #[test]
    fn a_right_click_without_a_body_selection_offers_the_input_field() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let effects = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Right), 3, 0),
            &frame,
            &context(),
            Instant::now(),
        );
        assert_eq!(effects, vec![InputEffect::CopyFocus]);
    }

    #[test]
    fn shift_click_keeps_the_existing_anchor() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 5, 0),
            &frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 5, 0),
            &frame,
            &ctx,
            now,
        );
        assert_eq!(router.selection().anchor().unwrap().offset, 0);

        let caret = TextPoint {
            region: "body".to_owned(),
            offset: 1,
        };
        let shift = Modifiers {
            shift: true,
            ctrl: false,
            alt: false,
        };
        let ctx = RouteContext {
            caret: Some(&caret),
            ..context()
        };
        router.handle(
            &mouse_with(MouseEventKind::Down(MouseButton::Left), 1, 0, shift),
            &frame,
            &ctx,
            now,
        );
        assert_eq!(router.selection().anchor().unwrap().offset, 0);
        assert_eq!(router.selection().focus().unwrap().offset, 1);
        let effects = router.handle(
            &mouse_with(MouseEventKind::Up(MouseButton::Left), 1, 0, shift),
            &frame,
            &ctx,
            now,
        );
        assert_eq!(effects, vec![InputEffect::SelectionChanged]);
        let effects = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Right), 1, 0),
            &frame,
            &ctx,
            now,
        );
        assert!(effects.contains(&InputEffect::CopyText("h".to_owned())));
    }

    #[test]
    fn keyboard_extension_does_not_copy_on_every_key() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 5, 0),
            &frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 5, 0),
            &frame,
            &ctx,
            now,
        );
        let effects = router.handle(&key(KeyCode::Left, Modifiers::shift()), &frame, &ctx, now);
        assert_eq!(effects, vec![InputEffect::SelectionChanged]);
    }

    #[test]
    fn changed_content_refuses_the_right_click_copy() {
        let old = frame("hello", 10, 1);
        let new = frame("WORLD", 10, 1);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &old,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 5, 0),
            &old,
            &ctx,
            now,
        );
        let effects = router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 5, 0),
            &new,
            &ctx,
            now,
        );
        assert_eq!(effects, vec![InputEffect::SelectionChanged]);
        assert!(router.selection().is_active(), "内容换了，选区还在");

        let effects = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Right), 5, 0),
            &new,
            &ctx,
            now,
        );
        assert_eq!(
            effects,
            vec![
                InputEffect::CopyRefused(CopyFailure::Changed),
                InputEffect::SelectionChanged,
            ]
        );
        assert!(!router.selection().is_active());
    }

    #[test]
    fn ctrl_c_without_a_body_selection_is_a_focus_message() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let effects = router.handle(
            &key(KeyCode::Char('c'), Modifiers::ctrl()),
            &frame,
            &context(),
            Instant::now(),
        );
        assert_eq!(effects, vec![InputEffect::ControlC]);
    }

    #[test]
    fn ctrl_shift_c_is_not_stolen_from_the_terminal() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let shift_ctrl = Modifiers {
            shift: true,
            ctrl: true,
            alt: false,
        };
        let effects = router.handle(
            &key(KeyCode::Char('c'), shift_ctrl),
            &frame,
            &context(),
            Instant::now(),
        );
        assert_eq!(
            effects,
            vec![InputEffect::Key(KeyEvent {
                code: KeyCode::Char('c'),
                modifiers: shift_ctrl,
            })]
        );
    }

    #[test]
    fn ctrl_d_is_the_explicit_quit() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let effects = router.handle(
            &key(KeyCode::Char('d'), Modifiers::ctrl()),
            &frame,
            &context(),
            Instant::now(),
        );
        assert_eq!(effects, vec![InputEffect::Action("quit")]);
    }

    #[test]
    fn the_top_overlay_context_resolves_before_the_rest() {
        let frame = frame("hello", 10, 1);
        let mut keymap = Keymap::empty();
        let chord = Chord::new(KeyCode::F(12), Modifiers::NONE);
        keymap.push(OVERLAY, chord, "generic");
        keymap.push("test-overlay", chord, "own");
        keymap.push("screen", chord, "screen");
        keymap.push(GLOBAL, chord, "global");
        let mut router = InputRouter::new(keymap);
        let event = key(KeyCode::F(12), Modifiers::NONE);

        let top = RouteContext {
            overlays: &[OVERLAY, "test-overlay"],
            screen: "screen",
            ..context()
        };
        assert_eq!(
            router.handle(&event, &frame, &top, Instant::now()),
            vec![InputEffect::Action("own")]
        );

        // 浮层没自报上下文时只剩通用层；它仍压过宿主屏与 GLOBAL
        let generic = RouteContext {
            overlays: &[OVERLAY],
            screen: "screen",
            ..context()
        };
        assert_eq!(
            router.handle(&event, &frame, &generic, Instant::now()),
            vec![InputEffect::Action("generic")]
        );
    }

    #[test]
    fn a_process_signal_is_not_a_key() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let effects = router.handle(
            &InputEvent::Signal(Signal::Terminate),
            &frame,
            &context(),
            Instant::now(),
        );
        assert!(effects.is_empty());
    }

    #[test]
    fn keyboard_extension_keeps_the_baseline_for_ctrl_c() {
        let old = frame("hello", 10, 1);
        let new = frame("WORLD", 10, 1);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        for event in [
            mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            mouse(MouseEventKind::Drag(MouseButton::Left), 5, 0),
            mouse(MouseEventKind::Up(MouseButton::Left), 5, 0),
        ] {
            router.handle(&event, &old, &ctx, now);
        }
        assert_eq!(
            router.handle(&key(KeyCode::Left, Modifiers::shift()), &old, &ctx, now),
            vec![InputEffect::SelectionChanged]
        );
        let effects = router.handle(&key(KeyCode::Char('c'), Modifiers::ctrl()), &new, &ctx, now);
        assert_eq!(
            effects,
            vec![
                InputEffect::CopyRefused(CopyFailure::Changed),
                InputEffect::SelectionChanged,
            ]
        );
    }

    #[test]
    fn shift_arrow_starts_a_selection_from_the_caret() {
        let frame = frame("hello", 10, 1);
        let caret = frame.texts().point_at(2, 0).unwrap();
        let ctx = RouteContext {
            caret: Some(&caret),
            ..context()
        };
        let mut router = router();
        let effects = router.handle(
            &key(KeyCode::Left, Modifiers::shift()),
            &frame,
            &ctx,
            Instant::now(),
        );
        assert_eq!(effects, vec![InputEffect::SelectionChanged]);
        assert!(router.selection().is_active());
        assert_eq!(router.selection().anchor().unwrap().offset, 2);
        assert_eq!(router.selection().focus().unwrap().offset, 1);
    }

    #[test]
    fn uppercase_shifted_letter_resolves_its_binding() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let ctx = context();
        let ctrl_shift = Modifiers {
            shift: true,
            ctrl: true,
            alt: false,
        };
        let effects = router.handle(
            &key(KeyCode::Char('E'), ctrl_shift),
            &frame,
            &ctx,
            Instant::now(),
        );
        assert_eq!(effects, vec![InputEffect::Action("expand_draft")]);
    }

    #[test]
    fn shift_tab_arrives_as_backtab_from_win32_records() {
        let frame = frame("abc", 10, 1);
        let mut router = router();
        let ctx = context();
        let shift = Modifiers::shift();
        let effects = router.handle(&key(KeyCode::Tab, shift), &frame, &ctx, Instant::now());
        assert_eq!(
            effects,
            vec![InputEffect::Key(KeyEvent {
                code: KeyCode::BackTab,
                modifiers: shift,
            })]
        );
        // 不带 Shift 的 Tab 原样透传：落地页的焦点切换还靠它
        let effects = router.handle(
            &key(KeyCode::Tab, Modifiers::NONE),
            &frame,
            &ctx,
            Instant::now(),
        );
        assert_eq!(
            effects,
            vec![InputEffect::Key(KeyEvent {
                code: KeyCode::Tab,
                modifiers: Modifiers::NONE,
            })]
        );
    }

    #[test]
    fn normalized_shift_tab_matches_a_backtab_binding() {
        let mut keymap = Keymap::empty();
        keymap.push(
            GLOBAL,
            Chord::new(KeyCode::BackTab, Modifiers::shift()),
            "backtab",
        );
        let mut router = InputRouter::new(keymap);
        let frame = frame("abc", 10, 1);
        let effects = router.handle(
            &key(KeyCode::Tab, Modifiers::shift()),
            &frame,
            &context(),
            Instant::now(),
        );
        assert_eq!(effects, vec![InputEffect::Action("backtab")]);
    }

    #[test]
    fn click_on_text_emits_a_caret_and_clears_the_selection() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 2, 0),
            &frame,
            &ctx,
            now,
        );
        let effects = router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 2, 0),
            &frame,
            &ctx,
            now,
        );
        assert!(effects.iter().any(|effect| matches!(
            effect,
            InputEffect::Caret { point, .. } if point.offset == 2
        )));
        assert!(!router.selection().is_active());
    }

    #[test]
    fn click_on_blank_space_passes_the_raw_event_up() {
        let frame = frame("abc", 10, 2);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 3, 1),
            &frame,
            &ctx,
            now,
        );
        let up = mouse(MouseEventKind::Up(MouseButton::Left), 3, 1);
        let effects = router.handle(&up, &frame, &ctx, now);
        assert_eq!(
            effects,
            vec![InputEffect::Mouse(MouseEvent {
                kind: MouseEventKind::Up(MouseButton::Left),
                x: 3,
                y: 1,
                modifiers: Modifiers::NONE,
            })]
        );
    }

    #[test]
    fn a_repeated_click_on_one_hit_reports_the_streak() {
        // 命中区覆盖整行文字；文本不可选中，双击不会被选词吞掉
        let mut node = Node::Text(
            TextNode::from_spans(vec![TextSpan::new("open", Style::default()).hit("row:0")])
                .wrap(WrapMode::NoWrap),
        );
        let frame = Renderer::new().render(10, 1, &mut node);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        let mut counts = Vec::new();
        for _ in 0..2 {
            for kind in [
                MouseEventKind::Down(MouseButton::Left),
                MouseEventKind::Up(MouseButton::Left),
            ] {
                let effects = router.handle(&mouse(kind, 1, 0), &frame, &ctx, now);
                counts.extend(effects.iter().filter_map(|effect| match effect {
                    InputEffect::Hit { count, .. } => Some(*count),
                    _ => None,
                }));
            }
        }
        assert_eq!(
            counts,
            vec![1, 2],
            "第二下要带连击数，UI 才分得清单击和双击"
        );
    }

    #[test]
    fn a_click_that_dismisses_a_selection_does_not_dispatch_a_hit() {
        // 可选文字上叠着命中区，模拟工具卡正文
        let mut node = Node::Text(
            TextNode::from_spans(vec![
                TextSpan::new("card body", Style::default()).hit("card"),
            ])
            .wrap(WrapMode::NoWrap)
            .selectable("body"),
        );
        let frame = Renderer::new().render(20, 1, &mut node);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();

        // 先拖选一段文字，松开后选区仍保留
        for event in [
            mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            mouse(MouseEventKind::Drag(MouseButton::Left), 4, 0),
            mouse(MouseEventKind::Up(MouseButton::Left), 4, 0),
        ] {
            router.handle(&event, &frame, &ctx, now);
        }
        assert!(router.selection().is_active());

        // 单击命中区：只取消选区，不派发 Hit
        let after = now + std::time::Duration::from_millis(600);
        let mut effects = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 2, 0),
            &frame,
            &ctx,
            after,
        );
        effects.extend(router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 2, 0),
            &frame,
            &ctx,
            after,
        ));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, InputEffect::Hit { .. })),
            "dismissing a selection must not fire the card hit: {effects:?}"
        );
        assert!(!router.selection().is_active());

        // 再点一次才轮到命中区
        let later = after + std::time::Duration::from_millis(600);
        let mut effects = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 2, 0),
            &frame,
            &ctx,
            later,
        );
        effects.extend(router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 2, 0),
            &frame,
            &ctx,
            later,
        ));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, InputEffect::Hit { id, .. } if id == "card")),
            "the next click reaches the hit: {effects:?}"
        );
    }

    #[test]
    fn a_dismissing_click_does_not_activate_a_plain_button() {
        let mut stack = StackNode::new(Direction::Vertical);
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(
                TextNode::plain("selectable")
                    .wrap(WrapMode::NoWrap)
                    .selectable("body"),
            ),
        );
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(
                TextNode::from_spans(vec![
                    TextSpan::new("button", Style::default()).hit("button"),
                ])
                .wrap(WrapMode::NoWrap),
            ),
        );
        let mut root = Node::Stack(stack);
        let frame = Renderer::new().render(20, 2, &mut root);
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        for event in [
            mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            mouse(MouseEventKind::Drag(MouseButton::Left), 4, 0),
            mouse(MouseEventKind::Up(MouseButton::Left), 4, 0),
        ] {
            router.handle(&event, &frame, &ctx, now);
        }
        assert!(router.selection().is_active());

        let after = now + std::time::Duration::from_millis(600);
        let mut effects = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 1, 1),
            &frame,
            &ctx,
            after,
        );
        effects.extend(router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 1, 1),
            &frame,
            &ctx,
            after,
        ));
        assert!(
            !effects
                .iter()
                .any(|effect| matches!(effect, InputEffect::Hit { .. })),
            "the dismissing click must not activate the button: {effects:?}"
        );
        assert!(!router.selection().is_active());

        let later = after + std::time::Duration::from_millis(600);
        let mut effects = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 1, 1),
            &frame,
            &ctx,
            later,
        );
        effects.extend(router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 1, 1),
            &frame,
            &ctx,
            later,
        ));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, InputEffect::Hit { id, .. } if id == "button")),
            "the next click reaches the button: {effects:?}"
        );
    }

    #[test]
    fn wheel_uses_the_hovered_hit_region() {
        let frame = frame("hello", 10, 1);
        let mut router = router();
        let ctx = context();
        let effects = router.handle(
            &mouse(MouseEventKind::ScrollDown, 3, 0),
            &frame,
            &ctx,
            Instant::now(),
        );
        assert_eq!(
            effects,
            vec![InputEffect::Scroll {
                point: Point { x: 3, y: 0 },
                target: None,
                lines: 3
            }]
        );
    }

    /// A body block above the input card, like the chat screen.
    fn stacked_surfaces() -> Frame {
        let mut stack = StackNode::new(Direction::Vertical);
        stack = stack.child(
            Constraint::Length(2),
            Node::Text(
                TextNode::plain("alpha\nbeta")
                    .wrap(WrapMode::NoWrap)
                    .selectable_in("transcript", "transcript", 0),
            ),
        );
        stack = stack.child(
            Constraint::Length(1),
            Node::Text(TextNode::plain("❯ 输入消息").selectable("draft")),
        );
        let mut root = Node::Stack(stack);
        Renderer::new().render(20, 3, &mut root)
    }

    #[test]
    fn dragging_into_the_input_card_copies_only_the_body_text() {
        let frame = stacked_surfaces();
        let mut router = router();
        let ctx = context();
        let now = Instant::now();
        router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Left), 0, 0),
            &frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 9, 1),
            &frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Drag(MouseButton::Left), 2, 2),
            &frame,
            &ctx,
            now,
        );
        router.handle(
            &mouse(MouseEventKind::Up(MouseButton::Left), 2, 2),
            &frame,
            &ctx,
            now,
        );
        let effects = router.handle(
            &mouse(MouseEventKind::Down(MouseButton::Right), 2, 2),
            &frame,
            &ctx,
            now,
        );
        assert!(effects.contains(&InputEffect::CopyText("alpha\nbeta".to_owned())));
    }
}
