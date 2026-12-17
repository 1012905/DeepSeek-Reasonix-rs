//! Ui 渲染与输入辅助

use super::prelude::*;

/// 会话级命名空间：命中 id 与文本区域名都带着 `<sid>:` 前缀
pub(crate) fn ns(session: &SessionId) -> String {
    format!("{}:", session.as_str())
}

/// 会话内的名字换成整帧 id；`chat_id(&s, "draft")` → `s-1:draft`
pub(crate) fn chat_id(session: &SessionId, name: &str) -> String {
    format!("{}{name}", ns(session))
}

/// 只用 `s-1` 的用例省掉会话变量
pub(crate) fn s1(name: &str) -> String {
    chat_id(&SessionId::new("s-1"), name)
}

/// 行在轨道与消息竖条之外没有内容：空白分隔行可能带 `▌` 与右端轨道
pub(crate) fn is_blank_content(line: &str) -> bool {
    line.chars()
        .all(|ch| ch.is_whitespace() || matches!(ch, '▕' | '▌'))
}

/// 对话屏起点：会话已经附着，第一列就是它
///
/// 前端里没有附着会话时与 `Ui::new()` 完全相同——落地页列
pub(crate) fn chat_ui(shell: &Shell) -> Ui {
    let mut ui = Ui::new();
    #[cfg(feature = "media")]
    if let Some(avatar) = tui_media::asset::find("portraits", "rikka") {
        ui.set_avatar(avatar);
    }
    ui.set_system_info(fixture_system());
    let Some(session) = shell.state.sessions.attached().iter().next().cloned() else {
        return ui;
    };
    let column = ui.focused_column();
    ui.open_chat(&session, column);
    ui
}

/// 名片夹具：固定值，帧断言不看真实机器
pub(crate) fn fixture_system() -> SystemInfo {
    SystemInfo {
        user: "harbor".to_owned(),
        host: "reef".to_owned(),
        os: "TestOS 1.0".to_owned(),
        build: "1.0.1".to_owned(),
        cpu: "Test CPU".to_owned(),
        memory_mb: 8192,
        terminal: "Test Terminal (0.1)".to_owned(),
        version: "9.9.9".to_owned(),
    }
}

/// 会话屏的常用起点：返回栈落在对话屏，Esc 能回 chat
pub(crate) fn sessions_ui() -> Ui {
    let mut ui = Ui::new();
    ui.open_chat(&SessionId::new("s-1"), ui.focused_column());
    ui.show(Screen::Sessions);
    ui
}

/// 切换图片协议并下发该协议的默认格像素；生产环境由终端给实际值
pub(crate) fn use_protocol(ui: &mut Ui, protocol: ImageProtocol) {
    #[cfg(feature = "media")]
    {
        ui.set_image_protocol(protocol);
        ui.set_image_cell_px(protocol.cell_px());
    }
    #[cfg(not(feature = "media"))]
    let _ = (ui, protocol);
}

pub(crate) fn render(ui: &mut Ui, shell: &Shell, width: u16, height: u16, now_ms: u64) -> Frame {
    // 和 app 循环一致：折叠集合在 sync 之前就按这一帧的宽度定
    ui.set_viewport(width);
    ui.sync(&shell.state);
    ui.render(&shell.state, width, height, now_ms)
}

pub(crate) fn press(ui: &mut Ui, shell: &Shell, effect: Effect) -> Vec<UiAction> {
    ui.sync(&shell.state);
    ui.dispatch(&shell.state, &[effect]).actions
}

pub(crate) fn type_key(ui: &mut Ui, shell: &Shell, code: KeyCode) -> Vec<UiAction> {
    press(
        ui,
        shell,
        Effect::Key(KeyEvent {
            code,
            modifiers: Modifiers::NONE,
        }),
    )
}

pub(crate) fn shift_key(ui: &mut Ui, shell: &Shell, ch: char) -> Vec<UiAction> {
    press(
        ui,
        shell,
        Effect::Key(KeyEvent {
            code: KeyCode::Char(ch),
            modifiers: Modifiers {
                shift: true,
                ctrl: false,
                alt: false,
            },
        }),
    )
}

/// 全局导航键：Ctrl+S 开会话屏、Ctrl+, 开设置屏
/// Alt 系：列焦点与列开关
pub(crate) fn alt_key(code: KeyCode) -> Effect {
    Effect::Key(KeyEvent {
        code,
        modifiers: Modifiers::alt(),
    })
}

pub(crate) fn ctrl_key(ch: char) -> Effect {
    Effect::Key(KeyEvent {
        code: KeyCode::Char(ch),
        modifiers: Modifiers::ctrl(),
    })
}

pub(crate) fn paste(text: &str) -> Effect {
    Effect::Paste(CleanPaste {
        text: text.to_owned(),
        lines: text.lines().count(),
        chars: text.chars().count(),
        clipped: false,
    })
}

pub(crate) fn numbered_lines(count: usize) -> String {
    (0..count)
        .map(|index| format!("line {index}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn chat_context<'a>() -> RouteContext<'a> {
    RouteContext {
        overlays: &[],
        screen: "chat",
        editing: true,
        edit_keys: true,
        allow_hover: false,
        caret: None,
    }
}

/// 按当前屏的路由上下文解析按键：会话屏等非对话屏走它
pub(crate) fn screen_effects(ui: &mut Ui, shell: &Shell, key: KeyEvent) -> Vec<Effect> {
    let frame = render(ui, shell, 100, 30, 0);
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
    router.handle(&InputEvent::Key(key), &frame, &context, Instant::now())
}

pub(crate) fn effects_for(ui: &mut Ui, shell: &Shell, key: KeyEvent) -> Vec<Effect> {
    let frame = render(ui, shell, 100, 30, 0);
    let mut router = InputRouter::new(tui_shell::default_keymap());
    router.handle(
        &InputEvent::Key(key),
        &frame,
        &chat_context(),
        Instant::now(),
    )
}
