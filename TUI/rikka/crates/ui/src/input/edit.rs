//! 编辑效果：`Action::Edit`、裸按键、粘贴与落点，所有宿主共用这一条路径
//!
//! 有键位表的宿主（对话草稿、全屏草稿）收到的是 `Action::Edit`；没有键位表
//! 的宿主（表单字段、审批反馈、会话搜索）拿到的是裸按键。两者都换算成
//! `EditCommand`，落到同一个 `Editor::apply`，语义只有一份
//!
//! 纵向移动依赖软换行几何，`Editor::apply` 对它不动作；需要视觉行的宿主
//! 在外层先解析成偏移

use tui_input::{EditCommand, KillTarget, Motion};
use tui_input::{KeyCode, KeyEvent};
use tui_shell::Action;

use rikka_tui::editor::Editor;
use rikka_tui::field::FieldWindow;

/// 编辑区在文本坐标里的位置：区域 id、这一帧的显示映射与正文长度
#[derive(Clone, Copy)]
pub(crate) struct CaretTarget<'a> {
    pub region: &'a str,
    pub window: FieldWindow,
    pub len: usize,
}

/// 把一条效果交给编辑器；返回是否被消费
pub(crate) fn apply_edit(
    effect: &crate::Effect,
    editor: &mut Editor,
    target: Option<CaretTarget<'_>>,
) -> bool {
    match effect {
        crate::Effect::Action(Action::Edit(command)) => {
            editor.apply(command.clone());
            true
        }
        crate::Effect::Key(key) => match key_command(*key) {
            Some(command) => {
                editor.apply(command);
                true
            }
            None => false,
        },
        crate::Effect::Paste(paste) => {
            editor.paste(&paste.text);
            true
        }
        crate::Effect::Caret {
            point,
            extend,
            repeat,
        } => {
            let Some(target) = target.filter(|target| target.region == point.region) else {
                return false;
            };
            let offset = editor_offset(point.offset, target.window, target.len);
            match *repeat {
                2 => editor.select_word_at(offset),
                count if count >= 3 => editor.select_all(),
                _ => editor.move_to(offset, *extend),
            }
            true
        }
        _ => false,
    }
}

/// 显示偏移换回编辑器偏移；落在提示符与省略号上的点停在窗口首字节，
/// 越过尾部的点收到正文末尾
fn editor_offset(shown: usize, window: FieldWindow, len: usize) -> usize {
    window.editor(shown).min(len)
}

/// 剪切：`Kill(Selection)` 除了进 kill ring，还要把文本交给宿主写系统剪贴板
pub(crate) fn cut_text(command: &EditCommand, editor: &Editor) -> Option<String> {
    if matches!(command, EditCommand::Kill(KillTarget::Selection)) {
        editor.selected_text()
    } else {
        None
    }
}

/// 裸按键的编辑键位；带 Ctrl/Alt 的组合键属于动作，不落字符
fn key_command(key: KeyEvent) -> Option<EditCommand> {
    if key.modifiers.ctrl || key.modifiers.alt {
        return None;
    }
    let extend = key.modifiers.shift;
    let motion = |motion| EditCommand::Move { motion, extend };
    Some(match key.code {
        KeyCode::Char(ch) => EditCommand::Insert(ch.to_string()),
        KeyCode::Backspace => EditCommand::Backspace,
        KeyCode::Delete => EditCommand::Delete,
        KeyCode::Left => motion(Motion::GraphemeBack),
        KeyCode::Right => motion(Motion::GraphemeForward),
        KeyCode::Up => motion(Motion::VisualUp),
        KeyCode::Down => motion(Motion::VisualDown),
        KeyCode::Home => motion(Motion::LineStart),
        KeyCode::End => motion(Motion::LineEnd),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_render::TextPoint;

    fn caret(offset: usize) -> crate::Effect {
        crate::Effect::Caret {
            point: TextPoint {
                region: "draft".to_owned(),
                offset,
            },
            extend: false,
            repeat: 1,
        }
    }

    #[test]
    fn caret_offsets_skip_the_prefix_and_clamp_to_the_text() {
        let mut editor = Editor::default();
        editor.insert_text("hello");
        let target = CaretTarget {
            region: "draft",
            window: FieldWindow::new(4),
            len: 5,
        };
        assert!(apply_edit(&caret(6), &mut editor, Some(target)));
        assert_eq!(editor.caret(), 2);
        assert!(apply_edit(&caret(99), &mut editor, Some(target)));
        assert_eq!(editor.caret(), 5, "past the end clamps to the text");
        assert!(apply_edit(&caret(0), &mut editor, Some(target)));
        assert_eq!(editor.caret(), 0, "inside the prefix clamps to the start");
    }

    #[test]
    fn a_foreign_region_is_left_to_its_owner() {
        let mut editor = Editor::default();
        editor.insert_text("hello");
        let target = CaretTarget {
            region: "draft",
            window: FieldWindow::new(4),
            len: 5,
        };
        let effect = crate::Effect::Caret {
            point: TextPoint {
                region: "body".to_owned(),
                offset: 2,
            },
            extend: false,
            repeat: 1,
        };
        assert!(!apply_edit(&effect, &mut editor, Some(target)));
        assert_eq!(editor.caret(), 5);
    }

    #[test]
    fn a_click_on_the_prefix_stops_at_the_window_head() {
        let mut editor = Editor::default();
        editor.insert_text("0123456789abcdefghij");
        // 窗口裁掉了前 9 个字节：点提示符只落到窗口首字节，不会跳回原文开头
        let target = CaretTarget {
            region: "draft",
            window: FieldWindow::clipped(9, 6),
            len: 20,
        };
        assert!(apply_edit(&caret(0), &mut editor, Some(target)));
        assert_eq!(editor.caret(), 9);
        assert!(apply_edit(&caret(8), &mut editor, Some(target)));
        assert_eq!(editor.caret(), 11, "正文格按窗口起点换算");
    }

    #[test]
    fn double_click_selects_the_word_under_the_caret() {
        let mut editor = Editor::default();
        editor.insert_text("hello world");
        let target = CaretTarget {
            region: "draft",
            window: FieldWindow::new(0),
            len: 11,
        };
        let effect = crate::Effect::Caret {
            point: TextPoint {
                region: "draft".to_owned(),
                offset: 8,
            },
            extend: false,
            repeat: 2,
        };
        assert!(apply_edit(&effect, &mut editor, Some(target)));
        assert_eq!(editor.selected_text().as_deref(), Some("world"));
    }
}
