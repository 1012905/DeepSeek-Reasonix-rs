//! Escape sequences owned by the terminal crate.
//!
//! Every mode that changes terminal state has exactly one enable and one
//! disable sequence here. The restore path is built from `EnabledModes`, so a
//! normal exit and a panic hook cannot drift apart.

use tui_core::CursorShape;

pub const ALT_SCREEN_ENTER: &str = "\x1b[?1049h";
pub const ALT_SCREEN_EXIT: &str = "\x1b[?1049l";

pub const MOUSE_ENABLE: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1003h\x1b[?1006h";
pub const MOUSE_DISABLE: &str = "\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l";

pub const FOCUS_ENABLE: &str = "\x1b[?1004h";
pub const FOCUS_DISABLE: &str = "\x1b[?1004l";

pub const PASTE_ENABLE: &str = "\x1b[?2004h";
pub const PASTE_DISABLE: &str = "\x1b[?2004l";

pub const KITTY_KEYBOARD_ENABLE: &str = "\x1b[>1u";
pub const KITTY_KEYBOARD_DISABLE: &str = "\x1b[<u";
pub const MODIFY_OTHER_KEYS_ENABLE: &str = "\x1b[>4;2m";
pub const MODIFY_OTHER_KEYS_DISABLE: &str = "\x1b[>4m";

pub const WIN32_INPUT_ENABLE: &str = "\x1b[?9001h";
pub const WIN32_INPUT_DISABLE: &str = "\x1b[?9001l";

pub const SYNC_UPDATE_BEGIN: &str = "\x1b[?2026h";
pub const SYNC_UPDATE_END: &str = "\x1b[?2026l";

pub const CURSOR_SHOW: &str = "\x1b[?25h";
pub const CURSOR_HIDE: &str = "\x1b[?25l";
pub const CURSOR_STYLE_DEFAULT: &str = "\x1b[0 q";
pub const CLEAR_TITLE: &str = "\x1b]0;\x07";
pub const SGR_RESET: &str = "\x1b[0m";

/// Which modes were actually enabled. Used to build the one restore sequence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EnabledModes {
    pub alt_screen: bool,
    pub mouse: bool,
    pub focus: bool,
    pub bracketed_paste: bool,
    pub kitty_keyboard: bool,
    pub modify_other_keys: bool,
    pub win32_input: bool,
}

/// 关闭显示层模式：离开备用屏，关鼠标、键盘增强、焦点与粘贴
pub fn display_exit_sequence(modes: EnabledModes) -> String {
    let mut out = String::new();
    if modes.alt_screen {
        out.push_str(ALT_SCREEN_EXIT);
    }
    if modes.mouse {
        out.push_str(MOUSE_DISABLE);
    }
    if modes.modify_other_keys {
        out.push_str(MODIFY_OTHER_KEYS_DISABLE);
    }
    if modes.kitty_keyboard {
        out.push_str(KITTY_KEYBOARD_DISABLE);
    }
    if modes.win32_input {
        out.push_str(WIN32_INPUT_DISABLE);
    }
    if modes.focus {
        out.push_str(FOCUS_DISABLE);
    }
    if modes.bracketed_paste {
        out.push_str(PASTE_DISABLE);
    }
    out
}

/// 真正交还终端时的收尾：显示光标、复位光标样式与标题、关闭同步输出、复位属性
fn finish_sequence() -> String {
    let mut out = String::new();
    out.push_str(CURSOR_SHOW);
    out.push_str(CURSOR_STYLE_DEFAULT);
    out.push_str(CLEAR_TITLE);
    out.push_str(SYNC_UPDATE_END);
    out.push_str(SGR_RESET);
    out
}

/// Full restore sequence: leave alt first so every later cleanup sequence is
/// visible on the main screen, then disable input modes, show the cursor and
/// reset attributes.
pub fn restore_sequence(modes: EnabledModes) -> String {
    let mut out = display_exit_sequence(modes);
    out.push_str(&finish_sequence());
    out
}

pub const fn cursor_style(shape: CursorShape) -> &'static str {
    match shape {
        CursorShape::Block => "\x1b[2 q",
        CursorShape::Bar => "\x1b[6 q",
        CursorShape::Underline => "\x1b[4 q",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fullscreen_restore_leaves_alt_first_and_resets_last() {
        let sequence = restore_sequence(EnabledModes {
            alt_screen: true,
            mouse: true,
            focus: true,
            bracketed_paste: true,
            kitty_keyboard: true,
            modify_other_keys: true,
            win32_input: true,
        });
        assert!(sequence.starts_with(ALT_SCREEN_EXIT));
        assert!(sequence.contains(MOUSE_DISABLE));
        assert!(sequence.contains(FOCUS_DISABLE));
        assert!(sequence.contains(PASTE_DISABLE));
        assert!(sequence.contains(KITTY_KEYBOARD_DISABLE));
        assert!(sequence.contains(WIN32_INPUT_DISABLE));
        assert!(sequence.contains(CURSOR_SHOW));
        assert!(sequence.contains(CLEAR_TITLE));
        assert!(sequence.contains(SYNC_UPDATE_END));
        assert!(sequence.ends_with(SGR_RESET));
    }

    #[test]
    fn cursor_shapes_map_to_decscusr() {
        assert_eq!(cursor_style(CursorShape::Block), "\x1b[2 q");
        assert_eq!(cursor_style(CursorShape::Bar), "\x1b[6 q");
        assert_eq!(cursor_style(CursorShape::Underline), "\x1b[4 q");
    }
}
