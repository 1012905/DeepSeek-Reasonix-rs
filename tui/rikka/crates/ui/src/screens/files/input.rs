//! 输入分派：效果、键位与命中前缀
//!
//! 这一层只把事件翻译成 `FilesAction`，不改跨屏状态；底栏按钮与按键走同一个
//! 落点，语义由命中 id 或键位决定

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_shell::Action;

use super::{FilesAction, FilesView, Mode, PAGE_ROWS};
use crate::shortcuts::Entry;
use crate::t;
use crate::window::WindowId;
use rikka_tui::list::{ClickEntry, click_row, hover_row};

impl FilesView {
    pub(super) fn handle(
        &mut self,
        effect: &crate::Effect,
        row_prefix: &str,
        hint_prefix: &str,
        toggle_prefix: &str,
        now_ms: u64,
    ) -> Option<FilesAction> {
        match effect {
            crate::Effect::Action(Action::Escape | Action::Dismiss) => Some(FilesAction::Back),
            crate::Effect::Action(Action::SendPrompt) => self.activate_selected(),
            crate::Effect::Action(Action::FilesRefresh) => self.refresh(),
            crate::Effect::Action(Action::FilesToggleHidden) => {
                self.toggle_hidden();
                None
            }
            crate::Effect::Action(Action::FilesToggleChanged) => self.toggle_changed(now_ms),
            crate::Effect::Action(Action::FilesOpen) => self.open_selected(),
            crate::Effect::Action(Action::FilesReveal) => self.reveal_selected(),
            crate::Effect::Action(Action::PageUp) => {
                self.move_selection(-PAGE_ROWS);
                None
            }
            crate::Effect::Action(Action::PageDown) => {
                self.move_selection(PAGE_ROWS);
                None
            }
            crate::Effect::Key(key) => self.handle_key(*key),
            crate::Effect::Hit { id, count, .. } => {
                // 底栏按钮先认自己的 id：它们不带行下标，不走行的双击判定
                if let Some(name) = id.strip_prefix(hint_prefix) {
                    return self.handle_hint(name, now_ms);
                }
                // 折叠箭头是按钮：单击先选中该行，再切换展开，不进入行
                if let Some(index) = id
                    .strip_prefix(toggle_prefix)
                    .and_then(|index| index.parse::<usize>().ok())
                {
                    if index >= self.rows.len() {
                        return None;
                    }
                    let len = self.rows.len();
                    self.cursor.select(index, len);
                    return self.toggle(index);
                }
                let len = self.rows.len();
                let (index, entered) = click_row(
                    &mut self.cursor,
                    id,
                    row_prefix,
                    len,
                    *count,
                    ClickEntry::Double,
                )?;
                if !entered {
                    return None;
                }
                self.dive(index)
            }
            crate::Effect::Hover(target) => {
                let len = self.rows.len();
                self.cursor
                    .set_hover(hover_row(target.as_deref(), row_prefix, len), len);
                None
            }
            crate::Effect::Scroll { lines, .. } => {
                let len = self.rows.len();
                self.cursor.scroll(*lines, len);
                None
            }
            _ => None,
        }
    }

    /// 底栏按钮：点击走与对应按键相同的落点，语义由 id 决定
    fn handle_hint(&mut self, name: &str, now_ms: u64) -> Option<FilesAction> {
        match name {
            "insert" => self.activate_selected(),
            "changed" => self.toggle_changed(now_ms),
            "hidden" => {
                self.toggle_hidden();
                None
            }
            _ => None,
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> Option<FilesAction> {
        match key.code {
            KeyCode::Esc => Some(FilesAction::Back),
            KeyCode::Up => {
                self.move_selection(-1);
                None
            }
            KeyCode::Down => {
                self.move_selection(1);
                None
            }
            KeyCode::PageUp => {
                self.move_selection(-PAGE_ROWS);
                None
            }
            KeyCode::PageDown => {
                self.move_selection(PAGE_ROWS);
                None
            }
            KeyCode::Home => {
                self.select_edge(false);
                None
            }
            KeyCode::End => {
                self.select_edge(true);
                None
            }
            KeyCode::Left => {
                if self.mode == Mode::Tree {
                    self.collapse_or_parent();
                }
                None
            }
            KeyCode::Right => {
                if self.mode == Mode::Tree {
                    self.expand_selected()
                } else {
                    None
                }
            }
            KeyCode::Enter => self.activate_selected(),
            // win32 输入记录把 Ctrl+H 折成 0x08：带 ctrl 的 Backspace 就是 Ctrl+H，
            // 键位表按 `Char('h')` 收不到这一路
            KeyCode::Backspace if key.modifiers.ctrl => {
                self.toggle_hidden();
                None
            }
            // 其余字符归字母跳转：同目录里跳到第一个同字母开头的项
            KeyCode::Char(character) if !key.modifiers.ctrl && !key.modifiers.alt => {
                self.jump_to(character);
                None
            }
            _ => None,
        }
    }
}

pub(super) fn row_prefix(column: WindowId) -> String {
    format!("files:{}:row:", column.raw())
}

pub(super) fn hint_prefix(column: WindowId) -> String {
    format!("files:{}:hint:", column.raw())
}

pub(super) fn toggle_prefix(column: WindowId) -> String {
    format!("files:{}:toggle:", column.raw())
}

/// 这个键是不是本屏的语义动作键：速查面板与同源断言问它，分派仍走 `handle_key`
pub(super) fn claims(state: &FilesView, key: KeyEvent) -> bool {
    if key.modifiers.ctrl || key.modifiers.alt {
        return false;
    }
    match key.code {
        KeyCode::Esc
        | KeyCode::Up
        | KeyCode::Down
        | KeyCode::Home
        | KeyCode::End
        | KeyCode::Enter => true,
        // 方向键只在树里折叠展开；只看改动是平铺列表
        KeyCode::Left | KeyCode::Right => state.mode == Mode::Tree,
        // 可打印字符归字母跳转
        KeyCode::Char(_) => true,
        _ => false,
    }
}

/// 面板里的条目：条件与 `claims` 一一对应；`Ctrl+R` 这类走 keymap 的键由
/// `bound_entries` 自动收录，这里只列视图自己的裸键
pub(super) fn sheet_entries(state: &FilesView) -> Vec<Entry> {
    let mut entries = vec![
        Entry::key(KeyCode::Enter, t("shortcut.insert_mention").to_owned()),
        Entry::new(
            vec![
                Chord::new(KeyCode::Up, Modifiers::NONE),
                Chord::new(KeyCode::Down, Modifiers::NONE),
            ],
            t("shortcut.move").to_owned(),
        ),
        Entry::key(KeyCode::Home, t("action.scroll_top").to_owned()),
        Entry::key(KeyCode::End, t("action.scroll_bottom").to_owned()),
    ];
    // 只看改动是平铺列表：`claims` 不认 ←→，面板也不能列
    if !state.changed() {
        entries.push(Entry::new(
            vec![
                Chord::new(KeyCode::Left, Modifiers::NONE),
                Chord::new(KeyCode::Right, Modifiers::NONE),
            ],
            t("shortcut.toggle").to_owned(),
        ));
    }
    entries.push(Entry::key(KeyCode::Esc, t("shortcut.back").to_owned()));
    entries
}
