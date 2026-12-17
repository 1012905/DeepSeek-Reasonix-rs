//! Keyboard chords, context stacks and remapping rules.

use std::fmt;

use crate::event::{KeyCode, KeyEvent, Modifiers};

pub const GLOBAL: &str = "global";
pub const CHAT: &str = "chat";
pub const LAUNCHPAD: &str = "launchpad";
/// 文件树屏：屏级绑定压在 `GLOBAL` 之前，`Ctrl+R` 这类全局键在树里有自己的语义
pub const FILES: &str = "files";
/// 文件选择器浮层：`Ctrl+R`/`Ctrl+H`/`Ctrl+E` 在浮层里有自己的语义，先于宿主屏与 `GLOBAL`
pub const FILE_PICKER: &str = "file-picker";
pub const TRANSCRIPT: &str = "transcript";
pub const EDITOR: &str = "editor";
pub const MENU: &str = "menu";
pub const OVERLAY: &str = "overlay";

/// A chord whose character keys are always lowercase. Shift is carried in
/// `modifiers`, so a terminal reporting `Char('E')` still matches a binding
/// on `Char('e')`. Fields are private so the invariant cannot be bypassed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    code: KeyCode,
    modifiers: Modifiers,
}

impl Chord {
    pub const fn new(code: KeyCode, modifiers: Modifiers) -> Self {
        let code = match code {
            KeyCode::Char(ch) => KeyCode::Char(ch.to_ascii_lowercase()),
            code => code,
        };
        Self { code, modifiers }
    }

    pub const fn from_event(event: KeyEvent) -> Self {
        Self::new(event.code, event.modifiers)
    }

    pub const fn code(&self) -> KeyCode {
        self.code
    }

    pub const fn modifiers(&self) -> Modifiers {
        self.modifiers
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.modifiers.ctrl {
            formatter.write_str("Ctrl+")?;
        }
        if self.modifiers.alt {
            formatter.write_str("Alt+")?;
        }
        // BackTab 的键码本身已经含 Shift；再补一个就成了 Shift+Shift+Tab
        if self.modifiers.shift && self.code != KeyCode::BackTab {
            formatter.write_str("Shift+")?;
        }
        match self.code {
            KeyCode::Char(' ') => formatter.write_str("Space"),
            KeyCode::Char(ch)
                if self.modifiers.ctrl || self.modifiers.alt || self.modifiers.shift =>
            {
                write!(formatter, "{}", ch.to_ascii_uppercase())
            }
            KeyCode::Char(ch) => write!(formatter, "{ch}"),
            KeyCode::Enter => formatter.write_str("Enter"),
            KeyCode::Esc => formatter.write_str("Esc"),
            KeyCode::Tab => formatter.write_str("Tab"),
            KeyCode::BackTab => formatter.write_str("Shift+Tab"),
            KeyCode::Backspace => formatter.write_str("Backspace"),
            KeyCode::Insert => formatter.write_str("Insert"),
            KeyCode::Delete => formatter.write_str("Delete"),
            KeyCode::Left => formatter.write_str("Left"),
            KeyCode::Right => formatter.write_str("Right"),
            KeyCode::Up => formatter.write_str("Up"),
            KeyCode::Down => formatter.write_str("Down"),
            KeyCode::Home => formatter.write_str("Home"),
            KeyCode::End => formatter.write_str("End"),
            KeyCode::PageUp => formatter.write_str("PageUp"),
            KeyCode::PageDown => formatter.write_str("PageDown"),
            KeyCode::F(number) => write!(formatter, "F{number}"),
        }
    }
}

/// 解析配置里的 chord 文本；失败信息直接进启动告警
pub fn parse_chord(text: &str) -> Result<Chord, String> {
    let mut modifiers = Modifiers::NONE;
    let mut key = None;
    for token in text.split('+') {
        let token = token.trim().to_ascii_lowercase();
        if token.is_empty() {
            return Err(format!("empty chord segment in `{text}`"));
        }
        match token.as_str() {
            "ctrl" | "control" => modifiers.ctrl = true,
            "shift" => modifiers.shift = true,
            "alt" | "option" => modifiers.alt = true,
            _ => {
                if key.is_some() {
                    return Err(format!("`{text}` contains more than one key"));
                }
                key = Some(parse_key(&token)?);
            }
        }
    }
    let key = key.ok_or_else(|| format!("`{text}` has no key"))?;
    Ok(Chord::new(key, modifiers))
}

fn parse_key(token: &str) -> Result<KeyCode, String> {
    let code = match token {
        "enter" | "return" => KeyCode::Enter,
        "esc" | "escape" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "backtab" | "back-tab" => KeyCode::BackTab,
        "backspace" => KeyCode::Backspace,
        "insert" => KeyCode::Insert,
        "delete" | "del" => KeyCode::Delete,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" | "page-up" => KeyCode::PageUp,
        "pagedown" | "page-down" => KeyCode::PageDown,
        "space" => KeyCode::Char(' '),
        "plus" => KeyCode::Char('+'),
        "minus" => KeyCode::Char('-'),
        "comma" => KeyCode::Char(','),
        "period" | "dot" => KeyCode::Char('.'),
        "slash" => KeyCode::Char('/'),
        "backslash" => KeyCode::Char('\\'),
        "semicolon" => KeyCode::Char(';'),
        "quote" => KeyCode::Char('\''),
        "backtick" => KeyCode::Char('`'),
        token if token.len() > 1 && token.starts_with('f') => {
            let number = token[1..]
                .parse::<u8>()
                .ok()
                .filter(|number| (1..=24).contains(number))
                .ok_or_else(|| format!("unknown key `{token}`"))?;
            KeyCode::F(number)
        }
        token if token.chars().count() == 1 => KeyCode::Char(token.chars().next().unwrap()),
        _ => return Err(format!("unknown key `{token}`")),
    };
    Ok(code)
}

/// Chords no remap can free. Screen-specific keys (Enter, arrows in an editor)
/// are bound through [`Keymap::bind`], not through user overrides.
pub const FIXED_RESERVED: &[Chord] = &[
    Chord::new(KeyCode::Char('c'), Modifiers::ctrl()),
    Chord::new(KeyCode::Char('d'), Modifiers::ctrl()),
    Chord::new(KeyCode::Esc, Modifiers::NONE),
    Chord::new(KeyCode::Tab, Modifiers::NONE),
    Chord::new(KeyCode::BackTab, Modifiers::NONE),
    Chord::new(KeyCode::Enter, Modifiers::NONE),
    Chord::new(KeyCode::Backspace, Modifiers::NONE),
    Chord::new(KeyCode::Delete, Modifiers::NONE),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingError {
    Reserved(Chord),
    Conflict { context: &'static str, chord: Chord },
}

impl fmt::Display for BindingError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Reserved(chord) => write!(formatter, "`{chord}` is reserved"),
            Self::Conflict { context, chord } => {
                write!(formatter, "`{chord}` is already bound in {context}")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBinding<A> {
    pub context: &'static str,
    pub chord: Chord,
    pub action: A,
}

/// 键位表对动作类型泛型：本 crate 不认识宿主的动作枚举
#[derive(Debug, Clone)]
pub struct Keymap<A> {
    bindings: Vec<KeyBinding<A>>,
}

impl<A> Keymap<A> {
    pub fn empty() -> Self {
        Self {
            bindings: Vec::new(),
        }
    }

    /// 低层追加，不查冲突；默认绑定表用它铺底，用户覆盖走 [`Keymap::rebind`]
    pub fn push(&mut self, context: &'static str, chord: Chord, action: A) {
        self.bindings.push(KeyBinding {
            context,
            chord,
            action,
        });
    }

    /// Registers a screen-layer binding. The same chord in the same context
    /// cannot silently shadow a different action; user overrides use
    /// [`Keymap::rebind`] and also reject reserved chords.
    pub fn bind(
        &mut self,
        context: &'static str,
        chord: Chord,
        action: A,
    ) -> Result<(), BindingError>
    where
        A: PartialEq,
    {
        if self.bindings.iter().any(|binding| {
            binding.context == context && binding.chord == chord && binding.action != action
        }) {
            return Err(BindingError::Conflict { context, chord });
        }
        self.bindings
            .retain(|binding| !(binding.context == context && binding.chord == chord));
        self.push(context, chord, action);
        Ok(())
    }

    /// Resolves the first context in `contexts` that binds this chord.
    pub fn resolve(&self, contexts: &[&str], chord: Chord) -> Option<&A> {
        for context in contexts {
            if let Some(binding) = self
                .bindings
                .iter()
                .find(|binding| binding.context == *context && binding.chord == chord)
            {
                return Some(&binding.action);
            }
        }
        None
    }

    /// 当前生效的 chord，按绑定表顺序去重；帮助屏用它与配置保持一致
    pub fn chords_for(&self, action: &A) -> Vec<Chord>
    where
        A: PartialEq,
    {
        let mut chords = Vec::new();
        for binding in &self.bindings {
            if binding.action == *action && !chords.contains(&binding.chord) {
                chords.push(binding.chord);
            }
        }
        chords
    }

    /// Rebinding never frees a reserved chord: another action cannot take it
    /// over, and the action's own reserved default survives when the action
    /// moves. A config entry that repeats a reserved default (for example
    /// `send_prompt = "enter"`) is a no-op instead of an error, so pasting the
    /// default table into `[keys]` stays quiet.
    pub fn rebind(&mut self, action: &A, chords: &[Chord]) -> Result<(), BindingError>
    where
        A: Clone + PartialEq,
    {
        let mut desired = Vec::with_capacity(chords.len());
        for chord in chords {
            if FIXED_RESERVED.contains(chord) {
                let own_default = self
                    .bindings
                    .iter()
                    .any(|binding| binding.action == *action && binding.chord == *chord);
                if !own_default {
                    return Err(BindingError::Reserved(*chord));
                }
            } else if !desired.contains(chord) {
                desired.push(*chord);
            }
        }
        if desired.is_empty() {
            return Ok(());
        }
        let contexts: Vec<&'static str> = {
            let mut contexts = Vec::new();
            for binding in &self.bindings {
                if binding.action == *action && !contexts.contains(&binding.context) {
                    contexts.push(binding.context);
                }
            }
            if contexts.is_empty() {
                contexts.push(GLOBAL);
            }
            contexts
        };
        for context in &contexts {
            for chord in &desired {
                if self.bindings.iter().any(|binding| {
                    binding.context == *context
                        && binding.chord == *chord
                        && binding.action != *action
                }) {
                    return Err(BindingError::Conflict {
                        context,
                        chord: *chord,
                    });
                }
            }
        }
        // 保留键留在原动作上，其余旧 chord 让位给新配置
        self.bindings
            .retain(|binding| binding.action != *action || FIXED_RESERVED.contains(&binding.chord));
        for context in contexts {
            for chord in &desired {
                self.push(context, *chord, action.clone());
            }
        }
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &KeyBinding<A>> {
        self.bindings.iter()
    }
}
