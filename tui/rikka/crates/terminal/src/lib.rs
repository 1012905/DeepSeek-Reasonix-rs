//! Terminal backend: the only crate allowed to touch raw terminal state.
//!
//! It owns raw mode, the alternate screen, input modes, frame drawing and the
//! restore path. Everything else consumes `Canvas` and `InputEvent`.

mod caps;
pub mod clipboard;
mod identify;
#[cfg(feature = "media")]
mod image;
mod input;
mod notify;
pub mod osc;
pub mod seq;
mod session;
pub mod signal;
#[cfg(feature = "media")]
mod sixel;
#[cfg(windows)]
pub mod win32;

#[cfg(feature = "media")]
pub use caps::{ImageProbe, ImageSupport, ProbeState};
pub use caps::{TerminalCaps, TerminalOptions};
pub use clipboard::{
    ClipboardImage, ClipboardImageError, ClipboardPath, MAX_IMAGE_BYTES, read_image,
};
pub use identify::identify;
#[cfg(feature = "media")]
pub use image::{ImageEvent, ImageStats};
pub use input::InputMessage;
pub use notify::notification;
pub use seq::{EnabledModes, cursor_style, restore_sequence};
pub use session::TerminalSession;

use std::io::{self, Write};

use crossterm::event::{
    Event as CtEvent, KeyCode as CtKeyCode, KeyModifiers, MouseButton as CtMouseButton,
    MouseEventKind as CtMouseKind,
};
use ratatui::buffer::Buffer;
use ratatui::style::{Color as RatColor, Modifier as RatModifier, Style as RatStyle};

use tui_core::{Canvas, Color, Style};
use tui_input::{
    InputEvent, KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind,
};

pub(crate) fn blit(canvas: &Canvas, buffer: &mut Buffer) {
    for y in 0..canvas.height() {
        for x in 0..canvas.width() {
            let Some(cell) = canvas.get(x, y) else {
                continue;
            };
            if let Some(target) = buffer.cell_mut((x, y)) {
                // 空 symbol 不会让 backend 写出任何字节：背景色到不了终端，
                // 旧字形也擦不掉。空格才能让整格重画一遍
                let symbol = if cell.continuation || cell.symbol.is_empty() {
                    " "
                } else {
                    cell.symbol.as_str()
                };
                target.set_symbol(symbol);
                target.set_style(to_ratatui_style(cell.style));
            }
        }
    }
}

fn to_ratatui_style(style: Style) -> RatStyle {
    let mut out = RatStyle::default();
    if let Some(fg) = style.fg {
        out = out.fg(to_ratatui_color(fg));
    }
    if let Some(bg) = style.bg {
        out = out.bg(to_ratatui_color(bg));
    }
    if style.bold {
        out = out.add_modifier(RatModifier::BOLD);
    }
    if style.dim {
        out = out.add_modifier(RatModifier::DIM);
    }
    if style.italic {
        out = out.add_modifier(RatModifier::ITALIC);
    }
    if style.underline {
        out = out.add_modifier(RatModifier::UNDERLINED);
    }
    if let Some(color) = style.underline_color {
        out = out.underline_color(to_ratatui_color(color));
    }
    if style.reverse {
        out = out.add_modifier(RatModifier::REVERSED);
    }
    out
}

fn to_ratatui_color(color: Color) -> RatColor {
    match color {
        Color::Reset => RatColor::Reset,
        Color::Black => RatColor::Black,
        Color::DarkGray => RatColor::DarkGray,
        Color::Red => RatColor::Red,
        Color::Green => RatColor::Green,
        Color::Yellow => RatColor::Yellow,
        Color::Blue => RatColor::Blue,
        Color::Magenta => RatColor::Magenta,
        Color::Cyan => RatColor::Cyan,
        Color::White => RatColor::White,
        Color::Ansi(index) => RatColor::Indexed(index),
        Color::Rgb(r, g, b) => RatColor::Rgb(r, g, b),
    }
}

/// SGR 58 的颜色要用冒号子参数（`58:2::r:g:b`）；crossterm 写成分号分隔的
/// 普通参数（`58;2;r;g;b`），不认识 58 的终端会把后面的 `2` 当成“变暗”，
/// 把整行连同后面几格一起压灰。这里只改写这一条序列，其余字节原样透传
pub(crate) struct UnderlineColorWriter<W> {
    inner: W,
    pending: Vec<u8>,
}

impl<W: Write> UnderlineColorWriter<W> {
    pub(crate) const fn new(inner: W) -> Self {
        Self {
            inner,
            pending: Vec::new(),
        }
    }

    fn finish_sequence(&mut self) -> io::Result<()> {
        let sequence = std::mem::take(&mut self.pending);
        match colon_underline(&sequence) {
            Some(rewritten) => self.inner.write_all(&rewritten),
            None => self.inner.write_all(&sequence),
        }
    }

    fn escape_step(&mut self, byte: u8) -> io::Result<()> {
        self.pending.push(byte);
        if self.pending.len() == 2 && self.pending[1] != b'[' {
            // ESC + 单字节/OSC 起始，直接放行，后面不是 CSI 参数
            return self.finish_sequence();
        }
        if self.pending.len() > 2 && self.pending[1] == b'[' && (0x40..=0x7e).contains(&byte) {
            return self.finish_sequence();
        }
        Ok(())
    }
}

impl<W: Write> Write for UnderlineColorWriter<W> {
    fn write(&mut self, mut buf: &[u8]) -> io::Result<usize> {
        let total = buf.len();
        while !buf.is_empty() {
            if self.pending.is_empty() {
                match buf.iter().position(|&byte| byte == 0x1b) {
                    Some(0) => {
                        self.pending.push(0x1b);
                        buf = &buf[1..];
                    }
                    Some(at) => {
                        self.inner.write_all(&buf[..at])?;
                        self.pending.push(0x1b);
                        buf = &buf[at + 1..];
                    }
                    None => {
                        self.inner.write_all(buf)?;
                        break;
                    }
                }
            } else {
                let byte = buf[0];
                buf = &buf[1..];
                self.escape_step(byte)?;
            }
        }
        Ok(total)
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.pending.is_empty() {
            self.finish_sequence()?;
        }
        self.inner.flush()
    }
}

fn colon_underline(sequence: &[u8]) -> Option<Vec<u8>> {
    let body = sequence.strip_prefix(b"\x1b[58;")?.strip_suffix(b"m")?;
    let mut parts = body.split(|&byte| byte == b';');
    let mode = parts.next()?;
    let colors: Vec<&[u8]> = parts.collect();
    if colors.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(sequence.len() + 1);
    out.extend_from_slice(b"\x1b[58:");
    out.extend_from_slice(mode);
    out.push(b':');
    // 只有 RGB 有空的色彩空间位：58:2::r:g:b；索引色直接是 58:5:n
    if mode == b"2" {
        out.push(b':');
    }
    for (index, color) in colors.iter().enumerate() {
        if index > 0 {
            out.push(b':');
        }
        out.extend_from_slice(color);
    }
    out.push(b'm');
    Some(out)
}

pub fn from_crossterm(event: CtEvent) -> Option<InputEvent> {
    match event {
        CtEvent::Key(key) => Some(InputEvent::Key(KeyEvent {
            code: key_code(key.code)?,
            modifiers: modifiers(key.modifiers),
        })),
        CtEvent::Mouse(mouse) => Some(InputEvent::Mouse(MouseEvent {
            kind: mouse_kind(mouse.kind),
            x: mouse.column,
            y: mouse.row,
            modifiers: modifiers(mouse.modifiers),
        })),
        CtEvent::Paste(text) => Some(InputEvent::Paste(text)),
        CtEvent::FocusGained => Some(InputEvent::Focus(true)),
        CtEvent::FocusLost => Some(InputEvent::Focus(false)),
        CtEvent::Resize(width, height) => Some(InputEvent::Resize { width, height }),
    }
}

fn key_code(code: CtKeyCode) -> Option<KeyCode> {
    Some(match code {
        CtKeyCode::Char(ch) => KeyCode::Char(ch),
        CtKeyCode::Enter => KeyCode::Enter,
        CtKeyCode::Esc => KeyCode::Esc,
        CtKeyCode::Tab => KeyCode::Tab,
        CtKeyCode::BackTab => KeyCode::BackTab,
        CtKeyCode::Backspace => KeyCode::Backspace,
        CtKeyCode::Insert => KeyCode::Insert,
        CtKeyCode::Delete => KeyCode::Delete,
        CtKeyCode::Left => KeyCode::Left,
        CtKeyCode::Right => KeyCode::Right,
        CtKeyCode::Up => KeyCode::Up,
        CtKeyCode::Down => KeyCode::Down,
        CtKeyCode::Home => KeyCode::Home,
        CtKeyCode::End => KeyCode::End,
        CtKeyCode::PageUp => KeyCode::PageUp,
        CtKeyCode::PageDown => KeyCode::PageDown,
        CtKeyCode::F(n) => KeyCode::F(n),
        _ => return None,
    })
}

fn modifiers(modifiers: KeyModifiers) -> Modifiers {
    Modifiers {
        shift: modifiers.contains(KeyModifiers::SHIFT),
        ctrl: modifiers.contains(KeyModifiers::CONTROL),
        alt: modifiers.contains(KeyModifiers::ALT),
    }
}

fn mouse_kind(kind: CtMouseKind) -> MouseEventKind {
    match kind {
        CtMouseKind::Down(button) => MouseEventKind::Down(mouse_button(button)),
        CtMouseKind::Up(button) => MouseEventKind::Up(mouse_button(button)),
        CtMouseKind::Drag(button) => MouseEventKind::Drag(mouse_button(button)),
        CtMouseKind::Moved => MouseEventKind::Move,
        CtMouseKind::ScrollUp => MouseEventKind::ScrollUp,
        CtMouseKind::ScrollDown => MouseEventKind::ScrollDown,
        CtMouseKind::ScrollLeft => MouseEventKind::ScrollLeft,
        CtMouseKind::ScrollRight => MouseEventKind::ScrollRight,
    }
}

fn mouse_button(button: CtMouseButton) -> MouseButton {
    match button {
        CtMouseButton::Left => MouseButton::Left,
        CtMouseButton::Middle => MouseButton::Middle,
        CtMouseButton::Right => MouseButton::Right,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_event_conversion_keeps_modifiers() {
        let event = CtEvent::Key(crossterm::event::KeyEvent::new(
            CtKeyCode::Char('a'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        ));
        let Some(InputEvent::Key(key)) = from_crossterm(event) else {
            panic!("expected key event");
        };
        assert_eq!(key.code, KeyCode::Char('a'));
        assert!(key.modifiers.ctrl);
        assert!(key.modifiers.shift);
        assert!(!key.modifiers.alt);
    }

    #[test]
    fn mouse_event_conversion_keeps_position() {
        let event = CtEvent::Mouse(crossterm::event::MouseEvent {
            kind: CtMouseKind::Down(CtMouseButton::Left),
            column: 7,
            row: 3,
            modifiers: KeyModifiers::NONE,
        });
        let Some(InputEvent::Mouse(mouse)) = from_crossterm(event) else {
            panic!("expected mouse event");
        };
        assert_eq!(mouse.x, 7);
        assert_eq!(mouse.y, 3);
        assert!(matches!(
            mouse.kind,
            MouseEventKind::Down(MouseButton::Left)
        ));
    }

    #[test]
    fn drag_and_hover_stay_distinct() {
        let drag = CtEvent::Mouse(crossterm::event::MouseEvent {
            kind: CtMouseKind::Drag(CtMouseButton::Left),
            column: 4,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        let Some(InputEvent::Mouse(mouse)) = from_crossterm(drag) else {
            panic!("expected mouse event");
        };
        assert!(matches!(
            mouse.kind,
            MouseEventKind::Drag(MouseButton::Left)
        ));

        let hover = CtEvent::Mouse(crossterm::event::MouseEvent {
            kind: CtMouseKind::Moved,
            column: 5,
            row: 2,
            modifiers: KeyModifiers::NONE,
        });
        let Some(InputEvent::Mouse(mouse)) = from_crossterm(hover) else {
            panic!("expected mouse event");
        };
        assert!(matches!(mouse.kind, MouseEventKind::Move));
    }

    #[test]
    fn blit_maps_text_modifiers() {
        let mut canvas = Canvas::new(4, 1);
        canvas.put_str(0, 0, "x", Style::new().italic().underline().reverse());
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 4, 1));
        blit(&canvas, &mut buffer);
        let style = buffer.cell((0, 0)).unwrap().style();
        assert!(style.add_modifier.contains(RatModifier::ITALIC));
        assert!(style.add_modifier.contains(RatModifier::UNDERLINED));
        assert!(style.add_modifier.contains(RatModifier::REVERSED));
    }

    /// 空白格必须写成空格；空 symbol 不会产生输出，终端上的旧字形和背景色
    /// 都换不掉
    #[test]
    fn blit_paints_blank_cells_as_spaces() {
        let mut canvas = Canvas::new(3, 1);
        canvas.clear(Style::new().bg(Color::Rgb(250, 251, 253)));
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 3, 1));
        blit(&canvas, &mut buffer);
        for x in 0..3 {
            let cell = buffer.cell((x, 0)).unwrap();
            assert_eq!(cell.symbol(), " ");
            assert_eq!(cell.style().bg, Some(RatColor::Rgb(250, 251, 253)));
        }
    }

    /// 下划线颜色必须在 `to_ratatui_style` 里保留，丢在这里就只剩前景色；
    /// 冒号子参数的改写由 `underline_color_writer_passes_other_bytes_through` 覆盖
    #[test]
    fn style_keeps_the_underline_color() {
        let style = to_ratatui_style(
            Style::new()
                .fg(Color::Rgb(166, 172, 179))
                .underline()
                .underline_color(Color::Rgb(62, 48, 86)),
        );
        assert!(style.add_modifier.contains(RatModifier::UNDERLINED));
        assert_eq!(style.underline_color, Some(RatColor::Rgb(62, 48, 86)));
    }

    /// 改写器只碰 58，别的 CSI 与文字要原样过去；索引色与 RGB 都改成冒号子参数
    #[test]
    fn underline_color_writer_passes_other_bytes_through() {
        let mut out = Vec::new();
        {
            let mut writer = UnderlineColorWriter::new(&mut out);
            writer
                .write_all(b"\x1b[38;2;1;2;3mhi\x1b[58;2;62;48;86m\x1b[58;5;2m\x1b[0m")
                .expect("write");
            writer.flush().expect("flush");
        }
        assert_eq!(
            String::from_utf8(out).expect("utf8"),
            "\x1b[38;2;1;2;3mhi\x1b[58:2::62:48:86m\x1b[58:5:2m\x1b[0m"
        );
    }
}
