use std::any::Any;
use std::sync::Arc;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tui_input::{EditCommand, KillTarget, Motion};

use super::{AtomId, AtomTone, EditMode, Editor, EditorSpec};

fn payload(text: &str) -> Arc<dyn Any + Send + Sync> {
    Arc::new(text.to_owned())
}

fn insert_chip(editor: &mut Editor, label: &str) -> AtomId {
    editor
        .insert_atom(label, AtomTone::Accent, payload(label))
        .expect("valid label")
}

fn step(draft: &mut Editor, delta: i32) {
    let target = draft.move_line(delta);
    draft.move_to(target, false);
}

/// kill ring 是进程级共享状态，涉及 kill/yank 的用例必须串行，否则并行时会互相覆盖
/// 用例 panic 会毒化锁，取回内部值继续即可
fn kill_ring_serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn insert_then_undo_restores_text_and_caret() {
    let mut draft = Editor::default();
    draft.insert_text("你好");
    assert_eq!(draft.text(), "你好");
    assert_eq!(draft.caret(), "你好".len());
    draft.undo();
    assert_eq!(draft.text(), "");
    assert_eq!(draft.caret(), 0);
    draft.redo();
    assert_eq!(draft.text(), "你好");
}

#[test]
fn backspace_moves_by_grapheme_and_keeps_cjk_intact() {
    let mut draft = Editor::default();
    draft.insert_text("a你");
    draft.backspace();
    assert_eq!(draft.text(), "a");
    draft.backspace();
    assert_eq!(draft.text(), "");
}

#[test]
fn paste_is_normalized_and_control_chars_are_dropped() {
    let mut draft = Editor::default();
    draft.insert_text("a\tb\r\nc\u{7}");
    assert_eq!(draft.text(), "a    b\nc");
}

#[test]
fn external_editor_replacement_is_normalized_and_undoable() {
    let mut draft = Editor::default();
    draft.insert_text("draft");
    draft.replace_text("第一行\r\n\t第二行");
    assert_eq!(draft.text(), "第一行\n    第二行");
    assert_eq!(draft.caret(), draft.text().len());
    draft.undo();
    assert_eq!(draft.text(), "draft");
}

#[test]
fn history_recall_restores_the_in_progress_draft() {
    let mut draft = Editor::default();
    draft.push_history("first");
    draft.push_history("second");
    draft.insert_text("draft");
    assert!(draft.history_prev());
    assert_eq!(draft.text(), "second");
    draft.history_prev();
    assert_eq!(draft.text(), "first");
    draft.history_next();
    draft.history_next();
    assert_eq!(draft.text(), "draft");
}

#[test]
fn set_caret_keeps_exact_grapheme_boundaries() {
    let mut draft = Editor::default();
    draft.insert_text("abc");
    draft.set_caret(2);
    assert_eq!(draft.caret(), 2);
    draft.set_caret(10);
    assert_eq!(draft.caret(), 3);
}

#[test]
fn vertical_movement_keeps_the_display_column() {
    let mut draft = Editor::default();
    draft.insert_text("ab\ncdef\ngh");
    draft.set_caret(1);
    step(&mut draft, 1);
    assert_eq!(draft.caret(), 4);
    step(&mut draft, 1);
    assert_eq!(draft.caret(), 9, "short last line clamps to its end");
    step(&mut draft, -1);
    assert_eq!(draft.caret(), 4);
    step(&mut draft, -1);
    assert_eq!(draft.caret(), 1);
    step(&mut draft, -1);
    assert_eq!(draft.caret(), 1, "the first line never moves up");
}

#[test]
fn vertical_movement_counts_cjk_as_two_columns() {
    let mut draft = Editor::default();
    draft.insert_text("你\n世界");
    draft.set_caret(3);
    step(&mut draft, 1);
    assert_eq!(draft.caret(), 7, "column 2 lands after a wide glyph");
}

#[test]
fn consecutive_inserts_merge_into_one_undo_step() {
    let mut editor = Editor::default();
    let t0 = Instant::now();
    for (index, ch) in "abc".chars().enumerate() {
        let at = t0 + Duration::from_millis(index as u64 * 100);
        editor.apply_at(EditCommand::Insert(ch.to_string()), at);
    }
    assert_eq!(editor.text(), "abc");
    editor.undo();
    assert_eq!(editor.text(), "", "one undo removes the whole run");
}

#[test]
fn a_slow_second_insert_starts_a_new_step() {
    let mut editor = Editor::default();
    let t0 = Instant::now();
    editor.apply_at(EditCommand::Insert("a".into()), t0);
    editor.apply_at(
        EditCommand::Insert("b".into()),
        t0 + Duration::from_millis(900),
    );
    editor.undo();
    assert_eq!(editor.text(), "a");
}

#[test]
fn a_move_breaks_the_merge_window() {
    let mut editor = Editor::default();
    let t0 = Instant::now();
    let move_back = EditCommand::Move {
        motion: Motion::GraphemeBack,
        extend: false,
    };
    editor.apply_at(EditCommand::Insert("ab".into()), t0);
    editor.apply_at(move_back, t0);
    editor.apply_at(EditCommand::Insert("X".into()), t0);
    assert_eq!(editor.text(), "aXb");
    editor.undo();
    assert_eq!(
        editor.text(),
        "ab",
        "the insert after the move stands alone"
    );
}

#[test]
fn kill_to_line_end_then_yank_restores_the_text() {
    let _serial = kill_ring_serial();
    let mut editor = Editor::default();
    editor.apply(EditCommand::Insert("hello world".into()));
    editor.apply(EditCommand::Move {
        motion: Motion::LineStart,
        extend: false,
    });
    editor.apply(EditCommand::Kill(KillTarget::ToLineEnd));
    assert!(editor.text().is_empty());
    editor.apply(EditCommand::Yank);
    assert_eq!(editor.text(), "hello world");
}

#[test]
fn kill_word_before_takes_the_previous_token() {
    let _serial = kill_ring_serial();
    let mut editor = Editor::default();
    editor.apply(EditCommand::Insert("hello world".into()));
    editor.apply(EditCommand::Kill(KillTarget::WordBefore));
    assert_eq!(editor.text(), "hello ");
}

#[test]
fn replace_mode_overwrites_the_grapheme_after_the_caret() {
    let mut editor = Editor::default();
    editor.apply(EditCommand::Insert("abc".into()));
    editor.apply(EditCommand::Move {
        motion: Motion::DocStart,
        extend: false,
    });
    editor.apply(EditCommand::ToggleReplace);
    assert_eq!(editor.mode(), EditMode::Replace);
    editor.apply(EditCommand::Insert("X".into()));
    assert_eq!(editor.text(), "Xbc");
    assert_eq!(editor.caret(), 1);
}

#[test]
fn a_single_line_editor_folds_newlines_and_ignores_them() {
    let mut editor = Editor::new(EditorSpec::single());
    editor.insert_text("a\nb");
    assert_eq!(editor.text(), "a b");
    editor.apply(EditCommand::Newline);
    assert_eq!(editor.text(), "a b");
}

#[test]
fn the_char_limit_truncates_what_is_inserted() {
    let mut editor = Editor::new(EditorSpec::single().with_chars(3));
    editor.insert_text("abcdef");
    assert_eq!(editor.text(), "abc");
    editor.insert_text("gh");
    assert_eq!(editor.text(), "abc", "no room left for more");
}

#[test]
fn extend_keeps_the_anchor_and_moves_the_focus() {
    let mut draft = Editor::default();
    draft.insert_text("hello world");
    draft.set_caret(0);
    draft.move_motion(Motion::WordForward, true);
    assert_eq!(draft.selected_text().as_deref(), Some("hello "));
    draft.move_motion(Motion::GraphemeForward, true);
    assert_eq!(draft.selected_text().as_deref(), Some("hello w"));
    draft.move_motion(Motion::GraphemeBack, false);
    assert_eq!(draft.selection(), None);
}

#[test]
fn select_word_at_covers_the_token_under_the_caret() {
    let mut draft = Editor::default();
    draft.insert_text("hello world");
    draft.select_word_at(8);
    assert_eq!(draft.selected_text().as_deref(), Some("world"));
}

#[test]
fn word_movement_stops_on_word_boundaries() {
    let mut draft = Editor::default();
    draft.insert_text("hello world");
    draft.set_caret(0);
    draft.move_motion(Motion::WordForward, false);
    assert_eq!(draft.caret(), 6);
    draft.move_motion(Motion::WordForward, false);
    assert_eq!(draft.caret(), 11);
    draft.move_motion(Motion::WordBack, false);
    assert_eq!(draft.caret(), 6);
}

#[test]
fn replacing_a_selection_in_replace_mode_keeps_the_next_grapheme() {
    let mut editor = Editor::default();
    editor.apply(EditCommand::Insert("abcde".into()));
    editor.set_caret(1);
    editor.move_to(3, true);
    assert_eq!(editor.selected_text().as_deref(), Some("bc"));
    editor.apply(EditCommand::ToggleReplace);
    editor.apply(EditCommand::Insert("X".into()));
    assert_eq!(editor.text(), "aXde");
}

#[test]
fn a_yank_is_its_own_undo_step_after_a_kill() {
    let _serial = kill_ring_serial();
    let mut editor = Editor::default();
    editor.apply(EditCommand::Insert("hello world".into()));
    editor.apply(EditCommand::Kill(KillTarget::WordBefore));
    editor.apply(EditCommand::Yank);
    editor.undo();
    assert_eq!(editor.text(), "hello ", "undo only takes the yank back");
}

#[test]
fn a_pointer_move_breaks_the_merge_window() {
    let mut editor = Editor::default();
    let t0 = Instant::now();
    editor.apply_at(EditCommand::Insert("ab".into()), t0);
    editor.move_to(1, false);
    editor.apply_at(
        EditCommand::Insert("X".into()),
        t0 + Duration::from_millis(100),
    );
    assert_eq!(editor.text(), "aXb");
    editor.undo();
    assert_eq!(editor.text(), "ab");
}

#[test]
fn a_paste_starts_its_own_undo_step() {
    let mut editor = Editor::default();
    editor.apply(EditCommand::Insert("ab".into()));
    editor.paste("cd");
    assert_eq!(editor.text(), "abcd");
    editor.undo();
    assert_eq!(editor.text(), "ab");
}

#[test]
fn a_newline_starts_its_own_undo_step() {
    let mut editor = Editor::default();
    editor.apply(EditCommand::Insert("ab".into()));
    editor.apply(EditCommand::Newline);
    assert_eq!(editor.text(), "ab\n");
    editor.undo();
    assert_eq!(editor.text(), "ab");
}

#[test]
fn replacing_the_whole_text_uses_the_full_char_budget() {
    let mut editor = Editor::new(EditorSpec::single().with_chars(4));
    editor.insert_text("ab");
    editor.replace_text("abcdef");
    assert_eq!(editor.text(), "abcd");
}

#[test]
fn an_atom_registers_its_display_text_and_range() {
    let mut editor = Editor::default();
    editor.insert_text("ab");
    let id = insert_chip(&mut editor, "[chip]");
    assert_eq!(editor.text(), "ab[chip]");
    assert_eq!(editor.caret(), "ab[chip]".len());
    let atoms: Vec<_> = editor.atoms().collect();
    assert_eq!(atoms.len(), 1);
    assert_eq!(atoms[0].id(), id);
    assert_eq!(atoms[0].range(), 2..8);
    assert_eq!(atoms[0].tone(), AtomTone::Accent);
    assert_eq!(
        atoms[0]
            .payload()
            .downcast_ref::<String>()
            .map(String::as_str),
        Some("[chip]")
    );
}

#[test]
fn typing_before_an_atom_shifts_its_range() {
    let mut editor = Editor::default();
    insert_chip(&mut editor, "[chip]");
    editor.set_caret(0);
    editor.insert_text("ab");
    let atom = editor.atoms().next().expect("atom");
    assert_eq!(atom.range(), 2..8);
    assert_eq!(editor.text(), "ab[chip]");
}

#[test]
fn inserting_before_an_existing_atom_keeps_the_order() {
    let mut editor = Editor::default();
    editor.insert_text("tail");
    let second = insert_chip(&mut editor, "[b]");
    editor.set_caret(0);
    let first = insert_chip(&mut editor, "[a]");
    let ranges: Vec<_> = editor
        .atoms()
        .map(|atom| (atom.id(), atom.range()))
        .collect();
    assert_eq!(ranges, vec![(first, 0..3), (second, 7..10)]);
}

#[test]
fn inserting_an_atom_replaces_the_selection() {
    let mut editor = Editor::default();
    editor.insert_text("ab");
    insert_chip(&mut editor, "[chip]");
    editor.insert_text("cd");
    editor.apply(EditCommand::SelectAll);
    insert_chip(&mut editor, "[next]");
    assert_eq!(editor.text(), "[next]");
    assert_eq!(editor.atoms().count(), 1);
    assert_eq!(editor.atoms().next().unwrap().range(), 0..6);
}

#[test]
fn arrows_step_over_an_atom_as_one_unit() {
    let mut editor = Editor::default();
    editor.insert_text("ab");
    insert_chip(&mut editor, "[chip]");
    editor.insert_text("cd");
    let (start, end) = (2, 2 + "[chip]".len());
    editor.set_caret(end);
    editor.move_motion(Motion::GraphemeBack, false);
    assert_eq!(editor.caret(), start);
    editor.move_motion(Motion::GraphemeForward, false);
    assert_eq!(editor.caret(), end);
    // 从原子外面逐字移动也不会落进内部
    editor.set_caret(end + 1);
    editor.move_motion(Motion::GraphemeBack, false);
    assert_eq!(editor.caret(), end);
    editor.set_caret(start - 1);
    editor.move_motion(Motion::GraphemeForward, false);
    assert_eq!(editor.caret(), start, "追平到原子左界就停");
    editor.move_motion(Motion::GraphemeForward, false);
    assert_eq!(editor.caret(), end);
}

#[test]
fn backspace_and_delete_remove_the_whole_atom() {
    let mut editor = Editor::default();
    editor.insert_text("ab");
    insert_chip(&mut editor, "[chip]");
    editor.insert_text("cd");
    editor.set_caret(8);
    editor.backspace();
    assert_eq!(editor.text(), "abcd");
    assert_eq!(editor.atoms().count(), 0);
    assert_eq!(editor.caret(), 2);

    let mut editor = Editor::default();
    editor.insert_text("ab");
    insert_chip(&mut editor, "[chip]");
    editor.insert_text("cd");
    editor.set_caret(2);
    editor.apply(EditCommand::Delete);
    assert_eq!(editor.text(), "abcd");
    assert_eq!(editor.atoms().count(), 0);
    assert_eq!(editor.caret(), 2);
}

#[test]
fn a_selection_crossing_an_atom_drops_it() {
    let mut editor = Editor::default();
    editor.insert_text("ab");
    insert_chip(&mut editor, "[chip]");
    editor.insert_text("cd");
    editor.set_caret(1);
    editor.move_to(9, true);
    editor.backspace();
    assert_eq!(editor.text(), "ad");
    assert_eq!(editor.atoms().count(), 0);
}

#[test]
fn extending_across_an_atom_selects_it_whole() {
    let mut editor = Editor::default();
    editor.insert_text("a");
    insert_chip(&mut editor, "[chip]");
    editor.insert_text("b");
    editor.set_caret(0);
    editor.move_motion(Motion::GraphemeForward, true);
    editor.move_motion(Motion::GraphemeForward, true);
    assert_eq!(editor.selected_text().as_deref(), Some("a[chip]"));
}

#[test]
fn a_click_inside_an_atom_bias_to_the_nearest_edge() {
    let mut editor = Editor::default();
    editor.insert_text("ab");
    insert_chip(&mut editor, "[chip]");
    editor.set_caret(3);
    assert_eq!(editor.caret(), 2, "靠左半归到左界");
    editor.set_caret(7);
    assert_eq!(editor.caret(), 8, "靠右半归到右界");
    editor.set_caret(5);
    assert_eq!(editor.caret(), 2, "正中平分取左界");
}

#[test]
fn word_motion_clamps_out_of_atoms() {
    let mut editor = Editor::default();
    editor.insert_text("hi ");
    insert_chip(&mut editor, "[Big chip]");
    let (start, end) = (3, 3 + "[Big chip]".len());
    editor.set_caret(end);
    editor.move_motion(Motion::WordBack, false);
    assert_eq!(editor.caret(), start, "词内空格不把 caret 留在 chip 里");
    editor.move_motion(Motion::WordForward, false);
    assert_eq!(editor.caret(), end);
}

#[test]
fn word_selection_expands_over_the_whole_atom() {
    let mut editor = Editor::default();
    insert_chip(&mut editor, "[Big chip]");
    editor.insert_text(" tail");
    editor.select_word_at(2);
    assert_eq!(editor.selected_text().as_deref(), Some("[Big chip]"));
    assert_eq!(editor.selection(), Some(0..10));
}

#[test]
fn vertical_movement_clamps_out_of_atoms() {
    let mut editor = Editor::default();
    editor.insert_text("abcd\n");
    insert_chip(&mut editor, "[CHIP]");
    editor.set_caret(2);
    let target = editor.move_line(1);
    assert_eq!(target, 5, "落在 chip 内部归到最近边界");
}

#[test]
fn kill_to_line_end_takes_atoms_and_yank_restores_the_labels() {
    let _serial = kill_ring_serial();
    let mut editor = Editor::default();
    insert_chip(&mut editor, "[chip]");
    editor.insert_text(" tail");
    editor.set_caret(0);
    editor.apply(EditCommand::Kill(KillTarget::ToLineEnd));
    assert_eq!(editor.text(), "");
    assert_eq!(editor.atoms().count(), 0);
    editor.apply(EditCommand::Yank);
    assert_eq!(editor.text(), "[chip] tail");
    assert_eq!(editor.atoms().count(), 0, "yank 回来的是纯文本");
}

#[test]
fn kill_word_before_stops_outside_the_atom() {
    let _serial = kill_ring_serial();
    let mut editor = Editor::default();
    editor.insert_text("hi ");
    insert_chip(&mut editor, "[Big chip]");
    editor.move_motion(Motion::WordBack, false);
    editor.apply(EditCommand::Kill(KillTarget::WordBefore));
    assert_eq!(editor.text(), "[Big chip]");
    assert_eq!(editor.atoms().count(), 1);
}

#[test]
fn replace_mode_over_an_atom_deletes_it_whole() {
    let mut editor = Editor::default();
    insert_chip(&mut editor, "[chip]");
    editor.insert_text("x");
    editor.set_caret(0);
    editor.toggle_replace();
    editor.apply(EditCommand::Insert("Y".into()));
    assert_eq!(editor.text(), "Yx");
    assert_eq!(editor.atoms().count(), 0);
}

#[test]
fn undo_and_redo_carry_atoms_and_payloads() {
    let mut editor = Editor::default();
    editor.insert_text("ab");
    insert_chip(&mut editor, "[chip]");
    editor.backspace();
    assert_eq!(editor.atoms().count(), 0);
    editor.undo();
    assert_eq!(editor.text(), "ab[chip]");
    let atom = editor.atoms().next().expect("restored");
    assert_eq!(atom.range(), 2..8);
    assert_eq!(
        atom.payload().downcast_ref::<String>().map(String::as_str),
        Some("[chip]")
    );
    editor.redo();
    assert_eq!(editor.text(), "ab");
    assert_eq!(editor.atoms().count(), 0);
}

#[test]
fn clear_and_replace_text_drop_atoms_and_undo_restores_them() {
    let mut editor = Editor::default();
    editor.insert_text("ab");
    insert_chip(&mut editor, "[chip]");
    editor.clear();
    assert_eq!(editor.atoms().count(), 0);
    editor.undo();
    assert_eq!(editor.atoms().count(), 1);

    editor.replace_text("其它");
    assert_eq!(editor.text(), "其它");
    assert_eq!(editor.atoms().count(), 0);
    editor.undo();
    assert_eq!(editor.atoms().count(), 1);
}

#[test]
fn history_recall_degrades_atoms_and_stash_restores_them() {
    let mut editor = Editor::default();
    editor.push_history("first");
    insert_chip(&mut editor, "[chip]");
    assert!(editor.history_prev());
    assert_eq!(editor.text(), "first");
    assert_eq!(editor.atoms().count(), 0, "历史条目只存文本");
    assert!(editor.history_next());
    assert_eq!(editor.text(), "[chip]");
    assert_eq!(editor.atoms().count(), 1, "在写草稿连同原子一起还原");
}

#[test]
fn expand_splices_replacements_and_keeps_labels_on_none() {
    let mut editor = Editor::default();
    editor.insert_text("ab");
    insert_chip(&mut editor, "[paste]");
    editor.insert_text("cd");
    insert_chip(&mut editor, "[image]");
    editor.insert_text("ef");
    let text = editor.expand(|atom| match atom.payload().downcast_ref::<String>() {
        Some(label) if label == "[paste]" => Some("PASTE".to_owned()),
        Some(label) if label == "[image]" => Some(String::new()),
        _ => None,
    });
    assert_eq!(text, "abPASTEcdef");
    assert_eq!(editor.expand(|_| None), editor.text());
}

#[test]
fn atom_labels_stay_single_line_and_respect_the_char_budget() {
    let mut editor = Editor::new(EditorSpec::single().with_chars(20));
    insert_chip(&mut editor, "第一行\n第二行");
    assert_eq!(editor.text(), "第一行 第二行");

    let mut editor = Editor::new(EditorSpec::single().with_chars(3));
    insert_chip(&mut editor, "abcdef");
    assert_eq!(editor.text(), "abc");
    assert_eq!(editor.atoms().next().unwrap().range(), 0..3);
}

#[test]
fn an_empty_label_is_refused() {
    let mut editor = Editor::default();
    assert!(
        editor
            .insert_atom(" \n\t ", AtomTone::Accent, payload("x"))
            .is_none()
    );
    assert!(editor.text().is_empty());
    assert_eq!(editor.atoms().count(), 0);
}

#[cfg(feature = "vim")]
mod vim {
    use tui_input::{KeyCode, KeyEvent, Modifiers};

    use super::*;

    fn vim(text: &str) -> Editor {
        let mut editor = Editor::default();
        editor.insert_text(text);
        editor.move_to(0, false);
        editor.set_vim_enabled(true);
        editor
    }

    fn key(editor: &mut Editor, ch: char) {
        assert!(
            editor.vim_key(KeyEvent {
                code: KeyCode::Char(ch),
                modifiers: Modifiers::NONE,
            }),
            "`{ch}` should be consumed"
        );
    }

    fn esc(editor: &mut Editor) {
        assert!(editor.vim_escape(), "Esc should leave the vim mode");
    }

    #[test]
    fn vim_starts_in_normal_and_i_enters_insert() {
        let mut editor = vim("abc");
        assert_eq!(editor.vim_mode(), Some(super::super::VimMode::Normal));
        key(&mut editor, 'i');
        assert_eq!(editor.vim_mode(), Some(super::super::VimMode::Insert));
        assert!(
            !editor.vim_key(KeyEvent {
                code: KeyCode::Char('x'),
                modifiers: Modifiers::NONE,
            }),
            "insert mode leaves characters to the normal edit path"
        );
        editor.insert_text("x");
        esc(&mut editor);
        assert_eq!(editor.text(), "xabc");
        assert_eq!(editor.vim_mode(), Some(super::super::VimMode::Normal));
    }

    #[test]
    fn dw_deletes_a_word_and_dd_a_line() {
        let mut editor = vim("one two");
        key(&mut editor, 'd');
        key(&mut editor, 'w');
        assert_eq!(editor.text(), "two");

        let mut editor = vim("one\ntwo");
        key(&mut editor, 'd');
        key(&mut editor, 'd');
        assert_eq!(editor.text(), "two");
    }

    #[test]
    fn yy_p_pastes_the_line_below() {
        let mut editor = vim("one\ntwo");
        key(&mut editor, 'y');
        key(&mut editor, 'y');
        key(&mut editor, 'p');
        assert_eq!(editor.text(), "one\none\ntwo");
    }

    #[test]
    fn counts_multiply_into_operators() {
        let mut editor = vim("a b c");
        key(&mut editor, '2');
        key(&mut editor, 'd');
        key(&mut editor, 'w');
        assert_eq!(editor.text(), "c");
    }

    #[test]
    fn escape_from_insert_steps_left_and_keeps_the_caret_in_the_line() {
        let mut editor = vim("abc");
        key(&mut editor, 'A');
        editor.insert_text("x");
        esc(&mut editor);
        assert_eq!(editor.text(), "abcx");
        assert_eq!(editor.caret(), 3);
    }

    #[test]
    fn visual_yank_takes_the_character_under_the_caret() {
        let mut editor = vim("abc");
        key(&mut editor, 'v');
        key(&mut editor, 'l');
        key(&mut editor, 'y');
        assert_eq!(editor.vim_mode(), Some(super::super::VimMode::Normal));
    }

    #[test]
    fn one_insert_session_undoes_as_one_step() {
        let mut editor = vim("abc");
        key(&mut editor, 'i');
        editor.insert_text("x");
        editor.insert_text("y");
        esc(&mut editor);
        key(&mut editor, 'u');
        assert_eq!(editor.text(), "abc");
    }

    #[test]
    fn o_opens_a_line_below_and_inserts() {
        let mut editor = vim("abc");
        key(&mut editor, 'o');
        editor.insert_text("x");
        esc(&mut editor);
        assert_eq!(editor.text(), "abc\nx");
    }

    #[test]
    fn a_slash_command_bypasses_normal_mode() {
        let mut editor = vim("");
        key(&mut editor, '/');
        for ch in ['v', 'i', 'm'] {
            assert!(
                !editor.vim_key(KeyEvent {
                    code: KeyCode::Char(ch),
                    modifiers: Modifiers::NONE,
                }),
                "the rest of a slash command stays on the normal edit path"
            );
            editor.insert_text(&ch.to_string());
        }
        assert_eq!(editor.text(), "/vim");
        assert_eq!(editor.vim_mode(), Some(super::super::VimMode::Normal));
    }
}
