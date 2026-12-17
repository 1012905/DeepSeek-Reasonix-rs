use tui_input::{
    BindingError, CHAT, Chord, EDITOR, EditCommand, FILE_PICKER, FILES, FIXED_RESERVED, GLOBAL,
    KeyCode, KeyEvent, Keymap, LAUNCHPAD, Modifiers, Motion, TRANSCRIPT,
};

use super::super::{Action, default_keymap};

#[test]
fn contexts_resolve_top_down() {
    let mut keymap = Keymap::empty();
    let chord = Chord::new(KeyCode::Enter, Modifiers::NONE);
    keymap.bind(GLOBAL, chord, Action::SendPrompt).unwrap();
    keymap.bind(TRANSCRIPT, chord, Action::Confirm).unwrap();
    assert_eq!(
        keymap.resolve(&[TRANSCRIPT, GLOBAL], chord),
        Some(&Action::Confirm)
    );
    assert_eq!(keymap.resolve(&[GLOBAL], chord), Some(&Action::SendPrompt));
}

#[test]
fn shifted_letters_match_lowercase_chords() {
    let keymap = default_keymap();
    let chord = Chord::new(
        KeyCode::Char('E'),
        Modifiers {
            shift: true,
            ctrl: true,
            alt: false,
        },
    );
    assert_eq!(keymap.resolve(&[GLOBAL], chord), Some(&Action::ExpandDraft));
}

#[test]
fn chords_are_lowercase_at_construction() {
    let modifiers = Modifiers {
        shift: true,
        ctrl: true,
        alt: false,
    };
    let chord = Chord::new(KeyCode::Char('E'), modifiers);
    assert_eq!(chord.code(), KeyCode::Char('e'));
    assert_eq!(
        Chord::from_event(KeyEvent {
            code: KeyCode::Char('E'),
            modifiers,
        }),
        chord
    );
    assert!(FIXED_RESERVED.contains(&Chord::new(KeyCode::Char('C'), Modifiers::ctrl())));
}

#[test]
fn editing_chords_are_global() {
    let keymap = default_keymap();
    let shift_ctrl = Modifiers {
        shift: true,
        ctrl: true,
        alt: false,
    };
    for (chord, action) in [
        (
            Chord::new(KeyCode::Char('z'), Modifiers::ctrl()),
            Action::Edit(EditCommand::Undo),
        ),
        (
            Chord::from_event(KeyEvent {
                code: KeyCode::Char('Z'),
                modifiers: shift_ctrl,
            }),
            Action::Edit(EditCommand::Redo),
        ),
        (
            Chord::new(KeyCode::Char('y'), Modifiers::ctrl()),
            Action::Edit(EditCommand::Redo),
        ),
        (
            Chord::new(KeyCode::Left, Modifiers::ctrl()),
            Action::Edit(EditCommand::Move {
                motion: Motion::WordBack,
                extend: false,
            }),
        ),
        (
            Chord::new(KeyCode::Right, Modifiers::ctrl()),
            Action::Edit(EditCommand::Move {
                motion: Motion::WordForward,
                extend: false,
            }),
        ),
        (
            Chord::new(KeyCode::Home, Modifiers::ctrl()),
            Action::ScrollTop,
        ),
        (
            Chord::new(KeyCode::End, Modifiers::ctrl()),
            Action::ScrollBottom,
        ),
    ] {
        assert_eq!(keymap.resolve(&[GLOBAL], chord), Some(&action));
    }
}

#[test]
fn alt_arrows_belong_to_the_column_layer() {
    let keymap = default_keymap();
    for code in [KeyCode::Left, KeyCode::Right] {
        assert_eq!(
            keymap.resolve(&[CHAT, EDITOR, GLOBAL], Chord::new(code, Modifiers::alt())),
            None,
            "Alt+方向留给列焦点，键位表不接管"
        );
    }
}

#[test]
fn delivery_chords_belong_to_the_chat_screen() {
    let keymap = default_keymap();
    let tab = Chord::new(KeyCode::Tab, Modifiers::NONE);
    let interrupt = Chord::new(KeyCode::Enter, Modifiers::ctrl());
    assert_eq!(
        keymap.resolve(&[CHAT, GLOBAL], tab),
        Some(&Action::QueueFollowUp)
    );
    assert_eq!(
        keymap.resolve(&[CHAT, GLOBAL], interrupt),
        Some(&Action::InterruptAndSend)
    );
    assert_eq!(keymap.resolve(&[GLOBAL], tab), None);
    assert_eq!(keymap.resolve(&[GLOBAL], interrupt), None);
}

#[test]
fn image_paste_chord_belongs_to_the_chat_screen() {
    let keymap = default_keymap();
    #[cfg(windows)]
    let chord = Chord::new(KeyCode::Char('v'), Modifiers::alt());
    #[cfg(not(windows))]
    let chord = Chord::new(KeyCode::Char('v'), Modifiers::ctrl());
    assert_eq!(
        keymap.resolve(&[CHAT, GLOBAL], chord),
        Some(&Action::PasteImage)
    );
    assert_eq!(keymap.resolve(&[GLOBAL], chord), None);
}

#[test]
fn files_chords_beat_the_global_layer() {
    let keymap = default_keymap();
    let ctrl = Modifiers::ctrl();
    for (chord, action) in [
        (Chord::new(KeyCode::Char('r'), ctrl), Action::FilesRefresh),
        (
            Chord::new(KeyCode::Char('z'), ctrl),
            Action::FilesToggleChanged,
        ),
        (
            Chord::new(KeyCode::Char('h'), ctrl),
            Action::FilesToggleHidden,
        ),
        (Chord::new(KeyCode::Enter, ctrl), Action::FilesOpen),
    ] {
        assert_eq!(keymap.resolve(&[FILES, GLOBAL], chord), Some(&action));
        assert_ne!(keymap.resolve(&[GLOBAL], chord), Some(&action));
    }
    // 全局层保持原样：Ctrl+R 仍是历史、Ctrl+Z 仍是撤销
    let history = Chord::new(KeyCode::Char('r'), ctrl);
    let undo = Chord::new(KeyCode::Char('z'), ctrl);
    assert_eq!(
        keymap.resolve(&[GLOBAL], history),
        Some(&Action::OpenHistory)
    );
    assert_eq!(
        keymap.resolve(&[GLOBAL], undo),
        Some(&Action::Edit(EditCommand::Undo))
    );
    // 资源管理器只有 Windows 有绑定
    #[cfg(windows)]
    assert_eq!(
        keymap.resolve(&[FILES, GLOBAL], Chord::new(KeyCode::Char('e'), ctrl)),
        Some(&Action::FilesReveal)
    );
    #[cfg(not(windows))]
    assert_eq!(
        keymap.resolve(&[FILES, GLOBAL], Chord::new(KeyCode::Char('e'), ctrl)),
        None
    );
}

#[test]
fn file_picker_chords_beat_the_host_and_global_layers() {
    let keymap = default_keymap();
    let ctrl = Modifiers::ctrl();
    for (chord, action) in [
        (Chord::new(KeyCode::Char('r'), ctrl), Action::FilesRefresh),
        (
            Chord::new(KeyCode::Char('h'), ctrl),
            Action::FilesToggleHidden,
        ),
    ] {
        assert_eq!(
            keymap.resolve(&[FILE_PICKER, LAUNCHPAD, GLOBAL], chord),
            Some(&action)
        );
    }
    // 全局层保持原样：Ctrl+R 仍是历史
    assert_eq!(
        keymap.resolve(&[LAUNCHPAD, GLOBAL], Chord::new(KeyCode::Char('r'), ctrl)),
        Some(&Action::OpenHistory)
    );
    #[cfg(windows)]
    assert_eq!(
        keymap.resolve(
            &[FILE_PICKER, LAUNCHPAD, GLOBAL],
            Chord::new(KeyCode::Char('e'), ctrl)
        ),
        Some(&Action::FilesReveal)
    );
    #[cfg(not(windows))]
    assert_eq!(
        keymap.resolve(
            &[FILE_PICKER, LAUNCHPAD, GLOBAL],
            Chord::new(KeyCode::Char('e'), ctrl)
        ),
        None
    );
}

#[cfg(feature = "media")]
#[test]
fn media_mode_has_no_default_key() {
    let keymap = default_keymap();
    assert_eq!(
        keymap.resolve(&[GLOBAL], Chord::new(KeyCode::F(8), Modifiers::NONE)),
        None
    );
    assert!(keymap.chords_for(&Action::CycleMediaMode).is_empty());
}

#[test]
fn f1_opens_the_shortcut_sheet_from_any_screen() {
    let keymap = default_keymap();
    let chord = Chord::new(KeyCode::F(1), Modifiers::NONE);
    for screen in [CHAT, LAUNCHPAD, GLOBAL] {
        assert_eq!(
            keymap.resolve(&[screen, GLOBAL], chord),
            Some(&Action::OpenShortcuts)
        );
    }
    // 配置能改走它：F1 不在保留键里
    let mut keymap = default_keymap();
    keymap
        .rebind(
            &Action::OpenShortcuts,
            &[Chord::new(KeyCode::F(2), Modifiers::NONE)],
        )
        .unwrap();
    assert_eq!(keymap.resolve(&[GLOBAL], chord), None);
    assert_eq!(
        keymap.resolve(&[GLOBAL], Chord::new(KeyCode::F(2), Modifiers::NONE)),
        Some(&Action::OpenShortcuts)
    );
}

#[test]
fn shift_tab_cycles_the_agent_only_where_a_draft_lives() {
    let keymap = default_keymap();
    for modifiers in [Modifiers::shift(), Modifiers::NONE] {
        let chord = Chord::new(KeyCode::BackTab, modifiers);
        for screen in [CHAT, LAUNCHPAD] {
            assert_eq!(
                keymap.resolve(&[screen, GLOBAL], chord),
                Some(&Action::CycleAgent)
            );
        }
        // 其它屏不解析：会话列表/设置页按 Shift+Tab 不该被前端吃掉
        assert_eq!(keymap.resolve(&[GLOBAL], chord), None);
    }
}

#[test]
fn bind_rejects_the_same_chord_in_one_context() {
    let mut keymap = Keymap::empty();
    let chord = Chord::new(KeyCode::Enter, Modifiers::NONE);
    keymap.bind(GLOBAL, chord, Action::SendPrompt).unwrap();
    let err = keymap.bind(GLOBAL, chord, Action::Quit).unwrap_err();
    assert!(matches!(err, BindingError::Conflict { .. }));
}

#[test]
fn reserved_chords_cannot_be_rebound() {
    let mut keymap = Keymap::empty();
    let err = keymap
        .rebind(
            &Action::OpenHistory,
            &[Chord::new(KeyCode::Char('c'), Modifiers::ctrl())],
        )
        .unwrap_err();
    assert!(matches!(err, BindingError::Reserved(_)));
}

#[test]
fn rebind_keeps_reserved_defaults_and_ignores_identical_overrides() {
    let enter = Chord::new(KeyCode::Enter, Modifiers::NONE);
    let alt_s = Chord::new(KeyCode::Char('s'), Modifiers::alt());
    let mut keymap = default_keymap();

    // 照抄默认值：保留键已经属于同一动作，无操作而不是告警
    keymap.rebind(&Action::SendPrompt, &[enter]).unwrap();
    assert_eq!(keymap.chords_for(&Action::SendPrompt), vec![enter]);

    // 追加 chord：保留键不被挤掉，新 chord 生效
    keymap.rebind(&Action::SendPrompt, &[enter, alt_s]).unwrap();
    assert_eq!(keymap.chords_for(&Action::SendPrompt), vec![enter, alt_s]);
    assert_eq!(keymap.resolve(&[GLOBAL], enter), Some(&Action::SendPrompt));

    // 别的动作想占用 Enter 仍然报错
    let err = keymap
        .rebind(&Action::Edit(EditCommand::Newline), &[enter])
        .unwrap_err();
    assert!(matches!(err, BindingError::Reserved(_)));
}

#[test]
fn rebind_replaces_the_actions_chords_and_checks_conflicts() {
    let mut keymap = Keymap::empty();
    let chord = Chord::new(KeyCode::Char('x'), Modifiers::ctrl());
    keymap.bind(GLOBAL, chord, Action::Quit).unwrap();
    let err = keymap.rebind(&Action::OpenHistory, &[chord]).unwrap_err();
    assert!(matches!(err, BindingError::Conflict { .. }));

    keymap
        .bind(
            GLOBAL,
            Chord::new(KeyCode::Char('v'), Modifiers::ctrl()),
            Action::OpenHistory,
        )
        .unwrap();
    let chord = Chord::new(KeyCode::Char('y'), Modifiers::ctrl());
    keymap.rebind(&Action::OpenHistory, &[chord]).unwrap();
    assert_eq!(keymap.resolve(&[GLOBAL], chord), Some(&Action::OpenHistory));
    assert_eq!(
        keymap
            .iter()
            .filter(|b| b.action == Action::OpenHistory)
            .count(),
        1
    );
}

#[test]
fn chords_for_reflects_rebinds() {
    let mut keymap = default_keymap();
    let history = Chord::new(KeyCode::Char('r'), Modifiers::ctrl());
    assert!(keymap.chords_for(&Action::OpenHistory).contains(&history));
    let chord = Chord::new(KeyCode::Char('u'), Modifiers::ctrl());
    keymap.rebind(&Action::OpenHistory, &[chord]).unwrap();
    // 非保留 chord 被新配置替换
    assert_eq!(keymap.chords_for(&Action::OpenHistory), vec![chord]);
}
