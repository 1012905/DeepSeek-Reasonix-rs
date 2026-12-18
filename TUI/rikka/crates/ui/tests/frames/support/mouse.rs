//! 命中区与鼠标辅助

use super::prelude::*;

pub(crate) fn row_hits(frame: &Frame, prefix: &str) -> Vec<String> {
    frame
        .hits()
        .iter()
        .filter(|hit| hit.id.starts_with(prefix))
        .map(|hit| hit.id.clone())
        .collect()
}

pub(crate) fn row_bg(frame: &Frame, id: &str) -> Option<tui_render::Color> {
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == id)
        .unwrap_or_else(|| panic!("missing hit {id}"));
    frame
        .snapshot()
        .style_at(hit.rect.x + 2, hit.rect.y)
        .and_then(|style| style.bg)
}

pub(crate) fn row_fg(frame: &Frame, id: &str) -> Option<tui_render::Color> {
    let hit = frame
        .hits()
        .iter()
        .find(|hit| hit.id == id)
        .unwrap_or_else(|| panic!("missing hit {id}"));
    frame
        .snapshot()
        .style_at(hit.rect.x + 2, hit.rect.y)
        .and_then(|style| style.fg)
}

pub(crate) fn wheel(
    ui: &mut Ui,
    shell: &Shell,
    frame: &Frame,
    panel: &str,
    kind: tui_input::MouseEventKind,
) {
    let (x, y) = frame
        .hits()
        .iter()
        .find(|hit| hit.id == panel)
        .map(|hit| (hit.rect.x + 2, hit.rect.y + 2))
        .unwrap_or_else(|| panic!("missing panel {panel}"));
    wheel_at(ui, shell, frame, x, y, kind);
}

pub(crate) fn wheel_at(
    ui: &mut Ui,
    shell: &Shell,
    frame: &Frame,
    x: u16,
    y: u16,
    kind: tui_input::MouseEventKind,
) {
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let info = ui.route_info(&shell.state);
    let context = RouteContext {
        overlays: &info.overlays,
        screen: info.screen,
        editing: info.editing,
        edit_keys: info.edit_keys,
        allow_hover: false,
        caret: info.caret.as_ref(),
    };
    let effects = router.handle(
        &InputEvent::Mouse(tui_input::MouseEvent {
            kind,
            x,
            y,
            modifiers: Modifiers::NONE,
        }),
        frame,
        &context,
        Instant::now(),
    );
    ui.dispatch(&shell.state, &effects);
}

fn mouse(kind: tui_input::MouseEventKind, x: u16, y: u16) -> InputEvent {
    InputEvent::Mouse(tui_input::MouseEvent {
        kind,
        x,
        y,
        modifiers: Modifiers::NONE,
    })
}

const DOWN_LEFT: tui_input::MouseEventKind =
    tui_input::MouseEventKind::Down(tui_input::MouseButton::Left);
const DRAG_LEFT: tui_input::MouseEventKind =
    tui_input::MouseEventKind::Drag(tui_input::MouseButton::Left);
const UP_LEFT: tui_input::MouseEventKind =
    tui_input::MouseEventKind::Up(tui_input::MouseButton::Left);
const DOWN_RIGHT: tui_input::MouseEventKind =
    tui_input::MouseEventKind::Down(tui_input::MouseButton::Right);
const UP_RIGHT: tui_input::MouseEventKind =
    tui_input::MouseEventKind::Up(tui_input::MouseButton::Right);

/// 一条完整手势：同一台 router 上按顺序喂事件，动作按 UI 出口收集。
/// 选区状态握在 router 里，所以拖选与右键复制不能拆成两次调用
fn gesture(ui: &mut Ui, shell: &Shell, frame: &Frame, events: &[InputEvent]) -> Vec<UiAction> {
    let info = ui.route_info(&shell.state);
    let context = RouteContext {
        overlays: &info.overlays,
        screen: info.screen,
        editing: info.editing,
        edit_keys: info.edit_keys,
        allow_hover: false,
        caret: info.caret.as_ref(),
    };
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let now = Instant::now();
    let mut actions = Vec::new();
    for event in events {
        let effects = router.handle(event, frame, &context, now);
        actions.extend(ui.dispatch(&shell.state, &effects).actions);
    }
    actions
}

/// 拖出一段选区：抬起只留选区，复制是下一步
pub(crate) fn drag(
    ui: &mut Ui,
    shell: &Shell,
    frame: &Frame,
    from: (u16, u16),
    to: (u16, u16),
) -> Vec<UiAction> {
    gesture(
        ui,
        shell,
        frame,
        &[
            mouse(DOWN_LEFT, from.0, from.1),
            mouse(DRAG_LEFT, to.0, to.1),
            mouse(UP_LEFT, to.0, to.1),
        ],
    )
}

/// 按住左键沿给定落点依次经过，最后在原位抬起
#[cfg_attr(not(feature = "media"), allow(dead_code))]
pub(crate) fn drag_through(
    ui: &mut Ui,
    shell: &Shell,
    frame: &Frame,
    path: &[(u16, u16)],
) -> Vec<UiAction> {
    let mut events: Vec<InputEvent> = path
        .iter()
        .enumerate()
        .map(|(index, point)| {
            let kind = if index == 0 { DOWN_LEFT } else { DRAG_LEFT };
            mouse(kind, point.0, point.1)
        })
        .collect();
    let last = *path.last().expect("a drag needs at least one point");
    events.push(mouse(UP_LEFT, last.0, last.1));
    gesture(ui, shell, frame, &events)
}

/// 拖选后右键：右键是唯一会写剪贴板的鼠标手势，复制后选区收起
pub(crate) fn drag_copy(
    ui: &mut Ui,
    shell: &Shell,
    frame: &Frame,
    from: (u16, u16),
    to: (u16, u16),
) -> Vec<UiAction> {
    gesture(
        ui,
        shell,
        frame,
        &[
            mouse(DOWN_LEFT, from.0, from.1),
            mouse(DRAG_LEFT, to.0, to.1),
            mouse(UP_LEFT, to.0, to.1),
            mouse(DOWN_RIGHT, to.0, to.1),
            mouse(UP_RIGHT, to.0, to.1),
        ],
    )
}

pub(crate) fn click_once(id: &str) -> Effect {
    hit(id, 1)
}

pub(crate) fn click_twice(id: &str) -> Effect {
    hit(id, 2)
}

fn hit(id: &str, count: u8) -> Effect {
    Effect::Hit {
        id: id.to_owned(),
        action: None,
        count,
    }
}

pub(crate) fn click_at(ui: &mut Ui, shell: &Shell, frame: &Frame, x: u16, y: u16) {
    let mut router = InputRouter::new(tui_shell::default_keymap());
    let info = ui.route_info(&shell.state);
    let context = RouteContext {
        overlays: &info.overlays,
        screen: info.screen,
        editing: info.editing,
        edit_keys: info.edit_keys,
        allow_hover: false,
        caret: info.caret.as_ref(),
    };
    let now = Instant::now();
    for kind in [
        tui_input::MouseEventKind::Down(tui_input::MouseButton::Left),
        tui_input::MouseEventKind::Up(tui_input::MouseButton::Left),
    ] {
        let effects = router.handle(
            &InputEvent::Mouse(tui_input::MouseEvent {
                kind,
                x,
                y,
                modifiers: Modifiers::NONE,
            }),
            frame,
            &context,
            now,
        );
        ui.dispatch(&shell.state, &effects);
    }
}
